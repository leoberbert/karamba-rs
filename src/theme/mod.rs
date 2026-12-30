//! Theme loading: `.theme` files in a directory or `.skz` (zip) archives.

pub mod ast;
pub mod lineparser;
pub mod parser;
mod zip;

use std::path::{Path, PathBuf};
use std::rc::Rc;

pub use ast::*;

/// Where a theme's files live (`ThemeFile` in the original).
#[derive(Clone)]
pub enum Source {
    Dir(PathBuf),
    Zip(Rc<zip::Archive>),
}

impl Source {
    /// Reads a theme-relative file (`ThemeFile::readThemeFile`); absolute paths come from disk.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let p = Path::new(name);
        if p.is_absolute() {
            return std::fs::read(p).ok();
        }
        match self {
            Source::Dir(dir) => std::fs::read(dir.join(p)).ok(),
            Source::Zip(z) => z.read(name),
        }
    }
}

pub struct Loaded {
    /// Theme id: the file stem, used for the position file.
    pub id: String,
    /// The `.theme` or `.skz` file on disk.
    pub file: PathBuf,
    /// Directory used as working directory for programs and to resolve sub-themes.
    pub dir: PathBuf,
    pub source: Source,
    pub theme: Theme,
}

#[derive(Debug)]
pub enum LoadError {
    Io(PathBuf, std::io::Error),
    Zip(PathBuf, String),
    Parse(PathBuf, parser::ParseError),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            LoadError::Zip(p, e) => write!(f, "{}: {e}", p.display()),
            LoadError::Parse(p, e) => write!(f, "{}: {e}", p.display()),
        }
    }
}

impl std::error::Error for LoadError {}

/// Theme files of the KDE 3 era are usually Latin-1; anything that is not UTF-8 is read as such.
pub fn decode_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect())
}

pub fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("skz") || e.eq_ignore_ascii_case("zip"))
}

pub fn load(file: &Path) -> Result<Loaded, LoadError> {
    let file = file
        .canonicalize()
        .map_err(|e| LoadError::Io(file.to_path_buf(), e))?;
    let id = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"));
    let (source, text) = if is_zip(&file) {
        let bytes = std::fs::read(&file).map_err(|e| LoadError::Io(file.clone(), e))?;
        let archive = zip::Archive::parse(bytes).map_err(|e| LoadError::Zip(file.clone(), e))?;
        let theme_name = zip_theme_name(&archive, &id).ok_or_else(|| {
            LoadError::Zip(file.clone(), "no .theme file inside the archive".into())
        })?;
        let text = archive
            .read(&theme_name)
            .ok_or_else(|| LoadError::Zip(file.clone(), format!("cannot extract {theme_name}")))?;
        (Source::Zip(Rc::new(archive)), text)
    } else {
        let text = std::fs::read(&file).map_err(|e| LoadError::Io(file.clone(), e))?;
        (Source::Dir(dir.clone()), text)
    };
    let theme = parser::parse(&decode_text(text)).map_err(|e| LoadError::Parse(file.clone(), e))?;
    Ok(Loaded {
        id,
        file,
        dir,
        source,
        theme,
    })
}

/// `maindata.xml`'s `<themefile>`, else `<stem>.theme`, else the first `.theme` entry.
fn zip_theme_name(archive: &zip::Archive, stem: &str) -> Option<String> {
    if let Some(xml) = archive.read("maindata.xml") {
        let xml = decode_text(xml);
        if let Some(start) = xml.find("<themefile>") {
            let rest = &xml[start + "<themefile>".len()..];
            if let Some(end) = rest.find("</themefile>") {
                return Some(rest[..end].trim().to_string());
            }
        }
    }
    let wanted = format!("{stem}.theme");
    let names = archive.names();
    names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(&wanted))
        .or_else(|| {
            names
                .iter()
                .find(|n| n.to_ascii_lowercase().ends_with(".theme"))
        })
        .cloned()
}

/// Theme search path: user data dir, system data dirs and the legacy `~/.superkaramba`.
pub fn search_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs = Vec::new();
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(d) => dirs.push(PathBuf::from(d).join("karamba-rs/themes")),
        None => dirs.extend(
            home.as_ref()
                .map(|h| h.join(".local/share/karamba-rs/themes")),
        ),
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(
        data_dirs
            .split(':')
            .filter(|d| !d.is_empty())
            .map(|d| Path::new(d).join("karamba-rs/themes")),
    );
    dirs.extend(home.map(|h| h.join(".superkaramba")));
    dirs
}

/// Every `.theme`/`.skz` up to two levels below each search directory.
pub fn list_themes() -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, out);
                }
            } else if p
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("theme"))
                || is_zip(&p)
            {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for d in search_dirs() {
        walk(&d, 2, &mut out);
    }
    out
}

/// Resolves a CLI argument: an existing path, or a theme name found in the search path.
pub fn resolve(arg: &str) -> Option<PathBuf> {
    let p = Path::new(arg);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    if p.is_dir() {
        let stem = p.file_name()?.to_string_lossy().into_owned();
        let candidate = p.join(format!("{stem}.theme"));
        return candidate.is_file().then_some(candidate);
    }
    let candidates = [
        format!("{arg}.theme"),
        format!("{arg}.skz"),
        format!("{arg}/{arg}.theme"),
        arg.to_string(),
    ];
    search_dirs()
        .iter()
        .flat_map(|d| candidates.iter().map(move |c| d.join(c)))
        .find(|p| p.is_file())
}
