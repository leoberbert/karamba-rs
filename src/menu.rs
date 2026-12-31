//! Right-button menu of a widget (`Karamba::popupMenu` in the original): Update, Locked
//! Position, Reload Theme and Close This Theme. "Configure Theme" only listed options
//! added by Python scripts and "To Desktop" has no meaning here (widgets are on every
//! desktop), so both are left out. Docks add entries to edit their applications.
//!
//! Drawn in a current style shared with the application picker: translucent rounded
//! panel, light or dark like the desktop, icons from the desktop's icon theme, rounded highlight, switches.

use tiny_skia::{FillRule, Paint, Pixmap, PixmapPaint, Transform};

use crate::icons::Icons;
use crate::render::rounded_rect;
use crate::render::text::{ClipRect, TextRenderer};
use crate::theme::Color;
use crate::zoom::RectF;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Update,
    ToggleLocked,
    Reload,
    Close,
    /// Opens the application picker of a dock.
    DockPick,
    /// Removes dock item `.0` (after the second click on its entry).
    DockRemove(usize),
    ToggleTransparent,
    /// How the dock hides (`Off` turns a mode off).
    SetHide(crate::position::DockHide),
    /// Dock icon size in px.
    DockIconSize(i32),
    DockOffset(i32),
    /// Moves dock item `.0` by `.1` places.
    DockMove(usize, isize),
    /// Appends a desktop entry to the dock (from the picker).
    DockAdd(String),
}

static PORTUGUESE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Interface language: Portuguese unless `--lang` chose otherwise (`None` follows the
/// locale, like the `time` sensor's day and month names).
pub fn set_language(portuguese: Option<bool>) {
    let _ = PORTUGUESE.set(portuguese.unwrap_or_else(crate::sensors::time::portuguese));
}

pub fn portuguese() -> bool {
    *PORTUGUESE.get_or_init(|| true)
}

/// Keys the popups understand.
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Char(char),
    Backspace,
    Enter,
    Escape,
    Up,
    Down,
}

/// Outcome of a click on a popup.
#[derive(Debug, PartialEq)]
pub enum Press {
    /// Inside, on nothing that acts (separator, disabled entry, picker category).
    Stay,
    Close(Option<Action>),
    /// Runs the action and keeps the menu open (steppers).
    Apply(Action),
}

/// Dock part of the menu: the application under the pointer and how many there are.
pub struct DockEntries {
    pub item: Option<(usize, String)>,
    pub len: usize,
    /// Whether the dock is transparent; `None` when it has no panel/shelf to hide.
    pub transparent: Option<bool>,
    /// Icon size (px).
    pub icon_size: i32,
    /// Bottom docks: extra distance from the edge and its minimum.
    pub offset: Option<(i32, i32)>,
    /// Hiding mode; `None` where the dock cannot hide (not a bottom bar).
    pub autohide: Option<crate::position::DockHide>,
}

/// A value changed with − and + at the end of the row (icon size in px).
struct Stepper {
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    make: fn(i32) -> Action,
}

impl Stepper {
    fn action(&self) -> Action {
        (self.make)(self.value)
    }

    fn label(&self) -> String {
        format!("{} px", self.value)
    }
}

const STEP_BTN: f32 = 22.0;
const STEP_VALUE: f32 = 54.0;

/// Look shared by the popups and the dock's labels: light or dark, like the desktop.
pub mod style {
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::theme::Color;

    pub struct Palette {
        pub panel: Color,
        pub border: Color,
        pub text: Color,
        pub muted: Color,
        pub disabled: Color,
        pub accent: Color,
        pub hover: Color,
        /// Stepper buttons, and switches that are off.
        pub control: Color,
        pub off: Color,
        pub label: Color,
    }

    const fn alpha(v: u8, a: u8) -> Color {
        Color {
            r: v,
            g: v,
            b: v,
            a,
        }
    }

    const DARK: Palette = Palette {
        panel: Color {
            r: 30,
            g: 31,
            b: 38,
            a: 242,
        },
        border: alpha(255, 28),
        text: Color::rgb(232, 234, 240),
        muted: Color::rgb(140, 144, 156),
        disabled: Color::rgb(105, 108, 118),
        accent: Color::rgb(76, 132, 255),
        hover: alpha(255, 22),
        control: alpha(255, 40),
        off: alpha(255, 60),
        label: alpha(20, 190),
    };

