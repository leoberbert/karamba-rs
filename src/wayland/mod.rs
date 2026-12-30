//! Wayland backend: one wlr-layer-shell surface per widget, software rendered into wl_shm.

mod position;

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use calloop::channel::{self, Channel};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use tiny_skia::Pixmap;

use crate::render::{self, text::TextRenderer};
use crate::sensors::program::{self, Running};
use crate::theme::WindowCfg;
use crate::watch::Watcher;
use crate::widget::{Job, Widget};

const BTN_LEFT: u32 = 0x110;
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(200);
/// A frame callback that never arrives (output off) must not stall updates forever.
const FRAME_TIMEOUT: Duration = Duration::from_secs(1);

pub struct Options {
    /// Overrides the theme's LOCKED flag.
    pub locked: Option<bool>,
    pub layer: Option<Layer>,
    pub output: Option<String>,
    /// Forces CENTER=true on every theme.
    pub center: bool,
    pub click_through: bool,
    pub watch: bool,
}

/// Layer-shell geometry derived from the KARAMBA line.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    anchor: Anchor,
    /// top, right, bottom, left
    margin: [i32; 4],
    size: (u32, u32),
    exclusive: i32,
    /// Where the widget is drawn inside the surface (bars stretch along an edge).
    offset: (i32, i32),
}

fn placement(cfg: &WindowCfg, saved: Option<(i32, i32)>) -> Placement {
    let (w, h) = (cfg.w as u32, cfg.h as u32);
    let bar = |anchor, size, exclusive, offset| Placement {
        anchor,
        margin: [0; 4],
        size,
        exclusive,
        offset,
    };
    // Centered docks: anchored to a single edge, so the compositor centers the surface
    // along it and still honours the exclusive zone.
    if cfg.center && cfg.is_bar() {
        let (anchor, exclusive) = if cfg.topbar {
            (Anchor::TOP, cfg.h)
        } else if cfg.bottombar {
            (Anchor::BOTTOM, cfg.h)
        } else if cfg.leftbar {
            (Anchor::LEFT, cfg.w)
        } else {
            (Anchor::RIGHT, cfg.w)
        };
        return bar(anchor, (w, h), exclusive, (0, 0));
    }
    if cfg.topbar {
        return bar(
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            (0, h),
            cfg.h,
            (cfg.x, 0),
        );
    }
    if cfg.bottombar {
        return bar(
            Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            (0, h),
            cfg.h,
            (cfg.x, 0),
        );
    }
    if cfg.leftbar {
        return bar(
            Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
            (w, 0),
            cfg.w,
            (0, cfg.y),
        );
    }
    if cfg.rightbar {
        return bar(
            Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
            (w, 0),
            cfg.w,
            (0, cfg.y),
        );
    }
    let mut p = Placement {
        anchor: Anchor::empty(),
        margin: [0; 4],
        size: (w, h),
        exclusive: 0,
        offset: (0, 0),
    };
    if let Some((x, y)) = saved {
        p.anchor = Anchor::TOP | Anchor::LEFT;
        p.margin = [y, 0, 0, x];
        return p;
    }
    if cfg.center {
        // Neither LEFT nor RIGHT: horizontally centered on the output.
    } else if cfg.right {
        p.anchor |= Anchor::RIGHT;
    } else {
        p.anchor |= Anchor::LEFT;
        p.margin[3] = if cfg.left { 0 } else { cfg.x };
    }
    if cfg.bottom {
        p.anchor |= Anchor::BOTTOM;
    } else {
        p.anchor |= Anchor::TOP;
        p.margin[0] = if cfg.top { 0 } else { cfg.y };
    }
    p
}

struct View {
    widget: Widget,
    generation: u64,
    layer: LayerSurface,
    pool: SlotPool,
    canvas: Option<Pixmap>,
    placement: Placement,
    size: (u32, u32),
    configured: bool,
    frame_pending: Option<Instant>,
    anim_last: Option<Instant>,
    locked: bool,
    output: Option<wl_output::WlOutput>,
    /// Surface-local pointer position where a drag started.
    drag: Option<(f64, f64)>,
    reload: bool,
}

struct ProgramResult {
    generation: u64,
    sensor: usize,
    output: String,
}

