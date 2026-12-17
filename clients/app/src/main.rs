//! The FreeFlow desktop app for Windows and Linux: a window, a tray icon and a
//! shortcut that works from any app.
//!
//! It is a face on the command line tool. A task is `freeflow desktop run`: the
//! same brain, native client, safety gate and confirmations as `freeflow run`.

// No console window beside the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod activity;
mod app;
mod brain;
mod icon;
mod overlay;
mod piper;
mod shell;
mod theme;
mod voice;

use std::path::PathBuf;

use eframe::egui;

fn settings_dir() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    home.join(".config").join("freeflow")
}

/// There may be no terminal: say it in a dialog on Windows too.
fn fail(why: &str) -> i32 {
    eprintln!("FreeFlow cannot start: {why}");
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::{HSTRING, w};
        let text = HSTRING::from(format!("FreeFlow cannot start: {why}"));
        // SAFETY: both strings live until the call returns.
        unsafe { MessageBoxW(None, &text, w!("FreeFlow"), MB_OK | MB_ICONERROR) };
    }
    1
}

fn main() {
    std::process::exit(match run() {
        Ok(()) => 0,
        Err(why) => fail(&why),
    });
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let hidden = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => false,
        ["--hidden"] => true,
        // The app's own second process (overlay.rs).
        ["--overlay", ref options @ ..] => {
            return overlay::run(options.contains(&"--glow"), options.contains(&"--seen"));
        }
        _ => {
            return Err(
                "the only option is --hidden (start in the tray). For tasks in a terminal: freeflow run".into(),
            );
        }
    };
    let python = brain::python()?;
    let Some(only) = shell::OnlyCopy::claim(settings_dir()).map_err(|e| e.to_string())? else {
        return Ok(());
    };
    let picture = egui::IconData {
        rgba: icon::rgba(64, false),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FreeFlow")
            .with_app_id("freeflow")
            .with_icon(picture)
            .with_inner_size(app::START_SIZE)
            .with_decorations(false)
            .with_transparent(!cfg!(windows))
            .with_resizable(false)
            .with_always_on_top()
            // Its place is the tray. Linux desktops without one need the
            // window in their list.
            .with_taskbar(!cfg!(windows)),
        ..Default::default()
    };
    eframe::run_native(
        "FreeFlow",
        options,
        Box::new(move |cc| Ok(Box::new(app::FreeFlow::new(cc, python, only, hidden)))),
    )
    .map_err(|e| format!("the window could not be opened ({e}). Use freeflow run in a terminal"))
}
