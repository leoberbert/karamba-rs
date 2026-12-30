//! X11 backend (XFCE, MATE, LXQt, Openbox, GNOME/KDE on Xorg): one dock-type window per
//! widget, kept below normal windows (`_NET_WM_STATE_BELOW`, above for ONTOP), as
//! SuperKaramba did with `NET::Dock` + `NET::KeepBelow`, and `_NET_WM_STRUT_PARTIAL` for
//! bars. With a compositing manager windows use a 32-bit ARGB visual; without one the
//! root background is copied under the widget (pseudo-transparency).

mod geometry;

use std::error::Error;
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::time::Duration;

use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use tiny_skia::Pixmap;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::cursor;
use x11rb::errors::{ConnectionError, ReplyOrIdError};
use x11rb::properties::{WmHints, WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ChangeWindowAttributesAux, ClipOrdering, ColormapAlloc, ConfigureWindowAux,
    ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, ImageOrder,
    MotionNotifyEvent, PropMode, Rectangle, VisualClass, WindowClass,
};
use x11rb::resource_manager;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::app::{self, Backend, Cursor, Options, Stacking, Target};
use crate::menu::Key;
use crate::position;
use crate::widget::Widget;
use geometry::{Rect, geometry};

type App = app::App<X11>;

const BUTTON_LEFT: u8 = 1;
const BUTTON_RIGHT: u8 = 3;
/// PutImage request header.
const PUT_IMAGE_HEADER: usize = 24;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_DESKTOP,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_STATE,
        _NET_WM_STATE_BELOW,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_STICKY,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STRUT,
        _NET_WM_STRUT_PARTIAL,
        _XROOTPMAP_ID,
        _NET_CLIENT_LIST,
        _NET_CURRENT_DESKTOP,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        ESETROOT_PMAP_ID,
    }
}

struct Monitor {
    name: String,
    rect: Rect,
    primary: bool,
}

pub struct X11 {
    conn: RustConnection,
    atoms: Atoms,
    root: xproto::Window,
    root_size: (i32, i32),
    monitors: Vec<Monitor>,
    visual: xproto::Visualid,
    depth: u8,
    colormap: xproto::Colormap,
    /// Real alpha through a compositing manager; otherwise pseudo-transparency.
    argb: bool,
    lsb_first: bool,
    max_request: usize,
    has_shape: bool,
    root_pixmap: Option<xproto::Pixmap>,
    /// Default, pointer, move.
    cursors: [xproto::Cursor; 3],
    /// Core keyboard mapping (first keycode, keysyms per keycode, keysyms), fetched
    /// the first time the picker takes the keyboard.
    keymap: Option<(u8, usize, Vec<u32>)>,
}

pub struct XWindow {
    id: xproto::Window,
    pixmap: xproto::Pixmap,
    gc: xproto::Gcontext,
    size: (u16, u16),
    /// Top-left corner in root coordinates.
    pos: (i32, i32),
    monitor: Rect,
    mapped: bool,
    cursor: Option<Cursor>,
    /// Root pointer position and window position where a drag started.
    drag: Option<((i32, i32), (i32, i32))>,
    /// Pseudo-transparency: root background under the window, 0x00RRGGBB.
    backdrop: Vec<u32>,
    /// Frame converted to the server's pixel format.
    pixels: Vec<u8>,
    /// Input shape (`None`: the whole window).
    input: Option<Vec<Rectangle>>,
    /// Bounding shape last sent (pseudo-transparency).
    bounding: Vec<Rectangle>,
}

pub fn run(themes: Vec<PathBuf>, opts: Options) -> Result<(), Box<dyn Error>> {
    let (conn, screen) =
        x11rb::connect(None).map_err(|e| format!("cannot connect to the X server: {e}"))?;
    let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
    let backend = X11::new(conn, screen)?;
    let fd: OwnedFd = backend.conn.stream().as_fd().try_clone_to_owned()?;
    let app = App::new(backend, opts, &event_loop);
    app.handle.insert_source(
        Generic::new(fd, Interest::READ, Mode::Level),
        |_, _, app: &mut App| {
            pump(app);
            Ok(PostAction::Continue)
        },
    )?;
    app.run(event_loop, themes)
}

