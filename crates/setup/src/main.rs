// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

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
mod items;
mod win;

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

fn main() -> eframe::Result {
    // Setup runs from the downloads folder, where anything may lie beside it.
    win::only_windows_libraries();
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
                    // Still needed if it did not work.
                    remove_self(installed_copy && status.success(), true);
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
    let (blind, automatic) = (places.clone(), test.is_some());
    let app = move |cc: &eframe::CreationContext| app::Setup::new(cc, uninstall, mode, places, test);
    let result = eframe::run_native("Shoko Setup", options, Box::new(|cc| Ok(Box::new(app(cc)))));
    if let Err(e) = &result
        && !automatic
    {
        without_window(uninstall, &blind, e);
    }
    remove_self(uninstall && from_temp, false);
    result
}

/// Some PCs have no OpenGL 2 for the window. Windows' own message boxes always work.
fn without_window(uninstall: bool, places: &install::Places, e: &eframe::Error) {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
    let (what, done) = if uninstall { ("Uninstall", "uninstalled") } else { ("Install", "installed") };
    let text = format!("This PC's graphics driver can't show the setup window ({e}).\n\n{what} Shoko without it?");
    let ask = MessageDialog::new().set_title("Shoko Setup").set_description(text).set_buttons(MessageButtons::YesNo);
    if ask.show() != MessageDialogResult::Yes {
        return;
    }
    let result = match uninstall {
        true => install::uninstall(places, &Default::default()),
        false => install::install(places, install::Options::current(places), &Default::default()),
    };
    let text = result.map_or_else(|e| e, |()| format!("Shoko is {done}."));
    MessageDialog::new().set_title("Shoko Setup").set_description(text).show();
}

/// Deletes this exe shortly after it closes, then its folder if that is empty by then.
fn remove_self(on: bool, folder: bool) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(mut exe) = std::env::current_exe().ok().filter(|_| on) else { return };
    if folder {
        // Someone may install again within those seconds, and that uninstaller has to stay.
        let gone = exe.with_file_name(format!("uninstalled-{}.exe", std::process::id()));
        if std::fs::rename(&exe, &gone).is_ok() {
            exe = gone;
        }
    }
    let system = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from).join("System32");
    let ping = system.join("ping.exe");
    let mut script = format!("/C {} 127.0.0.1 -n 3 > nul & del /f /q \"{}\"", ping.display(), exe.display());
    if let Some(dir) = exe.parent().filter(|_| folder) {
        script += &format!(" & rmdir \"{}\"", dir.display());
    }
    let temp = std::env::temp_dir();
    let _ =
        Command::new(system.join("cmd.exe")).raw_arg(script).current_dir(temp).creation_flags(CREATE_NO_WINDOW).spawn();
}
