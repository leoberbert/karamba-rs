//! DOCK extension: which installed applications a dock shows, and its geometry.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::apps::App;
use crate::theme::DockDef;

/// A built dock: the applications shown and their icon meters.
pub struct Dock {
    pub apps: Vec<App>,
    pub meters: Vec<usize>,
    /// Vertical extent (top, height) of the panel, which a bar must reserve too.
    pub panel: Option<(i32, i32)>,
    /// Panel/shelf meters, which the menu can fade out ("Transparent Dock").
    pub background: Vec<usize>,
    pub transparent: bool,
    /// Current opacity of the background, eased towards 0 or 1.
    pub opacity: f32,
    pub icon_size: i32,
    /// Size of the widget with the largest icons the menu offers (bottom bars).
    pub max_size: Option<(i32, i32)>,
    /// Bottom docks: distance added to the theme's gap to the edge, and its minimum.
    pub offset: Option<(i32, i32)>,
    /// Auto-hide: slides below the screen edge when unused.
    pub autohide: bool,
    /// Intellihide: hides only while a window covers the dock.
    pub smart: bool,
    pub covered: bool,
    /// Target of the slide, and how far it got (0 shown, 1 hidden).
    pub hidden: bool,
    pub hide: f32,
    /// Top of the visible dock (panel or icons): how far it slides.
    pub top: i32,
}

/// Icon sizes offered by the menu.
pub const ICON_MIN: i32 = 24;
pub const ICON_MAX: i32 = 96;
pub const ICON_STEP: i32 = 8;
/// Highest "Distance From Edge" (px) and its step in the menu.
pub const OFFSET_MAX: i32 = 400;
pub const OFFSET_STEP: i32 = 2;

/// Room above the icons of a bottom bar: magnified icons and their label.
pub fn headroom(def: &DockDef) -> i32 {
    let pad = def.panel.as_ref().map_or(0, |p| p.padding);
    ((def.icon_size as f32 * (def.zoom - 1.0)).ceil() as i32 + 34).max(pad + 2)
}

/// Duration of the background fade.
pub const FADE_MS: f32 = 260.0;
/// Duration of the auto-hide slide.
pub const SLIDE_MS: f32 = 240.0;
/// Height of the strip at the screen edge that brings a hidden dock back.
pub const REVEAL_STRIP: i32 = 4;

/// The panel behind the icons: rounded, translucent, with a faint light edge.
pub fn panel_pixmap(p: &crate::theme::DockPanel, w: u32, h: u32) -> Option<Pixmap> {
    use crate::zoom::RectF;
    let mut pm = Pixmap::new(w, h)?;
    let edge = crate::theme::Color {
        r: 255,
        g: 255,
        b: 255,
        a: 30,
    };
    let r = p.radius as f32;
    let (w, h) = (w as f32, h as f32);
    crate::menu::fill_round(
        &mut pm,
        RectF {
            x: 0.0,
            y: 0.0,
            w,
            h,
        },
        r,
        edge,
    );
    if let Some(path) = crate::render::rounded_rect(
        RectF {
            x: 1.0,
            y: 1.0,
            w: w - 2.0,
            h: h - 2.0,
        },
        (r - 1.0).max(0.0),
    ) {
        let mut paint = crate::menu::paint(p.color);
        paint.blend_mode = tiny_skia::BlendMode::Source;
        pm.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    Some(pm)
}

/// The installed application a candidate names: a desktop ID (`.desktop` optional, any
/// case) or, failing that, the program its Exec line runs (`thunar`, `firefox`).
pub fn find<'a>(apps: &'a [App], candidate: &str) -> Option<&'a App> {
    let want = candidate.trim_end_matches(".desktop").to_lowercase();
    let id = |a: &App| a.id.trim_end_matches(".desktop").to_lowercase();
    apps.iter().find(|a| id(a) == want).or_else(|| {
        apps.iter().find(|a| {
            a.exec
                .split_whitespace()
                .next()
                .and_then(|p| p.trim_matches('"').rsplit('/').next())
                .is_some_and(|p| p.eq_ignore_ascii_case(&want))
        })
    })
}

/// Applications in the dock: the user's saved list when there is one, otherwise the first
/// installed candidate of each DOCKAPP slot. Missing and repeated entries are dropped.
pub fn resolve(def: &DockDef, saved: Option<&[String]>, apps: &[App]) -> Vec<App> {
    let mut out: Vec<App> = Vec::new();
    let mut push = |a: &App| {
        if !out.iter().any(|o| o.id == a.id) {
            out.push(a.clone());
        }
    };
    match saved {
        Some(ids) => ids.iter().filter_map(|i| find(apps, i)).for_each(&mut push),
        None => def
            .slots
            .iter()
            .filter_map(|slot| slot.iter().find_map(|c| find(apps, c)))
            .for_each(&mut push),
    }
    out
}

/// Room past each end of the shelf for an end icon at full magnification (half its
/// growth), like Noctalia's `dockHoverZoomMainPad`; otherwise it would be cut off.
pub fn end_pad(def: &DockDef) -> i32 {
    ((def.icon_size as f32 * (def.zoom - 1.0)) / 2.0).ceil() as i32
}

