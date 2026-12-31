//! Per-theme state written by `Karamba::writeConfigData` in `~/.superkaramba/<theme>.rc`:
//! `[internal] lockedPosition` and `[theme] widgetPosX/Y`, kept under
//! `$XDG_CONFIG_HOME/karamba-rs/`. Positions are relative to the output's top-left corner.

use std::path::PathBuf;

use crate::widget::Widget;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Saved {
    pub pos: Option<(i32, i32)>,
    pub locked: Option<bool>,
    /// Dock drawn without its panel or shelf (menu "Transparent Dock").
    pub transparent: Option<bool>,
    /// Dock icon size (px) chosen in the menu.
    pub icon_size: Option<i32>,
    /// Dock slides away when unused (menu "Auto-hide").
    pub hide: DockHide,
    /// Extra distance (px) between a bottom dock and the screen edge, negative moves
    /// it down (menu "Distance From Edge").
    pub offset: Option<i32>,
}

/// How a dock gets out of the way (menu "Auto-hide" / "Hide Under Windows").
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum DockHide {
    #[default]
    Off,
    /// Slides away when unused, comes back at the screen edge.
    Auto,
    /// Intellihide: also stays while no window covers it.
    Smart,
}

fn config_file(id: &str, ext: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("karamba-rs").join(format!("{id}.{ext}")))
}

fn file(id: &str) -> Option<PathBuf> {
    config_file(id, "rc")
}

/// Applications the user put in a DOCK (`<theme>.dock`, one desktop ID per line); `None`
/// until the dock is first edited, when the theme's DOCKAPP slots apply.
pub fn dock_apps(id: &str) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(config_file(id, "dock")?).ok()?;
    Some(
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_string)
            .collect(),
    )
}

pub fn save_dock_apps(id: &str, apps: &[String]) {
    let Some(path) = config_file(id, "dock") else {
        return;
    };
    let mut text = String::from("# Aplicativos da dock (IDs de arquivos .desktop), em ordem.\n");
    for a in apps {
        text.push_str(a);
        text.push('\n');
    }
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, text));
    if let Err(e) = result {
        eprintln!("karamba-rs: cannot save {}: {e}", path.display());
    }
}

pub fn parse(text: &str) -> Saved {
    let mut section = "";
    let (mut x, mut y): (Option<i32>, Option<i32>) = (None, None);
    let mut locked = None;
    let mut transparent = None;
    let mut hide = DockHide::Off;
    let mut icon_size = None;
    let mut offset = None;
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s;
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match (section, k.trim()) {
            ("theme", "widgetPosX") => x = v.trim().parse().ok(),
            ("theme", "widgetPosY") => y = v.trim().parse().ok(),
            ("internal", "lockedPosition") => locked = Some(v.trim() == "true"),
            ("internal", "dockTransparent") => transparent = Some(v.trim() == "true"),
            ("internal", "dockIconSize") => icon_size = v.trim().parse().ok(),
            ("internal", "dockOffset") => offset = v.trim().parse().ok(),
            ("internal", "dockAutoHide") => {
                hide = match v.trim() {
                    "true" => DockHide::Auto,
                    "smart" => DockHide::Smart,
                    _ => DockHide::Off,
                }
            }
            _ => {}
        }
    }
    Saved {
        pos: x.zip(y).map(|(x, y)| (x.max(0), y.max(0))),
        locked,
        transparent,
        icon_size,
        hide,
        offset,
    }
}

fn serialize(s: &Saved) -> String {
    let mut out = String::new();
    if s.locked.is_some()
        || s.transparent.is_some()
        || s.icon_size.is_some()
        || s.hide != DockHide::Off
        || s.offset.is_some()
    {
        out.push_str("[internal]\n");
    }
    if let Some(l) = s.locked {
        out.push_str(&format!("lockedPosition={l}\n"));
    }
    if let Some(v) = s.transparent {
        out.push_str(&format!("dockTransparent={v}\n"));
    }
    if let Some(v) = s.icon_size {
        out.push_str(&format!("dockIconSize={v}\n"));
    }
    if let Some(v) = s.offset {
        out.push_str(&format!("dockOffset={v}\n"));
    }
    match s.hide {
        DockHide::Off => {}
        DockHide::Auto => out.push_str("dockAutoHide=true\n"),
        DockHide::Smart => out.push_str("dockAutoHide=smart\n"),
    }
    if let Some((x, y)) = s.pos {
        out.push_str(&format!("[theme]\nwidgetPosX={x}\nwidgetPosY={y}\n"));
    }
    out
}

pub fn load(id: &str) -> Saved {
    file(id)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| parse(&t))
        .unwrap_or_default()
}

/// Position from a previous drag; bars always sit where the theme puts them.
pub fn for_widget(widget: &Widget) -> Option<(i32, i32)> {
    if widget.window.is_bar() {
        None
    } else {
        load(&widget.id).pos
    }
}

fn update(id: &str, change: impl FnOnce(&mut Saved)) {
    let Some(path) = file(id) else { return };
    let mut s = load(id);
    change(&mut s);
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, serialize(&s)));
    if let Err(e) = result {
        eprintln!("karamba-rs: cannot save {}: {e}", path.display());
    }
}

pub fn save(id: &str, x: i32, y: i32) {
    update(id, |s| s.pos = Some((x, y)));
}

pub fn save_locked(id: &str, locked: bool) {
    update(id, |s| s.locked = Some(locked));
}

pub fn save_icon_size(id: &str, px: i32) {
    update(id, |s| s.icon_size = Some(px));
}

pub fn save_offset(id: &str, px: i32) {
    update(id, |s| s.offset = Some(px));
}

pub fn save_hide(id: &str, hide: DockHide) {
    update(id, |s| s.hide = hide);
}

pub fn save_transparent(id: &str, transparent: bool) {
    update(id, |s| s.transparent = Some(transparent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_round_trips_both_sections() {
        let s = parse(
            "[internal]\nwidgetPosX=1\nlockedPosition=true\ndockTransparent=true\ndockIconSize=48\ndockAutoHide=smart\ndockOffset=-6\n[theme]\nwidgetPosX=10\nwidgetPosY=-3\n",
        );
        assert_eq!(
            s,
            Saved {
                pos: Some((10, 0)),
                locked: Some(true),
                transparent: Some(true),
                icon_size: Some(48),
                hide: DockHide::Smart,
                offset: Some(-6),
            }
        );
        assert_eq!(parse(&serialize(&s)), s);
        assert_eq!(parse("[theme]\nwidgetPosX=10\n"), Saved::default());
    }
}
