//! Icon lookup following the freedesktop Icon Theme Specification: the user's theme (GTK
//! settings, then GNOME's `icon-theme`), its `Inherits` chain, `hicolor`, then
//! `pixmaps`. PNG and SVG icons are rasterized at the requested size.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use tiny_skia::{Pixmap, Transform};

struct Dir {
    path: String,
    size: u32,
    min: u32,
    max: u32,
    scalable: bool,
}

struct Theme {
    /// Theme directories under every base directory.
    roots: Vec<PathBuf>,
    dirs: Vec<Dir>,
}

pub struct Icons {
    themes: Vec<Theme>,
    pixmaps: Vec<PathBuf>,
}

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// Icon theme the desktop uses.
fn theme_name() -> Option<String> {
    let from_ini = |file: PathBuf| {
        let text = std::fs::read_to_string(file).ok()?;
        text.lines().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == "gtk-icon-theme-name").then(|| v.trim().trim_matches('"').to_string())
        })
    };
    let cfg = config_home();
    cfg.as_ref()
        .and_then(|c| from_ini(c.join("gtk-3.0/settings.ini")))
        .or_else(|| {
            cfg.as_ref()
                .and_then(|c| from_ini(c.join("gtk-4.0/settings.ini")))
        })
        .or_else(|| {
            let out = std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", "icon-theme"])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            let name = String::from_utf8_lossy(&out.stdout)
                .trim()
                .trim_matches('\'')
                .to_string();
            (!name.is_empty()).then_some(name)
        })
        .filter(|n| !n.is_empty())
}

fn bases() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".icons"));
    home.into_iter()
        .chain(
            crate::apps::data_dirs()
                .into_iter()
                .map(|d| d.join("icons")),
        )
        .collect()
}

/// `index.theme`: the directories with their sizes, and the inherited themes.
fn parse_index(text: &str) -> (Vec<Dir>, Vec<String>) {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            sections.push((s.to_string(), Vec::new()));
        } else if let (Some((k, v)), Some(last)) = (line.split_once('='), sections.last_mut()) {
            last.1.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let get = |sec: &str, key: &str| {
        sections
            .iter()
            .find(|(s, _)| s == sec)
            .and_then(|(_, kv)| kv.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()))
    };
    let list = |v: Option<String>| -> Vec<String> {
        v.unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let inherits = list(get("Icon Theme", "Inherits"));
    let dirs = list(get("Icon Theme", "Directories"))
        .into_iter()
        .filter_map(|d| {
            let num = |k: &str| get(&d, k).and_then(|v| v.parse::<u32>().ok());
            let size = num("Size")?;
            let scale = num("Scale").unwrap_or(1);
            // HiDPI copies (@2x) hold the same icons drawn bigger: skip them.
            let (min, max) = (
                num("MinSize").unwrap_or(size),
                num("MaxSize").unwrap_or(size),
            );
            let scalable = get(&d, "Type").as_deref() == Some("Scalable");
            (scale == 1).then_some(Dir {
                scalable,
                min,
                max,
                size,
                path: d,
            })
        })
        .collect();
    (dirs, inherits)
}

impl Icons {
    pub fn new() -> Self {
        let bases = bases();
        let mut themes = Vec::new();
        let mut seen = HashSet::new();
        // Breadth-first over Inherits; hicolor is the fallback of every theme, so last.
        let mut queue: std::collections::VecDeque<String> = theme_name().into_iter().collect();
        let mut hicolor_done = false;
        loop {
            let name = match queue.pop_front() {
                Some(n) => n,
                None if !hicolor_done => {
                    hicolor_done = true;
                    "hicolor".into()
                }
                None => break,
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            let roots: Vec<PathBuf> = bases
                .iter()
                .map(|b| b.join(&name))
                .filter(|r| r.is_dir())
                .collect();
            let Some(text) = roots
                .iter()
                .find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok())
            else {
                continue;
            };
            let (dirs, inherits) = parse_index(&text);
            queue.extend(inherits.into_iter().filter(|i| i != "hicolor"));
            themes.push(Theme { roots, dirs });
        }
        let pixmaps = crate::apps::data_dirs()
            .into_iter()
            .map(|d| d.join("pixmaps"))
            .collect();
        Self { themes, pixmaps }
    }

