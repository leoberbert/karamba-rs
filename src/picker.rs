//! "Add Application…" popup of a dock: categories on the left, the installed applications
//! not yet in the dock on the right (with their icons), scrolled with the mouse wheel.

use std::collections::HashMap;

use tiny_skia::Pixmap;

use crate::apps::App;
use crate::icons::Icons;
use crate::menu::style::*;
use crate::menu::{ALL, Action, Key, Press, fill_round, icon, panel};
use crate::render::text::{ClipRect, TextRenderer};
use crate::theme::Color;
use crate::zoom::RectF;

pub const SIZE: (u32, u32) = (520, 440);
const CAT_W: f32 = 170.0;
const TITLE_H: f32 = 46.0;
const ROW_H: f32 = 40.0;
const ICON: u32 = 28;
const PAD: f32 = 8.0;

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
    /// Search text; matches names and desktop IDs anywhere, ignoring case.
    query: String,
    /// Row Enter adds (index into `shown`), moved with the arrow keys.
    selected: usize,
    /// Blinking caret phase.
    caret_on: bool,
    icons: Icons,
    cache: HashMap<String, Option<Pixmap>>,
}

fn rows_visible() -> usize {
    ((SIZE.1 as f32 - TITLE_H - PAD) / ROW_H) as usize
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
            portuguese: crate::menu::portuguese(),
            query: String::new(),
            selected: 0,
            caret_on: true,
            icons: Icons::new(),
            cache: HashMap::new(),
        };
        p.select(0);
        p
    }

    fn select(&mut self, category: usize) {
        self.category = category;
        self.refilter();
    }

    fn refilter(&mut self) {
        self.scroll = 0;
        self.selected = 0;
        let cats = CATEGORIES[self.category].2;
        let q = self.query.to_lowercase();
        self.shown = (0..self.apps.len())
            .filter(|&i| {
                let a = &self.apps[i];
                (cats.is_empty() || a.categories.iter().any(|c| cats.contains(&c.as_str())))
                    && (q.is_empty()
                        || a.name.to_lowercase().contains(&q)
                        || a.id.to_lowercase().contains(&q))
            })
            .collect();
    }

    /// Typing searches (in every category); arrows choose, Enter adds, Escape clears the
    /// search or closes. `None` for keys that change nothing.
    /// Flips the caret; called every `CARET_BLINK`.
    pub fn blink(&mut self) {
        self.caret_on = !self.caret_on;
    }

    pub fn key(&mut self, key: &Key) -> Option<Press> {
        // Typing shows the caret steadily until the next blink.
        self.caret_on = true;
        match key {
            Key::Char(c) if !c.is_control() => {
                if self.query.is_empty() {
                    self.category = 0;
                }
                self.query.push(*c);
                self.refilter();
            }
            Key::Char(_) => return None,
            Key::Backspace => {
                self.query.pop()?;
                self.refilter();
            }
            Key::Escape if self.query.is_empty() => return Some(Press::Close(None)),
            Key::Escape => {
                self.query.clear();
                self.refilter();
            }
            Key::Enter => {
                let i = *self.shown.get(self.selected)?;
                return Some(Press::Close(Some(Action::DockAdd(self.apps[i].id.clone()))));
            }
            Key::Up | Key::Down => {
                let last = self.shown.len().checked_sub(1)?;
                self.selected = if *key == Key::Up {
                    self.selected.saturating_sub(1)
                } else {
                    (self.selected + 1).min(last)
                };
                let visible = rows_visible();
                if self.selected < self.scroll {
                    self.scroll = self.selected;
                } else if self.selected >= self.scroll + visible {
                    self.scroll = self.selected + 1 - visible;
                }
            }
        }
        Some(Press::Stay)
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
        panel(pm);
        // Category column, slightly lighter than the panel.
        let side = RectF {
            x: PAD,
            y: TITLE_H,
            w: CAT_W - PAD - 4.0,
            h: h - TITLE_H - PAD,
        };
        fill_round(pm, side, ROW_RADIUS + 3.0, palette().hover);
        let Some(font) = text.font("Sans", false) else {
            return;
        };
        let (_, line_h) = text.line_metrics(&font, FONT_PX);
        let middle = |top: f32, height: f32| (top + (height - line_h as f32) / 2.0).round() as i32;
        // Search field.
        let field = RectF {
            x: PAD,
            y: PAD,
            w: w - 2.0 * PAD,
            h: TITLE_H - PAD - 6.0,
        };
        fill_round(pm, field, ROW_RADIUS + 2.0, palette().hover);
        let text_x = (PAD + 14.0) as i32;
        let text_y = middle(field.y, field.h);
        if self.query.is_empty() {
            let hint = if self.portuguese {
                "Digite para buscar um aplicativo…"
            } else {
                "Type to search applications…"
            };
            text.draw(
                pm,
                &font,
                FONT_PX,
                hint,
                text_x,
                text_y,
                palette().muted,
                ALL,
            );
        } else {
            text.draw(
                pm,
                &font,
                FONT_PX,
                &self.query,
                text_x,
                text_y,
                palette().text,
                ALL,
            );
        }
        // Caret after the text.
        let caret_x = text_x as f32 + text.width(&font, FONT_PX, &self.query) as f32 + 1.0;
        let caret = RectF {
            x: caret_x,
            y: text_y as f32,
            w: 1.5,
            h: line_h as f32,
        };
        if self.caret_on {
            fill_round(pm, caret, 0.0, palette().accent);
        }

        for (i, (en, pt, _)) in CATEGORIES.iter().enumerate() {
            let top = TITLE_H + i as f32 * ROW_H;
            let selected = i == self.category;
            let hovered = self.hovered == Some(Hit::Category(i));
            let row = RectF {
                x: PAD + 4.0,
                y: top + 4.0,
                w: CAT_W - PAD - 12.0,
                h: ROW_H - 8.0,
            };
            if selected {
                fill_round(pm, row, ROW_RADIUS, palette().accent);
            } else if hovered {
                fill_round(pm, row, ROW_RADIUS, palette().hover);
            }
            let color = if selected {
                Color::WHITE
            } else {
                palette().text
            };
            let label = if self.portuguese { pt } else { en };
            text.draw(
                pm,
                &font,
                FONT_PX,
                label,
                (PAD + 16.0) as i32,
                middle(top, ROW_H),
                color,
                ALL,
            );
        }

        let clip = ClipRect {
            x0: CAT_W as i32,
            y0: TITLE_H as i32,
            x1: SIZE.0 as i32 - 12,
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
                palette().muted,
                clip,
            );
            return;
        }
        for row in 0..rows_visible() {
            let Some(&i) = self.shown.get(self.scroll + row) else {
                break;
            };
            let top = TITLE_H + row as f32 * ROW_H;
            let r = RectF {
                x: CAT_W + 2.0,
                y: top + 2.0,
                w: w - CAT_W - 20.0,
                h: ROW_H - 4.0,
            };
            // The pointer's row in the accent colour; the keyboard's (what Enter adds)
            // softly while searching.
            if self.hovered == Some(Hit::Row(row)) {
                fill_round(pm, r, ROW_RADIUS, palette().accent);
            } else if self.scroll + row == self.selected && !self.query.is_empty() {
                fill_round(pm, r, ROW_RADIUS, palette().hover);
            }
            let app = &self.apps[i];
            let icons = &self.icons;
            let img = self.cache.entry(app.id.clone()).or_insert_with(|| {
                app.icon
                    .as_deref()
                    .and_then(|n| icons.load(n, ICON))
                    .or_else(|| icons.load("application-x-executable", ICON))
            });
            if let Some(img) = img {
                icon(
                    pm,
                    img,
                    CAT_W + 12.0,
                    top + (ROW_H - ICON as f32) / 2.0,
                    ICON as f32,
                    false,
                );
            }
            let x = (CAT_W + 12.0 + ICON as f32 + 12.0) as i32;
            text.draw(
                pm,
                &font,
                FONT_PX,
                &app.name,
                x,
                middle(top, ROW_H),
                if self.hovered == Some(Hit::Row(row)) {
                    Color::WHITE
                } else {
                    palette().text
                },
                clip,
            );
        }
        // Scroll position.
        let total = self.shown.len();
        let visible = rows_visible();
        if total > visible {
            let track = h - TITLE_H - 2.0 * PAD;
            let bar = (track * visible as f32 / total as f32).max(24.0);
            let y = TITLE_H + PAD + (track - bar) * self.scroll as f32 / (total - visible) as f32;
            fill_round(
                pm,
                RectF {
                    x: w - 10.0,
                    y,
                    w: 4.0,
                    h: bar,
                },
                2.0,
                palette().muted,
            );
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

    #[test]
    fn typing_searches_all_categories_and_enter_adds_the_chosen_row() {
        let mut apps = vec![
            app("org.mozilla.firefox.desktop", &["Network"]),
            app("org.gnome.Firefox-Dev.desktop", &["Development"]),
            app("kitty.desktop", &["System"]),
        ];
        apps[0].name = "Firefox".into();
        let mut p = Picker::new(apps, &[]);
        p.select(7); // System: typing must search everything.
        for c in "FIRE".chars() {
            assert_eq!(p.key(&Key::Char(c)), Some(Press::Stay));
        }
        assert_eq!(p.category, 0);
        assert_eq!(p.shown.len(), 2);
        p.key(&Key::Down);
        p.key(&Key::Down); // stays on the last match
        assert_eq!(
            p.key(&Key::Enter),
            Some(Press::Close(Some(Action::DockAdd(
                "org.gnome.Firefox-Dev.desktop".into()
            ))))
        );
        // Escape clears the search first, then closes.
        p.key(&Key::Char('x'));
        assert!(p.shown.is_empty());
        assert_eq!(p.key(&Key::Enter), None);
        assert_eq!(p.key(&Key::Escape), Some(Press::Stay));
        assert_eq!(p.shown.len(), 3);
        assert_eq!(p.key(&Key::Backspace), None);
        assert_eq!(p.key(&Key::Escape), Some(Press::Close(None)));
    }
}