    const LIGHT: Palette = Palette {
        panel: Color {
            r: 247,
            g: 249,
            b: 251,
            a: 247,
        },
        border: alpha(0, 34),
        text: Color::rgb(36, 56, 76),
        muted: Color::rgb(104, 118, 132),
        disabled: Color::rgb(164, 172, 181),
        accent: Color::rgb(24, 124, 196),
        hover: alpha(0, 14),
        control: alpha(0, 20),
        off: alpha(0, 70),
        label: alpha(250, 235),
    };

    pub const DANGER: Color = Color::rgb(222, 64, 72);
    pub const RADIUS: f32 = 12.0;
    pub const ROW_RADIUS: f32 = 7.0;
    pub const FONT_PX: f32 = 13.5;

    static IS_LIGHT: AtomicBool = AtomicBool::new(false);
    static POINTER_IN: AtomicBool = AtomicBool::new(false);

    pub fn palette() -> &'static Palette {
        if IS_LIGHT.load(Ordering::Relaxed) {
            &LIGHT
        } else {
            &DARK
        }
    }

    /// Checks the desktop's choice again when the pointer comes in, before any popup or
    /// label is needed. In a thread: asking the settings must not hold the animation.
    pub fn pointer(inside: bool) {
        if !POINTER_IN.swap(inside, Ordering::Relaxed) && inside {
            let _ = std::thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn(|| IS_LIGHT.store(desktop_is_light(), Ordering::Relaxed));
        }
    }

    fn desktop_is_light() -> bool {
        let get = |key: &str| {
            let out = std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", key])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (!v.is_empty()).then_some(v)
        };
        is_light(get("color-scheme").as_deref(), || get("gtk-theme"))
    }

    /// The desktop's `color-scheme`; without a preference, the name of the GTK theme.
    /// Dark when neither is known.
    pub fn is_light(scheme: Option<&str>, theme: impl FnOnce() -> Option<String>) -> bool {
        match scheme {
            Some(s) if s.contains("dark") => false,
            Some(s) if s.contains("light") => true,
            _ => theme().is_some_and(|t| !t.to_lowercase().contains("dark")),
        }
    }
}

use style::*;

pub fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a));
    p.anti_alias = true;
    p
}