    /// File for icon `name` closest to `size` pixels (smaller sizes count double).
    pub fn find(&self, name: &str, size: u32) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Path::new(name).is_file().then(|| PathBuf::from(name));
        }
        let distance = |d: &Dir| {
            if d.scalable && (d.min..=d.max).contains(&size) {
                0
            } else if d.size >= size {
                d.size - size
            } else {
                (size - d.size) * 2
            }
        };
        for theme in &self.themes {
            let mut dirs: Vec<&Dir> = theme.dirs.iter().collect();
            // Themes such as Papirus keep a monochrome toolbar version of some icons under
            // `actions`: at the same size, the full-colour one wins.
            dirs.sort_by_key(|d| (distance(d), d.path.split('/').any(|p| p == "actions")));
            for d in dirs {
                for root in &theme.roots {
                    for ext in ["png", "svg"] {
                        let f = root.join(&d.path).join(format!("{name}.{ext}"));
                        if f.is_file() {
                            return Some(f);
                        }
                    }
                }
            }
        }
        self.pixmaps.iter().find_map(|p| {
            ["png", "svg"]
                .iter()
                .map(|e| p.join(format!("{name}.{e}")))
                .find(|f| f.is_file())
        })
    }

    /// The icon as a `size` x `size` pixmap (PNGs keep their own size if it differs).
    pub fn load(&self, name: &str, size: u32) -> Option<Pixmap> {
        let path = self.find(name, size)?;
        let bytes = std::fs::read(&path).ok()?;
        if path.extension().is_some_and(|e| e == "svg") {
            rasterize_svg(&bytes, size)
        } else {
            crate::render::image::decode(&bytes)
        }
    }
}

pub fn rasterize_svg(bytes: &[u8], size: u32) -> Option<Pixmap> {
    let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
    let s = tree.size();
    let scale = size as f32 / s.width().max(s.height());
    let mut pm = Pixmap::new(size, size)?;
    let (dx, dy) = (
        (size as f32 - s.width() * scale) / 2.0,
        (size as f32 - s.height() * scale) / 2.0,
    );
    resvg::render(
        &tree,
        Transform::from_row(scale, 0.0, 0.0, scale, dx, dy),
        &mut pm.as_mut(),
    );
    Some(pm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_lists_sized_directories_and_inheritance() {
        let (dirs, inherits) = parse_index(
            "[Icon Theme]\nName=T\nInherits=breeze,hicolor\nDirectories=48x48/apps,48x48@2/apps,scalable/apps\n\
             [48x48/apps]\nSize=48\nType=Fixed\n[48x48@2/apps]\nSize=48\nScale=2\n\
             [scalable/apps]\nSize=64\nMinSize=8\nMaxSize=512\nType=Scalable\n",
        );
        assert_eq!(inherits, ["breeze", "hicolor"]);
        let summary: Vec<_> = dirs
            .iter()
            .map(|d| (d.path.as_str(), d.size, d.scalable, d.max))
            .collect();
        assert_eq!(
            summary,
            [
                ("48x48/apps", 48, false, 48),
                ("scalable/apps", 64, true, 512)
            ]
        );
    }

    #[test]
    fn full_colour_icons_win_over_toolbar_ones() {
        let root = std::env::temp_dir().join(format!("karamba-icons-{}", std::process::id()));
        for d in ["24/actions", "24/apps"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
            std::fs::write(root.join(d).join("off.svg"), "").unwrap();
        }
        let (dirs, _) = parse_index(
            "[Icon Theme]\nDirectories=24/actions,24/apps\n[24/actions]\nSize=24\n[24/apps]\nSize=24\n",
        );
        let icons = Icons {
            themes: vec![Theme {
                roots: vec![root.clone()],
                dirs,
            }],
            pixmaps: Vec::new(),
        };
        let found = icons.find("off", 26);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, Some(root.join("24/apps/off.svg")));
    }

    #[test]
    fn rasterizes_svg_centered_at_requested_size() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="red"/></svg>"#;
        let pm = rasterize_svg(svg, 40).unwrap();
        assert_eq!((pm.width(), pm.height()), (40, 40));
        // 40x20 band centred vertically: transparent above, red in the middle.
        let px = |x: u32, y: u32| pm.pixel(x, y).unwrap();
        assert_eq!(px(20, 5).alpha(), 0);
        assert_eq!((px(20, 20).red(), px(20, 20).alpha()), (255, 255));
    }
}
