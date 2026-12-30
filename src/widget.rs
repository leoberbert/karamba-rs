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
            State::Image { path, img } => {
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
                MeterKind::Image { path } => {
                    initial = Some(path);
                    State::Image {
                        path: String::new(),
                        img: None,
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
        Self {
            id,
            file,
            dir,
            source,
            window: theme.window,
            meters,
            subthemes: theme.subthemes,
            dirty: true,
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

    /// Command of the topmost clickarea under (x, y), widget coordinates.
    pub fn click_at(&self, x: f64, y: f64) -> Option<String> {
        self.meters.iter().rev().find_map(|m| match &m.state {
            State::Click { value, onclick, .. } if m.contains(x, y) => {
                let cmd = self.replace_named(&replace_all_ci(onclick, "%v", value));
                (!cmd.is_empty()).then_some(cmd)
            }
            _ => None,
        })
    }

    pub fn over_clickarea(&self, x: f64, y: f64) -> bool {
        self.meters
            .iter()
            .any(|m| matches!(m.state, State::Click { .. }) && m.contains(x, y))
    }

    pub fn click_rects(&self) -> impl Iterator<Item = (i32, i32, i32, i32)> + '_ {
        self.meters
            .iter()
            .filter(|m| matches!(m.state, State::Click { .. }))
            .map(|m| (m.x, m.y, m.w, m.h))
    }

    pub fn animating(&self) -> bool {
        self.meters
            .iter()
            .any(|m| matches!(m.state, State::Bar { shown, .. } if shown != m.bar_target()))
    }

    /// Moves animated bars by one pixel per 5 ms elapsed.
    pub fn advance(&mut self, elapsed_ms: f64) {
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
        for i in 0..self.meters.len() {
            let target = self.meters[i].bar_target();
            if let State::Bar { shown, .. } = &mut self.meters[i].state {
                *shown = target;
            }
        }
    }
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
    fn richtext_is_plain() {
        let w = widget("karamba w=10 h=10\nrichtext value=\"<b>Olá</b> &amp; <i>mundo</i>\"");
        match &w.meters[0].state {
            State::Text { lines, .. } => assert_eq!(lines, &["Olá & mundo"]),
            _ => unreachable!(),
        }
    }
}
