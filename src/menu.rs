//! Right-button menu of a widget (`Karamba::popupMenu` in the original): Update, Locked
//! Position, Reload Theme and Close This Theme. "Configure Theme" only listed options
//! added by Python scripts and "To Desktop" has no meaning here (widgets are on every
//! desktop), so both are left out. Docks add entries to edit their applications.

use tiny_skia::{Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::render::text::{ClipRect, TextRenderer};
use crate::theme::Color;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Update,
    ToggleLocked,
    Reload,
    Close,
    /// Opens the application picker of a dock.
    DockPick,
    DockRemove(usize),
    /// Moves dock item `.0` by `.1` places.
    DockMove(usize, isize),
    /// Appends a desktop entry to the dock (from the picker).
    DockAdd(String),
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
}

struct Entry {
    label: String,
    action: Action,
    checked: Option<bool>,
    enabled: bool,
    separator_before: bool,
}

const FONT_PX: f32 = 13.0;
const PAD: f32 = 4.0;
const ROW_PAD: f32 = 5.0;
/// Room left of the labels for check marks.
const GUTTER: f32 = 26.0;
const RIGHT_PAD: f32 = 22.0;
const SEPARATOR: f32 = 7.0;

const BG: Color = Color::rgb(246, 246, 246);
const BORDER: Color = Color::rgb(160, 160, 160);
const FG: Color = Color::rgb(30, 30, 30);
const DISABLED: Color = Color::rgb(150, 150, 150);
const HIGHLIGHT: Color = Color::rgb(67, 141, 214);

pub struct Menu {
    entries: Vec<Entry>,
    /// Top of each row.
    tops: Vec<f32>,
    row_h: f32,
    size: (u32, u32),
    hovered: Option<usize>,
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a));
    p.anti_alias = true;
    p
}

