//! Runtime state of one theme instance (`Karamba` in the original): meter values,
//! sensors and their bindings. Independent of Wayland so it can be rendered headless.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use tiny_skia::Pixmap;

use crate::render::image::ImageCache;
use crate::sensors::Sensor;
use crate::sensors::format::replace_all_ci;
use crate::theme::{Binding, Color, Loaded, MeterKind, Source, TextProps, WindowCfg};
use crate::zoom::{Edge, Item, RectF, ZoomRow};

/// Milliseconds per pixel of the bar animation (`Bar::valueChanged`, 5 ms timer).
const BAR_STEP_MS: f64 = 5.0;

pub enum State {
    Text {
        lines: Vec<String>,
        props: TextProps,
        rich: bool,
    },
    Image {
        path: String,
        img: Option<Rc<Pixmap>>,
        /// Part of the magnified row, drawn by it.
        zoomed: bool,
        tooltip: Option<String>,
        roll: Option<Roll>,
    },
    Bar {
        img: Option<Rc<Pixmap>>,
        color: Option<Color>,
        vertical: bool,
        min: i32,
        max: i32,
        value: i32,
        shown: i32,
    },
    Graph {
        values: VecDeque<i32>,
        min: i32,
        max: i32,
        last: i32,
        color: Color,
        fill: Option<Color>,
        plot_down: bool,
        scroll_left: bool,
    },
    Click {
        value: String,
        onclick: String,
        preview: bool,
        /// Magnified icon the area follows (index in the zoom row).
        link: Option<usize>,
        hover: Option<(Color, i32)>,
        /// The pointer is over the area (only tracked with `hover`).
        lit: bool,
    },
}

/// `ImageLabel` rollover: another image, elsewhere, while the pointer is over this one.
pub struct Roll {
    pub img: Option<Rc<Pixmap>>,
    pub x: i32,
    pub y: i32,
    pub active: bool,
}

/// Tooltip of the image under the pointer; shown after a delay, like Qt's.
pub struct Tip {
    pub meter: usize,
    pub at: (f64, f64),
    pub shown: bool,
    serial: u64,
}

/// What a pointer move asks of the window system.
#[derive(Debug, Default, PartialEq)]
pub struct Hover {
    /// `input_rects` changed.
    pub input_changed: bool,
    /// A tooltip waits for `show_tip(serial)` after the delay.
    pub tip_pending: Option<u64>,
    /// An auto-hiding dock waits for `auto_hide(serial)` after the delay.
    pub hide_pending: Option<u64>,
}

pub struct Meter {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub name: Option<String>,
    pub hidden: bool,
    pub state: State,
}

/// Removes markup from RICHTEXT values (rendered as plain text).
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// `QString::toDouble()`: surrounding whitespace allowed, anything else yields 0.
fn to_double(s: &str) -> f64 {
    s.trim().parse().unwrap_or(0.0)
}

impl Meter {
    /// Bar pixel length for the current value.
    pub fn bar_target(&self) -> i32 {
        match &self.state {
            State::Bar {
                vertical,
                min,
                max,
                value,
                ..
            } => {
                let diff = max - min;
                let size = if *vertical { self.h } else { self.w };
                if diff == 0 {
                    0
                } else {
                    ((value - min) as i64 * size as i64 / diff as i64) as i32
                }
            }
            _ => 0,
        }
    }

    /// `Meter::setValue(QString)` for each meter type; returns whether anything visible changed.
    fn set_value(&mut self, v: &str, images: &mut ImageCache, source: &Source) -> bool {
        match &mut self.state {
            State::Text { lines, rich, .. } => {
                let text = if *rich { strip_tags(v) } else { v.to_string() };
                let new: Vec<String> = text.split('\n').map(str::to_string).collect();
                let changed = *lines != new;
                *lines = new;
                changed
            }
            State::Image { path, img, .. } => {
                let first = v.split('\n').next().unwrap_or("");
                if path == first {
                    return false;
                }
                *path = first.to_string();
                *img = images.get(source, first);
                true
            }
            State::Bar {
                min, max, value, ..
            } => {
                let mut n = (to_double(v) + 0.5) as i32;
                if n > *max {
                    n = *max;
                }
                if n < *min {
                    n = *min;
                }
                let changed = *value != n;
                *value = n;
                changed
            }
            State::Graph {
                values,
                min,
                max,
                last,
                ..
            } => {
                let d = to_double(v);
                let r = if d > 0.0 {
                    d + 0.5
                } else if d < 0.0 {
                    d - 0.5
                } else {
                    d
                } as i32;
                *last = if r > *max {
                    *max
                } else if r < *min {
                    *min
                } else {
                    r
                };
                values.push_front(*last);
                values.pop_back();
                true
            }
            State::Click { value, .. } => {
                *value = v.to_string();
                false
            }
        }
    }

    fn set_max(&mut self, m: i32) {
        match &mut self.state {
            State::Bar {
                max, min, value, ..
            } => {
                *max = m;
                *value = (*value).min(*max).max(*min);
            }
            State::Graph { max, .. } => *max = m,
            _ => {}
        }
    }

    /// `Karamba::getMeterValue`: string value, else the integer value when >= min.
    fn named_value(&self) -> String {
        match &self.state {
            State::Text { lines, .. } => lines.join("\n"),
            State::Image { path, .. } => path.clone(),
            State::Bar { value, .. } => value.to_string(),
            State::Graph { last, .. } => last.to_string(),
            State::Click { .. } => String::new(),
        }
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64
            && y >= self.y as f64
            && x < (self.x + self.w) as f64
            && y < (self.y + self.h) as f64
    }