struct App {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    cursor_shape: Option<CursorShapeManager>,
    qh: QueueHandle<App>,
    handle: LoopHandle<'static, App>,
    signal: LoopSignal,
    pointer: Option<wl_pointer::WlPointer>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    pointer_serial: u32,
    shape: Option<Shape>,
    views: Vec<View>,
    text: TextRenderer,
    opts: Options,
    timers: HashMap<i32, RegistrationToken>,
    reload_timer: Option<RegistrationToken>,
    program_tx: channel::Sender<ProgramResult>,
    running: Running,
    next_generation: u64,
    /// Start of the current wall-clock second at launch; timers are aligned to it.
    epoch: Instant,
}

pub fn run(themes: Vec<PathBuf>, opts: Options) -> Result<(), Box<dyn Error>> {
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("cannot connect to a Wayland compositor: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;

    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| {
        "this compositor does not implement wlr-layer-shell (supported: sway, niri, Hyprland, KWin, labwc, Wayfire...)"
    })?;
    let (program_tx, program_rx): (_, Channel<ProgramResult>) = channel::channel();
    let mut app = App {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell,
        shm: Shm::bind(&globals, &qh)?,
        cursor_shape: CursorShapeManager::bind(&globals, &qh).ok(),
        qh: qh.clone(),
        handle: event_loop.handle(),
        signal: event_loop.get_signal(),
        pointer: None,
        shape_device: None,
        pointer_serial: 0,
        shape: None,
        views: Vec::new(),
        text: TextRenderer::default(),
        opts,
        timers: HashMap::new(),
        reload_timer: None,
        program_tx,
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
    };
    // Output names are needed for --output.
    queue.roundtrip(&mut app)?;

    // Signals are blocked in this thread for signalfd; this must happen before any
    // program-sensor thread exists, or those threads would take the default action.
    let handle = event_loop.handle();
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP])?;
    handle.insert_source(signals, |event, _, app: &mut App| match event.signal() {
        Signal::SIGHUP => {
            app.views.iter_mut().for_each(|v| v.reload = true);
            app.reload_marked();
        }
        _ => app.signal.stop(),
    })?;

    let mut seen = BTreeSet::new();
    let mut pending: Vec<PathBuf> = themes;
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
                widget.window.center |= app.opts.center;
                pending.extend(
                    widget
                        .subthemes
                        .iter()
                        .map(|s| resolve_relative(&widget.dir, s)),
                );
                app.add_view(widget);
            }
            Err(e) => eprintln!("karamba-rs: {e}"),
        }
    }
    if app.views.is_empty() {
        return Err("no theme could be loaded".into());
    }

    WaylandSource::new(conn, queue)
        .insert(handle.clone())
        .map_err(|e| e.error)?;
    handle.insert_source(program_rx, |event, _, app: &mut App| {
        if let channel::Event::Msg(r) = event {
            if let Some(v) = app.views.iter_mut().find(|v| v.generation == r.generation) {
                v.widget.program_done(r.sensor, r.output);
            }
        }
    })?;
    if app.opts.watch {
        app.start_watcher();
    }
    app.sync_timers();

    event_loop.run(None, &mut app, App::flush)?;

    program::kill_all(&app.running);
    Ok(())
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

impl App {
    fn layer_for(&self, cfg: &WindowCfg) -> Layer {
        self.opts
            .layer
            .unwrap_or(if cfg.ontop { Layer::Top } else { Layer::Bottom })
    }

    fn locked_for(&self, cfg: &WindowCfg) -> bool {
        cfg.is_bar() || self.opts.locked.unwrap_or(cfg.locked)
    }

