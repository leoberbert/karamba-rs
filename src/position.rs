//! Widget positions, stored like `~/.superkaramba/<theme>.rc` (`[theme] widgetPosX/Y`)
//! under `$XDG_CONFIG_HOME/karamba-rs/`, relative to the top-left corner of the output.

use std::path::PathBuf;

use crate::widget::Widget;

fn file(id: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("karamba-rs").join(format!("{id}.rc")))
}

pub fn parse(text: &str) -> Option<(i32, i32)> {
    let mut section = "";
    let (mut x, mut y): (Option<i32>, Option<i32>) = (None, None);
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s;
        } else if section == "theme" {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "widgetPosX" => x = v.trim().parse().ok(),
                    "widgetPosY" => y = v.trim().parse().ok(),
                    _ => {}
                }
            }
        }
    }
    Some((x?.max(0), y?.max(0)))
}

pub fn load(id: &str) -> Option<(i32, i32)> {
    parse(&std::fs::read_to_string(file(id)?).ok()?)
}

/// Position from a previous drag; bars always sit where the theme puts them.
pub fn for_widget(widget: &Widget) -> Option<(i32, i32)> {
    if widget.window.is_bar() {
        None
    } else {
        load(&widget.id)
    }
}

pub fn save(id: &str, x: i32, y: i32) {
    let Some(path) = file(id) else { return };
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, format!("[theme]\nwidgetPosX={x}\nwidgetPosY={y}\n")));
    if let Err(e) = result {
        eprintln!(
            "karamba-rs: cannot save position to {}: {e}",
            path.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_section() {
        assert_eq!(
            parse("[internal]\nwidgetPosX=1\n[theme]\nwidgetPosX=10\nwidgetPosY=-3\n"),
            Some((10, 0))
        );
        assert_eq!(parse("[theme]\nwidgetPosX=10\n"), None);
    }
}