    /// The image's own area (`rect_off` in the original), from its pixmap size.
    fn image_contains(&self, x: f64, y: f64) -> bool {
        let State::Image { img: Some(img), .. } = &self.state else {
            return false;
        };
        let (x0, y0) = (self.x as f64, self.y as f64);
        x >= x0 && y >= y0 && x < x0 + img.width() as f64 && y < y0 + img.height() as f64
    }
}

struct Slot {
    sensor: Sensor,
    interval: i32,
    /// (meter index, parameters); standalone `SENSOR=PROGRAM` lines have no meter.
    bindings: Vec<(usize, Binding)>,
    max_applied: bool,
}

/// A program sensor run requested by the widget.
pub struct Job {
    pub sensor: usize,
    pub command: String,
    pub latin1: bool,
}

pub struct Widget {
    pub id: String,
    pub file: PathBuf,
    pub dir: PathBuf,
    pub source: Source,
    pub window: WindowCfg,
    pub meters: Vec<Meter>,
    pub subthemes: Vec<String>,
    pub dirty: bool,
    pub zoom: Option<ZoomRow>,
    /// Rest-size copy of each zoom row icon, with the source it was made from.
    pub zoom_rest: Vec<Option<(Rc<Pixmap>, Pixmap)>>,
    /// DEFAULTFONT, for tooltips.
    pub default_text: TextProps,
    pub dock: Option<crate::dock::Dock>,
    pub tip: Option<Tip>,
    tip_serial: u64,
    /// Pointer over the widget (auto-hide waits for it to leave).
    pointer_in: bool,
    hide_serial: u64,
    slots: Vec<Slot>,
    images: ImageCache,
    anim_carry: f64,
}

impl Widget {
    pub fn new(loaded: Loaded) -> Self {
        let Loaded {
            id,
            file,
            dir,
            source,
            mut theme,
        } = loaded;
        for w in &theme.warnings {
            eprintln!("karamba-rs: {}: {w}", file.display());
        }
        let mut images = ImageCache::default();
        let mut slots: Vec<Slot> = theme
            .sensors
            .iter()
            .map(|d| Slot {
                sensor: Sensor::new(&d.kind),
                interval: d.interval,
                bindings: Vec::new(),
                max_applied: false,
            })
            .collect();
        let mut meters = Vec::with_capacity(theme.meters.len());
        let mut zoomed = Vec::new();
        for (i, def) in theme.meters.into_iter().enumerate() {
            let (mut w, mut h) = (def.w, def.h);
            let mut initial = None;
            let state = match def.kind {
                MeterKind::Text { value, props, rich } => {
                    initial = Some(value);
                    State::Text {
                        lines: Vec::new(),
                        props,
                        rich,
                    }
                }
                MeterKind::Image {
                    path,
                    zoom,
                    tooltip,
                    roll,
                } => {
                    initial = Some(path);
                    if zoom > 1.0 {
                        zoomed.push((i, zoom, tooltip.clone()));
                    }
                    State::Image {
                        path: String::new(),
                        img: None,
                        zoomed: false,
                        tooltip,
                        roll: roll.map(|r| Roll {
                            img: images.get(&source, &r.path),
                            x: r.x,
                            y: r.y,
                            active: false,
                        }),
                    }
                }
                MeterKind::Bar {
                    path,
                    vertical,
                    min,
                    max,
                    value,
                    color,
                } => {
                    let img = images.get(&source, &path);
                    if let Some(img) = &img {
                        if w == 0 || h == 0 {
                            (w, h) = (img.width() as i32, img.height() as i32);
                        }
                    }
                    let value = value.clamp(min.min(max), max.max(min));
                    State::Bar {
                        img,
                        color,
                        vertical,
                        min,
                        max,
                        value,
                        shown: 0,
                    }
                }
                MeterKind::Graph {
                    points,
                    min,
                    max,
                    plot_down,
                    scroll_left,
                    color,
                    fill,
                } => State::Graph {
                    values: VecDeque::from(vec![0; points.max(1) as usize]),
                    min,
                    max,
                    last: 0,
                    color,
                    fill,
                    plot_down,
                    scroll_left,
                },
                MeterKind::ClickArea {
                    onclick,
                    preview,
                    hover,
                } => State::Click {
                    value: String::new(),
                    onclick,
                    preview,
                    link: None,
                    hover,
                    lit: false,
                },
            };
            let mut m = Meter {
                x: def.x,
                y: def.y,
                w,
                h,
                name: def.name,
                hidden: def.hidden,
                state,
            };
            if let Some(v) = initial {
                m.set_value(&v, &mut images, &source);
            }
            if let Some(b) = def.binding {
                slots[b.sensor].bindings.push((i, b));
            }
            meters.push(m);
        }
        let dock = theme.dock.take().map(|mut def| {
            let saved = crate::position::load(&id);
            let gap = theme.window.h - def.y - def.icon_size;
            // Distance from the edge chosen in the menu: grows (or eats) the gap below.
            let offset_min = -gap.max(0);
            let offset = if theme.window.bottombar {
                saved
                    .offset
                    .unwrap_or(0)
                    .clamp(offset_min, crate::dock::OFFSET_MAX)
            } else {
                0
            };
            if let Some(v) = saved.icon_size {
                def.icon_size = v.clamp(16, 128);
            }
            // A bottom bar keeps its gap to the screen edge and grows or shrinks upwards,
            // keeping room for the magnified icons and their label.
            if theme.window.bottombar && saved.icon_size.is_some() {
                let head = crate::dock::headroom(&def);
                def.shelf_y += head - def.y;
                def.y = head;
                theme.window.h = head + def.icon_size + gap.max(0);
            }
            theme.window.h += offset;
            let all = crate::apps::installed();
            let apps = crate::dock::resolve(&def, crate::position::dock_apps(&id).as_deref(), &all);
            theme.window.w = crate::dock::width(&def, apps.len());
            // Bottom bars keep a surface big enough for the largest icons (Wayland), so
            // changing the size from the menu never moves the surface under it.
            let max_size = theme.window.bottombar.then(|| {
                let big = crate::theme::DockDef {
                    icon_size: crate::dock::ICON_MAX,
                    panel: def.panel.clone(),
                    slots: Vec::new(),
                    shelf: None,
                    ..def
                };
                let h = crate::dock::headroom(&big) + big.icon_size + gap.max(0) + offset;
                (
                    crate::dock::width(&big, apps.len()).max(theme.window.w),
                    h.max(theme.window.h),
                )
            });
            let transparent = saved.transparent.unwrap_or(def.transparent);
            let (icon_meters, background) =
                dock_meters(&def, &apps, &mut images, &source, &mut meters, &mut zoomed);
            let panel = def
                .panel
                .as_ref()
                .map(|p| (def.y - p.padding, def.icon_size + 2 * p.padding));
            crate::dock::Dock {
                apps,
                meters: icon_meters,
                panel,
                background,
                autohide: saved.hide != crate::position::DockHide::Off && theme.window.bottombar,
                smart: saved.hide == crate::position::DockHide::Smart,
                covered: false,
                hidden: false,
                hide: 0.0,
                top: def.panel.as_ref().map_or(def.y, |p| def.y - p.padding),
                transparent,
                opacity: if transparent { 0.0 } else { 1.0 },
                icon_size: def.icon_size,
                max_size,
                offset: theme.window.bottombar.then_some((offset, offset_min)),
            }
        });
        let zoom = zoom_row(&theme.window, &mut meters, zoomed);
        let zoom_rest = zoom.iter().flat_map(ZoomRow::items).map(|it| {
            let State::Image { img: Some(img), .. } = &meters[it.meter].state else {
                return None;
            };
            let r = it.rest();
            let copy = crate::render::image::resized(img, r.w as u32, r.h as u32)?;
            Some((img.clone(), copy))
        });
        let zoom_rest = zoom_rest.collect();
        Self {
            id,
            file,
            dir,
            source,
            window: theme.window,
            meters,
            subthemes: theme.subthemes,
            dirty: true,
            zoom,
            zoom_rest,
            default_text: theme.default_text,
            dock,
            tip: None,
            tip_serial: 0,
            pointer_in: false,
            hide_serial: 0,
            slots,
            images,
            anim_carry: 0.0,
        }
    }