pub fn fill_round(pm: &mut Pixmap, r: RectF, radius: f32, c: Color) {
    if let Some(path) = rounded_rect(r, radius) {
        pm.fill_path(
            &path,
            &paint(c),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Rounded panel with a hairline border, on a transparent pixmap.
pub fn panel(pm: &mut Pixmap) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    pm.fill(tiny_skia::Color::TRANSPARENT);
    let outer = RectF {
        x: 0.0,
        y: 0.0,
        w,
        h,
    };
    fill_round(pm, outer, RADIUS, palette().border);
    let inner = RectF {
        x: 1.0,
        y: 1.0,
        w: w - 2.0,
        h: h - 2.0,
    };
    // Border drawn as the ring left around an opaque inner panel.
    if let Some(path) = rounded_rect(inner, RADIUS - 1.0) {
        let mut p = paint(palette().panel);
        p.blend_mode = tiny_skia::BlendMode::Source;
        pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn make_entry(
    icons: &Icons,
    label: String,
    action: Action,
    icon: &str,
    enabled: bool,
    separator_before: bool,
) -> Entry {
    Entry {
        label,
        action,
        icon: icons
            .load(&format!("{icon}-symbolic"), ICON as u32)
            .or_else(|| icons.load(icon, ICON as u32))
            .map(|i| tint(&i, palette().text)),
        checked: None,
        enabled,
        separator_before,
        confirm: None,
        stepper: None,
    }
}

/// Recolors a (symbolic) icon: its alpha with `c` as the colour.
pub fn tint(img: &Pixmap, c: Color) -> Pixmap {
    let mut out = img.clone();
    for px in out.pixels_mut() {
        let a = px.alpha();
        let ch = |v: u8| (u16::from(v) * u16::from(a) / 255) as u8;
        if let Some(p) = tiny_skia::PremultipliedColorU8::from_rgba(ch(c.r), ch(c.g), ch(c.b), a) {
            *px = p;
        }
    }
    out
}

/// Draws `img` scaled to `size` at (x, y), faded when `dim`.
pub fn icon(pm: &mut Pixmap, img: &Pixmap, x: f32, y: f32, size: f32, dim: bool) {
    let s = size / img.width().max(img.height()) as f32;
    let p = PixmapPaint {
        quality: tiny_skia::FilterQuality::Bicubic,
        opacity: if dim { 0.4 } else { 1.0 },
        ..PixmapPaint::default()
    };
    pm.draw_pixmap(
        0,
        0,
        img.as_ref(),
        &p,
        Transform::from_row(s, 0.0, 0.0, s, x, y),
        None,
    );
}

pub const ALL: ClipRect = ClipRect {
    x0: i32::MIN,
    y0: i32::MIN,
    x1: i32::MAX,
    y1: i32::MAX,
};

struct Entry {
    label: String,
    action: Action,
    icon: Option<Pixmap>,
    /// Drawn as a switch.
    checked: Option<bool>,
    enabled: bool,
    separator_before: bool,
    /// Label of the second step: the first press only arms the entry.
    confirm: Option<String>,
    stepper: Option<Stepper>,
}

const PAD: f32 = 6.0;
const ROW_H: f32 = 32.0;
const HEADER_H: f32 = 30.0;
const SEPARATOR: f32 = 9.0;
const ICON: f32 = 16.0;
const TEXT_X: f32 = 40.0;
const SWITCH: (f32, f32) = (30.0, 16.0);

pub struct Menu {
    header: Option<String>,
    entries: Vec<Entry>,
    /// Top of each row.
    tops: Vec<f32>,
    size: (u32, u32),
    hovered: Option<usize>,
    /// Entry waiting for its confirming press.
    armed: Option<usize>,
}

impl Menu {
    /// `can_unlock` is false for bars, whose lock the original greys out.
    pub fn new(
        locked: bool,
        can_unlock: bool,
        dock: Option<DockEntries>,
        text: &mut TextRenderer,
    ) -> Self {
        let pt = portuguese();
        let tr = |en: &str, pt_: &str| if pt { pt_.to_string() } else { en.to_string() };
        let icons = Icons::new();
        let entry = |label, action, icon: &str, enabled, separator_before| {
            make_entry(&icons, label, action, icon, enabled, separator_before)
        };
        let mut entries = Vec::new();
        let mut header = None;
        if let Some(d) = &dock {
            if let Some((k, name)) = &d.item {
                let k = *k;
                header = Some(name.clone());
                entries.push(Entry {
                    confirm: Some(if pt {
                        format!("Clique para remover “{name}”")
                    } else {
                        format!("Click to remove “{name}”")
                    }),
                    ..entry(
                        tr("Remove from Dock", "Remover da dock"),
                        Action::DockRemove(k),
                        "list-remove",
                        true,
                        false,
                    )
                });
                entries.push(entry(
                    tr("Move Left", "Mover para a esquerda"),
                    Action::DockMove(k, -1),
                    "go-previous",
                    k > 0,
                    false,
                ));
                entries.push(entry(
                    tr("Move Right", "Mover para a direita"),
                    Action::DockMove(k, 1),
                    "go-next",
                    k + 1 < d.len,
                    false,
                ));
            }
            entries.push(entry(
                tr("Add Application…", "Adicionar aplicativo…"),
                Action::DockPick,
                "list-add",
                true,
                d.item.is_some(),
            ));
            if let Some(t) = d.transparent {
                entries.push(Entry {
                    checked: Some(t),
                    ..entry(
                        tr("Transparent Dock", "Dock transparente"),
                        Action::ToggleTransparent,
                        "view-reveal",
                        true,
                        false,
                    )
                });
            }
            if let Some(mode) = d.autohide {
                use crate::position::DockHide;
                // Two switches, at most one on: each turns the other mode off.
                let modes = [
                    (
                        DockHide::Auto,
                        tr("Auto-hide", "Ocultar automaticamente"),
                        "go-bottom",
                    ),
                    (
                        DockHide::Smart,
                        tr("Hide Under Windows", "Ocultar sob janelas"),
                        "window-new",
                    ),
                ];
                for (m, label, icon) in modes {
                    let on = mode == m;
                    let next = if on { DockHide::Off } else { m };
                    entries.push(Entry {
                        checked: Some(on),
                        ..entry(label, Action::SetHide(next), icon, true, false)
                    });
                }
            }
            let size = d.icon_size;
            entries.push(Entry {
                stepper: Some(Stepper {
                    value: size,
                    min: crate::dock::ICON_MIN,
                    max: crate::dock::ICON_MAX,
                    step: crate::dock::ICON_STEP,
                    make: Action::DockIconSize,
                }),
                ..entry(
                    tr("Icon Size", "Tamanho dos ícones"),
                    Action::DockIconSize(size),
                    "zoom-fit-best",
                    true,
                    true,
                )
            });
            if let Some((offset, min)) = d.offset {
                entries.push(Entry {
                    stepper: Some(Stepper {
                        value: offset,
                        min,
                        max: crate::dock::OFFSET_MAX,
                        step: crate::dock::OFFSET_STEP,
                        make: Action::DockOffset,
                    }),
                    ..entry(
                        tr("Distance From Edge", "Distância da borda"),
                        Action::DockOffset(offset),
                        "go-up",
                        true,
                        false,
                    )
                });
            }
        }
        entries.push(entry(
            tr("Update", "Atualizar"),
            Action::Update,
            "view-refresh",
            true,
            dock.is_some(),
        ));
        // Bars sit where the theme puts them: there is nothing to lock.
        if can_unlock {
            entries.push(Entry {
                checked: Some(locked),
                ..entry(
                    tr("Locked Position", "Posição travada"),
                    Action::ToggleLocked,
                    "object-locked",
                    true,
                    false,
                )
            });
        }
        let is_dock = dock.is_some();
        let (reload, close) = match (is_dock, pt) {
            (true, true) => ("Recarregar dock", "Fechar dock"),
            (true, false) => ("Reload Dock", "Close Dock"),
            (false, true) => ("Recarregar tema", "Fechar este tema"),
            (false, false) => ("Reload Theme", "Close This Theme"),
        };
        entries.push(entry(
            reload.into(),
            Action::Reload,
            "document-revert",
            true,
            true,
        ));
        // Closing a dock removes it from the screen until the next start: confirm.
        entries.push(Entry {
            confirm: is_dock.then(|| tr("Click to close the Dock", "Clique para fechar a dock")),
            ..entry(close.into(), Action::Close, "window-close", true, false)
        });
        Self::build(header, entries, text)
    }

    fn build(header: Option<String>, entries: Vec<Entry>, text: &mut TextRenderer) -> Self {
        let widest = text.font("Sans", false).map_or(160, |f| {
            entries
                .iter()
                .flat_map(|e| std::iter::once(&e.label).chain(&e.confirm))
                .map(|l| text.width(&f, FONT_PX, l))
                .chain(header.iter().map(|h| text.width(&f, FONT_PX, h)))
                .max()
                .unwrap_or(0)
        });
        let mut y = PAD + if header.is_some() { HEADER_H } else { 0.0 };
        let tops = entries
            .iter()
            .map(|e| {
                if e.separator_before {
                    y += SEPARATOR;
                }
                let top = y;
                y += ROW_H;
                top
            })
            .collect();
        let control = if entries.iter().any(|e| e.stepper.is_some()) {
            2.0 * STEP_BTN + STEP_VALUE
        } else {
            SWITCH.0
        };
        let width = TEXT_X + widest as f32 + 22.0 + control + 12.0;
        Self {
            header,
            entries,
            tops,
            size: (width.ceil().max(200.0) as u32, (y + PAD).ceil() as u32),
            hovered: None,
            armed: None,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Enabled entry at (x, y), menu coordinates.
    pub fn entry_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = (x as f32, y as f32);
        if x < 0.0 || x >= self.size.0 as f32 {
            return None;
        }
        (0..self.entries.len())
            .find(|&i| y >= self.tops[i] && y < self.tops[i] + ROW_H)
            .filter(|&i| self.entries[i].enabled)
    }

    pub fn action(&self, i: usize) -> Action {
        self.entries[i].action.clone()
    }

    /// Escape closes the menu; other keys do nothing.
    pub fn key(&self, key: &Key) -> Option<Press> {
        (*key == Key::Escape).then_some(Press::Close(None))
    }

    pub fn press(&mut self, x: f64, y: f64) -> Press {
        let inside = x >= 0.0 && y >= 0.0 && x < self.size.0 as f64 && y < self.size.1 as f64;
        match self.entry_at(x, y) {
            Some(i) if self.entries[i].stepper.is_some() => {
                let right = self.size.0 as f32 - PAD - 8.0;
                let x = x as f32;
                let Some(s) = &mut self.entries[i].stepper else {
                    return Press::Stay;
                };
                let by = if x >= right - STEP_BTN {
                    s.step
                } else if x >= right - 2.0 * STEP_BTN - STEP_VALUE
                    && x < right - STEP_BTN - STEP_VALUE
                {
                    -s.step
                } else {
                    return Press::Stay;
                };
                let next = (s.value + by).clamp(s.min, s.max);
                if next == s.value {
                    return Press::Stay;
                }
                s.value = next;
                Press::Apply(s.action())
            }
            Some(i) if self.entries[i].confirm.is_some() && self.armed != Some(i) => {
                self.armed = Some(i);
                Press::Stay
            }
            Some(i) => Press::Close(Some(self.action(i))),
            None if inside => Press::Stay,
            None => Press::Close(None),
        }
    }

    /// Highlights the entry under the pointer; returns whether that changed.
    pub fn hover(&mut self, at: Option<(f64, f64)>) -> bool {
        let h = at.and_then(|(x, y)| self.entry_at(x, y));
        let changed = h != self.hovered;
        self.hovered = h;
        // Leaving an armed entry for another one takes the confirmation back.
        if changed && h.is_some() && h != self.armed && self.armed.is_some() {
            self.armed = None;
        }
        changed
    }

    pub fn draw(&self, pm: &mut Pixmap, text: &mut TextRenderer) {
        let w = self.size.0 as f32;
        panel(pm);
        let Some(font) = text.font("Sans", false) else {
            return;
        };
        let (_, line_h) = text.line_metrics(&font, FONT_PX);
        let middle = |top: f32, h: f32| (top + (h - line_h as f32) / 2.0).round() as i32;
        if let Some(h) = &self.header {
            text.draw(
                pm,
                &font,
                FONT_PX,
                h,
                14,
                middle(PAD, HEADER_H),
                palette().muted,
                ALL,
            );
        }
        for (i, e) in self.entries.iter().enumerate() {
            let top = self.tops[i];
            if e.separator_before {
                let line = RectF {
                    x: 12.0,
                    y: top - SEPARATOR / 2.0 - 0.5,
                    w: w - 24.0,
                    h: 1.0,
                };
                fill_round(pm, line, 0.0, palette().border);
            }
            let hovered = self.hovered == Some(i);
            let row = RectF {
                x: PAD,
                y: top,
                w: w - 2.0 * PAD,
                h: ROW_H,
            };
            let armed = self.armed == Some(i);
            if armed {
                fill_round(pm, row, ROW_RADIUS, DANGER);
            } else if hovered {
                fill_round(pm, row, ROW_RADIUS, palette().accent);
            }
            if let Some(img) = &e.icon {
                let on_accent = (hovered || armed).then(|| tint(img, Color::WHITE));
                let img = on_accent.as_ref().unwrap_or(img);
                icon(pm, img, 14.0, top + (ROW_H - ICON) / 2.0, ICON, !e.enabled);
            }
            let color = match (e.enabled, hovered || armed) {
                (false, _) => palette().disabled,
                (true, true) => Color::WHITE,
                (true, false) => palette().text,
            };
            let label = match (&e.confirm, armed) {
                (Some(c), true) => c,
                _ => &e.label,
            };
            text.draw(
                pm,
                &font,
                FONT_PX,
                label,
                TEXT_X as i32,
                middle(top, ROW_H),
                color,
                ALL,
            );
            if let Some(st) = &e.stepper {
                let right = w - PAD - 8.0;
                let by = (ROW_H - 20.0) / 2.0;
                let btn = |x: f32| RectF {
                    x,
                    y: top + by,
                    w: STEP_BTN,
                    h: 20.0,
                };
                let minus = btn(right - 2.0 * STEP_BTN - STEP_VALUE);
                let plus = btn(right - STEP_BTN);
                let bg = palette().control;
                for (r, sign, can) in [
                    (minus, "−", st.value > st.min),
                    (plus, "+", st.value < st.max),
                ] {
                    fill_round(pm, r, 6.0, bg);
                    let tw = text.width(&font, FONT_PX + 1.0, sign) as f32;
                    let c = if can { color } else { palette().disabled };
                    text.draw(
                        pm,
                        &font,
                        FONT_PX + 1.0,
                        sign,
                        (r.x + (r.w - tw) / 2.0).round() as i32,
                        middle(top, ROW_H),
                        c,
                        ALL,
                    );
                }
                let v = st.label();
                let tw = text.width(&font, FONT_PX, &v) as f32;
                let vx = right - STEP_BTN - STEP_VALUE + (STEP_VALUE - tw) / 2.0;
                text.draw(
                    pm,
                    &font,
                    FONT_PX,
                    &v,
                    vx.round() as i32,
                    middle(top, ROW_H),
                    color,
                    ALL,
                );
            }
            if let Some(on) = e.checked {
                let track = RectF {
                    x: w - PAD - 10.0 - SWITCH.0,
                    y: top + (ROW_H - SWITCH.1) / 2.0,
                    w: SWITCH.0,
                    h: SWITCH.1,
                };
                let track_color = match (on, hovered) {
                    (true, false) => palette().accent,
                    (true, true) => Color::WHITE,
                    (false, _) => palette().off,
                };
                fill_round(
                    pm,
                    track,
                    SWITCH.1 / 2.0,
                    if e.enabled {
                        track_color
                    } else {
                        palette().border
                    },
                );
                let d = SWITCH.1 - 4.0;
                let knob = RectF {
                    x: if on {
                        track.x + track.w - 2.0 - d
                    } else {
                        track.x + 2.0
                    },
                    y: track.y + 2.0,
                    w: d,
                    h: d,
                };
                let knob_color = if on && hovered {
                    palette().accent
                } else {
                    Color::WHITE
                };
                fill_round(pm, knob, d / 2.0, knob_color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popups_follow_the_desktop_scheme() {
        let theme = |t: &'static str| move || Some(t.to_string());
        assert!(style::is_light(Some("'prefer-light'"), theme("'x-dark'")));
        assert!(!style::is_light(Some("'prefer-dark'"), theme("'x'")));
        assert!(style::is_light(Some("'default'"), theme("'Adwaita'")));
        assert!(!style::is_light(Some("'default'"), theme("'Adwaita-dark'")));
        assert!(!style::is_light(None, || None));
    }

    #[test]
    fn rows_hit_and_bars_have_no_lock_entry() {
        let mut text = TextRenderer::default();
        let mut m = Menu::new(true, false, None, &mut text);
        let actions: Vec<_> = m.entries.iter().map(|e| e.action.clone()).collect();
        assert_eq!(actions, [Action::Update, Action::Reload, Action::Close]);
        let tops = m.tops.clone();
        let mid = |i: usize| (10.0, (tops[i] + ROW_H / 2.0) as f64);
        assert_eq!(m.entry_at(mid(0).0, mid(0).1), Some(0));
        // Between rows (the separator) and outside the menu.
        assert_eq!(m.entry_at(10.0, (tops[1] - 2.0) as f64), None);
        assert_eq!(m.entry_at(-1.0, mid(0).1), None);
        let (x, y) = mid(2);
        assert!(m.hover(Some((x, y))));
        assert!(!m.hover(Some((x, y))));
        assert!(m.hover(None));
        assert_eq!(m.press(x, y), Press::Close(Some(Action::Close)));
        assert_eq!(m.press(-5.0, 5.0), Press::Close(None));
        let m = Menu::new(false, true, None, &mut text);
        assert_eq!(m.entries[1].action, Action::ToggleLocked);
    }

    #[test]
    fn dock_entries_name_the_item_and_disable_impossible_moves() {
        let mut text = TextRenderer::default();
        let dock = DockEntries {
            item: Some((0, "Arquivos".into())),
            len: 3,
            transparent: Some(false),
            icon_size: 64,
            autohide: None,
            offset: None,
        };
        let m = Menu::new(true, true, Some(dock), &mut text);
        let actions: Vec<_> = m
            .entries
            .iter()
            .map(|e| (e.action.clone(), e.enabled))
            .collect();
        assert_eq!(
            &actions[..4],
            &[
                (Action::DockRemove(0), true),
                (Action::DockMove(0, -1), false),
                (Action::DockMove(0, 1), true),
                (Action::DockPick, true),
            ]
        );
        assert_eq!(m.header.as_deref(), Some("Arquivos"));
        // Right-clicking the dock outside an icon only offers to add.
        let m = Menu::new(
            true,
            true,
            Some(DockEntries {
                item: None,
                len: 3,
                transparent: None,
                icon_size: 64,
                autohide: None,
                offset: None,
            }),
            &mut text,
        );
        assert_eq!(m.header, None);
        assert_eq!(m.entries[0].action, Action::DockPick);
        assert_eq!(m.entries[1].action, Action::DockIconSize(64));
    }

    #[test]
    fn removal_needs_a_second_press_on_the_same_entry() {
        let mut text = TextRenderer::default();
        let dock = DockEntries {
            item: Some((2, "Firefox".into())),
            len: 3,
            transparent: None,
            icon_size: 64,
            autohide: None,
            offset: None,
        };
        let mut m = Menu::new(true, true, Some(dock), &mut text);
        let mid = |m: &Menu, i: usize| (10.0, (m.tops[i] + ROW_H / 2.0) as f64);
        let (x, y) = mid(&m, 0);
        assert_eq!(m.press(x, y), Press::Stay);
        assert_eq!(m.press(x, y), Press::Close(Some(Action::DockRemove(2))));
        // Moving to another entry disarms it.
        let mut m = Menu::new(
            true,
            true,
            Some(DockEntries {
                item: Some((2, "Firefox".into())),
                len: 3,
                transparent: None,
                icon_size: 64,
                autohide: None,
                offset: None,
            }),
            &mut text,
        );
        m.press(x, y);
        let (x2, y2) = mid(&m, 1);
        m.hover(Some((x2, y2)));
        m.hover(Some((x, y)));
        assert_eq!(m.press(x, y), Press::Stay);
    }

    #[test]
    fn steppers_apply_without_closing_and_stop_at_limits() {
        let mut text = TextRenderer::default();
        let dock = DockEntries {
            item: None,
            len: 3,
            transparent: None,
            icon_size: 32,
            autohide: None,
            offset: Some((0, -10)),
        };
        let mut m = Menu::new(true, true, Some(dock), &mut text);
        let i = m
            .entries
            .iter()
            .position(|e| e.action == Action::DockIconSize(32))
            .unwrap();
        let y = (m.tops[i] + ROW_H / 2.0) as f64;
        let right = (m.size.0 as f32 - PAD - 8.0) as f64;
        let minus = right - 2.0 * STEP_BTN as f64 - STEP_VALUE as f64 + 5.0;
        assert_eq!(
            m.press(right - 5.0, y),
            Press::Apply(Action::DockIconSize(40))
        );
        assert_eq!(m.press(minus, y), Press::Apply(Action::DockIconSize(32)));
        assert_eq!(m.press(minus, y), Press::Apply(Action::DockIconSize(24)));
        assert_eq!(m.press(minus, y), Press::Stay);
        // The label part of the row does nothing.
        assert_eq!(m.press(20.0, y), Press::Stay);
        // Distance from the edge: 2 px steps, down to the theme's gap.
        let i = m
            .entries
            .iter()
            .position(|e| e.action == Action::DockOffset(0))
            .unwrap();
        let y = (m.tops[i] + ROW_H / 2.0) as f64;
        assert_eq!(m.press(right - 5.0, y), Press::Apply(Action::DockOffset(2)));
        for _ in 0..5 {
            m.press(minus, y);
        }
        assert_eq!(m.press(minus, y), Press::Apply(Action::DockOffset(-10)));
        assert_eq!(m.press(minus, y), Press::Stay);
    }

    #[test]
    fn closing_a_dock_asks_twice_and_themes_close_at_once() {
        let mut text = TextRenderer::default();
        let dock = DockEntries {
            item: None,
            len: 3,
            transparent: None,
            icon_size: 64,
            autohide: None,
            offset: None,
        };
        let mut m = Menu::new(true, true, Some(dock), &mut text);
        let last = m.entries.len() - 1;
        let at = (10.0, (m.tops[last] + ROW_H / 2.0) as f64);
        assert_eq!(m.press(at.0, at.1), Press::Stay);
        assert_eq!(m.press(at.0, at.1), Press::Close(Some(Action::Close)));
        let mut m = Menu::new(true, true, None, &mut text);
        let last = m.entries.len() - 1;
        let at = (10.0, (m.tops[last] + ROW_H / 2.0) as f64);
        assert_eq!(m.press(at.0, at.1), Press::Close(Some(Action::Close)));
    }
}
