//! Wayland backend: one wlr-layer-shell surface per widget, software rendered into wl_shm.

use std::error::Error;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use calloop::EventLoop;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::globals::{GlobalData, ProvidesBoundGlobal};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use tiny_skia::Pixmap;

use crate::app::{self, Backend, Cursor, Options, Stacking, Target};
use crate::menu::Key;
use crate::position;
use crate::render;
use crate::theme::WindowCfg;
use crate::widget::Widget;

mod niri;

type App = app::App<Wayland>;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// The compositor lacks wlr-layer-shell (GNOME); nothing was started yet.
#[derive(Debug)]
pub struct NoLayerShell;

impl fmt::Display for NoLayerShell {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(
            "this compositor does not implement wlr-layer-shell (supported: sway, niri, Hyprland, KWin, labwc, Wayfire...)",
        )
    }
}

impl Error for NoLayerShell {}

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

/// `reserve` is the exclusive zone of bars (`Widget::reserve`).
fn placement(cfg: &WindowCfg, saved: Option<(i32, i32)>, reserve: i32) -> Placement {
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
        let anchor = if cfg.topbar {
            Anchor::TOP
        } else if cfg.bottombar {
            Anchor::BOTTOM
        } else if cfg.leftbar {
            Anchor::LEFT
        } else {
            Anchor::RIGHT
        };
        return bar(anchor, (w, h), reserve, (0, 0));
    }
    if cfg.topbar {
        return bar(
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            (0, h),
            reserve,
            (cfg.x, 0),
        );
    }
    if cfg.bottombar {
        return bar(
            Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            (0, h),
            reserve,
            (cfg.x, 0),
        );
    }
    if cfg.leftbar {
        return bar(
            Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
            (w, 0),
            reserve,
            (0, cfg.y),
        );
    }
    if cfg.rightbar {
        return bar(
            Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
            (w, 0),
            reserve,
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

fn layer(s: Stacking) -> Layer {
    match s {
        Stacking::Background => Layer::Background,
        Stacking::Bottom => Layer::Bottom,
        Stacking::Top => Layer::Top,
        Stacking::Overlay => Layer::Overlay,
    }
}

pub struct Surface {
    layer: LayerSurface,
    pool: SlotPool,
    placement: Placement,
    size: (u32, u32),
    configured: bool,
    output: Option<wl_output::WlOutput>,
    /// Surface-local pointer position where a drag started.
    drag: Option<(f64, f64)>,
}

pub struct Wayland {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    xdg: Option<WmBase>,
    shm: Shm,
    cursor_shape: Option<CursorShapeManager>,
    qh: QueueHandle<App>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    pointer_serial: u32,
    /// Serial of the last button press, for the menu's grab.
    press_serial: u32,
    /// niri's windows, for intellihide docks.
    niri: Option<niri::Niri>,
    shape: Option<Shape>,
}

/// xdg_wm_base for popups only: `XdgShell::bind` would require toplevel window handling.
struct WmBase(XdgWmBase);

impl ProvidesBoundGlobal<XdgWmBase, 5> for WmBase {
    fn bound_global(&self) -> Result<XdgWmBase, smithay_client_toolkit::error::GlobalError> {
        Ok(self.0.clone())
    }
}

impl ProvidesBoundGlobal<XdgWmBase, { XdgShell::API_VERSION_MAX }> for WmBase {
    fn bound_global(&self) -> Result<XdgWmBase, smithay_client_toolkit::error::GlobalError> {
        Ok(self.0.clone())
    }
}

pub struct MenuPopup {
    popup: Popup,
    pool: SlotPool,
    size: (u32, u32),
    configured: bool,
    /// Layer surface given keyboard interactivity while the picker is open.
    keyboard: Option<LayerSurface>,
    /// Anchor point in surface coordinates.
    anchor: (i32, i32),
}

pub fn run(themes: Vec<PathBuf>, opts: Options) -> Result<(), Box<dyn Error>> {
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("cannot connect to a Wayland compositor: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| NoLayerShell)?;
    let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
    let backend = Wayland {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell,
        xdg: globals
            .bind(&qh, 1..=XdgShell::API_VERSION_MAX, GlobalData)
            .ok()
            .map(WmBase),
        shm: Shm::bind(&globals, &qh)?,
        cursor_shape: CursorShapeManager::bind(&globals, &qh).ok(),
        qh,
        seat: None,
        pointer: None,
        keyboard: None,
        shape_device: None,
        pointer_serial: 0,
        press_serial: 0,
        niri: None,
        shape: None,
    };
    let mut app = App::new(backend, opts, &event_loop);
    app.backend.niri = niri::Niri::start(&app.handle);
    // Output names are needed for --output.
    queue.roundtrip(&mut app)?;
    WaylandSource::new(conn, queue)
        .insert(app.handle.clone())
        .map_err(|e| e.error)?;
    app.run(event_loop, themes)
}

impl Backend for Wayland {
    type Window = Surface;
    type Popup = MenuPopup;

    /// A frame callback that never arrives (output off) must not stall updates forever.
    const FRAME_WAIT: Duration = Duration::from_secs(1);
    const FRAME_CALLBACKS: bool = true;

    fn open(&mut self, widget: &Widget, opts: &Options) -> Result<Surface, String> {
        let cfg = &widget.window;
        if cfg.managed {
            eprintln!(
                "karamba-rs: {}: MANAGED windows are not available with layer-shell",
                widget.id
            );
        }
        let place = envelop(
            placement(cfg, position::for_widget(widget), widget.reserve()),
            cfg,
            widget.surface_envelope(),
        );
        let output = opts.output.as_ref().and_then(|name| {
            let o = self
                .outputs
                .outputs()
                .find(|o| self.outputs.info(o).and_then(|i| i.name).as_ref() == Some(name));
            if o.is_none() {
                eprintln!("karamba-rs: output {name} not found, letting the compositor choose");
            }
            o
        });
        let (w, h) = (cfg.w.max(1) as usize, cfg.h.max(1) as usize);
        let pool = SlotPool::new(w * h * 4, &self.shm)
            .map_err(|e| format!("cannot allocate shared memory: {e}"))?;
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            layer(opts.stacking_for(cfg)),
            Some("karamba-rs"),
            output.as_ref(),
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        apply_placement(&layer, &place);
        let s = Surface {
            layer,
            pool,
            placement: place,
            size: (0, 0),
            configured: false,
            output,
            drag: None,
        };
        self.apply_input_region(&s, widget, opts);
        s.layer.commit();
        Ok(s)
    }

    fn update(&mut self, s: &mut Surface, widget: &Widget, opts: &Options) {
        let cfg = &widget.window;
        let place = envelop(
            placement(cfg, position::for_widget(widget), widget.reserve()),
            cfg,
            widget.surface_envelope(),
        );
        if place.size != s.placement.size {
            s.configured = false;
        }
        s.layer.set_layer(layer(opts.stacking_for(cfg)));
        apply_placement(&s.layer, &place);
        s.placement = place;
        s.drag = None;
        self.apply_input_region(s, widget, opts);
        s.layer.commit();
    }

    fn set_input(&mut self, s: &mut Surface, widget: &Widget, opts: &Options) {
        self.apply_input_region(s, widget, opts);
        s.layer.commit();
    }

    /// An xdg_popup of the layer surface, with an explicit grab: a click elsewhere makes
    /// the compositor dismiss it.
    fn open_menu(
        &mut self,
        s: &Surface,
        at: (f64, f64),
        size: (u32, u32),
        keyboard: bool,
    ) -> Option<MenuPopup> {
        let xdg = self.xdg.as_ref()?;
        let positioner = menu_positioner(xdg, s, at, size)?;
        let surface = self.compositor.create_surface(&self.qh);
        let popup = Popup::from_surface(None, &positioner, &self.qh, surface, xdg).ok()?;
        s.layer.get_popup(popup.xdg_popup());
        if let Some(seat) = &self.seat {
            popup.xdg_popup().grab(seat, self.press_serial);
        }
        popup.wl_surface().commit();
        let pool = SlotPool::new((size.0 * size.1 * 4) as usize, &self.shm).ok()?;
        Some(MenuPopup {
            popup,
            pool,
            size,
            configured: false,
            keyboard: keyboard.then(|| s.layer.clone()),
            anchor: anchor_point(s, at),
        })
    }

    /// The search needs the keyboard: a grabbing popup only gets keyboard focus when its
    /// layer surface may have it. Exclusive (not on-demand) so the compositor hands it
    /// over without a click on the dock.
    fn want_keyboard(&mut self, s: &Surface, on: bool) -> bool {
        s.layer.set_keyboard_interactivity(if on {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::None
        });
        s.layer.commit();
        on
    }

    /// Under niri: whether one of its windows covers `area` on this surface's output.
    fn covered(&mut self, s: &Surface, area: (i32, i32, i32, i32)) -> Option<bool> {
        let niri = self.niri.as_ref()?;
        let output = s.output.clone().or_else(|| self.outputs.outputs().next())?;
        let info = self.outputs.info(&output)?;
        let (ow, oh) = info.logical_size?;
        // Where the surface sits on the output, from its anchors and margins.
        let p = &s.placement;
        let (w, h) = (s.size.0 as i32, s.size.1 as i32);
        let [t, r, b, l] = p.margin;
        let along = |out: i32, len: i32, lo: (bool, i32), hi: (bool, i32)| match (lo.0, hi.0) {
            (true, false) => lo.1,
            (false, true) => out - len - hi.1,
            _ => (out - len) / 2 + (lo.1 - hi.1) / 2,
        };
        let x = along(
            ow,
            w,
            (p.anchor.contains(Anchor::LEFT), l),
            (p.anchor.contains(Anchor::RIGHT), r),
        );
        let y = along(
            oh,
            h,
            (p.anchor.contains(Anchor::TOP), t),
            (p.anchor.contains(Anchor::BOTTOM), b),
        );
        let rect = (
            f64::from(x + p.offset.0 + area.0),
            f64::from(y + p.offset.1 + area.1),
            f64::from(area.2),
            f64::from(area.3),
        );
        Some(niri.covered(info.name.as_deref(), rect))
    }

    /// xdg_popup.reposition (version 3) against the surface's new geometry.
    fn move_menu(&mut self, s: &Surface, p: &mut MenuPopup, at: (f64, f64), size: (u32, u32)) {
        // A dock kept at its largest size does not move: the anchor stays put.
        let anchor = anchor_point(s, at);
        if anchor == p.anchor {
            return;
        }
        p.anchor = anchor;
        let popup = p.popup.xdg_popup();
        if smithay_client_toolkit::reexports::client::Proxy::version(popup) < 3 {
            return;
        }
        if let Some(positioner) = self
            .xdg
            .as_ref()
            .and_then(|x| menu_positioner(x, s, at, size))
        {
            popup.reposition(&positioner, 0);
        }
    }

    fn menu_ready(&self, p: &MenuPopup) -> bool {
        p.configured
    }

    fn present_menu(&mut self, p: &mut MenuPopup, canvas: &Pixmap) {
        let (w, h) = (p.size.0 as i32, p.size.1 as i32);
        let Ok((buffer, data)) = p.pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else {
            return;
        };
        render::to_argb8888(canvas.data(), data);
        let surface = p.popup.wl_surface();
        surface.damage_buffer(0, 0, w, h);
        if buffer.attach_to(surface).is_ok() {
            surface.commit();
        }
    }

    fn close_menu(&mut self, popup: MenuPopup) {
        if let Some(layer) = popup.keyboard {
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.commit();
        }
    }

    fn target(&self, s: &Surface) -> Option<Target> {
        s.configured.then_some(Target {
            size: s.size,
            offset: s.placement.offset,
        })
    }

    fn present(&mut self, s: &mut Surface, canvas: &Pixmap, animating: bool) -> bool {
        let (w, h) = s.size;
        let stride = w as i32 * 4;
        let (buffer, data) =
            match s
                .pool
                .create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888)
            {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("karamba-rs: cannot create buffer: {e}");
                    return false;
                }
            };
        render::to_argb8888(canvas.data(), data);
        let surface = s.layer.wl_surface();
        surface.damage_buffer(0, 0, w as i32, h as i32);
        if animating {
            surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        }
        if let Err(e) = buffer.attach_to(surface) {
            eprintln!("karamba-rs: cannot attach buffer: {e}");
            return false;
        }
        s.layer.commit();
        true
    }
}

impl Wayland {
    /// See `Widget::input_rects`; stretched bars never take input outside the widget.
    fn apply_input_region(&self, s: &Surface, widget: &Widget, opts: &Options) {
        let surface = s.layer.wl_surface();
        let rects = widget.input_rects(opts.click_through);
        if rects.is_none() && s.placement.offset == (0, 0) {
            surface.set_input_region(None);
            return;
        }
        let Ok(region) = Region::new(&self.compositor) else {
            return;
        };
        let (ox, oy) = s.placement.offset;
        let whole = [(0, 0, widget.window.w, widget.window.h)];
        for &(x, y, w, h) in rects.as_deref().unwrap_or(&whole) {
            region.add(ox + x, oy + y, w, h);
        }
        surface.set_input_region(Some(region.wl_region()));
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        let shape = match cursor {
            Cursor::Default => Shape::Default,
            Cursor::Pointer => Shape::Pointer,
            Cursor::Move => Shape::Move,
        };
        if self.shape == Some(shape) {
            return;
        }
        if let Some(dev) = &self.shape_device {
            dev.set_shape(self.pointer_serial, shape);
            self.shape = Some(shape);
        }
    }

    /// Output-relative top-left position of a surface, when its anchoring allows computing it.
    fn output_size(&self, s: &Surface) -> Option<(i32, i32)> {
        s.output
            .as_ref()
            .and_then(|o| self.outputs.info(o))
            .and_then(|i| i.logical_size)
    }

    fn absolute_position(&self, s: &Surface, widget: &Widget) -> Option<(i32, i32)> {
        let [top, right, bottom, left] = s.placement.margin;
        let out = self.output_size(s);
        let (w, h) = (widget.window.w, widget.window.h);
        let a = s.placement.anchor;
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
}

fn view_of(app: &App, surface: &wl_surface::WlSurface) -> Option<usize> {
    app.views
        .iter()
        .position(|v| v.win.layer.wl_surface() == surface)
}

fn handle_menu_pointer(app: &mut App, e: &PointerEvent) {
    match e.kind {
        PointerEventKind::Enter { serial } => {
            app.backend.pointer_serial = serial;
            app.backend.shape = None;
            app.backend.set_cursor(Cursor::Default);
            app.menu_hover(Some(e.position));
        }
        PointerEventKind::Motion { .. } => app.menu_hover(Some(e.position)),
        PointerEventKind::Leave { .. } => app.menu_hover(None),
        PointerEventKind::Press { .. } => app.menu_press(e.position),
        PointerEventKind::Release { .. } => app.menu_release(e.position),
        PointerEventKind::Axis { vertical, .. } => {
            // Wheel steps (value120, or the older discrete), else touchpad pixels.
            let rows = if vertical.value120 != 0 {
                vertical.value120 / 120
            } else if vertical.discrete != 0 {
                vertical.discrete
            } else {
                (vertical.absolute / 15.0).round() as i32
            };
            if rows != 0 {
                app.menu_scroll(rows * 3);
            }
        }
    }
}

fn handle_pointer(app: &mut App, e: &PointerEvent) {
    if let PointerEventKind::Press { serial, .. } = e.kind {
        app.backend.press_serial = serial;
    }
    if app
        .menu_popup()
        .is_some_and(|p| p.popup.wl_surface() == &e.surface)
    {
        handle_menu_pointer(app, e);
        return;
    }
    let Some(i) = view_of(app, &e.surface) else {
        return;
    };
    let (ox, oy) = app.views[i].win.placement.offset;
    let (x, y) = (e.position.0 - ox as f64, e.position.1 - oy as f64);
    match e.kind {
        PointerEventKind::Enter { serial } => {
            app.backend.pointer_serial = serial;
            app.backend.shape = None;
            app.hover(i, Some((x, y)));
            let c = app.cursor_at(i, x, y);
            app.backend.set_cursor(c);
        }
        PointerEventKind::Leave { .. } => {
            app.views[i].win.drag = None;
            app.hover(i, None);
        }
        PointerEventKind::Motion { .. } => {
            let s = &mut app.views[i].win;
            let Some((px, py)) = s.drag else {
                app.hover(i, Some((x, y)));
                let c = app.cursor_at(i, x, y);
                app.backend.set_cursor(c);
                return;
            };
            let (dx, dy) = (
                (e.position.0 - px).round() as i32,
                (e.position.1 - py).round() as i32,
            );
            if dx == 0 && dy == 0 {
                return;
            }
            // Drags always run on TOP|LEFT anchoring (see `start_drag`). Kept on the
            // output: late configures can repeat a delta and push the widget off-screen.
            let (max_x, max_y) = app.backend.output_size(&app.views[i].win).map_or(
                (i32::MAX, i32::MAX),
                |(w, h)| {
                    let cfg = &app.views[i].widget.window;
                    ((w - cfg.w).max(0), (h - cfg.h).max(0))
                },
            );
            let s = &mut app.views[i].win;
            let p = &mut s.placement;
            p.margin[3] = (p.margin[3] + dx).clamp(0, max_x);
            p.margin[0] = (p.margin[0] + dy).clamp(0, max_y);
            let [t, r, b, l] = p.margin;
            s.layer.set_margin(t, r, b, l);
            s.layer.commit();
        }
        PointerEventKind::Press {
            button: BTN_LEFT, ..
        } => {
            if app.press(i, x, y) {
                start_drag(app, i, e.position);
            }
        }
        PointerEventKind::Press {
            button: BTN_RIGHT, ..
        } => app.open_menu(i, (x, y)),
        PointerEventKind::Release {
            button: BTN_LEFT, ..
        } => end_drag(app, i),
        _ => {}
    }
}

/// Re-anchors the surface TOP|LEFT at its current position, so pointer deltas map
/// directly to margins; impossible until the compositor reports the output size.
fn start_drag(app: &mut App, i: usize, at: (f64, f64)) {
    let top_left = Anchor::TOP | Anchor::LEFT;
    let v = &app.views[i];
    if v.win.placement.anchor != top_left {
        let Some((x, y)) = app.backend.absolute_position(&v.win, &v.widget) else {
            return;
        };
        let s = &mut app.views[i].win;
        s.placement.anchor = top_left;
        s.placement.margin = [y, 0, 0, x];
        apply_placement(&s.layer, &s.placement);
        s.layer.commit();
    }
    app.views[i].win.drag = Some(at);
}

/// Persists the position reached by a drag, like `writeConfigData` in the original.
fn end_drag(app: &mut App, i: usize) {
    if app.views[i].win.drag.take().is_none() {
        return;
    }
    let v = &app.views[i];
    if let Some((x, y)) = app.backend.absolute_position(&v.win, &v.widget) {
        position::save(&v.widget.id, x, y);
    }
}

/// Grows a bottom bar's surface to `envelope`, drawing the widget at the bottom of it
/// (and centred when the compositor centres the surface).
fn envelop(mut p: Placement, cfg: &WindowCfg, envelope: Option<(i32, i32)>) -> Placement {
    let Some((ew, eh)) = envelope.filter(|_| cfg.bottombar) else {
        return p;
    };
    let (ew, eh) = (ew.max(cfg.w), eh.max(cfg.h));
    if p.size.0 != 0 {
        p.offset.0 += (ew - cfg.w) / 2;
        p.size.0 = ew as u32;
    }
    p.offset.1 += eh - cfg.h;
    p.size.1 = eh as u32;
    p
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
        if let Some(i) = view_of(self, surface) {
            self.views[i].next_frame = None;
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if let Some(i) = view_of(self, surface) {
            self.views[i].win.output = Some(output.clone());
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
        &mut self.backend.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        // remove_view also closes a menu that belongs to the surface.
        if let Some(i) = view_of(self, layer.wl_surface()) {
            eprintln!(
                "karamba-rs: the compositor closed {}",
                self.views[i].widget.id
            );
            self.remove_view(i);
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
        let Some(i) = view_of(self, layer.wl_surface()) else {
            return;
        };
        let v = &mut self.views[i];
        let (rw, rh) = v.win.placement.size;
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
        v.win.size = (w, h);
        v.win.configured = true;
        v.next_frame = None;
        v.widget.dirty = true;
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.backend.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        cap: Capability,
    ) {
        let b = &mut self.backend;
        if cap == Capability::Pointer && b.pointer.is_none() {
            if let Ok(p) = b.seats.get_pointer(qh, &seat) {
                b.shape_device = b.cursor_shape.as_ref().map(|m| m.get_shape_device(&p, qh));
                b.pointer = Some(p);
                b.seat = Some(seat.clone());
            }
        }
        if cap == Capability::Keyboard && b.keyboard.is_none() {
            b.keyboard = b.seats.get_keyboard(qh, &seat, None).ok();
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
            if let Some(dev) = self.backend.shape_device.take() {
                dev.destroy();
            }
            if let Some(p) = self.backend.pointer.take() {
                p.release();
            }
        }
        if cap == Capability::Keyboard {
            if let Some(k) = self.backend.keyboard.take() {
                k.release();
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
            handle_pointer(self, e);
        }
    }
}

/// Widget point `at` in surface coordinates.
fn anchor_point(s: &Surface, at: (f64, f64)) -> (i32, i32) {
    let (ox, oy) = s.placement.offset;
    (at.0 as i32 + ox, at.1 as i32 + oy)
}

/// Menu placement: opens at `at` (widget coordinates), flipped or slid to stay on the
/// output like a Qt menu.
fn menu_positioner(
    xdg: &WmBase,
    s: &Surface,
    at: (f64, f64),
    size: (u32, u32),
) -> Option<XdgPositioner> {
    let positioner = XdgPositioner::new(xdg).ok()?;
    let (x, y) = anchor_point(s, at);
    positioner.set_size(size.0 as i32, size.1 as i32);
    positioner.set_anchor_rect(x, y, 1, 1);
    positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    positioner.set_constraint_adjustment(
        xdg_positioner::ConstraintAdjustment::FlipX
            | xdg_positioner::ConstraintAdjustment::FlipY
            | xdg_positioner::ConstraintAdjustment::SlideX
            | xdg_positioner::ConstraintAdjustment::SlideY,
    );
    Some(positioner)
}

/// Keys for the picker's search; text comes already composed by xkbcommon.
fn menu_key(e: &KeyEvent) -> Option<Key> {
    Some(match e.keysym {
        Keysym::BackSpace => Key::Backspace,
        Keysym::Return | Keysym::KP_Enter => Key::Enter,
        Keysym::Escape => Key::Escape,
        Keysym::Up | Keysym::KP_Up => Key::Up,
        Keysym::Down | Keysym::KP_Down => Key::Down,
        _ => Key::Char(
            e.utf8
                .as_deref()?
                .chars()
                .next()
                .filter(|c| !c.is_control())?,
        ),
    })
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        e: KeyEvent,
    ) {
        if let Some(k) = menu_key(&e) {
            self.menu_key(k);
        }
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        e: KeyEvent,
    ) {
        if let Some(k) = menu_key(&e) {
            self.menu_key(k);
        }
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
    }
}

impl PopupHandler for App {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        _: PopupConfigure,
    ) {
        if let Some(m) = self.menu_popup_mut() {
            if m.popup.wl_surface() == popup.wl_surface() {
                m.configured = true;
            }
        }
        self.menu_dirty();
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        if self
            .menu_popup()
            .is_some_and(|m| m.popup.wl_surface() == popup.wl_surface())
        {
            self.close_menu();
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.backend.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.backend.registry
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
        let p = placement(&cfg(|_| {}), None, 100);
        assert_eq!(
            (p.anchor, p.margin, p.size),
            (Anchor::TOP | Anchor::LEFT, [20, 0, 0, 10], (200, 100))
        );

        let p = placement(&cfg(|c| (c.right, c.bottom) = (true, true)), None, 100);
        assert_eq!(
            (p.anchor, p.margin),
            (Anchor::BOTTOM | Anchor::RIGHT, [0; 4])
        );

        // A saved position wins over RIGHT/BOTTOM, as in the original.
        let p = placement(&cfg(|c| c.right = true), Some((5, 6)), 100);
        assert_eq!(
            (p.anchor, p.margin),
            (Anchor::TOP | Anchor::LEFT, [6, 0, 0, 5])
        );

        let p = placement(&cfg(|c| c.topbar = true), None, 100);
        assert_eq!(p.anchor, Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
        assert_eq!((p.size, p.exclusive, p.offset), ((0, 100), 100, (10, 0)));

        let p = placement(&cfg(|c| c.leftbar = true), None, 200);
        assert_eq!((p.size, p.exclusive, p.offset), ((200, 0), 200, (0, 20)));

        // Centered dock: single-edge anchor keeps the exclusive zone and centers it; the
        // room for magnified icons is not reserved.
        let p = placement(&cfg(|c| (c.bottombar, c.center) = (true, true)), None, 68);
        assert_eq!(
            (p.anchor, p.size, p.exclusive, p.offset),
            (Anchor::BOTTOM, (200, 100), 68, (0, 0))
        );
        let p = placement(&cfg(|c| (c.bottom, c.center) = (true, true)), None, 100);
        assert_eq!((p.anchor, p.margin), (Anchor::BOTTOM, [0; 4]));

        // A dock kept at its largest size: the widget sits at the bottom, centred, and
        // the exclusive zone is still its own.
        let dock = cfg(|c| (c.bottombar, c.center) = (true, true));
        let p = envelop(placement(&dock, None, 68), &dock, Some((300, 160)));
        assert_eq!((p.size, p.exclusive, p.offset), ((300, 160), 68, (50, 60)));
        // Stretched bars only grow upwards.
        let bar = cfg(|c| c.bottombar = true);
        let p = envelop(placement(&bar, None, 100), &bar, Some((300, 160)));
        assert_eq!((p.size, p.offset), ((0, 160), (10, 60)));
        let p = placement(&cfg(|c| c.center = true), None, 100);
        assert_eq!((p.anchor, p.margin), (Anchor::TOP, [20, 0, 0, 0]));
    }
}
