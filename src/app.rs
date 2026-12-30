//! Backend-independent runtime shared by the Wayland and X11 outputs: theme loading,
//! sensor timers, program sensors, hot reload, signals, click handling and redraws.

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use calloop::channel::{self, Channel};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use tiny_skia::Pixmap;

use crate::render::{self, text::TextRenderer};
use crate::sensors::program::{self, Running};
use crate::theme::WindowCfg;
use crate::watch::Watcher;
use crate::widget::{Job, Widget};

const RELOAD_DEBOUNCE: Duration = Duration::from_millis(200);

/// Where widgets sit relative to normal windows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stacking {
    Background,
    Bottom,
    Top,
    Overlay,
}

#[derive(Clone)]
pub struct Options {
    /// Overrides the theme's LOCKED flag.
    pub locked: Option<bool>,
    pub stacking: Option<Stacking>,
    /// Output (Wayland) or RandR monitor (X11) name.
    pub output: Option<String>,
    /// Forces CENTER=true on every theme.
    pub center: bool,
    pub click_through: bool,
    pub watch: bool,
}

impl Options {
    /// SuperKaramba kept passive widgets below windows (`NET::KeepBelow`) and ONTOP ones above.
    pub fn stacking_for(&self, cfg: &WindowCfg) -> Stacking {
        self.stacking.unwrap_or(if cfg.ontop {
            Stacking::Top
        } else {
            Stacking::Bottom
        })
    }

    /// Bars are always locked, as in the original.
    pub fn locked_for(&self, cfg: &WindowCfg) -> bool {
        cfg.is_bar() || self.locked.unwrap_or(cfg.locked)
    }
}

/// Pointer cursor over a widget.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cursor {
    Default,
    Pointer,
    Move,
}

/// Area of the backend's window the widget is drawn into.
pub struct Target {
    pub size: (u32, u32),
    /// Where the widget is drawn inside the window (stretched bars).
    pub offset: (i32, i32),
}

/// A display-server connection that shows widgets in native windows.
pub trait Backend: Sized + 'static {
    type Window;

    /// How long an animated frame holds back the next one: until the backend clears
    /// `View::next_frame` (Wayland frame callbacks) or this deadline passes.
    const FRAME_WAIT: Duration;
    /// The display server reports when to draw next; otherwise a timer wakes the loop
    /// at the frame deadline.
    const FRAME_CALLBACKS: bool;

    /// Creates the window for a widget; it shows up with the first presented frame.
    fn open(
        &mut self,
        widget: &Widget,
        locked: bool,
        opts: &Options,
    ) -> Result<Self::Window, String>;
    /// Applies a reloaded theme to an existing window.
    fn update(&mut self, win: &mut Self::Window, widget: &Widget, locked: bool, opts: &Options);
    /// Applies `Widget::input_rects` after it changed (hovering a magnified row).
    fn set_input(&mut self, win: &mut Self::Window, widget: &Widget, locked: bool, opts: &Options);
    /// Where to draw, or `None` while the window cannot take a frame.
    fn target(&self, win: &Self::Window) -> Option<Target>;
    /// Shows a rendered frame; `animating` asks for a frame callback. Returns success.
    fn present(&mut self, win: &mut Self::Window, canvas: &Pixmap, animating: bool) -> bool;
    /// Runs before drawing, after every event-loop dispatch.
    fn before_draw(_app: &mut App<Self>) {}
    /// Runs after drawing, before the event loop sleeps.
    fn after_draw(&mut self) {}
}

pub struct View<W> {
    pub widget: Widget,
    pub win: W,
    pub locked: bool,
    /// Earliest time the next frame may be drawn.
    pub next_frame: Option<Instant>,
    generation: u64,
    canvas: Option<Pixmap>,
    anim_last: Option<Instant>,
    reload: bool,
}

pub struct ProgramResult {
    generation: u64,
    sensor: usize,
    output: String,
}

