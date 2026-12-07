#![windows_subsystem = "windows"]
//! Shoko's setup. Installs for the current user without admin rights, and removes it again when
//! run as `Uninstall Shoko.exe`.
//!
//!     Shoko-Setup [--uninstall] [--quiet]     --quiet shows no window, for winget and scripts.
//!     Shoko-Setup --update     update without asking, then open Shoko. Started by Shoko itself.
//!     Shoko-Setup --change     straight to the options. Started from Shoko's settings.
//!
//! SHOKO_SETUP_SELFTEST=<dir> installs into that folder and a registry key of its own, checks
//! everything, removes it again and saves a picture of each screen.

mod app;
mod install;
mod win;

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let test = std::env::var_os("SHOKO_SETUP_SELFTEST").map(PathBuf::from);
    let exe = std::env::current_exe().unwrap_or_default();
    let installed_copy = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(install::UNINSTALLER));
    let mode = match (has("--update"), has("--change")) {
        _ if test.is_some() => app::Mode::Ask,
        (true, _) => app::Mode::Update,
        (_, true) => app::Mode::Change,
        _ => app::Mode::Ask,
    };
    let uninstall = test.is_none() && mode == app::Mode::Ask && (has("--uninstall") || installed_copy);
    let (quiet, from_temp) = (has("--quiet"), has("--from-temp"));

    // The uninstaller lives in the folder it removes, so it continues from a temporary copy.
    if uninstall && !from_temp {
        let copy = std::env::temp_dir().join(format!("shoko-uninstall-{}.exe", std::process::id()));
        if std::fs::copy(&exe, &copy).is_ok() {
            let mut command = Command::new(&copy);
            command.args(["--uninstall", "--from-temp"]);
            if quiet {
                // A script waits for the answer, so this one has to stay and clean up after itself.
                if let Ok(status) = command.arg("--quiet").status() {
                    remove_self(installed_copy, true);
                    std::process::exit(status.code().unwrap_or(1));
                }
            } else if command.spawn().is_ok() {
                return Ok(());
            }
        }
    }
    let places = test.as_deref().map_or_else(install::Places::real, install::Places::test);
    if quiet && test.is_none() && mode == app::Mode::Ask {
        let result = match uninstall {
            true => install::uninstall(&places, &Default::default()),
            false => install::install(&places, install::Options::current(&places), &Default::default()),
        };
        remove_self(uninstall && from_temp, false);
        std::process::exit(i32::from(result.is_err()));
    }

    let viewport = egui::ViewportBuilder::default()
        .with_title(if uninstall { "Uninstall Shoko" } else { "Shoko Setup" })
        .with_inner_size([760.0, 480.0])
        .with_resizable(false)
        .with_maximize_button(false)
        .with_decorations(false)
        .with_icon(egui::IconData {
            rgba: include_bytes!("../../../assets/icon/64.rgba").to_vec(),
            width: 64,
            height: 64,
        });
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    let app = move |cc: &eframe::CreationContext| app::Setup::new(cc, uninstall, mode, places, test);
    let result = eframe::run_native("Shoko Setup", options, Box::new(|cc| Ok(Box::new(app(cc)))));
    remove_self(uninstall && from_temp, false);
    result
}

/// Deletes this exe shortly after it closes, then its folder if that is empty by then.
fn remove_self(on: bool, folder: bool) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(exe) = std::env::current_exe().ok().filter(|_| on) else { return };
    let mut script = format!("/C ping 127.0.0.1 -n 3 > nul & del /f /q \"{}\"", exe.display());
    if let Some(dir) = exe.parent().filter(|_| folder) {
        script += &format!(" & rmdir \"{}\"", dir.display());
    }
    let temp = std::env::temp_dir();
    let _ = Command::new("cmd").raw_arg(script).current_dir(temp).creation_flags(CREATE_NO_WINDOW).spawn();
}