impl X11 {
    fn new(conn: RustConnection, screen_num: usize) -> Result<Self, Box<dyn Error>> {
        let setup = conn.setup();
        let screen = setup.roots[screen_num].clone();
        let lsb_first = setup.image_byte_order == ImageOrder::LSB_FIRST;
        let atoms = Atoms::new(&conn)?.reply()?;

        let cm = conn
            .intern_atom(false, format!("_NET_WM_CM_S{screen_num}").as_bytes())?
            .reply()?
            .atom;
        let composited = conn.get_selection_owner(cm)?.reply()?.owner != x11rb::NONE;
        // Pixels are written as 32-bit 0xAARRGGBB words.
        let rgb = |v: &xproto::Visualtype| {
            v.class == VisualClass::TRUE_COLOR
                && (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)
        };
        let visual_in = |depth: u8| {
            screen
                .allowed_depths
                .iter()
                .filter(|d| d.depth == depth)
                .flat_map(|d| &d.visuals)
                .find(|v| rgb(v) && (depth == 32 || v.visual_id == screen.root_visual))
                .map(|v| v.visual_id)
        };
        let argb_visual = visual_in(32).filter(|_| composited);
        let (visual, depth, colormap) = match argb_visual {
            Some(v) => {
                let cmap = conn.generate_id()?;
                conn.create_colormap(ColormapAlloc::NONE, cmap, screen.root, v)?;
                (v, 32, cmap)
            }
            None => {
                let v = visual_in(screen.root_depth)
                    .ok_or("unsupported X visual (needs 24-bit TrueColor)")?;
                if !composited {
                    eprintln!(
                        "karamba-rs: no compositing manager; using the desktop background for transparency"
                    );
                }
                (v, screen.root_depth, screen.default_colormap)
            }
        };
        let bpp = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map(|f| f.bits_per_pixel);
        if bpp != Some(32) {
            return Err(format!("unsupported X pixmap format for depth {depth}").into());
        }

        conn.change_window_attributes(
            screen.root,
            &ChangeWindowAttributesAux::new().event_mask(
                EventMask::PROPERTY_CHANGE
                        | EventMask::STRUCTURE_NOTIFY
                        // Top-level windows moving, mapping, unmapping: intellihide.
                        | EventMask::SUBSTRUCTURE_NOTIFY,
            ),
        )?;
        let db = resource_manager::new_from_default(&conn)?;
        let handle = cursor::Handle::new(&conn, screen_num, &db)?.reply()?;
        let cursors = [
            handle.load_cursor(&conn, "left_ptr")?,
            handle.load_cursor(&conn, "hand2")?,
            handle.load_cursor(&conn, "fleur")?,
        ];
        let has_shape = conn
            .extension_information(shape::X11_EXTENSION_NAME)?
            .is_some();
        if !has_shape {
            eprintln!("karamba-rs: X server without SHAPE; clicks are not passed through widgets");
        }
        let max_request = conn.maximum_request_bytes();
        let mut x = X11 {
            atoms,
            root: screen.root,
            root_size: (
                screen.width_in_pixels.into(),
                screen.height_in_pixels.into(),
            ),
            monitors: Vec::new(),
            visual,
            depth,
            colormap,
            argb: argb_visual.is_some(),
            lsb_first,
            max_request,
            has_shape,
            root_pixmap: None,
            cursors,
            keymap: None,
            conn,
        };
        x.monitors = x.query_monitors();
        x.root_pixmap = x.query_root_pixmap();
        Ok(x)
    }

    /// RandR 1.5 monitors, clipped to the screen (Xvfb reports a monitor larger than its
    /// root); empty when the server lacks them (the whole screen is used).
    fn query_monitors(&self) -> Vec<Monitor> {
        let reply = match self.conn.randr_get_monitors(self.root, true) {
            Ok(cookie) => cookie.reply(),
            Err(_) => return Vec::new(),
        };
        let Ok(reply) = reply else {
            return Vec::new();
        };
        let (rw, rh) = self.root_size;
        reply
            .monitors
            .iter()
            .filter_map(|m| {
                let (x, y) = (i32::from(m.x).max(0), i32::from(m.y).max(0));
                let w = (i32::from(m.x) + i32::from(m.width)).min(rw) - x;
                let h = (i32::from(m.y) + i32::from(m.height)).min(rh) - y;
                (w > 0 && h > 0).then(|| Monitor {
                    name: self
                        .conn
                        .get_atom_name(m.name)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                        .unwrap_or_default(),
                    rect: Rect { x, y, w, h },
                    primary: m.primary,
                })
            })
            .collect()
    }

    /// Background pixmap published by the desktop (xfdesktop, caja, feh, nitrogen...).
    fn query_root_pixmap(&self) -> Option<xproto::Pixmap> {
        if self.argb {
            return None;
        }
        [self.atoms._XROOTPMAP_ID, self.atoms.ESETROOT_PMAP_ID]
            .into_iter()
            .find_map(|prop| {
                let reply = self
                    .conn
                    .get_property(false, self.root, prop, AtomEnum::PIXMAP, 0, 1)
                    .ok()?
                    .reply()
                    .ok()?;
                reply.value32()?.next().filter(|&p| p != x11rb::NONE)
            })
    }

    fn monitor(&self, name: Option<&str>) -> Rect {
        let by_name = name.and_then(|n| {
            let m = self.monitors.iter().find(|m| m.name == n);
            if m.is_none() {
                eprintln!("karamba-rs: monitor {n} not found, using the primary one");
            }
            m
        });
        by_name
            .or_else(|| self.monitors.iter().find(|m| m.primary))
            .or_else(|| self.monitors.first())
            .map_or(
                Rect {
                    x: 0,
                    y: 0,
                    w: self.root_size.0,
                    h: self.root_size.1,
                },
                |m| m.rect,
            )
    }

