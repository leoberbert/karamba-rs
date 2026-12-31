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

use crate::menu::{Action, DockEntries, Key, Menu, Press};
use crate::picker::Picker;
use crate::position;
use crate::render::{self, text::TextRenderer};
use crate::sensors::program::{self, Running};
use crate::theme::WindowCfg;
use crate::watch::Watcher;
use crate::widget::{Job, Widget};

const RELOAD_DEBOUNCE: Duration = Duration::from_millis(200);
/// Qt's tooltip wake-up delay.
const TOOLTIP_DELAY: Duration = Duration::from_millis(700);
/// Unused time before an auto-hiding dock slides away.
const AUTOHIDE_DELAY: Duration = Duration::from_millis(1200);
/// Wait for window moves to settle before an intellihide dock checks its cover.
const COVER_SETTLE: Duration = Duration::from_millis(150);
/// Time for the compositor to apply a widget's keyboard request before its picker opens.
const KEYBOARD_SETTLE: Duration = Duration::from_millis(40);
/// Half period of the picker's caret.
const CARET_BLINK: Duration = Duration::from_millis(530);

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
    /// Forces RESERVE=false on every theme.
    pub no_reserve: bool,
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

    /// Bars are always locked; otherwise the command line, then the menu's saved
    /// "Locked Position", then the theme's LOCKED.
    pub fn locked_for(&self, widget: &Widget) -> bool {
        widget.window.is_bar()
            || self
                .locked
                .or_else(|| position::load(&widget.id).locked)
                .unwrap_or(widget.window.locked)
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

    /// Popup window of the right-button menu.
    type Popup;

    /// Creates the window for a widget; it shows up with the first presented frame.
    fn open(&mut self, widget: &Widget, opts: &Options) -> Result<Self::Window, String>;
    /// Applies a reloaded theme to an existing window.
    fn update(&mut self, win: &mut Self::Window, widget: &Widget, opts: &Options);
    /// Applies `Widget::input_rects` after it changed (hovering a magnified row).
    fn set_input(&mut self, win: &mut Self::Window, widget: &Widget, opts: &Options);
    /// Destroys the window of a closed theme.
    fn close(&mut self, _win: Self::Window) {}
    /// Opens a menu of `size` at `at` (widget coordinates) and takes the pointer, and the
    /// keyboard too when `keyboard` (the picker's search).
    fn open_menu(
        &mut self,
        win: &Self::Window,
        at: (f64, f64),
        size: (u32, u32),
        keyboard: bool,
    ) -> Option<Self::Popup>;
    /// Whether the menu can be drawn (Wayland waits for its configure).
    fn menu_ready(&self, popup: &Self::Popup) -> bool;
    fn present_menu(&mut self, popup: &mut Self::Popup, canvas: &Pixmap);
    /// Lets `win` take the keyboard (or stops it); whether the compositor needs a moment
    /// before a popup grab sees the change.
    fn want_keyboard(&mut self, _win: &Self::Window, _on: bool) -> bool {
        false
    }
    /// Whether another window covers `area` (widget coordinates) of `win`; `None` when
    /// the backend cannot see other windows.
    fn covered(&mut self, _win: &Self::Window, _area: (i32, i32, i32, i32)) -> Option<bool> {
        None
    }
    /// Puts an open menu back at `at` after its window moved (X11 menus sit on the root
    /// window and never move).
    fn move_menu(
        &mut self,
        _win: &Self::Window,
        _popup: &mut Self::Popup,
        _at: (f64, f64),
        _size: (u32, u32),
    ) {
    }
    fn close_menu(&mut self, popup: Self::Popup);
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

enum Content {
    Menu(Menu),
    Picker(Box<Picker>),
}

impl Content {
    fn contains(&self, (x, y): (f64, f64)) -> bool {
        let (w, h) = self.size();
        x >= 0.0 && y >= 0.0 && x < f64::from(w) && y < f64::from(h)
    }

    fn size(&self) -> (u32, u32) {
        match self {
            Content::Menu(m) => m.size(),
            Content::Picker(_) => crate::picker::SIZE,
        }
    }

    fn hover(&mut self, at: Option<(f64, f64)>) -> bool {
        match self {
            Content::Menu(m) => m.hover(at),
            Content::Picker(p) => p.hover(at),
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Press {
        match self {
            Content::Menu(m) => m.press(x, y),
            Content::Picker(p) => p.press(x, y),
        }
    }

    fn key(&mut self, key: &Key) -> Option<Press> {
        match self {
            Content::Menu(m) => m.key(key),
            Content::Picker(p) => p.key(key),
        }
    }

    fn draw(&mut self, pm: &mut Pixmap, text: &mut TextRenderer) {
        match self {
            Content::Menu(m) => m.draw(pm, text),
            Content::Picker(p) => p.draw(pm, text),
        }
    }
}

struct OpenMenu<P> {
    /// View the menu belongs to.
    generation: u64,
    /// Where it was opened, widget coordinates (the picker opens there too).
    at: (f64, f64),
    content: Content,
    popup: P,
    dirty: bool,
    /// The picker's caret timer.
    blink: Option<RegistrationToken>,
    /// A button went down inside the menu; its release picks the entry.
    pressed: bool,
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
    /// Debounce of `windows_changed`.
    covered_timer: bool,
    program_tx: channel::Sender<ProgramResult>,
    program_rx: Option<Channel<ProgramResult>>,
    running: Running,
    next_generation: u64,
    /// Start of the current wall-clock second at launch; timers are aligned to it.
    epoch: Instant,
    menu: Option<OpenMenu<B::Popup>>,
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
            covered_timer: false,
            program_tx,
            program_rx: Some(program_rx),
            running: Running::default(),
            next_generation: 0,
            menu: None,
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
                    widget.window.no_reserve |= self.opts.no_reserve;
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

    /// Closes view `i` ("Close This Theme", or the window system closed it); the program
    /// ends with its last theme.
    pub fn remove_view(&mut self, i: usize) {
        let v = self.views.remove(i);
        if self
            .menu
            .as_ref()
            .is_some_and(|m| m.generation == v.generation)
        {
            self.close_menu();
        }
        self.backend.close(v.win);
        if self.views.is_empty() {
            self.quit();
        }
    }

    /// Left-button press at widget coordinates: runs the click area's command, otherwise
    /// returns whether the widget may be dragged.
    pub fn press(&mut self, i: usize, x: f64, y: f64) -> bool {
        // With a menu open, a click on the widget only closes it (the popup grab
        // delivers presses on our own surfaces here instead of dismissing the menu).
        if self.menu.is_some() {
            self.close_menu();
            return false;
        }
        let v = &mut self.views[i];
        v.widget.hide_tip();
        if let Some(cmd) = v.widget.click_at(x, y) {
            // Applications start in the user's folder; theme commands, next to the theme.
            let home = v.widget.dock.is_some().then(|| std::env::var_os("HOME"));
            let dir = home.flatten().map_or(v.widget.dir.clone(), Into::into);
            program::launch(&cmd, &dir);
            false
        } else {
            !v.locked
        }
    }

    /// Pointer moved over view `i` (widget coordinates) or left it (`None`).
    pub fn hover(&mut self, i: usize, at: Option<(f64, f64)>) {
        crate::menu::style::pointer(at.is_some());
        let v = &mut self.views[i];
        let h = v.widget.hover(at);
        if h.input_changed {
            self.backend.set_input(&mut v.win, &v.widget, &self.opts);
        }
        if let Some(serial) = h.hide_pending {
            self.schedule_hide(i, serial);
        }
        let v = &mut self.views[i];
        if let Some(serial) = h.tip_pending {
            let generation = v.generation;
            let timer = Timer::from_duration(TOOLTIP_DELAY);
            let _ = self
                .handle
                .insert_source(timer, move |_, _, app: &mut Self| {
                    if let Some(v) = app.views.iter_mut().find(|v| v.generation == generation) {
                        v.widget.show_tip(serial);
                    }
                    TimeoutAction::Drop
                });
        }
    }

    /// Hides view `i`'s dock after `AUTOHIDE_DELAY` unless the pointer came back (the
    /// serial changes) or its menu is open.
    fn schedule_hide(&mut self, i: usize, serial: u64) {
        let generation = self.views[i].generation;
        let timer = Timer::from_duration(AUTOHIDE_DELAY);
        let _ = self
            .handle
            .insert_source(timer, move |_, _, app: &mut Self| {
                let menu_open = app
                    .menu
                    .as_ref()
                    .is_some_and(|m| m.generation == generation);
                if let Some(v) = app.views.iter_mut().find(|v| v.generation == generation) {
                    if !menu_open && v.widget.auto_hide(serial) {
                        app.backend.set_input(&mut v.win, &v.widget, &app.opts);
                    }
                }
                TimeoutAction::Drop
            });
    }

    /// Other windows moved, opened, closed or changed workspace: intellihide docks check
    /// again whether one covers them, once things settle.
    pub fn windows_changed(&mut self) {
        if self.covered_timer {
            return;
        }
        self.covered_timer = self
            .handle
            .insert_source(
                Timer::from_duration(COVER_SETTLE),
                |_, _, app: &mut Self| {
                    app.covered_timer = false;
                    app.update_covered();
                    TimeoutAction::Drop
                },
            )
            .is_ok();
    }

    fn update_covered(&mut self) {
        for i in 0..self.views.len() {
            let v = &mut self.views[i];
            let Some(area) = v.widget.smart_area() else {
                continue;
            };
            // A backend that cannot see other windows behaves like plain auto-hide.
            let covered = self.backend.covered(&v.win, area).unwrap_or(true);
            if v.widget.set_covered(covered) {
                self.backend.set_input(&mut v.win, &v.widget, &self.opts);
            }
            self.arm_autohide(i);
        }
    }

    /// Starts the auto-hide delay of view `i` (opened, reloaded, menu closed).
    fn arm_autohide(&mut self, i: usize) {
        if let Some(serial) = self.views[i].widget.hide_request() {
            self.schedule_hide(i, serial);
        }
    }

    /// Right-button press on view `i` at widget coordinates.
    pub fn open_menu(&mut self, i: usize, at: (f64, f64)) {
        self.close_menu();
        let v = &mut self.views[i];
        v.widget.hide_tip();
        let dock = v.widget.dock.as_ref().map(|d| DockEntries {
            item: v
                .widget
                .dock_item_at(at.0, at.1)
                .map(|k| (k, d.apps[k].name.clone())),
            len: d.apps.len(),
            transparent: (!d.background.is_empty()).then_some(d.transparent),
            icon_size: d.icon_size,
            offset: d.offset,
            autohide: v
                .widget
                .window
                .bottombar
                .then_some(match (d.autohide, d.smart) {
                    (false, _) => position::DockHide::Off,
                    (true, false) => position::DockHide::Auto,
                    (true, true) => position::DockHide::Smart,
                }),
        });
        let menu = Menu::new(v.locked, !v.widget.window.is_bar(), dock, &mut self.text);
        self.open_popup(i, at, Content::Menu(menu));
    }

    fn open_popup(&mut self, i: usize, at: (f64, f64), content: Content) {
        let keyboard = matches!(content, Content::Picker(_));
        // The compositor must see that the widget takes the keyboard before the popup's
        // grab starts (niri picks the grab's keyboard focus then).
        if keyboard && self.backend.want_keyboard(&self.views[i].win, true) {
            let generation = self.views[i].generation;
            let timer = Timer::from_duration(KEYBOARD_SETTLE);
            let mut content = Some(content);
            let _ = self
                .handle
                .insert_source(timer, move |_, _, app: &mut Self| {
                    let Some(i) = app.views.iter().position(|v| v.generation == generation) else {
                        return TimeoutAction::Drop;
                    };
                    match (content.take(), &app.menu) {
                        (Some(c), None) => app.open_popup_now(i, at, c, keyboard),
                        // Another menu opened meanwhile: give the keyboard back.
                        _ => {
                            app.backend.want_keyboard(&app.views[i].win, false);
                        }
                    }
                    TimeoutAction::Drop
                });
            return;
        }
        self.open_popup_now(i, at, content, keyboard);
    }

    fn open_popup_now(&mut self, i: usize, at: (f64, f64), content: Content, keyboard: bool) {
        let v = &self.views[i];
        let blink = keyboard
            .then(|| {
                let generation = v.generation;
                let timer = Timer::from_duration(CARET_BLINK);
                self.handle
                    .insert_source(timer, move |_, _, app: &mut Self| match &mut app.menu {
                        Some(m) if m.generation == generation => {
                            let Content::Picker(p) = &mut m.content else {
                                return TimeoutAction::Drop;
                            };
                            p.blink();
                            m.dirty = true;
                            TimeoutAction::ToDuration(CARET_BLINK)
                        }
                        _ => TimeoutAction::Drop,
                    })
                    .ok()
            })
            .flatten();
        let Some(popup) = self.backend.open_menu(&v.win, at, content.size(), keyboard) else {
            if keyboard {
                self.backend.want_keyboard(&self.views[i].win, false);
            }
            return;
        };
        self.menu = Some(OpenMenu {
            generation: self.views[i].generation,
            at,
            content,
            popup,
            dirty: true,
            blink,
            pressed: false,
        });
    }

    /// Pointer over the menu (menu coordinates) or gone from it.
    pub fn menu_hover(&mut self, at: Option<(f64, f64)>) {
        if let Some(m) = &mut self.menu {
            m.dirty |= m.content.hover(at);
        }
    }

    /// Mouse wheel over the menu; positive scrolls down.
    pub fn menu_scroll(&mut self, rows: i32) {
        if let Some(m) = &mut self.menu {
            if let Content::Picker(p) = &mut m.content {
                m.dirty |= p.scroll(rows);
            }
        }
    }

    /// A key while the menu is open.
    pub fn menu_key(&mut self, key: Key) {
        let Some(m) = &mut self.menu else { return };
        if let Some(press) = m.content.key(&key) {
            self.menu_result(press);
        }
    }

    /// A press while the menu is open: outside closes it; inside waits for the release,
    /// like Qt and GTK menus. Acting on the press would leave the release to land where
    /// the menu was, and wlroots compositors take that as a click outside a menu opened
    /// meanwhile (the picker).
    pub fn menu_press(&mut self, at: (f64, f64)) {
        let Some(m) = &mut self.menu else { return };
        if m.content.contains(at) {
            m.pressed = true;
        } else {
            self.close_menu();
        }
    }

    /// The release of a press inside the menu: runs the entry under it and closes the
    /// menu, or keeps it open (picker categories, steppers, separators).
    pub fn menu_release(&mut self, at: (f64, f64)) {
        let Some(m) = &mut self.menu else { return };
        if !std::mem::take(&mut m.pressed) || !m.content.contains(at) {
            return;
        }
        let press = m.content.press(at.0, at.1);
        self.menu_result(press);
    }

    fn menu_result(&mut self, press: Press) {
        let Some(m) = &mut self.menu else { return };
        match press {
            Press::Stay => m.dirty = true,
            // The action may reload the view (new generation): the menu follows it.
            Press::Apply(action) => {
                let (generation, at) = (m.generation, m.at);
                let Some(i) = self.views.iter().position(|v| v.generation == generation) else {
                    return;
                };
                let before = self.views[i].widget.window.clone();
                let mut m = self.menu.take();
                self.run_action(generation, at, action);
                if let (Some(m), Some(v)) = (m.as_mut(), self.views.get(i)) {
                    m.generation = v.generation;
                    m.dirty = true;
                    // A resized dock moves its top-left corner (bottom bars grow upwards,
                    // centred ones from the middle): keep the menu where it is on screen.
                    let after = &v.widget.window;
                    let dx = if after.center {
                        (after.w - before.w) / 2
                    } else {
                        0
                    };
                    let dy = if after.bottombar {
                        after.h - before.h
                    } else {
                        0
                    };
                    if (dx, dy) != (0, 0) {
                        m.at = (m.at.0 + f64::from(dx), m.at.1 + f64::from(dy));
                        self.backend
                            .move_menu(&v.win, &mut m.popup, m.at, m.content.size());
                    }
                }
                self.menu = m;
            }
            Press::Close(action) => {
                let (generation, opened_at) = (m.generation, m.at);
                self.close_menu();
                if let Some(action) = action {
                    self.run_action(generation, opened_at, action);
                }
            }
        }
    }

    /// Closes the menu (also when the compositor dismissed it).
    pub fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            if let Some(t) = m.blink {
                self.handle.remove(t);
            }
            self.backend.close_menu(m.popup);
            if let Some(i) = self.views.iter().position(|v| v.generation == m.generation) {
                self.arm_autohide(i);
            }
        }
    }

    pub fn menu_popup(&self) -> Option<&B::Popup> {
        self.menu.as_ref().map(|m| &m.popup)
    }

    pub fn menu_popup_mut(&mut self) -> Option<&mut B::Popup> {
        self.menu.as_mut().map(|m| &mut m.popup)
    }

    pub fn menu_dirty(&mut self) {
        if let Some(m) = &mut self.menu {
            m.dirty = true;
        }
    }

    fn run_action(&mut self, generation: u64, at: (f64, f64), action: Action) {
        let Some(i) = self.views.iter().position(|v| v.generation == generation) else {
            return;
        };
        let dock_ids = |w: &Widget| -> Vec<String> {
            w.dock
                .as_ref()
                .map(|d| d.apps.iter().map(|a| a.id.clone()).collect())
                .unwrap_or_default()
        };
        let edit_dock = |app: &mut Self, change: &dyn Fn(&mut Vec<String>)| {
            let v = &mut app.views[i];
            let mut ids = dock_ids(&v.widget);
            change(&mut ids);
            position::save_dock_apps(&v.widget.id, &ids);
            v.reload = true;
            app.reload_marked();
        };
        match action {
            Action::DockPick => {
                let present = dock_ids(&self.views[i].widget);
                let picker = Picker::new(crate::apps::installed(), &present);
                self.open_popup(i, at, Content::Picker(Box::new(picker)));
            }
            Action::DockAdd(id) => edit_dock(self, &|ids| ids.push(id.clone())),
            Action::DockRemove(k) => edit_dock(self, &|ids| {
                if k < ids.len() {
                    ids.remove(k);
                }
            }),
            Action::DockIconSize(px) => {
                let v = &mut self.views[i];
                position::save_icon_size(&v.widget.id, px);
                v.reload = true;
                self.reload_marked();
            }
            Action::DockOffset(px) => {
                let v = &mut self.views[i];
                position::save_offset(&v.widget.id, px);
                v.reload = true;
                self.reload_marked();
            }
            Action::SetHide(mode) => {
                let v = &mut self.views[i];
                position::save_hide(&v.widget.id, mode);
                v.reload = true;
                self.reload_marked();
            }
            Action::ToggleTransparent => {
                let w = &mut self.views[i].widget;
                if let Some(on) = w.dock.as_ref().map(|d| !d.transparent) {
                    position::save_transparent(&w.id, on);
                    // Fades the panel instead of popping it, so the change is visible.
                    w.set_dock_transparent(on);
                }
            }
            Action::DockMove(k, by) => edit_dock(self, &|ids| {
                let to = k as isize + by;
                if k < ids.len() && (0..ids.len() as isize).contains(&to) {
                    ids.swap(k, to as usize);
                }
            }),
            Action::Update => {
                let v = &mut self.views[i];
                let jobs = v.widget.start();
                let v = &self.views[i];
                self.spawn_jobs(v.generation, &v.widget.dir, jobs);
            }
            Action::ToggleLocked => {
                let v = &mut self.views[i];
                v.locked = !v.locked;
                position::save_locked(&v.widget.id, v.locked);
            }
            Action::Reload => {
                self.views[i].reload = true;
                self.reload_marked();
            }
            Action::Close => {
                eprintln!(
                    "karamba-rs: closed {} from its menu",
                    self.views[i].widget.id
                );
                self.remove_view(i);
            }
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
        let locked = self.opts.locked_for(&widget);
        let win = match self.backend.open(&widget, &self.opts) {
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
        self.arm_autohide(self.views.len() - 1);
        self.windows_changed();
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
            widget.window.no_reserve |= self.opts.no_reserve;
            let locked = self.opts.locked_for(&widget);
            let generation = self.next_generation;
            self.next_generation += 1;
            let jobs = widget.start();
            let v = &mut self.views[i];
            if self
                .menu
                .as_ref()
                .is_some_and(|m| m.generation == v.generation)
            {
                if let Some(m) = self.menu.take() {
                    self.backend.close_menu(m.popup);
                }
            }
            self.backend.update(&mut v.win, &widget, &self.opts);
            v.widget = widget;
            v.generation = generation;
            v.locked = locked;
            v.next_frame = None;
            v.anim_last = None;
            let v = &self.views[i];
            self.spawn_jobs(generation, &v.widget.dir, jobs);
            self.arm_autohide(i);
        }
        self.windows_changed();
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
        if let Some(m) = &mut self.menu {
            if m.dirty && self.backend.menu_ready(&m.popup) {
                let (w, h) = m.content.size();
                if let Some(mut canvas) = Pixmap::new(w, h) {
                    m.content.draw(&mut canvas, &mut self.text);
                    self.backend.present_menu(&mut m.popup, &canvas);
                    m.dirty = false;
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