pub struct App<B: Backend> {
    pub backend: B,
    pub views: Vec<View<B::Window>>,
    pub opts: Options,
    pub handle: LoopHandle<'static, Self>,
    signal: LoopSignal,
    text: TextRenderer,
    timers: HashMap<i32, RegistrationToken>,
    reload_timer: Option<RegistrationToken>,
    frame_timer: bool,
    program_tx: channel::Sender<ProgramResult>,
    program_rx: Option<Channel<ProgramResult>>,
    running: Running,
    next_generation: u64,
    /// Start of the current wall-clock second at launch; timers are aligned to it.
    epoch: Instant,
}

fn resolve_relative(dir: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    }
}

fn is_reload_trigger(path: &Path, theme_file: &Path) -> bool {
    path == theme_file
        || path.extension().is_some_and(|e| {
            let e = e.to_string_lossy().to_ascii_lowercase();
            matches!(e.as_str(), "png" | "jpg" | "jpeg" | "theme" | "skz")
        })
}

impl<B: Backend> App<B> {
    pub fn new(backend: B, opts: Options, event_loop: &EventLoop<'static, Self>) -> Self {
        let (program_tx, program_rx) = channel::channel();
        App {
            backend,
            views: Vec::new(),
            opts,
            handle: event_loop.handle(),
            signal: event_loop.get_signal(),
            text: TextRenderer::default(),
            timers: HashMap::new(),
            reload_timer: None,
            frame_timer: false,
            program_tx,
            program_rx: Some(program_rx),
            running: Running::default(),
            next_generation: 0,
            epoch: {
                let subsec = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(Duration::ZERO, |d| {
                        Duration::from_nanos(d.subsec_nanos().into())
                    });
                let now = Instant::now();
                now.checked_sub(subsec).unwrap_or(now)
            },
        }
    }