/// Widget width for `n` icons: the margin (X) and the zoom room on both sides; an empty
/// dock keeps room for one icon so it can still be right-clicked.
pub fn width(def: &DockDef, n: usize) -> i32 {
    let n = n.max(1) as i32;
    2 * (def.x + end_pad(def)) + n * def.icon_size + (n - 1) * def.spacing
}

/// Left edge of icon `k`.
pub fn icon_x(def: &DockDef, k: usize) -> i32 {
    end_pad(def) + def.x + k as i32 * (def.icon_size + def.spacing)
}

/// Stretches a shelf image to `width`: its ends (half its height each) keep their shape,
/// the middle column is repeated.
pub fn stretch_shelf(img: &Pixmap, width: u32) -> Option<Pixmap> {
    let (w, h) = (img.width(), img.height());
    let cap = (h / 2).min(w / 2).min(width / 2);
    let mut out = Pixmap::new(width, h)?;
    let paint = PixmapPaint::default();
    let mut part = |sx: u32, sw: u32, dx: f32, dw: f32| {
        let Some(piece) = img.clone_rect(tiny_skia::IntRect::from_xywh(sx as i32, 0, sw, h)?)
        else {
            return Some(());
        };
        let t = Transform::from_row(dw / sw as f32, 0.0, 0.0, 1.0, dx, 0.0);
        out.draw_pixmap(0, 0, piece.as_ref(), &paint, t, None);
        Some(())
    };
    part(0, cap, 0.0, cap as f32)?;
    part(
        cap,
        (w - 2 * cap).max(1),
        cap as f32,
        (width - 2 * cap) as f32,
    )?;
    part(w - cap, cap, (width - cap) as f32, cap as f32)?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, exec: &str) -> App {
        App {
            id: id.into(),
            name: id.into(),
            icon: None,
            exec: exec.into(),
            terminal: false,
            categories: Vec::new(),
        }
    }

    fn def(slots: &[&[&str]]) -> DockDef {
        DockDef {
            x: 10,
            y: 80,
            icon_size: 64,
            spacing: 12,
            zoom: 1.8,
            shelf: None,
            shelf_y: 100,
            transparent: false,
            panel: None,
            slots: slots
                .iter()
                .map(|s| s.iter().map(|c| c.to_string()).collect())
                .collect(),
        }
    }

    #[test]
    fn slots_take_the_first_installed_candidate() {
        let apps = [
            app("org.gnome.Nautilus.desktop", "nautilus --new-window"),
            app("kitty.desktop", "kitty"),
            app("firefox.desktop", "/usr/lib/firefox/firefox"),
        ];
        let d = def(&[
            &["thunar", "org.gnome.Nautilus"],
            &["xfce4-terminal", "KITTY.desktop"],
            &["chromium"],
            &["firefox"],
            &["nautilus"],
        ]);
        let ids: Vec<_> = resolve(&d, None, &apps).into_iter().map(|a| a.id).collect();
        // No chromium; the last slot repeats Nautilus (matched by its program).
        assert_eq!(
            ids,
            [
                "org.gnome.Nautilus.desktop",
                "kitty.desktop",
                "firefox.desktop"
            ]
        );

        let saved = [
            "firefox.desktop".to_string(),
            "gone.desktop".into(),
            "kitty".into(),
        ];
        let ids: Vec<_> = resolve(&d, Some(&saved), &apps)
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(ids, ["firefox.desktop", "kitty.desktop"]);
    }

    #[test]
    fn width_and_positions_follow_the_icon_count() {
        let d = def(&[]);
        // 64 px at 1.8x grows 51.2 px: 26 px of room at each end.
        assert_eq!(end_pad(&d), 26);
        assert_eq!(width(&d, 3), 2 * (10 + 26) + 3 * 64 + 2 * 12);
        assert_eq!(width(&d, 0), 2 * (10 + 26) + 64);
        assert_eq!(icon_x(&d, 2), 26 + 10 + 2 * 76);
        let flat = DockDef {
            zoom: 1.0,
            ..def(&[])
        };
        assert_eq!((end_pad(&flat), icon_x(&flat, 0)), (0, 10));
    }

    #[test]
    fn shelf_keeps_its_ends_when_stretched() {
        let mut img = Pixmap::new(20, 10).unwrap();
        img.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        // Mark the left end red.
        img.fill_rect(
            tiny_skia::Rect::from_xywh(0.0, 0.0, 2.0, 10.0).unwrap(),
            &{
                let mut p = tiny_skia::Paint::default();
                p.set_color_rgba8(255, 0, 0, 255);
                p
            },
            Transform::identity(),
            None,
        );
        let s = stretch_shelf(&img, 200).unwrap();
        assert_eq!((s.width(), s.height()), (200, 10));
        assert_eq!(s.pixel(1, 5).unwrap().red(), 255);
        assert_eq!(s.pixel(100, 5).unwrap().blue(), 255);
        assert_eq!(s.pixel(199, 5).unwrap().blue(), 255);
    }
}