    fn create(&mut self, widget: &Widget, opts: &Options) -> Result<XWindow, ReplyOrIdError> {
        let cfg = &widget.window;
        let size = (cfg.w.clamp(1, 32767) as u16, cfg.h.clamp(1, 32767) as u16);
        let monitor = self.monitor(opts.output.as_deref());
        let g = geometry(
            cfg,
            monitor,
            self.root_size,
            position::for_widget(widget),
            widget.reserve(),
        );
        let c = &self.conn;
        let pixmap = c.generate_id()?;
        c.create_pixmap(self.depth, pixmap, self.root, size.0, size.1)?;
        let gc = c.generate_id()?;
        c.create_gc(gc, pixmap, &CreateGCAux::new().graphics_exposures(0))?;
        let id = c.generate_id()?;
        let events = EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::ENTER_WINDOW
            | EventMask::LEAVE_WINDOW
            | EventMask::STRUCTURE_NOTIFY;
        // The window shows the frame pixmap as its background: the server repaints
        // exposed areas by itself.
        c.create_window(
            self.depth,
            id,
            self.root,
            g.x as i16,
            g.y as i16,
            size.0,
            size.1,
            0,
            WindowClass::INPUT_OUTPUT,
            self.visual,
            &CreateWindowAux::new()
                .background_pixmap(pixmap)
                .border_pixel(0)
                .colormap(self.colormap)
                .event_mask(events)
                .cursor(self.cursors[0]),
        )?;

        let a = &self.atoms;
        let title = format!("karamba-rs: {}", widget.id);
        c.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )?;
        c.change_property8(
            PropMode::REPLACE,
            id,
            a._NET_WM_NAME,
            a.UTF8_STRING,
            title.as_bytes(),
        )?;
        c.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"karamba-rs\0karamba-rs\0",
        )?;
        c.change_property32(
            PropMode::REPLACE,
            id,
            a._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        )?;
        c.change_property32(
            PropMode::REPLACE,
            id,
            a.WM_PROTOCOLS,
            AtomEnum::ATOM,
            &[a.WM_DELETE_WINDOW],
        )?;
        c.change_property32(
            PropMode::REPLACE,
            id,
            a._NET_WM_WINDOW_TYPE,
            AtomEnum::ATOM,
            &[a._NET_WM_WINDOW_TYPE_DOCK],
        )?;
        let layer = match opts.stacking_for(cfg) {
            Stacking::Background | Stacking::Bottom => a._NET_WM_STATE_BELOW,
            Stacking::Top | Stacking::Overlay => a._NET_WM_STATE_ABOVE,
        };
        c.change_property32(
            PropMode::REPLACE,
            id,
            a._NET_WM_STATE,
            AtomEnum::ATOM,
            &[
                layer,
                a._NET_WM_STATE_STICKY,
                a._NET_WM_STATE_SKIP_TASKBAR,
                a._NET_WM_STATE_SKIP_PAGER,
            ],
        )?;
        c.change_property32(
            PropMode::REPLACE,
            id,
            a._NET_WM_DESKTOP,
            AtomEnum::CARDINAL,
            &[u32::MAX],
        )?;
        WmHints {
            input: Some(false),
            ..WmHints::new()
        }
        .set(c, id)?;
        let wh = (i32::from(size.0), i32::from(size.1));
        WmSizeHints {
            position: Some((WmSizeHintsSpecification::UserSpecified, g.x, g.y)),
            size: Some((WmSizeHintsSpecification::UserSpecified, wh.0, wh.1)),
            min_size: Some(wh),
            max_size: Some(wh),
            ..WmSizeHints::new()
        }
        .set_normal_hints(c, id)?;
        if let Some(strut) = g.strut {
            c.change_property32(
                PropMode::REPLACE,
                id,
                a._NET_WM_STRUT_PARTIAL,
                AtomEnum::CARDINAL,
                &strut,
            )?;
            c.change_property32(
                PropMode::REPLACE,
                id,
                a._NET_WM_STRUT,
                AtomEnum::CARDINAL,
                &strut[..4],
            )?;
        }

        let mut win = XWindow {
            id,
            pixmap,
            gc,
            size,
            pos: (g.x, g.y),
            monitor,
            mapped: false,
            cursor: None,
            drag: None,
            backdrop: Vec::new(),
            pixels: Vec::new(),
            input: None,
            bounding: Vec::new(),
        };
        self.apply_input_shape(&mut win, widget, opts)?;
        self.fetch_backdrop(&mut win);
        Ok(win)
    }

    /// See `Widget::input_rects`.
    fn apply_input_shape(
        &self,
        win: &mut XWindow,
        widget: &Widget,
        opts: &Options,
    ) -> Result<(), ConnectionError> {
        win.input = widget.input_rects(opts.click_through).map(|rects| {
            rects
                .into_iter()
                .map(|(x, y, w, h)| Rectangle {
                    x: x as i16,
                    y: y as i16,
                    width: w.max(0) as u16,
                    height: h.max(0) as u16,
                })
                .collect()
        });
        if !self.has_shape {
            return Ok(());
        }
        match &win.input {
            None => shape::mask(
                &self.conn,
                shape::SO::SET,
                shape::SK::INPUT,
                win.id,
                0,
                0,
                x11rb::NONE,
            )?,
            Some(rects) => self.conn.shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                win.id,
                0,
                0,
                rects,
            )?,
        };
        Ok(())
    }

    /// Without a compositor, clips the window to the drawn pixels (plus its input areas,
    /// which must stay hoverable), so windows below show through the transparent parts
    /// instead of the copied desktop background.
    fn apply_bounding_shape(
        &self,
        win: &mut XWindow,
        canvas: &Pixmap,
    ) -> Result<(), ConnectionError> {
        if self.argb || !self.has_shape {
            return Ok(());
        }
        let mut rects = opaque_rects(canvas.data(), canvas.width() as usize);
        rects.extend(win.input.iter().flatten().copied());
        let key = |r: &Rectangle| (r.x, r.y, r.width, r.height);
        if rects.iter().map(key).eq(win.bounding.iter().map(key)) {
            return Ok(());
        }
        self.conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::BOUNDING,
            ClipOrdering::UNSORTED,
            win.id,
            0,
            0,
            &rects,
        )?;
        win.bounding = rects;
        Ok(())
    }

    /// Copies the part of the root background under the window (black where there is none).
    fn fetch_backdrop(&self, win: &mut XWindow) {
        if self.argb {
            return;
        }
        let (w, h) = (i32::from(win.size.0), i32::from(win.size.1));
        win.backdrop.clear();
        win.backdrop.resize((w * h) as usize, 0);
        let Some(pixmap) = self.root_pixmap else {
            return;
        };
        // GetImage needs a rectangle inside the drawable.
        let (x0, y0) = (win.pos.0.max(0), win.pos.1.max(0));
        let x1 = (win.pos.0 + w).min(self.root_size.0);
        let y1 = (win.pos.1 + h).min(self.root_size.1);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                x0 as i16,
                y0 as i16,
                (x1 - x0) as u16,
                (y1 - y0) as u16,
                !0,
            )
            .map_err(ReplyOrIdError::from)
            .and_then(|c| c.reply().map_err(ReplyOrIdError::from));
        let image = match reply {
            Ok(r) => r,
            Err(e) => {
                eprintln!("karamba-rs: cannot read the desktop background: {e}");
                return;
            }
        };
        let cols = (x1 - x0) as usize;
        let (dx, dy) = ((x0 - win.pos.0) as usize, (y0 - win.pos.1) as usize);
        for (row, line) in image.data.chunks_exact(cols * 4).enumerate() {
            let start = (dy + row) * w as usize + dx;
            for (d, p) in win.backdrop[start..start + cols]
                .iter_mut()
                .zip(line.chunks_exact(4))
            {
                let v = [p[0], p[1], p[2], p[3]];
                *d = if self.lsb_first {
                    u32::from_le_bytes(v)
                } else {
                    u32::from_be_bytes(v)
                } & 0x00ff_ffff;
            }
        }
    }

    fn destroy(&self, win: &XWindow) {
        let c = &self.conn;
        let _ = c.destroy_window(win.id);
        let _ = c.free_pixmap(win.pixmap);
        let _ = c.free_gc(win.gc);
    }

    fn set_cursor(&self, win: &mut XWindow, cursor: Cursor) {
        if win.cursor == Some(cursor) {
            return;
        }
        let id = self.cursors[cursor as usize];
        if self
            .conn
            .change_window_attributes(win.id, &ChangeWindowAttributesAux::new().cursor(id))
            .is_ok()
        {
            win.cursor = Some(cursor);
        }
    }

    /// Moves a window; returns whether its content must be redrawn (pseudo-transparency).
    fn move_to(&self, win: &mut XWindow, pos: (i32, i32)) -> bool {
        if pos == win.pos {
            return false;
        }
        win.pos = pos;
        let _ = self
            .conn
            .configure_window(win.id, &ConfigureWindowAux::new().x(pos.0).y(pos.1));
        if self.argb {
            return false;
        }
        self.fetch_backdrop(win);
        true
    }

    /// Uploads converted pixels into a window's background pixmap and repaints it.
    fn put_frame(
        &self,
        id: xproto::Window,
        pixmap: xproto::Pixmap,
        gc: xproto::Gcontext,
        width: u16,
        pixels: &[u8],
    ) -> Result<(), ConnectionError> {
        let stride = usize::from(width) * 4;
        let rows = ((self.max_request - PUT_IMAGE_HEADER) / stride).max(1);
        for (n, band) in pixels.chunks(stride * rows).enumerate() {
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                gc,
                width,
                (band.len() / stride) as u16,
                0,
                (n * rows) as i16,
                0,
                self.depth,
                band,
            )?;
        }
        self.conn.clear_area(false, id, 0, 0, 0, 0)?;
        Ok(())
    }

    fn put(&self, win: &mut XWindow) -> Result<(), ConnectionError> {
        self.put_frame(win.id, win.pixmap, win.gc, win.size.0, &win.pixels)?;
        if !win.mapped {
            self.conn.map_window(win.id)?;
            win.mapped = true;
        }
        Ok(())
    }
}

