//! karamba-rs: SuperKaramba themes on Wayland.

mod render;
mod sensors;
mod theme;
mod watch;
mod wayland;
mod widget;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use smithay_client_toolkit::shell::wlr_layer::Layer;

#[derive(Clone, Copy, ValueEnum)]
enum LayerArg {
    Background,
    Bottom,
    Top,
    Overlay,
}

/// Runs SuperKaramba .theme/.skz widgets on Wayland compositors with wlr-layer-shell.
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

    /// Layer-shell layer (default: bottom, or top for ONTOP themes).
    #[arg(long, value_enum)]
    layer: Option<LayerArg>,

    /// Center the widget along its edge, e.g. a classic dock made for 1024x768
    /// (same as CENTER=true on the KARAMBA line).
    #[arg(long)]
    center: bool,

    /// Output (monitor) name, e.g. DP-1 or eDP-1.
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
    let opts = wayland::Options {
        locked: if cli.locked {
            Some(true)
        } else if cli.unlocked {
            Some(false)
        } else {
            None
        },
        layer: cli.layer.map(|l| match l {
            LayerArg::Background => Layer::Background,
            LayerArg::Bottom => Layer::Bottom,
            LayerArg::Top => Layer::Top,
            LayerArg::Overlay => Layer::Overlay,
        }),
        output: cli.output,
        center: cli.center,
        click_through: cli.click_through,
        watch: !cli.no_watch,
    };
    match wayland::run(themes, opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("karamba-rs: {e}");
            ExitCode::FAILURE
        }
    }
}
