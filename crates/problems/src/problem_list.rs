// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What can go wrong in Shoko: a number that never changes, where it was, what happened, what to try.
//! These words are all the problem log ever says (see `problems.rs`).
//!
//! Not in here on purpose: wrong passwords, pressing Cancel, and what checking an archive finds.

pub const APP: &str = "Shoko";

/// Shoko's own source files, the only names an entry may give as its place. A test compares them with
/// the folders in `SOURCES`.
#[rustfmt::skip]
pub const FILES: &[&str] = &[
    "app.rs", "app_test.rs", "band.rs", "blocks.rs", "browse.rs", "cab.rs", "checksum.rs", "control.rs", "copies.rs", "create.rs", "edit.rs",
    "error.rs", "extract.rs", "fits.rs", "format.rs", "group.rs", "guard.rs", "index.rs", "iso.rs", "jobs.rs", "late.rs", "lib.rs", "look.rs",
    "lzh.rs", "main.rs", "maths.rs", "model.rs", "names.rs", "open.rs", "output.rs", "own.rs", "parts.rs", "pipeline.rs", "platform.rs", "preview.rs",
    "problem_list.rs", "problem_page.rs", "problems.rs", "problems_test.rs", "programs.rs", "rar.rs", "repair.rs", "robot.rs", "sanitize.rs", "scene.rs",
    "seal.rs", "secret.rs", "settings.rs", "sevenz.rs", "sound.rs", "spool.rs", "stream.rs", "tarball.rs", "team.rs", "tidy.rs", "together.rs", "udf.rs",
    "updates.rs", "voice.rs", "voice_test.rs", "words_test.rs", "x86.rs", "zip.rs",
];
#[cfg(test)]
pub const SOURCES: &[&str] = &["src", "../app/src", "../core/src", "../look/src", "../shell/src"];

#[rustfmt::skip]
problems! {
    Crash = 1, "Inside Shoko", "Something failed that shouldn't have.", "If it keeps happening, copy the report below and send it to whoever helps you with Shoko.";
    ClosedUnexpectedly = 2, "The last time Shoko was open", "It ended without closing. It crashed, or it was ended from outside, in Task Manager for example.", "If it keeps happening, look for other entries around the same time.";
    OtherCrash = 3, "Inside another Shoko window", "Something failed that shouldn't have, then or some time before.", "If it keeps happening, copy the report below and send it to whoever helps you with Shoko.";
    // `problems_test.rs` wants this name in every app.
    Page = 4, "Opening Shoko's window", "The graphics driver couldn't show it.", "Install the driver from the maker of the graphics card.";

    Damaged = 10, "Reading an archive", "It's damaged, or incomplete.", "Get the archive again.";
    Unsupported = 11, "Reading an archive", "It's of a kind Shoko can't read, or not what its name says.", "Ask whoever made it for a zip or 7z.";
    PartMissing = 12, "Reading an archive", "It's cut into parts, and one of them isn't there.", "Put all parts in one folder.";
    TooBig = 13, "Reading an archive", "It holds more than any real archive, so Shoko stopped.", "Only go on if you trust where it comes from, with another program.";
    Read = 14, "Opening an archive or folder", "It couldn't be read.", "Check that it's still there, and that its drive is connected.";

    Unpack = 20, "Unpacking", "Windows couldn't read or write a file.", "Check that the disk isn't full, and that you may write to that folder.";
    UnpackSome = 21, "Unpacking", "Some files didn't come out right.", "Test the archive. If it's damaged, get it again.";

    Create = 30, "Making an archive", "Windows couldn't read or write a file.", "Check that the disk isn't full, and that you may write to that folder.";
    CreateSome = 31, "Making an archive", "Some files couldn't be read and were left out.", "They may be in use by another program. Close it and try again.";
    Change = 32, "Changing an archive", "Windows couldn't read or write a file. The archive is as it was.", "Check that the disk isn't full, and that no other program has the archive open.";
    Convert = 33, "Converting an archive", "Windows couldn't read or write a file. The old archive is as it was.", "Check that the disk isn't full, and that you may write to that folder.";

    Bin = 40, "Moving to the Recycle Bin", "Windows didn't take it, so it stayed where it was.", "It may be open in another program. Some drives have no Recycle Bin.";
    Rename = 41, "Naming a file or folder", "Windows didn't allow it.", "Close programs that use it, or check that you may write to that folder.";

    AskWindow = 50, "Dragging files out", "The window that asks for the password couldn't open, so nothing was dropped.", "Try again, or use Extract. If both fail, run Shoko Setup again.";
    DragPrepare = 51, "Dragging files out", "Windows' folder for temporary files couldn't be written to.", "Check that the disk isn't full.";
    Clipboard = 52, "Copying files", "Windows didn't take them.", "Try again. Another program may have been using the clipboard.";

    SettingsSave = 60, "Saving your settings", "They couldn't be saved.", "Check that the disk isn't full.";
    RecentSave = 61, "Remembering recent archives", "The list couldn't be saved.", "Check that the disk isn't full.";

    UpdateCheck = 70, "Looking for updates", "GitHub couldn't be reached, or didn't answer properly.", "Check the internet connection, or try again later.";
    UpdateDownload = 71, "Updating Shoko", "The download stopped before it was complete.", "Check the internet connection and try again.";
    UpdateDamaged = 72, "Updating Shoko", "The download arrived damaged, so it wasn't used.", "Try again.";
    UpdateSave = 73, "Updating Shoko", "The update couldn't be saved.", "Check that the disk isn't full.";
    UpdateUnsafe = 74, "Updating Shoko", "The update couldn't be proven to be ours, so it wasn't used.", "Try again later. If it stays, download Shoko from its GitHub page.";
    UpdateStart = 75, "Updating Shoko", "The update's setup couldn't be started.", "An antivirus may have stopped it. Download Shoko from its GitHub page.";

    SetupStart = 80, "Changing the right-click menu", "Shoko's setup couldn't be started.", "Download Shoko Setup from its GitHub page and run it.";
    ExplorerStart = 81, "Opening a file or folder", "File Explorer couldn't be started.", "Restart the PC.";
    PageOpen = 82, "Opening a web or settings page", "Windows didn't open it.", "Check that a default browser is picked in Windows' settings.";
}

/// Those that can happen once per archive. How many of them there were is nobody's business.
#[rustfmt::skip]
pub const RARE: &[Problem] = &[
    Problem::Damaged, Problem::Unsupported, Problem::PartMissing, Problem::TooBig, Problem::Read, Problem::Unpack,
    Problem::UnpackSome, Problem::Create, Problem::CreateSome, Problem::Change, Problem::Convert, Problem::Bin,
    Problem::Rename, Problem::DragPrepare, Problem::Clipboard, Problem::RecentSave, Problem::ExplorerStart,
];
