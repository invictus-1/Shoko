// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

#![cfg_attr(not(test), windows_subsystem = "windows")]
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

use shoko_words::{fill, tr};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

fn hold_temp(dir: &Path) -> io::Result<Vec<File>> {
    if !dir.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    dir.ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|p| {
            let open = |access| File::options().access_mode(access).share_mode(3).custom_flags(0x02200000).open(p);
            // Windows only keeps others from moving a folder that is open for reading (1), not for a look at its
            // attributes (0x80). Some folders on the way don't show their contents to everybody.
            let held = open(0x81).or_else(|_| open(0x80))?;
            if held.metadata()?.file_attributes() & 0x410 != 0x10 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(held)
        })
        .collect()
}

// Hold the new copy and its parents until Windows has started it.
fn duplicate(exe: &Path, copy: &Path) -> io::Result<(Vec<File>, File)> {
    let dirs = hold_temp(copy.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let original = std::fs::read(exe)?;
    {
        let mut output = File::options().write(true).create_new(true).share_mode(0).open(copy)?;
        output.write_all(&original)?;
        output.sync_all()?;
    }
    let mut held = File::options().read(true).share_mode(1).custom_flags(0x00200000).open(copy)?;
    let m = held.metadata()?;
    if !m.is_file() || shoko_shell::is_link(&m) || m.len() != original.len() as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    held.read_to_end(&mut bytes)?;
    if bytes != original {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((dirs, held))
}

#[test]
fn a_held_folder_stays_in_place() {
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-held-{stamp}"));
    let (inside, away) = (dir.join("in"), dir.join("away"));
    std::fs::create_dir_all(&inside).unwrap();
    let held = hold_temp(&inside).unwrap();
    assert!(std::fs::rename(&inside, &away).is_err() && std::fs::remove_dir(&inside).is_err());
    // The copy still gets in.
    std::fs::write(inside.join("copy"), "made up").unwrap();
    drop(held);
    std::fs::rename(&inside, &away).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_busy_uninstall_name_is_never_reused() {
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-clone-{stamp}"));
    std::fs::create_dir(&dir).unwrap();
    let (src, dst) = (dir.join("sample"), dir.join("copy"));
    File::create_new(&src).unwrap().write_all(b"example").unwrap();
    let lock = duplicate(&src, &dst).unwrap();
    assert!(File::options().write(true).open(&dst).is_err());
    drop(lock);
    assert!(duplicate(&src, &dst).is_err());
    assert_eq!(std::fs::read(&dst).unwrap(), b"example");
    assert!(hold_temp(&src).is_err());
}
use std::process::Command;

fn main() -> eframe::Result {
    // Setup runs from the downloads folder, where anything may lie beside it.
    win::only_windows_libraries();
    shoko_words::speak(None);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let how = if has("--quiet") { shoko_shell::Refusal::Silent } else { shoko_shell::Refusal::Message };
    if let Some(code) = shoko_shell::refused(how) {
        std::process::exit(code);
    }
    let test = std::env::var_os("SHOKO_SETUP_SELFTEST").map(PathBuf::from);
    // Its pictures show every language.
    if let Some(tag) = std::env::var("SHOKO_LANG").ok().filter(|_| test.is_some()) {
        shoko_words::speak(shoko_words::Lang::from_tag(&tag));
    }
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
        // A new name each time, so a copy left from an earlier run (or one with a reused process number) never
        // stops this one.
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let copy = std::env::temp_dir().join(format!("shoko-uninstall-{stamp:x}.exe"));
        if let Ok(guard) = duplicate(&exe, &copy) {
            let mut command = Command::new(&copy);
            command.args(["--uninstall", "--from-temp"]);
            if quiet {
                // A script waits for the answer, so this one has to stay and clean up after itself.
                if let Ok(mut child) = command.arg("--quiet").spawn() {
                    drop(guard);
                    let Ok(status) = child.wait() else { std::process::exit(1) };
                    // Still needed if it did not work.
                    step_aside(installed_copy && status.success(), true);
                    std::process::exit(status.code().unwrap_or(1));
                }
            } else if command.spawn().is_ok() {
                return Ok(());
            }
        }
        if quiet {
            std::process::exit(1)
        }
        rfd::MessageDialog::new()
            .set_title("Shoko")
            .set_description(tr("Shoko could not prepare a safe temporary copy. Uninstall stopped."))
            .show();
        return Ok(());
    }
    let places = test.as_deref().map_or_else(install::Places::real, install::Places::test);
    if quiet && test.is_none() && mode == app::Mode::Ask {
        let result = match uninstall {
            true => install::uninstall(&places, &Default::default()),
            false => install::install(&places, install::Options::current(&places), &Default::default()),
        };
        step_aside(uninstall && from_temp, false);
        std::process::exit(i32::from(result.is_err()));
    }

    let viewport = egui::ViewportBuilder::default()
        .with_title(if uninstall { tr("Uninstall Shoko") } else { tr("Shoko Setup") })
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
    step_aside(uninstall && from_temp, false);
    result
}

/// Some PCs have no OpenGL 2 for the window. Windows' own message boxes always work.
fn without_window(uninstall: bool, places: &install::Places, e: &eframe::Error) {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
    let why = fill("This PC's graphics driver can't show the setup window ({why}).", &[("why", e)]);
    let (question, done) = match uninstall {
        true => (tr("Uninstall Shoko without it?"), tr("Shoko is uninstalled.")),
        false => (tr("Install Shoko without it?"), tr("Shoko is installed.")),
    };
    let text = format!("{why}\n\n{question}");
    let ask =
        MessageDialog::new().set_title(tr("Shoko Setup")).set_description(text).set_buttons(MessageButtons::YesNo);
    if ask.show() != MessageDialogResult::Yes {
        return;
    }
    let result = match uninstall {
        true => install::uninstall(places, &Default::default()),
        false => install::install(places, install::Options::current(places), &Default::default()),
    };
    let text = result.map_or_else(|e| e, |()| done.to_owned());
    MessageDialog::new().set_title(tr("Shoko Setup")).set_description(text).show();
}

/// A running exe can't be deleted, but it can be moved. The uninstaller steps aside into Windows'
/// folder for temporary files, where Seikatsu or Windows' own cleaning takes it, and its folder goes
/// if `folder` and it's empty.
fn step_aside(on: bool, folder: bool) {
    let Some(exe) = std::env::current_exe().ok().filter(|_| on) else { return };
    let temp = std::env::temp_dir();
    let Ok(_held) = hold_temp(&temp) else { return };
    if !folder
        && (exe.parent() != Some(&temp)
            || !exe
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("shoko-uninstall-") && n.ends_with(".exe")))
    {
        return;
    }
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    if !win::move_new(&exe, &temp.join(format!("shoko-uninstalled-{stamp:x}.tmp"))) {
        return;
    }
    if let Some(dir) = exe.parent().filter(|_| folder) {
        let _ = std::fs::remove_dir(dir);
    }
}
