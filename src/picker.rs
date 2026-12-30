//! "Add Application…" popup of a dock: categories on the left, the installed applications
//! not yet in the dock on the right (with their icons), scrolled with the mouse wheel.

use std::collections::HashMap;

use tiny_skia::{Paint, Pixmap, PixmapPaint, Rect, Transform};

use crate::apps::App;
use crate::icons::Icons;
use crate::menu::{Action, Press};
use crate::render::text::{ClipRect, TextRenderer};
use crate::theme::Color;

pub const SIZE: (u32, u32) = (500, 420);
const CAT_W: f32 = 160.0;
const TITLE_H: f32 = 34.0;
const ROW_H: f32 = 36.0;
const ICON: u32 = 24;
const FONT_PX: f32 = 13.0;

const BG: Color = Color::rgb(246, 246, 246);
const SIDE: Color = Color::rgb(232, 232, 232);
const BORDER: Color = Color::rgb(160, 160, 160);
const FG: Color = Color::rgb(30, 30, 30);
const MUTED: Color = Color::rgb(120, 120, 120);
const HIGHLIGHT: Color = Color::rgb(67, 141, 214);

/// (English, Portuguese, freedesktop main categories); the first one lists everything.
const CATEGORIES: [(&str, &str, &[&str]); 9] = [
    ("All", "Todos", &[]),
    (
        "Internet",
        "Internet",
        &["Network", "WebBrowser", "Email", "Chat"],
    ),
    (
        "Multimedia",
        "Multimídia",
        &["AudioVideo", "Audio", "Video"],
    ),
    ("Graphics", "Gráficos", &["Graphics"]),
    ("Office", "Escritório", &["Office"]),
    ("Development", "Desenvolvimento", &["Development"]),
    ("Games", "Jogos", &["Game"]),
    ("System", "Sistema", &["System", "Settings"]),
    ("Utilities", "Utilitários", &["Utility", "Accessories"]),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Category(usize),
    /// Row on screen (after scrolling).
    Row(usize),
}

pub struct Picker {
    apps: Vec<App>,
    category: usize,
    /// Indices into `apps` shown for the category.
    shown: Vec<usize>,
    scroll: usize,
    hovered: Option<Hit>,
    portuguese: bool,
    icons: Icons,
    cache: HashMap<String, Option<Pixmap>>,
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a));
    p
}

fn fill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        pm.fill_rect(r, &paint(c), Transform::identity(), None);
    }
}

fn rows_visible() -> usize {
    ((SIZE.1 as f32 - TITLE_H) / ROW_H) as usize
}

impl Picker {
    /// `installed` minus the applications already in the dock (`present` IDs).
    pub fn new(installed: Vec<App>, present: &[String]) -> Self {
        let apps: Vec<App> = installed
            .into_iter()
            .filter(|a| !present.contains(&a.id))
            .collect();
        let mut p = Self {
            shown: (0..apps.len()).collect(),
            apps,
            category: 0,
            scroll: 0,
            hovered: None,
            portuguese: crate::sensors::time::portuguese(),
            icons: Icons::new(),
            cache: HashMap::new(),
        };
        p.select(0);
        p
    }

    fn select(&mut self, category: usize) {
        self.category = category;
        self.scroll = 0;
        let cats = CATEGORIES[category].2;
        self.shown = (0..self.apps.len())
            .filter(|&i| {
                cats.is_empty()
                    || self.apps[i]
                        .categories
                        .iter()
                        .any(|c| cats.contains(&c.as_str()))
            })
            .collect();
    }

    fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        let (x, y) = (x as f32, y as f32);
        if x < 0.0 || y < 0.0 || x >= SIZE.0 as f32 || y >= SIZE.1 as f32 || y < TITLE_H {
            return None;
        }
        let row = ((y - TITLE_H) / ROW_H) as usize;
        if x < CAT_W {
            (row < CATEGORIES.len()).then_some(Hit::Category(row))
        } else {
            (self.scroll + row < self.shown.len()).then_some(Hit::Row(row))
        }
    }

    pub fn hover(&mut self, at: Option<(f64, f64)>) -> bool {
        let h = at.and_then(|(x, y)| self.hit(x, y));
        let changed = h != self.hovered;
        self.hovered = h;
        changed
    }

    pub fn press(&mut self, x: f64, y: f64) -> Press {
        match self.hit(x, y) {
            Some(Hit::Category(c)) => {
                self.select(c);
                Press::Stay
            }
            Some(Hit::Row(r)) => {
                let app = &self.apps[self.shown[self.scroll + r]];
                Press::Close(Some(Action::DockAdd(app.id.clone())))
            }
            None if x >= 0.0 && y >= 0.0 && x < SIZE.0 as f64 && y < SIZE.1 as f64 => Press::Stay,
            None => Press::Close(None),
        }
    }

    /// Wheel: positive `rows` scrolls down. Returns whether the list moved.
    pub fn scroll(&mut self, rows: i32) -> bool {
        let max = self.shown.len().saturating_sub(rows_visible());
        let next = (self.scroll as i64 + i64::from(rows)).clamp(0, max as i64) as usize;
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    pub fn draw(&mut self, pm: &mut Pixmap, text: &mut TextRenderer) {
        let (w, h) = (SIZE.0 as f32, SIZE.1 as f32);
        pm.fill(tiny_skia::Color::from_rgba8(
            BORDER.r, BORDER.g, BORDER.b, 255,
        ));
        fill(pm, 1.0, 1.0, w - 2.0, h - 2.0, BG);
        fill(pm, 1.0, TITLE_H, CAT_W - 1.0, h - TITLE_H - 1.0, SIDE);
        fill(pm, 1.0, TITLE_H - 1.0, w - 2.0, 1.0, BORDER);
        let Some(font) = text.font("Sans", false) else {
            return;
        };
        let all = ClipRect {
            x0: i32::MIN,
            y0: i32::MIN,
            x1: i32::MAX,
            y1: i32::MAX,
        };
        let (_, line_h) = text.line_metrics(&font, FONT_PX);
        let middle = |top: f32, height: f32| (top + (height - line_h as f32) / 2.0) as i32;
        let title = if self.portuguese {
            "Adicionar aplicativo à dock"
        } else {
            "Add Application to Dock"
        };
        text.draw(pm, &font, FONT_PX, title, 12, middle(0.0, TITLE_H), FG, all);

        for (i, (en, pt, _)) in CATEGORIES.iter().enumerate() {
            let top = TITLE_H + i as f32 * ROW_H;
            let selected = i == self.category;
            let hovered = self.hovered == Some(Hit::Category(i));
            if selected || hovered {
                fill(pm, 2.0, top + 2.0, CAT_W - 4.0, ROW_H - 4.0, HIGHLIGHT);
            }
            let color = if selected || hovered {
                Color::WHITE
            } else {
                FG
            };
            let label = if self.portuguese { pt } else { en };
            text.draw(
                pm,
                &font,
                FONT_PX,
                label,
                12,
                middle(top, ROW_H),
                color,
                all,
            );
        }

        let clip = ClipRect {
            x0: CAT_W as i32,
            y0: TITLE_H as i32,
            x1: SIZE.0 as i32 - 1,
            y1: SIZE.1 as i32 - 1,
        };
        if self.shown.is_empty() {
            let msg = if self.portuguese {
                "Nenhum aplicativo para adicionar"
            } else {
                "No application to add"
            };
            text.draw(
                pm,
                &font,
                FONT_PX,
                msg,
                CAT_W as i32 + 14,
                middle(TITLE_H, ROW_H),
                MUTED,
                clip,
            );
            return;
        }
        for row in 0..rows_visible() {
            let Some(&i) = self.shown.get(self.scroll + row) else {
                break;
            };
            let top = TITLE_H + row as f32 * ROW_H;
            let hovered = self.hovered == Some(Hit::Row(row));
            if hovered {
                fill(
                    pm,
                    CAT_W + 2.0,
                    top + 2.0,
                    w - CAT_W - 4.0,
                    ROW_H - 4.0,
                    HIGHLIGHT,
                );
            }
            let app = &self.apps[i];
            let icons = &self.icons;
            let icon = self.cache.entry(app.id.clone()).or_insert_with(|| {
                app.icon
                    .as_deref()
                    .and_then(|n| icons.load(n, ICON))
                    .or_else(|| icons.load("application-x-executable", ICON))
            });
            if let Some(img) = icon {
                let s = ICON as f32 / img.width().max(img.height()) as f32;
                let t = Transform::from_row(
                    s,
                    0.0,
                    0.0,
                    s,
                    CAT_W + 12.0,
                    top + (ROW_H - ICON as f32) / 2.0,
                );
                let quality = PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bicubic,
                    ..PixmapPaint::default()
                };
                pm.draw_pixmap(0, 0, img.as_ref(), &quality, t, None);
            }
            let color = if hovered { Color::WHITE } else { FG };
            let x = (CAT_W + 12.0 + ICON as f32 + 10.0) as i32;
            text.draw(
                pm,
                &font,
                FONT_PX,
                &app.name,
                x,
                middle(top, ROW_H),
                color,
                clip,
            );
        }
        // Scroll position.
        let total = self.shown.len();
        let visible = rows_visible();
        if total > visible {
            let track = h - TITLE_H - 8.0;
            let bar = (track * visible as f32 / total as f32).max(20.0);
            let y = TITLE_H + 4.0 + (track - bar) * self.scroll as f32 / (total - visible) as f32;
            fill(pm, w - 7.0, y, 4.0, bar, BORDER);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, cats: &[&str]) -> App {
        App {
            id: id.into(),
            name: id.into(),
            icon: None,
            exec: "true".into(),
            terminal: false,
            categories: cats.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn filters_categories_skips_present_apps_and_scrolls() {
        let mut apps: Vec<App> = (0..30)
            .map(|i| app(&format!("u{i:02}.desktop"), &["Utility"]))
            .collect();
        apps.push(app("firefox.desktop", &["Network", "WebBrowser"]));
        apps.push(app("kitty.desktop", &["System", "TerminalEmulator"]));
        let mut p = Picker::new(apps, &["kitty.desktop".to_string()]);
        assert_eq!(p.shown.len(), 31);
        let row_y = |r: usize| (TITLE_H + (r as f32 + 0.5) * ROW_H) as f64;
        // Internet category, then its only application.
        assert_eq!(p.press(20.0, row_y(1)), Press::Stay);
        assert_eq!(
            p.press(CAT_W as f64 + 50.0, row_y(0)),
            Press::Close(Some(Action::DockAdd("firefox.desktop".into())))
        );
        // System lists nothing: kitty is already in the dock.
        p.press(20.0, row_y(7));
        assert!(p.shown.is_empty());
        p.press(20.0, row_y(0));
        assert!(p.scroll(3));
        assert_eq!(
            p.press(CAT_W as f64 + 50.0, row_y(0)),
            Press::Close(Some(Action::DockAdd("u03.desktop".into())))
        );
        assert!(p.scroll(100));
        assert_eq!(p.scroll, 31 - rows_visible());
        assert!(!p.scroll(1));
        assert_eq!(p.press(-1.0, 10.0), Press::Close(None));
    }
}