    /// Distinct positive sensor intervals (one timer each).
    pub fn intervals(&self) -> Vec<i32> {
        let mut v: Vec<i32> = self
            .slots
            .iter()
            .map(|s| s.interval)
            .filter(|&i| i > 0)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// First update of every sensor (`setSensor` calls `sensor->update()` right away).
    pub fn start(&mut self) -> Vec<Job> {
        self.update_where(|_| true)
    }

    /// Updates the sensors running at `interval` ms.
    pub fn tick(&mut self, interval: i32) -> Vec<Job> {
        self.update_where(|s| s.interval == interval)
    }

    fn update_where(&mut self, pick: impl Fn(&Slot) -> bool) -> Vec<Job> {
        let mut jobs = Vec::new();
        for i in 0..self.slots.len() {
            if !pick(&self.slots[i]) {
                continue;
            }
            let (command, latin1) = match &self.slots[i].sensor {
                Sensor::Program { running: true, .. } => continue,
                Sensor::Program {
                    command, latin1, ..
                } => (command.clone(), *latin1),
                _ => {
                    self.slots[i].sensor.refresh();
                    self.distribute(i);
                    continue;
                }
            };
            let cmd = self.replace_named(&command);
            if cmd.is_empty() {
                self.program_done(i, String::new());
            } else if let Some(text) = cmd.strip_prefix("%echo ") {
                self.program_done(i, text.to_string());
            } else {
                if let Sensor::Program { running, .. } = &mut self.slots[i].sensor {
                    *running = true;
                }
                jobs.push(Job {
                    sensor: i,
                    command: cmd,
                    latin1,
                });
            }
        }
        jobs
    }

    /// Output of a finished program sensor run.
    pub fn program_done(&mut self, sensor: usize, out: String) {
        let Some(slot) = self.slots.get_mut(sensor) else {
            return;
        };
        if let Sensor::Program {
            output, running, ..
        } = &mut slot.sensor
        {
            *output = Some(out);
            *running = false;
        }
        self.distribute(sensor);
    }

    fn distribute(&mut self, i: usize) {
        let slot = &mut self.slots[i];
        if !slot.max_applied {
            slot.max_applied = true;
            for (m, b) in &slot.bindings {
                if let Some(max) = slot.sensor.max_for(b) {
                    self.meters[*m].set_max(max);
                }
            }
        }
        for (m, b) in &slot.bindings {
            if let Some(v) = slot.sensor.value(b) {
                if self.meters[*m].set_value(&v, &mut self.images, &self.source) {
                    self.dirty = true;
                }
            }
        }
    }

    pub fn named_value(&self, name: &str) -> String {
        self.meters
            .iter()
            .find(|m| m.name.as_deref() == Some(name))
            .map(Meter::named_value)
            .unwrap_or_default()
    }

    /// `Karamba::replaceNamedValues`: `%named:<meter>` becomes that meter's value.
    pub fn replace_named(&self, s: &str) -> String {
        const TAG: &str = "%named:";
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(i) = rest
            .as_bytes()
            .windows(TAG.len())
            .position(|w| w.eq_ignore_ascii_case(TAG.as_bytes()))
        {
            let after = &rest[i + TAG.len()..];
            let len = after
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            out.push_str(&rest[..i]);
            if len == 0 {
                out.push_str(&rest[i..i + TAG.len()]);
            } else {
                out.push_str(&self.named_value(&after[..len]));
            }
            rest = &after[len..];
        }
        out.push_str(rest);
        out
    }

    /// Clickarea under (x, y). Areas linked to magnified icons follow them, and the icon
    /// drawn on top wins where enlarged icons overlap; then the last unlinked area.
    fn click_meter(&self, x: f64, y: f64) -> Option<&Meter> {
        if let Some(z) = &self.zoom {
            for i in z.paint_order().into_iter().rev() {
                if !z.contains(i, x as f32, y as f32) {
                    continue;
                }
                let linked = self
                    .meters
                    .iter()
                    .rev()
                    .find(|m| matches!(m.state, State::Click { link: Some(l), .. } if l == i));
                if linked.is_some() {
                    return linked;
                }
            }
        }
        self.meters
            .iter()
            .rev()
            .find(|m| matches!(m.state, State::Click { link: None, .. }) && m.contains(x, y))
    }

    /// Dock application under (x, y): the magnified icon drawn on top, else the icon there.
    pub fn dock_item_at(&self, x: f64, y: f64) -> Option<usize> {
        let dock = self.dock.as_ref()?;
        let meter = match &self.zoom {
            Some(z) => z
                .paint_order()
                .into_iter()
                .rev()
                .find(|&i| z.contains(i, x as f32, y as f32))
                .map(|i| z.items()[i].meter),
            None => dock
                .meters
                .iter()
                .copied()
                .find(|&m| self.meters[m].contains(x, y)),
        }?;
        dock.meters.iter().position(|&m| m == meter)
    }

    /// Command of the clickarea under (x, y), widget coordinates.
    pub fn click_at(&self, x: f64, y: f64) -> Option<String> {
        match &self.click_meter(x, y)?.state {
            State::Click { value, onclick, .. } => {
                let cmd = self.replace_named(&replace_all_ci(onclick, "%v", value));
                (!cmd.is_empty()).then_some(cmd)
            }
            _ => None,
        }
    }

    pub fn over_clickarea(&self, x: f64, y: f64) -> bool {
        self.click_meter(x, y).is_some()
    }

    /// Areas taking pointer input, in widget coordinates; `None` for the whole widget, as
    /// in the original. With a magnified row, the free room above the icons only takes
    /// input while the row is hovered, so it does not block the windows below.
    pub fn input_rects(&self, click_through: bool) -> Option<Vec<(i32, i32, i32, i32)>> {
        if click_through {
            return Some(Vec::new());
        }
        if self.dock.as_ref().is_some_and(|d| d.autohide && d.hidden) {
            let strip = crate::dock::REVEAL_STRIP;
            return Some(vec![(0, self.window.h - strip, self.window.w, strip)]);
        }
        let z = self.zoom.as_ref()?;
        let (w, h, r) = (self.window.w, self.window.h, z.reserve());
        let body = match z.edge() {
            Edge::Bottom => (0, h - r, w, r),
            Edge::Top => (0, 0, w, r),
            Edge::Left => (0, 0, r, h),
            Edge::Right => (w - r, 0, r, h),
        };
        let clicks = self
            .meters
            .iter()
            .filter(|m| matches!(m.state, State::Click { .. }))
            .map(|m| (m.x, m.y, m.w, m.h));
        Some(
            [body, z.input_band().to_i32()]
                .into_iter()
                .chain(clicks)
                .collect(),
        )
    }

    /// Pointer at (x, y), or gone: magnification, rollover images and tooltips.
    pub fn hover(&mut self, at: Option<(f64, f64)>) -> Hover {
        let mut out = Hover {
            input_changed: self
                .zoom
                .as_mut()
                .is_some_and(|z| z.hover(at.map(|(x, y)| (x as f32, y as f32)))),
            tip_pending: None,
            hide_pending: None,
        };
        self.pointer_in = at.is_some();
        if at.is_some() && self.dock.as_ref().is_some_and(|d| d.autohide && d.hidden) {
            if let Some(d) = &mut self.dock {
                d.hidden = false;
            }
            self.dirty = true;
            out.input_changed = true;
        }
        if at.is_none() {
            out.hide_pending = self.hide_request();
        }
        for m in &mut self.meters {
            let inside = at.is_some_and(|(x, y)| m.image_contains(x, y));
            if let State::Image { roll: Some(r), .. } = &mut m.state {
                if r.active != inside {
                    r.active = inside;
                    self.dirty = true;
                }
            }
            let over = at.is_some_and(|(x, y)| m.contains(x, y));
            if let State::Click {
                hover: Some(_),
                lit,
                ..
            } = &mut m.state
                && *lit != over
            {
                *lit = over;
                self.dirty = true;
            }
        }
        let target = at.and_then(|(x, y)| {
            self.meters.iter().rposition(|m| {
                !m.hidden
                    && matches!(
                        &m.state,
                        State::Image {
                            tooltip: Some(_),
                            zoomed: false,
                            ..
                        }
                    )
                    && m.image_contains(x, y)
            })
        });
        match (target, &mut self.tip) {
            // Like a Qt tooltip, it stays where it appeared while on the same image.
            (Some(i), Some(t)) if t.meter == i => {
                if let (false, Some(p)) = (t.shown, at) {
                    t.at = p;
                }
            }
            (Some(i), _) => {
                self.hide_tip();
                self.tip_serial += 1;
                self.tip = Some(Tip {
                    meter: i,
                    at: at.unwrap_or_default(),
                    shown: false,
                    serial: self.tip_serial,
                });
                out.tip_pending = Some(self.tip_serial);
            }
            (None, _) => self.hide_tip(),
        }
        out
    }

    /// The tooltip delay ran out.
    pub fn show_tip(&mut self, serial: u64) {
        if let Some(t) = &mut self.tip {
            if t.serial == serial && !t.shown {
                t.shown = true;
                self.dirty = true;
            }
        }
    }

    /// Clicks and leaving the image close the tooltip.
    pub fn hide_tip(&mut self) {
        if self.tip.take().is_some_and(|t| t.shown) {
            self.dirty = true;
        }
    }

    /// Text and pointer position of the visible tooltip.
    pub fn visible_tip(&self) -> Option<(&str, (f64, f64))> {
        let t = self.tip.as_ref().filter(|t| t.shown)?;
        match &self.meters[t.meter].state {
            State::Image {
                tooltip: Some(s), ..
            } => Some((s.as_str(), t.at)),
            _ => None,
        }
    }

    /// Depth a bar reserves from its screen edge: the whole widget, except the room left
    /// for magnified icons.
    pub fn reserve(&self) -> i32 {
        let cfg = &self.window;
        if cfg.no_reserve {
            return 0;
        }
        // Auto-hide: windows use the whole screen; the dock covers them when shown.
        if self.dock.as_ref().is_some_and(|d| d.autohide) {
            return 0;
        }
        let panel = self.dock.as_ref().and_then(|d| d.panel);
        match &self.zoom {
            Some(z) => {
                let depth = match (panel, z.edge()) {
                    (Some((y, _)), Edge::Bottom) => cfg.h - y,
                    (Some((y, h)), Edge::Top) => y + h,
                    _ => 0,
                };
                z.reserve().max(depth)
            }
            None if cfg.leftbar || cfg.rightbar => cfg.w,
            None => cfg.h,
        }
    }

    /// Fades the dock's panel/shelf out (or back in).
    pub fn set_dock_transparent(&mut self, on: bool) {
        if let Some(d) = &mut self.dock {
            d.transparent = on;
            self.dirty = true;
        }
    }

    /// Starts the auto-hide delay when the pointer is away; the serial to hide with.
    pub fn hide_request(&mut self) -> Option<u64> {
        let hideable = |d: &crate::dock::Dock| d.autohide && !d.hidden && (!d.smart || d.covered);
        if self.pointer_in || !self.dock.as_ref().is_some_and(hideable) {
            return None;
        }
        self.hide_serial += 1;
        Some(self.hide_serial)
    }

    /// Surface size to keep while the widget may grow (a bottom dock's largest icons).
    pub fn surface_envelope(&self) -> Option<(i32, i32)> {
        self.dock.as_ref()?.max_size
    }

    /// Intellihide dock area (widget coordinates) checked against other windows.
    pub fn smart_area(&self) -> Option<(i32, i32, i32, i32)> {
        let d = self.dock.as_ref().filter(|d| d.autohide && d.smart)?;
        Some((0, d.top, self.window.w, self.window.h - d.top))
    }

    /// A window started or stopped covering an intellihide dock. Returns whether the
    /// dock came back (input region changed).
    pub fn set_covered(&mut self, covered: bool) -> bool {
        let Some(d) = self.dock.as_mut().filter(|d| d.smart) else {
            return false;
        };
        d.covered = covered;
        if covered || !d.hidden {
            return false;
        }
        d.hidden = false;
        self.dirty = true;
        true
    }

    /// Slides the dock away if nothing happened since `hide_request`. Returns whether
    /// the input region changed.
    pub fn auto_hide(&mut self, serial: u64) -> bool {
        if self.pointer_in || serial != self.hide_serial {
            return false;
        }
        let Some(d) = self
            .dock
            .as_mut()
            .filter(|d| d.autohide && !d.hidden && (!d.smart || d.covered))
        else {
            return false;
        };
        d.hidden = true;
        self.dirty = true;
        self.hide_tip();
        true
    }

    /// How far the dock is drawn below its place (eased slide).
    pub fn hide_offset(&self) -> i32 {
        self.dock.as_ref().filter(|d| d.autohide).map_or(0, |d| {
            let t = d.hide;
            let eased = t * t * (3.0 - 2.0 * t);
            ((self.window.h - d.top) as f32 * eased).round() as i32
        })
    }

    fn sliding(&self) -> bool {
        self.dock
            .as_ref()
            .is_some_and(|d| d.hide != if d.hidden { 1.0 } else { 0.0 })
    }

    fn fading(&self) -> bool {
        self.dock
            .as_ref()
            .is_some_and(|d| d.opacity != if d.transparent { 0.0 } else { 1.0 })
    }

    pub fn animating(&self) -> bool {
        self.fading()
            || self.sliding()
            || self.zoom.as_ref().is_some_and(ZoomRow::animating)
            || self
                .meters
                .iter()
                .any(|m| matches!(m.state, State::Bar { shown, .. } if shown != m.bar_target()))
    }

    /// Moves animated bars by one pixel per 5 ms elapsed and eases magnified icons.
    pub fn advance(&mut self, elapsed_ms: f64) {
        if self.sliding() {
            if let Some(d) = &mut self.dock {
                let step = elapsed_ms as f32 / crate::dock::SLIDE_MS;
                d.hide = if d.hidden {
                    (d.hide + step).min(1.0)
                } else {
                    (d.hide - step).max(0.0)
                };
                self.dirty = true;
            }
        }
        if self.fading() {
            if let Some(d) = &mut self.dock {
                let step = elapsed_ms as f32 / crate::dock::FADE_MS;
                d.opacity = if d.transparent {
                    (d.opacity - step).max(0.0)
                } else {
                    (d.opacity + step).min(1.0)
                };
                self.dirty = true;
            }
        }
        if self
            .zoom
            .as_mut()
            .is_some_and(|z| z.advance(elapsed_ms as f32))
        {
            self.dirty = true;
        }
        let total = elapsed_ms + self.anim_carry;
        let steps = (total / BAR_STEP_MS).floor();
        self.anim_carry = total - steps * BAR_STEP_MS;
        let steps = (steps as i32).max(1);
        for i in 0..self.meters.len() {
            let target = self.meters[i].bar_target();
            if let State::Bar { shown, .. } = &mut self.meters[i].state {
                if *shown != target {
                    *shown += (target - *shown).clamp(-steps, steps);
                    self.dirty = true;
                }
            }
        }
        if !self.animating() {
            self.anim_carry = 0.0;
        }
    }

    pub fn finish_animations(&mut self) {
        if let Some(d) = &mut self.dock {
            d.opacity = if d.transparent { 0.0 } else { 1.0 };
            d.hide = if d.hidden { 1.0 } else { 0.0 };
        }
        if let Some(z) = &mut self.zoom {
            z.settle();
        }
        for i in 0..self.meters.len() {
            let target = self.meters[i].bar_target();
            if let State::Bar { shown, .. } = &mut self.meters[i].state {
                *shown = target;
            }
        }
    }
}

/// Shelf and one icon + clickarea per application of a DOCK, after the theme's meters.
/// Icon meters and background (panel, shelf) meters of a dock.
fn dock_meters(
    def: &crate::theme::DockDef,
    apps: &[crate::apps::App],
    images: &mut ImageCache,
    source: &Source,
    meters: &mut Vec<Meter>,
    zoomed: &mut Vec<(usize, f32, Option<String>)>,
) -> (Vec<usize>, Vec<usize>) {
    let width = crate::dock::width(def, apps.len());
    let mut background = Vec::new();
    let mut icon_meters = Vec::with_capacity(apps.len());
    let meter = |x, y, w, h, state| Meter {
        x,
        y,
        w,
        h,
        name: None,
        hidden: false,
        state,
    };
    // Shelf and panel span the icons and margins, not the room kept for magnification.
    let pad = crate::dock::end_pad(def);
    let shelf_w = (width - 2 * pad).max(1);
    if let Some(p) = &def.panel {
        let (y, h) = (def.y - p.padding, def.icon_size + 2 * p.padding);
        if let Some(img) = crate::dock::panel_pixmap(p, shelf_w as u32, h as u32) {
            background.push(meters.len());
            meters.push(meter(
                pad,
                y,
                shelf_w,
                h,
                State::Image {
                    path: String::new(),
                    img: Some(Rc::new(img)),
                    zoomed: false,
                    tooltip: None,
                    roll: None,
                },
            ));
        }
    }
    if let Some(shelf) = def
        .shelf
        .as_ref()
        .and_then(|p| images.get(source, p))
        .and_then(|img| crate::dock::stretch_shelf(&img, shelf_w as u32))
    {
        let h = shelf.height() as i32;
        background.push(meters.len());
        meters.push(meter(
            pad,
            def.shelf_y,
            shelf_w,
            h,
            State::Image {
                path: String::new(),
                img: Some(Rc::new(shelf)),
                zoomed: false,
                tooltip: None,
                roll: None,
            },
        ));
    }
    let size = def.icon_size;
    // Magnified icons are drawn from a bigger rasterization so they stay sharp.
    let load = (size as f32 * def.zoom).ceil() as u32;
    let icons = crate::icons::Icons::new();
    for (k, app) in apps.iter().enumerate() {
        let x = crate::dock::icon_x(def, k);
        let img = app
            .icon
            .as_deref()
            .and_then(|i| icons.load(i, load))
            .or_else(|| icons.load("application-x-executable", load))
            .map(|p| {
                let target = if def.zoom > 1.0 { load } else { size as u32 };
                if (p.width(), p.height()) == (target, target) {
                    p
                } else {
                    crate::render::image::resized(&p, target, target).unwrap_or(p)
                }
            })
            .map(Rc::new);
        if def.zoom > 1.0 {
            zoomed.push((meters.len(), def.zoom, Some(app.name.clone())));
        }
        icon_meters.push(meters.len());
        meters.push(meter(
            x,
            def.y,
            size,
            size,
            State::Image {
                path: String::new(),
                img,
                zoomed: false,
                tooltip: (def.zoom <= 1.0).then(|| app.name.clone()),
                roll: None,
            },
        ));
        meters.push(meter(
            x,
            def.y,
            size,
            size,
            State::Click {
                value: String::new(),
                onclick: crate::apps::command_line(app),
                preview: false,
                link: None,
                hover: None,
                lit: false,
            },
        ));
    }
    (icon_meters, background)
}

/// Builds the magnified row from the loaded IMAGE meters with ZOOM > 1 and links every
/// clickarea centred on one of them.
fn zoom_row(
    cfg: &WindowCfg,
    meters: &mut [Meter],
    zoomed: Vec<(usize, f32, Option<String>)>,
) -> Option<ZoomRow> {
    let items = zoomed
        .into_iter()
        .filter_map(|(i, zoom, tooltip)| {
            let m = &meters[i];
            let State::Image { img: Some(img), .. } = &m.state else {
                return None;
            };
            let (w, h) = if m.w > 0 && m.h > 0 {
                (m.w, m.h)
            } else {
                (img.width() as i32, img.height() as i32)
            };
            let rest = RectF {
                x: m.x as f32,
                y: m.y as f32,
                w: w as f32,
                h: h as f32,
            };
            Some(Item::new(i, rest, zoom, tooltip))
        })
        .collect();
    let edge = if cfg.leftbar {
        Edge::Left
    } else if cfg.rightbar {
        Edge::Right
    } else if cfg.topbar {
        Edge::Top
    } else {
        Edge::Bottom
    };
    let row = ZoomRow::new(items, edge, (cfg.w as f32, cfg.h as f32))?;
    for (i, m) in meters.iter_mut().enumerate() {
        let (cx, cy) = ((m.x + m.w / 2) as f32, (m.y + m.h / 2) as f32);
        match &mut m.state {
            State::Image { zoomed, .. } => *zoomed = row.items().iter().any(|it| it.meter == i),
            State::Click { link, .. } => {
                *link = row.items().iter().position(|it| it.rest().contains(cx, cy));
            }
            _ => {}
        }
    }
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Loaded, parser};