    fn add_view(&mut self, widget: Widget) {
        let cfg = &widget.window;
        if cfg.managed {
            eprintln!(
                "karamba-rs: {}: MANAGED windows are not available with layer-shell",
                widget.id
            );
        }
        let place = placement(
            cfg,
            if cfg.is_bar() {
                None
            } else {
                position::load(&widget.id)
            },
        );
        let output = self.opts.output.as_ref().and_then(|name| {
            let o = self
                .outputs
                .outputs()
                .find(|o| self.outputs.info(o).and_then(|i| i.name).as_ref() == Some(name));
            if o.is_none() {
                eprintln!("karamba-rs: output {name} not found, letting the compositor choose");
            }
            o
        });
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            self.layer_for(cfg),
            Some("karamba-rs"),
            output.as_ref(),
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        apply_placement(&layer, &place);
        let locked = self.locked_for(cfg);
        let (w, h) = (cfg.w.max(1) as usize, cfg.h.max(1) as usize);
        let pool = match SlotPool::new(w * h * 4, &self.shm) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("karamba-rs: cannot allocate shared memory: {e}");
                return;
            }
        };
        let mut view = View {
            widget,
            generation: self.next_generation,
            layer,
            pool,
            canvas: None,
            placement: place,
            size: (0, 0),
            configured: false,
            frame_pending: None,
            anim_last: None,
            locked,
            output,
            drag: None,
            reload: false,
        };
        self.next_generation += 1;
        let jobs = view.widget.start();
        self.apply_input_region(&view);
        view.layer.commit();
        self.spawn_jobs(view.generation, &view.widget.dir, jobs);
        self.views.push(view);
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
                move |deadline, _, app: &mut App| {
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
            .insert_source(source, |_, watcher, app: &mut App| {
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
                        .insert_source(timer, |_, _, app: &mut App| {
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

    /// Re-parses every view marked for reload, keeping its surface.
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
            let cfg = widget.window.clone();
            let place = placement(
                &cfg,
                if cfg.is_bar() {
                    None
                } else {
                    position::load(&widget.id)
                },
            );
            let layer = self.layer_for(&cfg);
            let locked = self.locked_for(&cfg);
            let generation = self.next_generation;
            self.next_generation += 1;
            let jobs = widget.start();
            let v = &mut self.views[i];
            if place.size != v.placement.size {
                v.configured = false;
            }
            v.layer.set_layer(layer);
            apply_placement(&v.layer, &place);
            v.placement = place;
            v.widget = widget;
            v.generation = generation;
            v.locked = locked;
            v.drag = None;
            v.anim_last = None;
            let v = &self.views[i];
            self.apply_input_region(v);
            v.layer.commit();
            self.spawn_jobs(generation, &v.widget.dir, jobs);
        }
        self.sync_timers();
    }

    /// Locked widgets only take clicks on their click areas; unlocked ones on their whole area.
    fn apply_input_region(&self, v: &View) {
        let surface = v.layer.wl_surface();
        let stretched = v.widget.window.is_bar();
        if !self.opts.click_through && !v.locked && !stretched {
            surface.set_input_region(None);
            return;
        }
        let Ok(region) = Region::new(&self.compositor) else {
            return;
        };
        let (ox, oy) = v.placement.offset;
        if !self.opts.click_through {
            if v.locked {
                for (x, y, w, h) in v.widget.click_rects() {
                    region.add(ox + x, oy + y, w, h);
                }
            } else {
                region.add(ox, oy, v.widget.window.w, v.widget.window.h);
            }
        }
        surface.set_input_region(Some(region.wl_region()));
    }

    /// Runs after every event-loop dispatch: animates bars and redraws what changed.
    fn flush(&mut self) {
        let now = Instant::now();
        for i in 0..self.views.len() {
            let v = &mut self.views[i];
            if !v.configured || v.frame_pending.is_some_and(|t| now - t < FRAME_TIMEOUT) {
                continue;
            }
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
                self.draw(i);
            }
        }
    }

    fn draw(&mut self, i: usize) {
        let v = &mut self.views[i];
        let (w, h) = v.size;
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
            v.placement.offset.0,
            v.placement.offset.1,
            &mut self.text,
        );
        let stride = w as i32 * 4;
        let (buffer, data) =
            match v
                .pool
                .create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888)
            {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("karamba-rs: cannot create buffer: {e}");
                    return;
                }
            };
        render::to_argb8888(canvas.data(), data);
        let surface = v.layer.wl_surface();
        surface.damage_buffer(0, 0, w as i32, h as i32);
        if v.widget.animating() {
            surface.frame(&self.qh, FrameCallbackData(surface.clone()));
            v.frame_pending = Some(Instant::now());
        }
        if let Err(e) = buffer.attach_to(surface) {
            eprintln!("karamba-rs: cannot attach buffer: {e}");
            return;
        }
        v.layer.commit();
        v.widget.dirty = false;
    }

    fn view_of(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.views
            .iter()
            .position(|v| v.layer.wl_surface() == surface)
    }

    fn set_cursor(&mut self, shape: Shape) {
        if self.shape == Some(shape) {
            return;
        }
        if let Some(dev) = &self.shape_device {
            dev.set_shape(self.pointer_serial, shape);
            self.shape = Some(shape);
        }
    }

    /// Absolute top-left position of a view, when its anchoring allows computing it.
    fn absolute_position(&self, v: &View) -> Option<(i32, i32)> {
        let [top, right, bottom, left] = v.placement.margin;
        let out = v
            .output
            .as_ref()
            .and_then(|o| self.outputs.info(o))
            .and_then(|i| i.logical_size);
        let (w, h) = (v.widget.window.w, v.widget.window.h);
        let a = v.placement.anchor;
        let x = if a.contains(Anchor::LEFT) {
            left
        } else if a.contains(Anchor::RIGHT) {
            out?.0 - w - right
        } else {
            (out?.0 - w) / 2
        };
        let y = if a.contains(Anchor::TOP) {
            top
        } else if a.contains(Anchor::BOTTOM) {
            out?.1 - h - bottom
        } else {
            (out?.1 - h) / 2
        };
        Some((x.max(0), y.max(0)))
    }

    fn handle_pointer(&mut self, e: &PointerEvent) {
        let Some(i) = self.view_of(&e.surface) else {
            return;
        };
        let (ox, oy) = self.views[i].placement.offset;
        let (x, y) = (e.position.0 - ox as f64, e.position.1 - oy as f64);
        match e.kind {
            PointerEventKind::Enter { serial } => {
                self.pointer_serial = serial;
                self.shape = None;
                self.update_cursor(i, x, y);
            }
            PointerEventKind::Leave { .. } => self.views[i].drag = None,
            PointerEventKind::Motion { .. } => {
                let v = &mut self.views[i];
                let Some((px, py)) = v.drag else {
                    self.update_cursor(i, x, y);
                    return;
                };
                let (dx, dy) = (
                    (e.position.0 - px).round() as i32,
                    (e.position.1 - py).round() as i32,
                );
                if dx == 0 && dy == 0 {
                    return;
                }
                // Drags always run on TOP|LEFT anchoring (see `start_drag`).
                let p = &mut v.placement;
                p.margin[3] = (p.margin[3] + dx).max(0);
                p.margin[0] = (p.margin[0] + dy).max(0);
                let [t, r, b, l] = p.margin;
                v.layer.set_margin(t, r, b, l);
                v.layer.commit();
            }
            PointerEventKind::Press {
                button: BTN_LEFT, ..
            } => {
                let v = &self.views[i];
                if let Some(cmd) = v.widget.click_at(x, y) {
                    program::launch(&cmd, &v.widget.dir);
                } else if !v.locked {
                    self.start_drag(i, e.position);
                }
            }
            PointerEventKind::Release {
                button: BTN_LEFT, ..
            } => {
                self.end_drag(i);
            }
            _ => {}
        }
    }

    /// Re-anchors the view TOP|LEFT at its current absolute position, so pointer deltas
    /// map directly to margins; impossible until the compositor reports the output size.
    fn start_drag(&mut self, i: usize, at: (f64, f64)) {
        let top_left = Anchor::TOP | Anchor::LEFT;
        if self.views[i].placement.anchor != top_left {
            let Some((x, y)) = self.absolute_position(&self.views[i]) else {
                return;
            };
            let v = &mut self.views[i];
            v.placement.anchor = top_left;
            v.placement.margin = [y, 0, 0, x];
            apply_placement(&v.layer, &v.placement);
            v.layer.commit();
        }
        self.views[i].drag = Some(at);
    }

    /// Persists the position reached by a drag, like `writeConfigData` in the original.
    fn end_drag(&mut self, i: usize) {
        if self.views[i].drag.take().is_none() {
            return;
        }
        let v = &self.views[i];
        if let Some((px, py)) = self.absolute_position(v) {
            position::save(&v.widget.id, px, py);
        }
    }

    fn update_cursor(&mut self, i: usize, x: f64, y: f64) {
        let shape = if self.views[i].widget.over_clickarea(x, y) {
            Shape::Pointer
        } else if self.views[i].locked {
            Shape::Default
        } else {
            Shape::Move
        };
        self.set_cursor(shape);
    }
}