impl Menu {
    /// `can_unlock` is false for bars, whose lock the original greys out.
    pub fn new(
        locked: bool,
        can_unlock: bool,
        dock: Option<DockEntries>,
        text: &mut TextRenderer,
    ) -> Self {
        let pt = crate::sensors::time::portuguese();
        let tr = |en: &str, pt_: &str| if pt { pt_.to_string() } else { en.to_string() };
        let entry = |label, action, enabled, separator_before| Entry {
            label,
            action,
            checked: None,
            enabled,
            separator_before,
        };
        let mut entries = Vec::new();
        if let Some(d) = &dock {
            entries.push(entry(
                tr("Add Application…", "Adicionar aplicativo…"),
                Action::DockPick,
                true,
                false,
            ));
            if let Some((k, name)) = &d.item {
                let k = *k;
                entries.push(entry(
                    if pt {
                        format!("Remover “{name}” da dock")
                    } else {
                        format!("Remove “{name}” from Dock")
                    },
                    Action::DockRemove(k),
                    true,
                    false,
                ));
                entries.push(entry(
                    tr("Move Left", "Mover para a esquerda"),
                    Action::DockMove(k, -1),
                    k > 0,
                    false,
                ));
                entries.push(entry(
                    tr("Move Right", "Mover para a direita"),
                    Action::DockMove(k, 1),
                    k + 1 < d.len,
                    false,
                ));
            }
        }
        entries.push(entry(
            tr("Update", "Atualizar"),
            Action::Update,
            true,
            dock.is_some(),
        ));
        entries.push(Entry {
            checked: Some(locked),
            ..entry(
                tr("Locked Position", "Posição travada"),
                Action::ToggleLocked,
                can_unlock,
                false,
            )
        });
        entries.push(entry(
            tr("Reload Theme", "Recarregar tema"),
            Action::Reload,
            true,
            true,
        ));
        entries.push(entry(
            tr("Close This Theme", "Fechar este tema"),
            Action::Close,
            true,
            false,
        ));
        let font = text.font("Sans", false);
        let (line_h, widest) = font.as_ref().map_or((16, 120), |f| {
            let (_, lh) = text.line_metrics(f, FONT_PX);
            let w = entries
                .iter()
                .map(|e| text.width(f, FONT_PX, &e.label))
                .max()
                .unwrap_or(0);
            (lh, w)
        });
        let row_h = line_h as f32 + 2.0 * ROW_PAD;
        let mut y = PAD;
        let tops = entries
            .iter()
            .map(|e| {
                if e.separator_before {
                    y += SEPARATOR;
                }
                let top = y;
                y += row_h;
                top
            })
            .collect();
        let width = GUTTER + widest as f32 + RIGHT_PAD;
        Self {
            entries,
            tops,
            row_h,
            size: (width.ceil() as u32, (y + PAD).ceil() as u32),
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
            .find(|&i| y >= self.tops[i] && y < self.tops[i] + self.row_h)
            .filter(|&i| self.entries[i].enabled)
    }

    pub fn action(&self, i: usize) -> Action {
        self.entries[i].action.clone()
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
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        pm.fill(tiny_skia::Color::from_rgba8(
            BORDER.r, BORDER.g, BORDER.b, 255,
        ));
        if let Some(r) = Rect::from_xywh(1.0, 1.0, w - 2.0, h - 2.0) {
            pm.fill_rect(r, &paint(BG), Transform::identity(), None);
        }
        let font = text.font("Sans", false);
        let all = ClipRect {
            x0: i32::MIN,
            y0: i32::MIN,
            x1: i32::MAX,
            y1: i32::MAX,
        };
        for (i, e) in self.entries.iter().enumerate() {
            let top = self.tops[i];
            if e.separator_before {
                if let Some(r) =
                    Rect::from_xywh(PAD, top - SEPARATOR / 2.0 - 0.5, w - 2.0 * PAD, 1.0)
                {
                    pm.fill_rect(r, &paint(BORDER), Transform::identity(), None);
                }
            }
            let hovered = self.hovered == Some(i);
            if hovered {
                if let Some(r) = Rect::from_xywh(2.0, top, w - 4.0, self.row_h) {
                    pm.fill_rect(r, &paint(HIGHLIGHT), Transform::identity(), None);
                }
            }
            let color = match (e.enabled, hovered) {
                (false, _) => DISABLED,
                (true, true) => Color::WHITE,
                (true, false) => FG,
            };
            if e.checked == Some(true) {
                let (cx, cy) = (GUTTER / 2.0, top + self.row_h / 2.0);
                let mut pb = PathBuilder::new();
                pb.move_to(cx - 5.0, cy);
                pb.line_to(cx - 1.5, cy + 3.5);
                pb.line_to(cx + 5.0, cy - 4.0);
                if let Some(path) = pb.finish() {
                    let stroke = Stroke {
                        width: 2.0,
                        ..Stroke::default()
                    };
                    pm.stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
                }
            }
            if let Some(f) = &font {
                text.draw(
                    pm,
                    f,
                    FONT_PX,
                    &e.label,
                    GUTTER as i32,
                    (top + ROW_PAD) as i32,
                    color,
                    all,
                );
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
        assert!(w > GUTTER as u32 && h > 4 * m.row_h as u32);
        let (tops, row_h) = (m.tops.clone(), m.row_h);
        let mid = |i: usize| (10.0, (tops[i] + row_h / 2.0) as f64);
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
                (Action::DockPick, true),
                (Action::DockRemove(0), true),
                (Action::DockMove(0, -1), false),
                (Action::DockMove(0, 1), true),
            ]
        );
        assert!(m.entries[1].label.contains("Arquivos"));
        // Right-clicking the dock outside an icon only offers to add.
        let m = Menu::new(
            true,
            true,
            Some(DockEntries { item: None, len: 3 }),
            &mut text,
        );
        assert_eq!(m.entries[1].action, Action::Update);
    }
}