    fn widget(text: &str) -> Widget {
        let dir = std::env::temp_dir();
        Widget::new(Loaded {
            id: "t".into(),
            file: dir.join("t.theme"),
            dir: dir.clone(),
            source: Source::Dir(dir),
            theme: parser::parse(text).unwrap(),
        })
    }

    #[test]
    fn program_echo_and_named_values() {
        let mut w = widget(
            "karamba w=100 h=100\n\
             text name=t1 value=\"hello world\"\n\
             text sensor=program program=\"%echo a b\" format=\"%2-%1\"\n\
             clickarea x=0 y=0 w=10 h=10 onclick=\"echo %named:t1 %V\" sensor=program program=\"%echo 42\"\n\
             text sensor=program program=\"echo %named:t1\"",
        );
        let jobs = w.start();
        match &w.meters[1].state {
            State::Text { lines, .. } => assert_eq!(lines, &["b-a"]),
            _ => unreachable!(),
        }
        assert_eq!(w.click_at(5.0, 5.0).as_deref(), Some("echo hello world 42"));
        assert_eq!(w.click_at(50.0, 50.0), None);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].command, "echo hello world");
        // A running program is not started again.
        assert!(w.tick(60000).is_empty());
        w.program_done(jobs[0].sensor, "x\n".into());
        match &w.meters[3].state {
            State::Text { lines, .. } => assert_eq!(lines, &["x", ""]),
            _ => unreachable!(),
        }
    }

    #[test]
    fn sensor_overrides_bar_max_and_bar_animates() {
        let mut w = widget(
            "karamba w=10 h=10\nbar w=100 h=5 max=50 color=1,1,1 sensor=program program=\"%echo 49.6\"",
        );
        w.start();
        match &w.meters[0].state {
            State::Bar { value, max, .. } => assert_eq!((*value, *max), (50, 50)),
            _ => unreachable!(),
        }
        assert_eq!(w.meters[0].bar_target(), 100);
        assert!(w.animating());
        w.advance(50.0);
        assert!(matches!(w.meters[0].state, State::Bar { shown: 10, .. }));
        w.advance(1000.0);
        assert!(!w.animating());

        let mut w = widget("karamba w=10 h=10\nbar w=100 h=5 max=50 color=1,1,1 sensor=cpu");
        w.start();
        assert!(matches!(w.meters[0].state, State::Bar { max: 100, .. }));
    }

    #[test]
    fn graph_keeps_point_count_and_clamps() {
        let mut w = widget(
            "karamba w=10 h=10\ngraph w=10 h=10 points=3 max=10 sensor=program program=\"%echo 12.4\"",
        );
        w.start();
        match &w.meters[0].state {
            State::Graph { values, last, .. } => {
                assert_eq!(*last, 10);
                assert_eq!(values.iter().copied().collect::<Vec<_>>(), vec![10, 0, 0]);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn zoom_row_magnifies_icons_and_moves_their_click_areas() {
        let dir = std::env::temp_dir().join(format!("karamba-zoom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut icon = Pixmap::new(128, 128).unwrap();
        icon.fill(tiny_skia::Color::WHITE);
        std::fs::write(dir.join("i.png"), icon.encode_png().unwrap()).unwrap();
        let text = "karamba w=300 h=150 bottombar=true locked=true\n\
             image x=0 y=103 path=\"i.png\" w=300 h=22\n\
             <group> x=10 y=82\n\
             image path=\"i.png\" w=64 h=64 zoom=1.8 tooltip=\"Um\"\n\
             clickarea w=64 h=64 onclick=\"one\"\n\
             </group>\n\
             image x=86 y=82 path=\"i.png\" w=64 h=64 zoom=1.8\n\
             clickarea x=86 y=82 w=64 h=64 onclick=\"two\"\n\
             clickarea x=200 y=0 w=10 h=10 onclick=\"other\"";
        let mut w = Widget::new(Loaded {
            id: "z".into(),
            file: dir.join("z.theme"),
            dir: dir.clone(),
            source: Source::Dir(dir.clone()),
            theme: parser::parse(text).unwrap(),
        });
        std::fs::remove_dir_all(&dir).unwrap();

        let z = w.zoom.as_ref().unwrap();
        assert_eq!(z.items().len(), 2);
        assert_eq!(z.items()[0].tooltip.as_deref(), Some("Um"));
        assert!(matches!(
            w.meters[0].state,
            State::Image { zoomed: false, .. }
        ));
        assert!(matches!(
            w.meters[1].state,
            State::Image { zoomed: true, .. }
        ));
        // The strip above the icons is left for magnification, not reserved.
        assert_eq!(w.reserve(), 68);
        w.window.no_reserve = true;
        assert_eq!(w.reserve(), 0);
        w.window.no_reserve = false;
        // The icon strip and the click areas; the room above stays free.
        assert_eq!(
            w.input_rects(false).unwrap(),
            vec![
                (0, 82, 300, 68),
                (10, 82, 140, 64),
                (10, 82, 64, 64),
                (86, 82, 64, 64),
                (200, 0, 10, 10)
            ]
        );
        assert_eq!(w.input_rects(true), Some(vec![]));

        // Above the icons does not count until the row is hovered.
        assert!(!w.hover(Some((42.0, 40.0))).input_changed);
        assert!(w.hover(Some((42.0, 120.0))).input_changed);
        assert!(w.animating());
        w.finish_animations();
        assert!(!w.animating());
        // The hovered icon grew upwards: its click area follows it.
        assert_eq!(w.click_at(42.0, 40.0).as_deref(), Some("one"));
        let band = w.input_rects(false).unwrap()[1];
        assert_eq!(band, (0, 30, 300, 116));
        assert_eq!(w.click_at(205.0, 5.0).as_deref(), Some("other"));

        assert!(w.hover(None).input_changed);
        w.finish_animations();
        assert_eq!(w.click_at(42.0, 40.0), None);
        assert_eq!(w.click_at(42.0, 100.0).as_deref(), Some("one"));
    }

    #[test]
    fn overlapping_magnified_icons_click_the_one_on_top() {
        let dir = std::env::temp_dir().join(format!("karamba-overlap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut icon = Pixmap::new(64, 64).unwrap();
        icon.fill(tiny_skia::Color::WHITE);
        std::fs::write(dir.join("i.png"), icon.encode_png().unwrap()).unwrap();
        // Two icons 40 px apart: they overlap even at rest.
        let text = "karamba w=200 h=150 bottombar=true\n\
             image x=10 y=80 path=\"i.png\" zoom=1.8\n\
             clickarea x=10 y=80 w=64 h=64 onclick=\"one\"\n\
             image x=50 y=80 path=\"i.png\" zoom=1.8\n\
             clickarea x=50 y=80 w=64 h=64 onclick=\"two\"";
        let mut w = Widget::new(Loaded {
            id: "o".into(),
            file: dir.join("o.theme"),
            dir: dir.clone(),
            source: Source::Dir(dir.clone()),
            theme: parser::parse(text).unwrap(),
        });
        std::fs::remove_dir_all(&dir).unwrap();
        w.hover(Some((20.0, 120.0)));
        w.finish_animations();
        // Inside both icons: the first one is the larger, drawn on top.
        assert_eq!(w.click_at(60.0, 120.0).as_deref(), Some("one"));
        w.hover(Some((110.0, 120.0)));
        w.finish_animations();
        assert_eq!(w.click_at(60.0, 120.0).as_deref(), Some("two"));
    }

    #[test]
    fn rollover_swaps_the_image_and_tooltip_waits_for_its_delay() {
        let dir = std::env::temp_dir().join(format!("karamba-roll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = |w, h| Pixmap::new(w, h).unwrap().encode_png().unwrap();
        std::fs::write(dir.join("off.png"), png(20, 10)).unwrap();
        std::fs::write(dir.join("on.png"), png(30, 30)).unwrap();
        let text = "karamba w=200 h=100\n\
             image x=10 y=10 path=\"off.png\" pathroll=\"on.png\" xroll=50 tooltip=\"Dica\"";
        let mut w = Widget::new(Loaded {
            id: "r".into(),
            file: dir.join("r.theme"),
            dir: dir.clone(),
            source: Source::Dir(dir.clone()),
            theme: parser::parse(text).unwrap(),
        });
        std::fs::remove_dir_all(&dir).unwrap();
        let roll = |w: &Widget| match &w.meters[0].state {
            State::Image { roll: Some(r), .. } => (r.active, r.x, r.y),
            _ => unreachable!(),
        };
        // YROLL missing: the image's own y.
        assert_eq!(roll(&w), (false, 50, 10));
        let h = w.hover(Some((15.0, 15.0)));
        assert!(roll(&w).0);
        let serial = h.tip_pending.unwrap();
        assert_eq!(w.visible_tip(), None);
        // Moving on the same image neither restarts the delay nor shows the tip early.
        assert_eq!(w.hover(Some((16.0, 15.0))).tip_pending, None);
        w.show_tip(serial);
        assert_eq!(w.visible_tip(), Some(("Dica", (16.0, 15.0))));
        // Outside the image (rect_off): both go away.
        w.hover(Some((100.0, 80.0)));
        assert!(!roll(&w).0);
        assert_eq!(w.visible_tip(), None);
        // A stale timer does nothing.
        w.show_tip(serial);
        assert_eq!(w.visible_tip(), None);
    }

    #[test]
    fn richtext_is_plain() {
        let w = widget("karamba w=10 h=10\nrichtext value=\"<b>Olá</b> &amp; <i>mundo</i>\"");
        match &w.meters[0].state {
            State::Text { lines, .. } => assert_eq!(lines, &["Olá & mundo"]),
            _ => unreachable!(),
        }
    }
}