fn apply_placement(layer: &LayerSurface, p: &Placement) {
    layer.set_anchor(p.anchor);
    layer.set_size(p.size.0, p.size.1);
    let [t, r, b, l] = p.margin;
    layer.set_margin(t, r, b, l);
    layer.set_exclusive_zone(p.exclusive);
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(i) = self.view_of(surface) {
            self.views[i].frame_pending = None;
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if let Some(i) = self.view_of(surface) {
            self.views[i].output = Some(output.clone());
        }
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.views
            .retain(|v| v.layer.wl_surface() != layer.wl_surface());
        if self.views.is_empty() {
            self.signal.stop();
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        cfg: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(i) = self.view_of(layer.wl_surface()) else {
            return;
        };
        let v = &mut self.views[i];
        let (rw, rh) = v.placement.size;
        let w = if cfg.new_size.0 == 0 {
            rw.max(1)
        } else {
            cfg.new_size.0
        };
        let h = if cfg.new_size.1 == 0 {
            rh.max(1)
        } else {
            cfg.new_size.1
        };
        v.size = (w, h);
        v.configured = true;
        v.frame_pending = None;
        v.widget.dirty = true;
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Pointer && self.pointer.is_none() {
            if let Ok(p) = self.seats.get_pointer(qh, &seat) {
                self.shape_device = self
                    .cursor_shape
                    .as_ref()
                    .map(|m| m.get_shape_device(&p, qh));
                self.pointer = Some(p);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Pointer {
            if let Some(dev) = self.shape_device.take() {
                dev.destroy();
            }
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            self.handle_pointer(e);
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(App);
smithay_client_toolkit::delegate_dispatch2!(App);

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(f: impl FnOnce(&mut WindowCfg)) -> WindowCfg {
        let mut c = WindowCfg {
            x: 10,
            y: 20,
            w: 200,
            h: 100,
            ..Default::default()
        };
        f(&mut c);
        c
    }

    #[test]
    fn placement_from_karamba_line() {
        let p = placement(&cfg(|_| {}), None);
        assert_eq!(
            (p.anchor, p.margin, p.size),
            (Anchor::TOP | Anchor::LEFT, [20, 0, 0, 10], (200, 100))
        );

        let p = placement(&cfg(|c| (c.right, c.bottom) = (true, true)), None);
        assert_eq!(
            (p.anchor, p.margin),
            (Anchor::BOTTOM | Anchor::RIGHT, [0; 4])
        );

        // A saved position wins over RIGHT/BOTTOM, as in the original.
        let p = placement(&cfg(|c| c.right = true), Some((5, 6)));
        assert_eq!(
            (p.anchor, p.margin),
            (Anchor::TOP | Anchor::LEFT, [6, 0, 0, 5])
        );

        let p = placement(&cfg(|c| c.topbar = true), None);
        assert_eq!(p.anchor, Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
        assert_eq!((p.size, p.exclusive, p.offset), ((0, 100), 100, (10, 0)));

        let p = placement(&cfg(|c| c.leftbar = true), None);
        assert_eq!((p.size, p.exclusive, p.offset), ((200, 0), 200, (0, 20)));

        // Centered dock: single-edge anchor keeps the exclusive zone and centers it.
        let p = placement(&cfg(|c| (c.bottombar, c.center) = (true, true)), None);
        assert_eq!(
            (p.anchor, p.size, p.exclusive, p.offset),
            (Anchor::BOTTOM, (200, 100), 100, (0, 0))
        );
        let p = placement(&cfg(|c| (c.bottom, c.center) = (true, true)), None);
        assert_eq!((p.anchor, p.margin), (Anchor::BOTTOM, [0; 4]));
        let p = placement(&cfg(|c| c.center = true), None);
        assert_eq!((p.anchor, p.margin), (Anchor::TOP, [20, 0, 0, 0]));
    }
}