/// Rectangles covering every pixel with alpha > 0: the spans of each row, with runs of
/// identical rows merged.
fn opaque_rects(rgba: &[u8], width: usize) -> Vec<Rectangle> {
    let mut out = Vec::new();
    if width == 0 {
        return out;
    }
    let spans = |row: &[u8]| {
        let mut v: Vec<(u16, u16)> = Vec::new();
        let mut start = None;
        for (x, p) in row.chunks_exact(4).enumerate() {
            match (p[3] > 0, start) {
                (true, None) => start = Some(x),
                (false, Some(s)) => {
                    v.push((s as u16, x as u16));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            v.push((s as u16, width as u16));
        }
        v
    };
    let mut emit = |band: &[(u16, u16)], y0: usize, y1: usize| {
        out.extend(band.iter().map(|&(x0, x1)| Rectangle {
            x: x0 as i16,
            y: y0 as i16,
            width: x1 - x0,
            height: (y1 - y0) as u16,
        }));
    };
    let mut band: Vec<(u16, u16)> = Vec::new();
    let mut band_start = 0;
    let rows = rgba.chunks_exact(width * 4);
    let height = rows.len();
    for (y, row) in rows.enumerate() {
        let s = spans(row);
        if s != band {
            emit(&band, band_start, y);
            band = s;
            band_start = y;
        }
    }
    emit(&band, band_start, height);
    out
}

/// tiny-skia premultiplied RGBA to 32-bit ZPixmap words: 0xAARRGGBB for an ARGB visual, or
/// composited over `backdrop` (0x00RRGGBB) for an opaque one.
fn convert(src: &[u8], backdrop: Option<&[u32]>, lsb_first: bool, dst: &mut Vec<u8>) {
    dst.resize(src.len(), 0);
    let words = dst.chunks_exact_mut(4);
    let pixels = src.chunks_exact(4);
    let store = |d: &mut [u8], v: u32| {
        d.copy_from_slice(&if lsb_first {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        })
    };
    match backdrop {
        None => {
            for (d, p) in words.zip(pixels) {
                store(d, u32::from_be_bytes([p[3], p[0], p[1], p[2]]));
            }
        }
        Some(bg) => {
            for ((d, p), &b) in words.zip(pixels).zip(bg) {
                let inv = 255 - u32::from(p[3]);
                let over = |s: u8, shift: u32| {
                    let under = (b >> shift) & 0xff;
                    (u32::from(s) + (under * inv + 127) / 255).min(255) << shift
                };
                store(d, over(p[0], 16) | over(p[1], 8) | over(p[2], 0));
            }
        }
    }
}

/// Override-redirect window of the right-button menu.
pub struct XPopup {
    id: xproto::Window,
    pixmap: xproto::Pixmap,
    gc: xproto::Gcontext,
    width: u16,
    mapped: bool,
    pixels: Vec<u8>,
    keyboard: bool,
}

impl Backend for X11 {
    type Window = XWindow;
    type Popup = XPopup;

    /// Animated bars redraw at up to 60 frames per second.
    const FRAME_WAIT: Duration = Duration::from_millis(16);
    const FRAME_CALLBACKS: bool = false;

    fn open(&mut self, widget: &Widget, opts: &Options) -> Result<XWindow, String> {
        if widget.window.managed {
            eprintln!(
                "karamba-rs: {}: MANAGED windows are shown as desktop widgets",
                widget.id
            );
        }
        self.create(widget, opts).map_err(|e| e.to_string())
    }

    /// Window type and state only take effect when a window is mapped, so a reloaded
    /// theme gets a new window.
    fn update(&mut self, win: &mut XWindow, widget: &Widget, opts: &Options) {
        match self.create(widget, opts) {
            Ok(new) => {
                let old = std::mem::replace(win, new);
                self.destroy(&old);
            }
            Err(e) => eprintln!("karamba-rs: {}: {e}", widget.id),
        }
    }

    fn set_input(&mut self, win: &mut XWindow, widget: &Widget, opts: &Options) {
        if let Err(e) = self.apply_input_shape(win, widget, opts) {
            eprintln!("karamba-rs: {}: {e}", widget.id);
        }
    }

    fn close(&mut self, win: XWindow) {
        self.destroy(&win);
    }

    /// Whether a normal window on the current desktop (EWMH client list) overlaps `area`.
    fn covered(&mut self, win: &XWindow, area: (i32, i32, i32, i32)) -> Option<bool> {
        let (c, a) = (&self.conn, &self.atoms);
        let cardinals = |w: xproto::Window, prop: xproto::Atom, kind: AtomEnum| {
            c.get_property(false, w, prop, kind, 0, 1024)
                .ok()
                .and_then(|r| r.reply().ok())
                .and_then(|r| r.value32().map(Iterator::collect::<Vec<u32>>))
                .unwrap_or_default()
        };
        let desktop = cardinals(self.root, a._NET_CURRENT_DESKTOP, AtomEnum::CARDINAL)
            .first()
            .copied();
        let clients = cardinals(self.root, a._NET_CLIENT_LIST, AtomEnum::WINDOW);
        if clients.is_empty() {
            return None;
        }
        let (x0, y0) = (win.pos.0 + area.0, win.pos.1 + area.1);
        Some(clients.into_iter().any(|w| {
            if w == win.id {
                return false;
            }
            let on_desktop = cardinals(w, a._NET_WM_DESKTOP, AtomEnum::CARDINAL)
                .first()
                .is_none_or(|&d| d == 0xFFFF_FFFF || Some(d) == desktop);
            let state = cardinals(w, a._NET_WM_STATE, AtomEnum::ATOM);
            let types = cardinals(w, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM);
            let ignored = state.contains(&a._NET_WM_STATE_HIDDEN)
                || types.contains(&a._NET_WM_WINDOW_TYPE_DOCK)
                || types.contains(&a._NET_WM_WINDOW_TYPE_DESKTOP);
            if !on_desktop || ignored {
                return false;
            }
            let Some(g) = c.get_geometry(w).ok().and_then(|r| r.reply().ok()) else {
                return false;
            };
            let Some(t) = c
                .translate_coordinates(w, self.root, 0, 0)
                .ok()
                .and_then(|r| r.reply().ok())
            else {
                return false;
            };
            let (x, y) = (i32::from(t.dst_x), i32::from(t.dst_y));
            let (w, h) = (i32::from(g.width), i32::from(g.height));
            x < x0 + area.2 && x0 < x + w && y < y0 + area.3 && y0 < y + h
        }))
    }

    /// Opens at the pointer, flipped like a Qt menu when it would leave the monitor.
    fn open_menu(
        &mut self,
        win: &XWindow,
        at: (f64, f64),
        size: (u32, u32),
        keyboard: bool,
    ) -> Option<XPopup> {
        let (w, h) = (size.0 as i32, size.1 as i32);
        let m = win.monitor;
        let mut x = win.pos.0 + at.0 as i32;
        let mut y = win.pos.1 + at.1 as i32;
        if x + w > m.x + m.w {
            x -= w;
        }
        if y + h > m.y + m.h {
            y -= h;
        }
        let (x, y) = (x.max(m.x), y.max(m.y));
        let c = &self.conn;
        let ids = (|| -> Result<_, ReplyOrIdError> {
            let pixmap = c.generate_id()?;
            c.create_pixmap(self.depth, pixmap, self.root, w as u16, h as u16)?;
            let gc = c.generate_id()?;
            c.create_gc(gc, pixmap, &CreateGCAux::new().graphics_exposures(0))?;
            let id = c.generate_id()?;
            c.create_window(
                self.depth,
                id,
                self.root,
                x as i16,
                y as i16,
                w as u16,
                h as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                self.visual,
                &CreateWindowAux::new()
                    .background_pixmap(pixmap)
                    .border_pixel(0)
                    .colormap(self.colormap)
                    .override_redirect(1)
                    .event_mask(
                        EventMask::BUTTON_PRESS
                            | EventMask::BUTTON_RELEASE
                            | EventMask::POINTER_MOTION,
                    )
                    .cursor(self.cursors[0]),
            )?;
            Ok((id, pixmap, gc))
        })();
        match ids {
            Ok((id, pixmap, gc)) => Some(XPopup {
                id,
                pixmap,
                gc,
                width: w as u16,
                mapped: false,
                pixels: Vec::new(),
                keyboard,
            }),
            Err(e) => {
                eprintln!("karamba-rs: cannot open the menu: {e}");
                None
            }
        }
    }

    fn menu_ready(&self, _: &XPopup) -> bool {
        true
    }

    /// Maps the menu with its first frame and grabs the pointer, so a click anywhere
    /// else reaches it and closes it.
    fn present_menu(&mut self, p: &mut XPopup, canvas: &Pixmap) {
        convert(canvas.data(), None, self.lsb_first, &mut p.pixels);
        // Rounded corners: without a compositor, cut the window to the drawn pixels.
        if !self.argb && self.has_shape && !p.mapped {
            let rects = opaque_rects(canvas.data(), canvas.width() as usize);
            let _ = self.conn.shape_rectangles(
                shape::SO::SET,
                shape::SK::BOUNDING,
                ClipOrdering::UNSORTED,
                p.id,
                0,
                0,
                &rects,
            );
        }
        if let Err(e) = self.put_frame(p.id, p.pixmap, p.gc, p.width, &p.pixels) {
            eprintln!("karamba-rs: cannot draw the menu: {e}");
            return;
        }
        // A dock reloaded by the menu (icon size) is restacked: stay above it.
        if p.mapped {
            let above = ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE);
            let _ = self.conn.configure_window(p.id, &above);
        }
        if !p.mapped {
            p.mapped = true;
            let c = &self.conn;
            let _ = c.map_window(p.id);
            let mask =
                EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
            let _ = c.grab_pointer(
                false,
                p.id,
                mask,
                xproto::GrabMode::ASYNC,
                xproto::GrabMode::ASYNC,
                x11rb::NONE,
                self.cursors[0],
                x11rb::CURRENT_TIME,
            );
            if p.keyboard {
                let _ = c.grab_keyboard(
                    false,
                    p.id,
                    x11rb::CURRENT_TIME,
                    xproto::GrabMode::ASYNC,
                    xproto::GrabMode::ASYNC,
                );
                if self.keymap.is_none() {
                    let setup = c.setup();
                    let (min, max) = (setup.min_keycode, setup.max_keycode);
                    self.keymap = c
                        .get_keyboard_mapping(min, max - min + 1)
                        .ok()
                        .and_then(|r| r.reply().ok())
                        .map(|r| (min, r.keysyms_per_keycode.max(1) as usize, r.keysyms));
                }
            }
        }
    }

    fn close_menu(&mut self, p: XPopup) {
        let c = &self.conn;
        let _ = c.ungrab_pointer(x11rb::CURRENT_TIME);
        if p.keyboard {
            let _ = c.ungrab_keyboard(x11rb::CURRENT_TIME);
        }
        let _ = c.destroy_window(p.id);
        let _ = c.free_pixmap(p.pixmap);
        let _ = c.free_gc(p.gc);
    }

    fn target(&self, win: &XWindow) -> Option<Target> {
        Some(Target {
            size: (win.size.0.into(), win.size.1.into()),
            offset: (0, 0),
        })
    }

    fn present(&mut self, win: &mut XWindow, canvas: &Pixmap, _animating: bool) -> bool {
        let backdrop = (!self.argb).then_some(win.backdrop.as_slice());
        convert(canvas.data(), backdrop, self.lsb_first, &mut win.pixels);
        match self
            .apply_bounding_shape(win, canvas)
            .and_then(|()| self.put(win))
        {
            Ok(()) => true,
            Err(e) => {
                eprintln!("karamba-rs: cannot draw: {e}");
                false
            }
        }
    }

    /// Replies read while drawing may have queued events that will not wake the loop.
    fn before_draw(app: &mut App) {
        pump(app);
    }

    fn after_draw(&mut self) {
        if let Err(e) = self.conn.flush() {
            eprintln!("karamba-rs: X server connection lost: {e}");
        }
    }
}

fn view_of(app: &App, window: xproto::Window) -> Option<usize> {
    app.views.iter().position(|v| v.win.id == window)
}

/// Handles every queued event; consecutive pointer motions collapse into the last one.
fn pump(app: &mut App) {
    let mut motion: Option<MotionNotifyEvent> = None;
    loop {
        let event = match app.backend.conn.poll_for_event() {
            Ok(Some(e)) => e,
            Ok(None) => break,
            Err(e) => {
                eprintln!("karamba-rs: X server connection lost: {e}");
                app.quit();
                break;
            }
        };
        if let Event::MotionNotify(m) = event {
            if motion.is_some_and(|p| p.event != m.event) {
                pointer_motion(app, &motion.take().unwrap_or(m));
            }
            motion = Some(m);
            continue;
        }
        if let Some(m) = motion.take() {
            pointer_motion(app, &m);
        }
        handle_event(app, event);
    }
    if let Some(m) = motion {
        pointer_motion(app, &m);
    }
}

fn pointer_motion(app: &mut App, e: &MotionNotifyEvent) {
    if app.menu_popup().is_some_and(|p| p.id == e.event) {
        app.menu_hover(Some((e.event_x.into(), e.event_y.into())));
        return;
    }
    let Some(i) = view_of(app, e.event) else {
        return;
    };
    let v = &mut app.views[i];
    match v.win.drag {
        Some((start, origin)) => {
            let pos = (
                origin.0 + i32::from(e.root_x) - start.0,
                origin.1 + i32::from(e.root_y) - start.1,
            );
            if app.backend.move_to(&mut v.win, pos) {
                v.widget.dirty = true;
            }
        }
        None => {
            let at = (e.event_x.into(), e.event_y.into());
            app.hover(i, Some(at));
            let c = app.cursor_at(i, at.0, at.1);
            app.backend.set_cursor(&mut app.views[i].win, c);
        }
    }
}

/// The picker's key for a press: the keysym of the keycode's plain or shifted column
/// (Caps Lock shifts letters only). No dead keys or input methods on X11.
fn menu_key(keymap: &(u8, usize, Vec<u32>), code: u8, state: xproto::KeyButMask) -> Option<Key> {
    let (min, per, syms) = keymap;
    let base = usize::from(code.checked_sub(*min)?) * per;
    let sym = |col: usize| syms.get(base + col).copied().filter(|&s| s != 0);
    let plain = sym(0)?;
    let shift = state.contains(xproto::KeyButMask::SHIFT);
    let caps = state.contains(xproto::KeyButMask::LOCK);
    let as_char = |s: u32| match s {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(s),
        0x0100_0000.. => char::from_u32(s - 0x0100_0000),
        _ => None,
    };
    let letter = as_char(plain).is_some_and(char::is_alphabetic);
    let sym = if shift != (caps && letter) {
        sym(1).unwrap_or(plain)
    } else {
        plain
    };
    Some(match sym {
        0xff08 => Key::Backspace,
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Escape,
        0xff52 | 0xff97 => Key::Up,
        0xff54 | 0xff99 => Key::Down,
        s => {
            let c = as_char(s)?;
            // Caps Lock without a shifted column (rare layouts).
            Key::Char(if caps && !shift && letter {
                c.to_uppercase().next()?
            } else {
                c
            })
        }
    })
}

fn handle_event(app: &mut App, event: Event) {
    match event {
        Event::KeyPress(e) if app.menu_popup().is_some_and(|p| p.keyboard) => {
            if let Some(k) = app
                .backend
                .keymap
                .as_ref()
                .and_then(|m| menu_key(m, e.detail, e.state))
            {
                app.menu_key(k);
            }
        }
        // While the menu is open the grab sends every press to it; 4/5 are the wheel.
        Event::ButtonPress(e) if app.menu_popup().is_some_and(|p| p.id == e.event) => {
            match e.detail {
                4 => app.menu_scroll(-3),
                5 => app.menu_scroll(3),
                _ => app.menu_press((e.event_x.into(), e.event_y.into())),
            }
        }
        Event::ButtonRelease(e)
            if e.detail != 4
                && e.detail != 5
                && app.menu_popup().is_some_and(|p| p.id == e.event) =>
        {
            app.menu_release((e.event_x.into(), e.event_y.into()));
        }
        Event::ButtonPress(e) if e.detail == BUTTON_RIGHT => {
            if let Some(i) = view_of(app, e.event) {
                app.open_menu(i, (e.event_x.into(), e.event_y.into()));
            }
        }
        Event::ButtonPress(e) if e.detail == BUTTON_LEFT => {
            let Some(i) = view_of(app, e.event) else {
                return;
            };
            if app.press(i, e.event_x.into(), e.event_y.into()) {
                let win = &mut app.views[i].win;
                win.drag = Some(((e.root_x.into(), e.root_y.into()), win.pos));
            }
        }
        Event::ButtonRelease(e) if e.detail == BUTTON_LEFT => {
            let Some(i) = view_of(app, e.event) else {
                return;
            };
            let v = &mut app.views[i];
            if v.win.drag.take().is_some() {
                let (x, y) = (v.win.pos.0 - v.win.monitor.x, v.win.pos.1 - v.win.monitor.y);
                position::save(&v.widget.id, x.max(0), y.max(0));
            }
        }
        Event::EnterNotify(e) => {
            if let Some(i) = view_of(app, e.event) {
                let at = (e.event_x.into(), e.event_y.into());
                app.hover(i, Some(at));
                let c = app.cursor_at(i, at.0, at.1);
                app.backend.set_cursor(&mut app.views[i].win, c);
            }
        }
        Event::LeaveNotify(e) => {
            if let Some(i) = view_of(app, e.event) {
                if app.views[i].win.drag.is_none() {
                    app.hover(i, None);
                }
            }
        }
        Event::ClientMessage(e)
            if e.type_ == app.backend.atoms.WM_PROTOCOLS
                && e.data.as_data32()[0] == app.backend.atoms.WM_DELETE_WINDOW =>
        {
            if let Some(i) = view_of(app, e.window) {
                app.remove_view(i);
            }
        }
        Event::PropertyNotify(e)
            if e.window == app.backend.root
                && (e.atom == app.backend.atoms._XROOTPMAP_ID
                    || e.atom == app.backend.atoms.ESETROOT_PMAP_ID) =>
        {
            app.backend.root_pixmap = app.backend.query_root_pixmap();
            if !app.backend.argb {
                for v in &mut app.views {
                    app.backend.fetch_backdrop(&mut v.win);
                    v.widget.dirty = true;
                }
            }
        }
        Event::PropertyNotify(e)
            if e.window == app.backend.root
                && (e.atom == app.backend.atoms._NET_CLIENT_LIST
                    || e.atom == app.backend.atoms._NET_CURRENT_DESKTOP) =>
        {
            app.windows_changed();
        }
        Event::ConfigureNotify(e)
            if e.event == app.backend.root && e.window != app.backend.root =>
        {
            app.windows_changed();
        }
        Event::MapNotify(e) if e.event == app.backend.root => app.windows_changed(),
        Event::UnmapNotify(e) if e.event == app.backend.root => app.windows_changed(),
        Event::ConfigureNotify(e) if e.window == app.backend.root => {
            let size = (i32::from(e.width), i32::from(e.height));
            if size != app.backend.root_size {
                app.backend.root_size = size;
                app.backend.monitors = app.backend.query_monitors();
                relayout(app);
            }
        }
        // Window managers report the final root position with a synthetic event.
        Event::ConfigureNotify(e) if e.response_type & 0x80 != 0 => {
            if let Some(i) = view_of(app, e.window) {
                let v = &mut app.views[i];
                let pos = (i32::from(e.x), i32::from(e.y));
                if pos != v.win.pos && v.win.drag.is_none() {
                    v.win.pos = pos;
                    if !app.backend.argb {
                        app.backend.fetch_backdrop(&mut v.win);
                        v.widget.dirty = true;
                    }
                }
            }
        }
        Event::Error(e) => eprintln!(
            "karamba-rs: X11 error {:?} in {}",
            e.error_kind,
            e.request_name.unwrap_or("request")
        ),
        _ => {}
    }
}

/// Screen resized or monitors changed: places every widget again, like a fresh start.
fn relayout(app: &mut App) {
    for v in &mut app.views {
        app.backend.update(&mut v.win, &v.widget, &app.opts);
        v.widget.dirty = true;
        v.next_frame = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_premultiplied_rgba_to_server_words() {
        // Opaque red, then half-transparent green (premultiplied).
        let src = [255, 0, 0, 255, 0, 128, 0, 128];
        let mut out = Vec::new();
        convert(&src, None, true, &mut out);
        assert_eq!(out, [0, 0, 255, 255, 0, 128, 0, 128]);
        convert(&src, None, false, &mut out);
        assert_eq!(out, [255, 255, 0, 0, 128, 0, 128, 0]);
    }

    #[test]
    fn shape_covers_drawn_pixels_with_merged_rows() {
        // 4x3: rows 0 and 1 have pixels at x=1..3, row 2 at x=0 and x=3.
        let a = |v: u8| [0, 0, 0, v];
        let rows = [
            [a(0), a(9), a(255), a(0)],
            [a(0), a(1), a(1), a(0)],
            [a(5), a(0), a(0), a(7)],
        ];
        let data: Vec<u8> = rows.iter().flatten().flatten().copied().collect();
        let r: Vec<_> = opaque_rects(&data, 4)
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect();
        assert_eq!(r, vec![(1, 0, 2, 2), (0, 2, 1, 1), (3, 2, 1, 1)]);
    }

    #[test]
    fn composites_over_the_desktop_background() {
        let src = [255, 0, 0, 255, 0, 128, 0, 128, 0, 0, 0, 0];
        let backdrop = [0x0000ff, 0x0000ff, 0x102030];
        let mut out = Vec::new();
        convert(&src, Some(&backdrop), true, &mut out);
        // Opaque pixel hides the background; 50% green keeps half of the blue; a
        // transparent pixel shows the background unchanged.
        assert_eq!(out, [0, 0, 255, 0, 127, 128, 0, 0, 0x30, 0x20, 0x10, 0]);
    }
}
