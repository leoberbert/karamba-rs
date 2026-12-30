//! Right-button menu of a widget (`Karamba::popupMenu` in the original): Update, Locked
//! Position, Reload Theme and Close This Theme. "Configure Theme" only listed options
//! added by Python scripts and "To Desktop" has no meaning here (widgets are on every
//! desktop), so both are left out. Docks add entries to edit their applications.
//!
//! Drawn in a current style shared with the application picker: dark translucent
//! rounded panel, icons from the desktop's icon theme, rounded highlight, switches.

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
    /// Asks to confirm removing dock item `.0`.
    DockRemove(usize),
    /// Removes dock item `.0` (confirmed).
    DockRemoveConfirmed(usize),
    ToggleTransparent,
    /// Closes the confirmation without doing anything.
    Cancel,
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
}

/// Dock part of the menu: the application under the pointer and how many there are.
pub struct DockEntries {
    pub item: Option<(usize, String)>,
    pub len: usize,
    /// Whether the dock is transparent; `None` when it has no panel/shelf to hide.
    pub transparent: Option<bool>,
}

/// Palette shared by the popups.
pub mod style {
    use crate::theme::Color;

    pub const PANEL: Color = Color {
        r: 30,
        g: 31,
        b: 38,
        a: 242,
    };
    pub const BORDER: Color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 28,
    };
    pub const TEXT: Color = Color::rgb(232, 234, 240);
    pub const MUTED: Color = Color::rgb(140, 144, 156);
    pub const DISABLED: Color = Color::rgb(105, 108, 118);
    pub const ACCENT: Color = Color::rgb(76, 132, 255);
    pub const HOVER: Color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 22,
    };
    pub const RADIUS: f32 = 12.0;
    pub const ROW_RADIUS: f32 = 7.0;
    pub const FONT_PX: f32 = 13.5;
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
    fill_round(pm, outer, RADIUS, BORDER);
    let inner = RectF {
        x: 1.0,
        y: 1.0,
        w: w - 2.0,
        h: h - 2.0,
    };
    // Border drawn as the ring left around an opaque inner panel.
    if let Some(path) = rounded_rect(inner, RADIUS - 1.0) {
        let mut p = paint(PANEL);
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
            .map(|i| tint(&i, TEXT)),
        checked: None,
        enabled,
        separator_before,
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
                entries.push(entry(
                    tr("Remove from Dock", "Remover da dock"),
                    Action::DockRemove(k),
                    "list-remove",
                    true,
                    false,
                ));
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
        }
        entries.push(entry(
            tr("Update", "Atualizar"),
            Action::Update,
            "view-refresh",
            true,
            dock.is_some(),
        ));
        entries.push(Entry {
            checked: Some(locked),
            ..entry(
                tr("Locked Position", "Posição travada"),
                Action::ToggleLocked,
                "object-locked",
                can_unlock,
                false,
            )
        });
        entries.push(entry(
            tr("Reload Theme", "Recarregar tema"),
            Action::Reload,
            "document-revert",
            true,
            true,
        ));
        entries.push(entry(
            tr("Close This Theme", "Fechar este tema"),
            Action::Close,
            "window-close",
            true,
            false,
        ));
        Self::build(header, entries, text)
    }

    /// Second step of "Remove from Dock": the app's name and an explicit choice.
    pub fn confirm_remove(k: usize, name: &str, text: &mut TextRenderer) -> Self {
        let pt = portuguese();
        let icons = Icons::new();
        let (header, yes, no) = if pt {
            (
                format!("Remover “{name}” da dock?"),
                "Sim, remover",
                "Cancelar",
            )
        } else {
            (
                format!("Remove “{name}” from the Dock?"),
                "Yes, remove",
                "Cancel",
            )
        };
        let entries = vec![
            make_entry(
                &icons,
                yes.into(),
                Action::DockRemoveConfirmed(k),
                "user-trash",
                true,
                false,
            ),
            make_entry(
                &icons,
                no.into(),
                Action::Cancel,
                "window-close",
                true,
                false,
            ),
        ];
        Self::build(Some(header), entries, text)
    }

    fn build(header: Option<String>, entries: Vec<Entry>, text: &mut TextRenderer) -> Self {
        let widest = text.font("Sans", false).map_or(160, |f| {
            entries
                .iter()
                .map(|e| text.width(&f, FONT_PX, &e.label))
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
        let width = TEXT_X + widest as f32 + 22.0 + SWITCH.0 + 12.0;
        Self {
            header,
            entries,
            tops,
            size: (width.ceil().max(200.0) as u32, (y + PAD).ceil() as u32),
            hovered: None,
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

    pub fn press(&self, x: f64, y: f64) -> Press {
        let inside = x >= 0.0 && y >= 0.0 && x < self.size.0 as f64 && y < self.size.1 as f64;
        match self.entry_at(x, y) {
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
            text.draw(pm, &font, FONT_PX, h, 14, middle(PAD, HEADER_H), MUTED, ALL);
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
                fill_round(pm, line, 0.0, BORDER);
            }
            let hovered = self.hovered == Some(i);
            let row = RectF {
                x: PAD,
                y: top,
                w: w - 2.0 * PAD,
                h: ROW_H,
            };
            if hovered {
                fill_round(pm, row, ROW_RADIUS, ACCENT);
            }
            if let Some(img) = &e.icon {
                icon(pm, img, 14.0, top + (ROW_H - ICON) / 2.0, ICON, !e.enabled);
            }
            let color = match (e.enabled, hovered) {
                (false, _) => DISABLED,
                (true, true) => Color::WHITE,
                (true, false) => TEXT,
            };
            text.draw(
                pm,
                &font,
                FONT_PX,
                &e.label,
                TEXT_X as i32,
                middle(top, ROW_H),
                color,
                ALL,
            );
            if let Some(on) = e.checked {
                let track = RectF {
                    x: w - PAD - 10.0 - SWITCH.0,
                    y: top + (ROW_H - SWITCH.1) / 2.0,
                    w: SWITCH.0,
                    h: SWITCH.1,
                };
                let track_color = match (on, hovered) {
                    (true, false) => ACCENT,
                    (true, true) => Color::WHITE,
                    (false, _) => Color {
                        a: 60,
                        ..Color::WHITE
                    },
                };
                fill_round(
                    pm,
                    track,
                    SWITCH.1 / 2.0,
                    if e.enabled { track_color } else { BORDER },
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
                let knob_color = if on && hovered { ACCENT } else { Color::WHITE };
                fill_round(pm, knob, d / 2.0, knob_color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_hit_and_skip_disabled_entries() {
        let mut text = TextRenderer::default();
        let mut m = Menu::new(true, false, None, &mut text);
        let (w, h) = m.size();
        assert!(w >= 200 && h as f32 > 4.0 * ROW_H);
        let tops = m.tops.clone();
        let mid = |i: usize| (10.0, (tops[i] + ROW_H / 2.0) as f64);
        assert_eq!(m.entry_at(mid(0).0, mid(0).1), Some(0));
        // Bars cannot be unlocked: the entry is greyed out.
        assert_eq!(m.entry_at(mid(1).0, mid(1).1), None);
        assert_eq!(m.action(3), Action::Close);
        // Between rows (the separator) and outside the menu.
        assert_eq!(m.entry_at(10.0, (tops[2] - 2.0) as f64), None);
        assert_eq!(m.entry_at(-1.0, mid(0).1), None);
        let (x, y) = mid(3);
        assert!(m.hover(Some((x, y))));
        assert!(!m.hover(Some((x, y))));
        assert!(m.hover(None));
        assert_eq!(m.press(x, y), Press::Close(Some(Action::Close)));
        assert_eq!(m.press(mid(1).0, mid(1).1), Press::Stay);
        assert_eq!(m.press(-5.0, 5.0), Press::Close(None));
    }

    #[test]
    fn dock_entries_name_the_item_and_disable_impossible_moves() {
        let mut text = TextRenderer::default();
        let dock = DockEntries {
            item: Some((0, "Arquivos".into())),
            len: 3,
            transparent: Some(false),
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
            }),
            &mut text,
        );
        assert_eq!(m.header, None);
        assert_eq!(m.entries[0].action, Action::DockPick);
        assert_eq!(m.entries[1].action, Action::Update);
    }

    #[test]
    fn removal_asks_first() {
        let mut text = TextRenderer::default();
        let m = Menu::confirm_remove(2, "Firefox", &mut text);
        assert!(m.header.as_deref().is_some_and(|h| h.contains("Firefox")));
        let mid = |i: usize| (10.0, (m.tops[i] + ROW_H / 2.0) as f64);
        assert_eq!(
            m.press(mid(0).0, mid(0).1),
            Press::Close(Some(Action::DockRemoveConfirmed(2)))
        );
        assert_eq!(
            m.press(mid(1).0, mid(1).1),
            Press::Close(Some(Action::Cancel))
        );
        assert_eq!(m.key(&Key::Escape), Some(Press::Close(None)));
    }
}
