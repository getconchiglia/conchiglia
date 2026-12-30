#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::{Component, PathBuf};

use anyhow::{Context as _, Result, anyhow};
use clap::Parser;

/// Browse, tidy up and launch your DS and GBA games.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Folder to open, or a single .nds or .gba file. Defaults to the last folder used.
    path: Option<PathBuf>,

    /// Print what the app is doing behind the scenes to the console.
    #[arg(short, long)]
    debug: bool,
}

fn main() -> Result<()> {
    attach_console();
    let args = Args::parse();
    conchiglia::logging::init(args.debug);
    log::info!(
        "Conchiglia {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let path = args.path.map(resolve).transpose()?;
    eframe::run_native(
        "Conchiglia",
        conchiglia::ui::native_options(),
        Box::new(|cc| Ok(Box::new(conchiglia::ui::App::new(&cc.egui_ctx, path)))),
    )
    .map_err(|e| anyhow!("Could not open the window: {e}"))
}

fn resolve(path: PathBuf) -> Result<PathBuf> {
    path.metadata()
        .with_context(|| format!("Cannot open {}", path.display()))?;
    let absolute = std::path::absolute(&path)?;
    // Canonical paths are avoided when possible: on Windows they get a `\\?\`
    // prefix that many emulators do not understand.
    if absolute.components().any(|c| c == Component::ParentDir) {
        return Ok(absolute.canonicalize()?);
    }
    Ok(absolute)
}

/// Windows GUI programs start detached from the terminal, which would hide
/// `--help` and error messages.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: plain Win32 call without pointers; failure is harmless.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

#[cfg(not(windows))]
fn attach_console() {}
