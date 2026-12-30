//! Installed applications from freedesktop `.desktop` files (Desktop Entry Specification):
//! `$XDG_DATA_HOME/applications` first, then each `$XDG_DATA_DIRS/applications`
//! (Flatpak exports included when they are in `XDG_DATA_DIRS`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// Desktop file ID, e.g. `org.gnome.Nautilus.desktop`.
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// Command line without field codes.
    pub exec: String,
    pub terminal: bool,
    pub categories: Vec<String>,
}

pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".local/share")));
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    data_home
        .into_iter()
        .chain(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from))
        .collect()
}

/// Language candidates for `Name[..]`, most specific first (`pt_BR`, `pt`).
fn languages() -> Vec<String> {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let base = lang.split(['.', '@']).next().unwrap_or("").to_string();
    let short = base.split('_').next().unwrap_or("").to_string();
    [base, short]
        .into_iter()
        .filter(|s| !s.is_empty() && s != "C" && s != "POSIX")
        .collect()
}

/// Removes field codes (`%f %u %i ...`) from an Exec value; `%%` is a literal `%`.
pub fn strip_field_codes(exec: &str) -> String {
    let mut out = String::with_capacity(exec.len());
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            if let Some(n) = chars.next() {
                if n == '%' {
                    out.push('%');
                }
            }
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn in_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

/// Parses one desktop entry; `None` when it is not a visible application here.
pub fn parse(id: &str, text: &str, langs: &[String], desktops: &[String]) -> Option<App> {
    let mut in_entry = false;
    let mut keys: HashMap<&str, &str> = HashMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            keys.entry(k.trim()).or_insert(v.trim());
        }
    }
    let get = |k: &str| keys.get(k).copied();
    let yes = |k: &str| get(k) == Some("true");
    if get("Type") != Some("Application") || yes("NoDisplay") || yes("Hidden") {
        return None;
    }
    let listed = |k: &str| {
        get(k).map(|v| {
            v.split(';')
                .any(|d| desktops.iter().any(|c| c.eq_ignore_ascii_case(d)))
        })
    };
    if listed("OnlyShowIn") == Some(false) || listed("NotShowIn") == Some(true) {
        return None;
    }
    if let Some(t) = get("TryExec") {
        if !in_path(t) {
            return None;
        }
    }
    let exec = strip_field_codes(get("Exec")?);
    let program = exec.split_whitespace().next()?;
    if !in_path(program.trim_matches('"')) && program != "env" && !program.contains('=') {
        return None;
    }
    let name = langs
        .iter()
        .find_map(|l| get(&format!("Name[{l}]")))
        .or(get("Name"))?
        .to_string();
    Some(App {
        id: id.to_string(),
        name,
        icon: get("Icon").filter(|i| !i.is_empty()).map(str::to_string),
        exec,
        terminal: yes("Terminal"),
        categories: get("Categories")
            .unwrap_or("")
            .split(';')
            .filter(|c| !c.is_empty())
            .map(str::to_string)
            .collect(),
    })
}

fn collect(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            // Subdirectories become part of the ID: kde/foo.desktop is kde-foo.desktop.
            collect(&path, &format!("{prefix}{name}-"), out);
        } else if name.ends_with(".desktop") {
            out.push((format!("{prefix}{name}"), path));
        }
    }
}

/// Every visible application, sorted by name; earlier data dirs shadow later ones.
pub fn installed() -> Vec<App> {
    let langs = languages();
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .map(str::to_string)
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for dir in data_dirs() {
        let mut files = Vec::new();
        collect(&dir.join("applications"), "", &mut files);
        for (id, path) in files {
            // A hidden entry still shadows the same ID further down.
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(app) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| parse(&id, &t, &langs, &desktops))
            {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// Runs a desktop entry; `Terminal=true` apps go through the first terminal found.
pub fn command_line(app: &App) -> String {
    if !app.terminal {
        return app.exec.clone();
    }
    const TERMINALS: [(&str, &str); 9] = [
        ("x-terminal-emulator", "-e"),
        ("xfce4-terminal", "-x"),
        ("mate-terminal", "-x"),
        ("gnome-terminal", "--"),
        ("konsole", "-e"),
        ("kitty", ""),
        ("foot", ""),
        ("alacritty", "-e"),
        ("xterm", "-e"),
    ];
    match TERMINALS.iter().find(|(t, _)| in_path(t)) {
        Some((t, "")) => format!("{t} {}", app.exec),
        Some((t, flag)) => format!("{t} {flag} {}", app.exec),
        None => app.exec.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Files\nName[pt_BR]=Arquivos\n\
        Name[pt]=Ficheiros\nIcon=org.gnome.Nautilus\nExec=sh --new-window %U\n\
        Categories=GTK;Utility;FileManager;\n\n[Desktop Action new]\nName=New\nExec=sh x\n";

    #[test]
    fn parses_localized_entry_and_strips_field_codes() {
        let langs = vec!["pt_BR".to_string(), "pt".to_string()];
        let a = parse("org.gnome.Nautilus.desktop", ENTRY, &langs, &[]).unwrap();
        assert_eq!(a.name, "Arquivos");
        assert_eq!(a.exec, "sh --new-window");
        assert_eq!(a.icon.as_deref(), Some("org.gnome.Nautilus"));
        assert_eq!(a.categories, ["GTK", "Utility", "FileManager"]);
        assert_eq!(parse("x", ENTRY, &[], &[]).unwrap().name, "Files");
        assert_eq!(strip_field_codes("app %f 100%% %i"), "app 100%");
    }

    #[test]
    fn skips_hidden_foreign_and_missing_programs() {
        let e = |extra: &str| ENTRY.replace("Categories", &format!("{extra}\nCategories"));
        assert!(parse("a", &e("NoDisplay=true"), &[], &[]).is_none());
        assert!(parse("a", &e("OnlyShowIn=KDE;"), &[], &["GNOME".into()]).is_none());
        assert!(parse("a", &e("OnlyShowIn=KDE;GNOME;"), &[], &["GNOME".into()]).is_some());
        assert!(parse("a", &e("NotShowIn=GNOME;"), &[], &["GNOME".into()]).is_none());
        assert!(parse("a", &e("TryExec=no-such-program-xyz"), &[], &[]).is_none());
        let missing = ENTRY.replace("Exec=sh", "Exec=no-such-program-xyz");
        assert!(parse("a", &missing, &[], &[]).is_none());
        let link = ENTRY.replace("Type=Application", "Type=Link");
        assert!(parse("a", &link, &[], &[]).is_none());
    }
}
