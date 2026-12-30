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
    },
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
            theme,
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
                } => {
                    initial = Some(path);
                    if zoom > 1.0 {
                        zoomed.push((i, zoom, tooltip));
                    }
                    State::Image {
                        path: String::new(),
                        img: None,
                        zoomed: false,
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
                MeterKind::ClickArea { onclick, preview } => State::Click {
                    value: String::new(),
                    onclick,
                    preview,
                    link: None,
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

    /// Whether a clickarea is under (x, y); linked areas follow their magnified icon.
    fn hit(&self, m: &Meter, x: f64, y: f64) -> bool {
        match (&m.state, &self.zoom) {
            (State::Click { link: Some(i), .. }, Some(z)) => z.contains(*i, x as f32, y as f32),
            _ => m.contains(x, y),
        }
    }

    /// Command of the topmost clickarea under (x, y), widget coordinates.
    pub fn click_at(&self, x: f64, y: f64) -> Option<String> {
        self.meters.iter().rev().find_map(|m| match &m.state {
            State::Click { value, onclick, .. } if self.hit(m, x, y) => {
                let cmd = self.replace_named(&replace_all_ci(onclick, "%v", value));
                (!cmd.is_empty()).then_some(cmd)
            }
            _ => None,
        })
    }

    pub fn over_clickarea(&self, x: f64, y: f64) -> bool {
        self.meters
            .iter()
            .any(|m| matches!(m.state, State::Click { .. }) && self.hit(m, x, y))
    }

    /// Areas taking pointer input, in widget coordinates; `None` for the whole widget.
    /// Locked widgets only take clicks on their click areas and on the magnified row,
    /// which grows while hovered so the pointer can follow the enlarged icons.
    pub fn input_rects(
        &self,
        locked: bool,
        click_through: bool,
    ) -> Option<Vec<(i32, i32, i32, i32)>> {
        if click_through {
            return Some(Vec::new());
        }
        if !locked {
            return None;
        }
        let mut rects: Vec<_> = self
            .meters
            .iter()
            .filter(|m| matches!(m.state, State::Click { .. }))
            .map(|m| (m.x, m.y, m.w, m.h))
            .collect();
        if let Some(z) = &self.zoom {
            rects.push(z.input_band().to_i32());
        }
        Some(rects)
    }

    /// Pointer at (x, y) or gone; returns whether the input area changed.
    pub fn hover(&mut self, at: Option<(f64, f64)>) -> bool {
        self.zoom
            .as_mut()
            .is_some_and(|z| z.hover(at.map(|(x, y)| (x as f32, y as f32))))
    }

    /// Depth a bar reserves from its screen edge: the whole widget, except the room left
    /// for magnified icons.
    pub fn reserve(&self) -> i32 {
        let cfg = &self.window;
        match &self.zoom {
            Some(z) => z.reserve(),
            None if cfg.leftbar || cfg.rightbar => cfg.w,
            None => cfg.h,
        }
    }

    pub fn animating(&self) -> bool {
        self.zoom.as_ref().is_some_and(ZoomRow::animating)
            || self
                .meters
                .iter()
                .any(|m| matches!(m.state, State::Bar { shown, .. } if shown != m.bar_target()))
    }

    /// Moves animated bars by one pixel per 5 ms elapsed and eases magnified icons.
    pub fn advance(&mut self, elapsed_ms: f64) {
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
        assert_eq!(
            w.input_rects(true, false).unwrap(),
            vec![
                (10, 82, 64, 64),
                (86, 82, 64, 64),
                (200, 0, 10, 10),
                (10, 82, 140, 64)
            ]
        );
        assert_eq!(w.input_rects(false, false), None);
        assert_eq!(w.input_rects(true, true), Some(vec![]));

        // Above the icons does not count until the row is hovered.
        assert!(!w.hover(Some((42.0, 40.0))));
        assert!(w.hover(Some((42.0, 120.0))));
        assert!(w.animating());
        w.finish_animations();
        assert!(!w.animating());
        // The hovered icon grew upwards: its click area follows it.
        assert_eq!(w.click_at(42.0, 40.0).as_deref(), Some("one"));
        let band = w.input_rects(true, false).unwrap()[3];
        assert_eq!(band, (0, 30, 300, 116));
        assert_eq!(w.click_at(205.0, 5.0).as_deref(), Some("other"));

        assert!(w.hover(None));
        w.finish_animations();
        assert_eq!(w.click_at(42.0, 40.0), None);
        assert_eq!(w.click_at(42.0, 100.0).as_deref(), Some("one"));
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