    /// Loads the themes and runs until a signal, or until every window is closed.
    pub fn run(
        mut self,
        mut event_loop: EventLoop<'static, Self>,
        themes: Vec<PathBuf>,
    ) -> Result<(), Box<dyn Error>> {
        // Signals are blocked in this thread for signalfd; this must happen before any
        // program-sensor thread exists, or those threads would take the default action.
        let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP])?;
        self.handle
            .insert_source(signals, |event, _, app: &mut Self| match event.signal() {
                Signal::SIGHUP => {
                    app.views.iter_mut().for_each(|v| v.reload = true);
                    app.reload_marked();
                }
                _ => app.quit(),
            })?;

        let mut seen = BTreeSet::new();
        let mut pending = themes;
        while let Some(path) = pending.pop() {
            let Ok(canonical) = path.canonicalize() else {
                eprintln!("karamba-rs: {}: not found", path.display());
                continue;
            };
            if !seen.insert(canonical.clone()) {
                continue;
            }
            match crate::theme::load(&canonical) {
                Ok(loaded) => {
                    let mut widget = Widget::new(loaded);
                    widget.window.center |= self.opts.center;
                    pending.extend(
                        widget
                            .subthemes
                            .iter()
                            .map(|s| resolve_relative(&widget.dir, s)),
                    );
                    self.add_view(widget);
                }
                Err(e) => eprintln!("karamba-rs: {e}"),
            }
        }
        if self.views.is_empty() {
            return Err("no theme could be loaded".into());
        }

        if let Some(rx) = self.program_rx.take() {
            self.handle.insert_source(rx, |event, _, app: &mut Self| {
                if let channel::Event::Msg(r) = event {
                    if let Some(v) = app.views.iter_mut().find(|v| v.generation == r.generation) {
                        v.widget.program_done(r.sensor, r.output);
                    }
                }
            })?;
        }
        if self.opts.watch {
            self.start_watcher();
        }
        self.sync_timers();

        // A theme without sensors has nothing that wakes the loop on X11: draw first.
        self.flush();
        event_loop.run(None, &mut self, Self::flush)?;
        program::kill_all(&self.running);
        Ok(())
    }

    pub fn quit(&self) {
        self.signal.stop();
    }

    /// Drops a view whose window the display server closed.
    pub fn remove_view(&mut self, i: usize) -> View<B::Window> {
        let v = self.views.remove(i);
        if self.views.is_empty() {
            self.quit();
        }
        v
    }

    /// Left-button press at widget coordinates: runs the click area's command, otherwise
    /// returns whether the widget may be dragged.
    pub fn press(&self, i: usize, x: f64, y: f64) -> bool {
        let v = &self.views[i];
        if let Some(cmd) = v.widget.click_at(x, y) {
            program::launch(&cmd, &v.widget.dir);
            false
        } else {
            !v.locked
        }
    }

    /// Pointer moved over view `i` (widget coordinates) or left it (`None`).
    pub fn hover(&mut self, i: usize, at: Option<(f64, f64)>) {
        let v = &mut self.views[i];
        if v.widget.hover(at) {
            self.backend
                .set_input(&mut v.win, &v.widget, v.locked, &self.opts);
        }
    }

    pub fn cursor_at(&self, i: usize, x: f64, y: f64) -> Cursor {
        let v = &self.views[i];
        if v.widget.over_clickarea(x, y) {
            Cursor::Pointer
        } else if v.locked {
            Cursor::Default
        } else {
            Cursor::Move
        }
    }

    fn add_view(&mut self, mut widget: Widget) {
        let locked = self.opts.locked_for(&widget.window);
        let win = match self.backend.open(&widget, locked, &self.opts) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("karamba-rs: {}: {e}", widget.id);
                return;
            }
        };
        let generation = self.next_generation;
        self.next_generation += 1;
        let jobs = widget.start();
        self.spawn_jobs(generation, &widget.dir, jobs);
        self.views.push(View {
            widget,
            win,
            locked,
            next_frame: None,
            generation,
            canvas: None,
            anim_last: None,
            reload: false,
        });
    }

    fn spawn_jobs(&self, generation: u64, dir: &Path, jobs: Vec<Job>) {
        for job in jobs {
            let tx = self.program_tx.clone();
            let sensor = job.sensor;
            program::spawn(
                &job.command,
                dir,
                job.latin1,
                &self.running,
                move |output| {
                    let _ = tx.send(ProgramResult {
                        generation,
                        sensor,
                        output,
                    });
                },
            );
        }
    }

    /// One timer per distinct sensor interval across all widgets.
    fn sync_timers(&mut self) {
        let wanted: BTreeSet<i32> = self
            .views
            .iter()
            .flat_map(|v| v.widget.intervals())
            .collect();
        self.timers.retain(|iv, token| {
            let keep = wanted.contains(iv);
            if !keep {
                self.handle.remove(*token);
            }
            keep
        });
        for iv in wanted {
            if self.timers.contains_key(&iv) {
                continue;
            }
            // Deadlines are multiples of the period from a whole wall-clock second, so
            // sensors with related intervals fire together and share one redraw.
            let period = Duration::from_millis(iv as u64);
            let since = self.epoch.elapsed().as_nanos();
            let next = self.epoch + period * (since / period.as_nanos() + 1) as u32;
            let token = self.handle.insert_source(
                Timer::from_deadline(next),
                move |deadline, _, app: &mut Self| {
                    app.tick(iv);
                    // Skip missed periods instead of firing them in a burst.
                    let mut next = deadline + period;
                    let now = Instant::now();
                    if next <= now {
                        next += period * ((now - next).as_nanos() / period.as_nanos() + 1) as u32;
                    }
                    TimeoutAction::ToInstant(next)
                },
            );
            match token {
                Ok(t) => {
                    self.timers.insert(iv, t);
                }
                Err(e) => eprintln!("karamba-rs: cannot create timer: {e}"),
            }
        }
    }

    fn tick(&mut self, interval: i32) {
        for i in 0..self.views.len() {
            let jobs = self.views[i].widget.tick(interval);
            let v = &self.views[i];
            self.spawn_jobs(v.generation, &v.widget.dir, jobs);
        }
    }

    fn start_watcher(&mut self) {
        let mut watcher = match Watcher::new() {
            Ok(w) => w,
            Err(e) => {
                eprintln!("karamba-rs: hot reload disabled: {e}");
                return;
            }
        };
        for v in &self.views {
            if let Some(dir) = v.widget.file.parent() {
                watcher.watch_dir(dir);
            }
        }
        let source = Generic::new(watcher, Interest::READ, Mode::Level);
        let result = self
            .handle
            .insert_source(source, |_, watcher, app: &mut Self| {
                let changed = watcher.read();
                let mut any = false;
                for v in &mut app.views {
                    if changed.iter().any(|p| {
                        p.parent() == v.widget.file.parent() && is_reload_trigger(p, &v.widget.file)
                    }) {
                        v.reload = true;
                        any = true;
                    }
                }
                if any && app.reload_timer.is_none() {
                    let timer = Timer::from_duration(RELOAD_DEBOUNCE);
                    app.reload_timer = app
                        .handle
                        .insert_source(timer, |_, _, app: &mut Self| {
                            app.reload_timer = None;
                            app.reload_marked();
                            TimeoutAction::Drop
                        })
                        .ok();
                }
                Ok(PostAction::Continue)
            });
        if let Err(e) = result {
            eprintln!("karamba-rs: hot reload disabled: {e}");
        }
    }

    /// Re-parses every view marked for reload, keeping its window.
    fn reload_marked(&mut self) {
        for i in 0..self.views.len() {
            if !std::mem::take(&mut self.views[i].reload) {
                continue;
            }
            let file = self.views[i].widget.file.clone();
            let loaded = match crate::theme::load(&file) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("karamba-rs: reload failed, keeping the previous version: {e}");
                    continue;
                }
            };
            eprintln!("karamba-rs: reloaded {}", file.display());
            let mut widget = Widget::new(loaded);
            widget.window.center |= self.opts.center;
            let locked = self.opts.locked_for(&widget.window);
            let generation = self.next_generation;
            self.next_generation += 1;
            let jobs = widget.start();
            let v = &mut self.views[i];
            self.backend.update(&mut v.win, &widget, locked, &self.opts);
            v.widget = widget;
            v.generation = generation;
            v.locked = locked;
            v.next_frame = None;
            v.anim_last = None;
            let v = &self.views[i];
            self.spawn_jobs(generation, &v.widget.dir, jobs);
        }
        self.sync_timers();
    }

    /// Runs after every event-loop dispatch: animates bars and redraws what changed.
    fn flush(&mut self) {
        B::before_draw(self);
        let now = Instant::now();
        let mut wake: Option<Instant> = None;
        for i in 0..self.views.len() {
            let v = &mut self.views[i];
            if let Some(d) = v.next_frame.filter(|&d| now < d) {
                wake = Some(wake.map_or(d, |w| w.min(d)));
                continue;
            }
            let Some(target) = self.backend.target(&v.win) else {
                continue;
            };
            if v.widget.animating() {
                let elapsed = v
                    .anim_last
                    .map_or(0.0, |t| (now - t).as_secs_f64() * 1000.0);
                v.widget.advance(elapsed);
                v.anim_last = Some(now);
            } else {
                v.anim_last = None;
            }
            if v.widget.dirty {
                self.draw(i, target, now);
                if let Some(d) = self.views[i].next_frame {
                    wake = Some(wake.map_or(d, |w| w.min(d)));
                }
            }
        }
        if !B::FRAME_CALLBACKS && !self.frame_timer {
            if let Some(deadline) = wake {
                self.frame_timer = self
                    .handle
                    .insert_source(Timer::from_deadline(deadline), |_, _, app: &mut Self| {
                        app.frame_timer = false;
                        TimeoutAction::Drop
                    })
                    .is_ok();
            }
        }
        self.backend.after_draw();
    }

    fn draw(&mut self, i: usize, target: Target, now: Instant) {
        let v = &mut self.views[i];
        let (w, h) = target.size;
        if w == 0 || h == 0 {
            return;
        }
        let canvas = match &mut v.canvas {
            Some(c) if (c.width(), c.height()) == (w, h) => c,
            slot => slot.insert(match Pixmap::new(w, h) {
                Some(p) => p,
                None => return,
            }),
        };
        canvas.fill(tiny_skia::Color::TRANSPARENT);
        render::draw_widget(
            &v.widget,
            canvas,
            target.offset.0,
            target.offset.1,
            &mut self.text,
        );
        let animating = v.widget.animating();
        if self.backend.present(&mut v.win, canvas, animating) {
            v.widget.dirty = false;
            v.next_frame = animating.then(|| now + B::FRAME_WAIT);
        }
    }
}
