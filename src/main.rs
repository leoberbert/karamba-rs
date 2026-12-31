//! karamba-rs: SuperKaramba themes on Wayland (wlr-layer-shell) and X11.

mod app;
mod apps;
mod dock;
mod icons;
mod menu;
mod picker;
mod position;
mod render;
mod sensors;
mod theme;
mod watch;
mod wayland;
mod widget;
mod x11;
mod zoom;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, ValueEnum};

use app::Stacking;

#[derive(Clone, Copy, clap::ValueEnum)]
enum LangArg {
    Pt,
    En,
    Auto,
}

#[derive(Clone, Copy, ValueEnum)]
enum LayerArg {
    Background,
    Bottom,
    Top,
    Overlay,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum BackendArg {
    /// Wayland with wlr-layer-shell when available, otherwise X11 (also through XWayland).
    Auto,
    Wayland,
    X11,
}

/// Runs SuperKaramba .theme/.skz widgets on Wayland (wlr-layer-shell) and X11 desktops.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Theme files, theme directories or theme names from the search path.
    #[arg(value_name = "THEME")]
    themes: Vec<String>,

    /// Additional theme (same as a positional THEME).
    #[arg(short, long = "theme", value_name = "THEME")]
    theme: Vec<String>,

    /// Keep widgets fixed, ignoring LOCKED=false in the theme.
    #[arg(long, conflicts_with = "unlocked")]
    locked: bool,

    /// Allow dragging widgets with the left button, ignoring LOCKED=true.
    #[arg(long)]
    unlocked: bool,

    /// Language of the menus: pt (default), en, or auto to follow the locale.
    #[arg(long, value_enum, default_value = "pt")]
    lang: LangArg,

    /// Display backend.
    #[arg(long, value_enum, default_value = "auto")]
    backend: BackendArg,

    /// Stacking: layer-shell layer on Wayland; background/bottom keep X11 widgets below
    /// windows, top/overlay above (default: bottom, or top for ONTOP themes).
    #[arg(long, value_enum)]
    layer: Option<LayerArg>,

    /// Center the widget along its edge, e.g. a classic dock made for 1024x768
    /// (same as CENTER=true on the KARAMBA line).
    #[arg(long)]
    center: bool,

    /// Let maximized windows cover bars and docks instead of stopping at them
    /// (same as RESERVE=false on the KARAMBA line).
    #[arg(long)]
    no_reserve: bool,

    /// Output (monitor) name, e.g. DP-1 or eDP-1 (RandR monitor name on X11).
    #[arg(long)]
    output: Option<String>,

    /// Let every click pass through to the desktop (click areas stop working).
    #[arg(long)]
    click_through: bool,

    /// Do not reload themes when their files change.
    #[arg(long)]
    no_watch: bool,

    /// List themes found in the search path and exit.
    #[arg(long)]
    list_themes: bool,

    /// Render the first theme to a PNG file without a compositor and exit.
    #[arg(long, value_name = "PNG")]
    snapshot: Option<PathBuf>,
}

/// Renders one frame headless: sensors sampled twice so rates and CPU load are meaningful.
fn snapshot(theme: &Path, out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut w = widget::Widget::new(theme::load(theme)?);
    let run = |w: &mut widget::Widget, jobs: Vec<widget::Job>| {
        for job in jobs {
            let output = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(&job.command)
                .current_dir(&w.dir)
                .stderr(std::process::Stdio::null())
                .output()
                .map(|o| sensors::program::decode(o.stdout, job.latin1))
                .unwrap_or_default();
            w.program_done(job.sensor, output);
        }
    };
    let jobs = w.start();
    run(&mut w, jobs);
    std::thread::sleep(Duration::from_millis(500));
    for iv in w.intervals() {
        let jobs = w.tick(iv);
        run(&mut w, jobs);
    }
    w.finish_animations();
    let mut pm = tiny_skia::Pixmap::new(w.window.w.max(1) as u32, w.window.h.max(1) as u32)
        .ok_or("invalid size")?;
    render::draw_widget(
        &w,
        &mut pm,
        0,
        0,
        &mut render::text::TextRenderer::default(),
    );
    pm.save_png(out)?;
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.list_themes {
        for t in theme::list_themes() {
            println!("{}", t.display());
        }
        return ExitCode::SUCCESS;
    }
    let mut themes = Vec::new();
    for arg in cli.themes.iter().chain(&cli.theme) {
        match theme::resolve(arg) {
            Some(p) => themes.push(p),
            None => {
                eprintln!("karamba-rs: theme not found: {arg} (see --list-themes)");
                return ExitCode::FAILURE;
            }
        }
    }
    if themes.is_empty() {
        eprintln!("karamba-rs: no theme given (try --help or --list-themes)");
        return ExitCode::from(2);
    }
    if let Some(out) = &cli.snapshot {
        return match snapshot(&themes[0], out) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("karamba-rs: {e}");
                ExitCode::FAILURE
            }
        };
    }
    menu::set_language(match cli.lang {
        LangArg::Pt => Some(true),
        LangArg::En => Some(false),
        LangArg::Auto => None,
    });
    let opts = app::Options {
        locked: if cli.locked {
            Some(true)
        } else if cli.unlocked {
            Some(false)
        } else {
            None
        },
        stacking: cli.layer.map(|l| match l {
            LayerArg::Background => Stacking::Background,
            LayerArg::Bottom => Stacking::Bottom,
            LayerArg::Top => Stacking::Top,
            LayerArg::Overlay => Stacking::Overlay,
        }),
        output: cli.output,
        center: cli.center,
        no_reserve: cli.no_reserve,
        click_through: cli.click_through,
        watch: !cli.no_watch,
    };
    let has_env = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let result = match cli.backend {
        BackendArg::Wayland => wayland::run(themes, opts),
        BackendArg::X11 => x11::run(themes, opts),
        BackendArg::Auto if has_env("WAYLAND_DISPLAY") => {
            match wayland::run(themes.clone(), opts.clone()) {
                // GNOME: no layer-shell, but XWayland still honours dock windows.
                Err(e) if e.is::<wayland::NoLayerShell>() && has_env("DISPLAY") => {
                    eprintln!("karamba-rs: {e}; using X11 through XWayland");
                    x11::run(themes, opts)
                }
                r => r,
            }
        }
        BackendArg::Auto => x11::run(themes, opts),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("karamba-rs: {e}");
            ExitCode::FAILURE
        }
    }
}
