// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What the setup changes on the PC, and how it changes it back. Everything is per user. Every
//! location is in `Places`, so the self-test can point all of them somewhere harmless.

use crate::items::{ARCHIVE_MENU, EXTENSIONS, FILE_MENU};
use crate::win::{self, Folder, Value};
use shoko_words::{fill, key, tr};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const EXE: &str = "Shoko.exe";
pub const UNINSTALLER: &str = "Uninstall Shoko.exe";
const LINK: &str = "Shoko.lnk";
const PROGID: &str = "Shoko.Archive";
const NOTICES: [(&str, &str); 3] = [
    ("License.txt", include_str!("../../../LICENSE")),
    ("Additional terms.txt", include_str!("../../../ADDITIONAL-TERMS.md")),
    ("Third-party licenses.txt", include_str!("../../../assets/third-party.txt")),
];
#[derive(Clone)]
pub struct Places {
    pub dir: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: PathBuf,
    roaming: PathBuf,
    local: PathBuf,
    /// Where Shoko unpacks what is opened or dragged straight out of an archive.
    pub copies: PathBuf,
    /// Where Shoko notes what it is working on. See `crates/core/src/tidy.rs`.
    work: PathBuf,
    /// Goes before every registry path. Empty for a real install.
    pub root: String,
}

impl Places {
    pub fn real() -> Places {
        let get = |f| win::folder(f).unwrap_or_default();
        let local = get(Folder::Local);
        let mut places = Places {
            dir: local.join("Programs").join("Shoko"),
            start_menu: get(Folder::StartMenu),
            desktop: get(Folder::Desktop),
            roaming: get(Folder::Roaming),
            local,
            copies: std::env::temp_dir().join("Shoko"),
            work: std::env::temp_dir().join("Shoko-work"),
            root: String::new(),
        };
        if let Some(existing) = installed(&places) {
            places.dir = existing.dir;
        }
        places
    }

    pub fn test(dir: &Path) -> Places {
        let dir = std::path::absolute(dir).unwrap_or(dir.to_owned());
        Places {
            dir: dir.join("Programs").join("Shoko"),
            start_menu: dir.join("Start menu"),
            desktop: dir.join("Desktop"),
            roaming: dir.join("Roaming"),
            local: dir.join("Local"),
            copies: dir.join("Temp").join("Shoko"),
            work: dir.join("Temp").join("Shoko-work"),
            root: format!(r"Software\Shoko-selftest-{}\", std::process::id()),
        }
    }

    pub fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }
    pub fn uninstall_key(&self) -> String {
        self.key(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Shoko")
    }
    fn key(&self, path: &str) -> String {
        format!("{}{path}", self.root)
    }
    fn class(&self, path: &str) -> String {
        self.key(&format!(r"Software\Classes\{path}"))
    }
    /// The "Shoko" submenu on archives, and on other files and folders. An archive matches both its
    /// own type and `*`. Both use the same key name, so Explorer should show only the first.
    pub fn menus(&self) -> Vec<(String, &'static [(&'static str, &'static str)])> {
        let archive = |e: &&str| {
            let items = if matches!(*e, ".7z" | ".cb7") { &ARCHIVE_MENU[..6] } else { &ARCHIVE_MENU[..] };
            (self.class(&format!(r"SystemFileAssociations\{e}\shell\Shoko")), items)
        };
        let mut menus: Vec<_> = EXTENSIONS.iter().map(archive).collect();
        menus.push((self.class(r"*\shell\Shoko"), &FILE_MENU[..]));
        menus.push((self.class(r"Directory\shell\Shoko"), &FILE_MENU[..]));
        menus
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub start_menu: bool,
    pub desktop: bool,
    pub menu: bool,
    pub open_with: bool,
}

impl Options {
    /// An update keeps what was chosen before.
    pub fn current(places: &Places) -> Options {
        if installed(places).is_none() {
            return Options { start_menu: true, desktop: false, menu: true, open_with: true };
        }
        Options {
            start_menu: places.start_menu.join(LINK).exists(),
            desktop: places.desktop.join(LINK).exists(),
            menu: win::reg_get(&places.menus()[0].0, "MUIVerb").is_some(),
            open_with: win::reg_get(&places.class(PROGID), "").is_some(),
        }
    }
}

#[derive(Clone)]
pub struct Installed {
    pub dir: PathBuf,
    pub version: String,
}

pub fn installed(places: &Places) -> Option<Installed> {
    let key = places.uninstall_key();
    let dir = PathBuf::from(win::reg_get(&key, "InstallLocation")?);
    let version = win::reg_get(&key, "DisplayVersion").unwrap_or_default();
    let there = dir.join(EXE).is_file() || (missing(&dir.join(EXE)) && dir.join(UNINSTALLER).is_file());
    (dir.is_absolute() && there).then_some(Installed { dir, version })
}

/// An antivirus can take Shoko.exe away and leave the rest. That must not be in the way of repairing or removing it.
fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

#[derive(Default)]
pub struct Progress {
    pub done: f32,
    /// Each step with where it begins. Not translated yet.
    pub steps: Vec<(f32, &'static str)>,
    pub result: Option<Result<(), String>>,
    /// The folder of an older copy that is still open and had to stay.
    pub stays: Option<PathBuf>,
    /// It failed because of the folder, so another one may help.
    pub elsewhere: bool,
}
pub type Shared = Arc<Mutex<Progress>>;

fn step(job: &Shared, at: f32, what: &'static str) {
    if let Ok(mut job) = job.lock() {
        job.done = at;
        job.steps.push((at, what));
    }
}

pub fn payload() -> Result<Vec<u8>, String> {
    static PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zst"));
    if PACKED.is_empty() {
        return Err(tr("This setup was built without Shoko inside.").into());
    }
    zstd::decode_all(PACKED).map_err(|_| tr("This setup is damaged. Download it again.").into())
}

pub fn install(places: &Places, options: Options, job: &Shared) -> Result<(), String> {
    step(job, 0.02, key("Unpacking||step"));
    put(places, options, job, &payload()?)
}

fn put(places: &Places, options: Options, job: &Shared, bytes: &[u8]) -> Result<(), String> {
    step(job, 0.3, key("Copying files"));
    let (dir, exe) = (&places.dir, places.exe());
    let elsewhere = |why: String| {
        if let Ok(mut job) = job.lock() {
            job.elsewhere = true;
        }
        why
    };
    if !dir.is_absolute() {
        return Err(elsewhere(tr("Choose a folder in Options.").into()));
    }
    let cant = |e: io::Error| match e.kind() {
        io::ErrorKind::PermissionDenied => {
            let text = key("Setup can't write to {folder}. Choose another folder in Options.");
            elsewhere(fill(text, &[("folder", &dir.display())]))
        }
        _ => fill("Setup couldn't write to {folder} ({why}).", &[("folder", &dir.display()), ("why", &e)]),
    };
    check_location(dir)?;
    fs::create_dir_all(dir).map_err(cant)?;
    check_location(dir)?;
    let occupied = [EXE, UNINSTALLER].into_iter().chain(NOTICES.map(|n| n.0)).any(|n| dir.join(n).exists());
    if occupied {
        if !installation(dir) || !installed(places).is_some_and(|here| same(&here.dir, dir)) {
            let text = tr("There are other files with the same names here. Choose an empty folder in Options.");
            return Err(elsewhere(text.into()));
        }
        // Our own folder, checked: what an earlier update set aside or a crash left half-written can go.
        sweep_stages(dir);
    }
    let first = !occupied;
    let new = write_stage(dir, EXE, bytes).map_err(cant)?;
    put_in_place(&new, &exe)
        .map_err(|e| e.map_or_else(|| tr("Shoko is busy. Close it, then try again.").into(), cant))?;
    if let Some(old) = installed(places).filter(|o| !same(&o.dir, dir)) {
        // The old place may be a link too, so the same care as when uninstalling.
        if remove_files(&old.dir).is_err()
            && let Ok(mut job) = job.lock()
        {
            job.stays = Some(old.dir);
        }
    }
    for (name, text) in NOTICES {
        replace(dir, name, text.as_bytes()).map_err(cant)?;
    }
    let uninstaller = dir.join(UNINSTALLER);
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if !same(&me, &uninstaller) {
        replace(dir, UNINSTALLER, &fs::read(me).map_err(cant)?).map_err(cant)?;
    }

    if first {
        // A first try that was cut off left its half-written programs. The notices have names anyone could use.
        sweep(dir, |file| [EXE, UNINSTALLER].iter().any(|name| is_stage_of(file, name)));
    }

    step(job, 0.6, key("Adding shortcuts"));
    for (on, folder) in [(options.start_menu, &places.start_menu), (options.desktop, &places.desktop)] {
        let link = folder.join(LINK);
        if on {
            let _ = fs::create_dir_all(folder);
            win::make_shortcut(&link, &exe, tr("Open and make archives"))
                .map_err(|e| fill("A shortcut couldn't be made ({why}).", &[("why", &e)]))?;
        } else {
            remove_shortcut(&link, &exe);
        }
    }

    step(job, 0.75, key("Setting up the right-click menu"));
    unregister(places);
    if options.menu {
        add_menus(places)?;
    }
    if options.open_with {
        add_open_with(places)?;
    }

    step(job, 0.9, key("Registering with Windows"));
    let key = places.uninstall_key();
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let size: u64 = files.filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
    let uninstall = format!("\"{}\"", uninstaller.display());
    for (name, value) in [
        ("DisplayName", "Shoko"),
        ("DisplayVersion", env!("CARGO_PKG_VERSION")),
        ("Publisher", "invictus-1"),
        ("DisplayIcon", &format!("{},0", exe.display())),
        ("InstallLocation", &dir.display().to_string()),
        ("UninstallString", &uninstall),
        ("QuietUninstallString", &format!("{uninstall} --uninstall --quiet")),
    ] {
        win::reg_set(&key, name, Value::Text(value))?;
    }
    for (name, value) in [("EstimatedSize", (size / 1024) as u32), ("NoModify", 1), ("NoRepair", 1)] {
        win::reg_set(&key, name, Value::Number(value))?;
    }
    if places.root.is_empty() {
        win::refresh_explorer();
    }
    step(job, 1.0, shoko_words::key("Done||finished"));
    Ok(())
}

/// Moves the new program over the old one. A running Shoko (a second window, a job from Explorer) can be renamed but
/// not replaced, so it is set aside first; that copy goes now if it can, or at the next update or uninstall. `None`
/// means the old one couldn't even be moved aside. Either way the new one is gone and the old one is in place.
fn put_in_place(new: &Path, exe: &Path) -> Result<(), Option<io::Error>> {
    let give_up = |e| {
        let _ = fs::remove_file(new);
        e
    };
    if !exe.exists() {
        return rename(new, exe).map_err(|e| give_up(Some(e)));
    }
    let aside = stage_name(exe.parent().unwrap_or(Path::new(".")), EXE, "old");
    rename(exe, &aside).map_err(|_| give_up(None))?;
    if let Err(e) = rename(new, exe) {
        // Better the old one than none.
        let _ = rename(&aside, exe);
        return Err(give_up(Some(e)));
    }
    let _ = fs::remove_file(&aside);
    Ok(())
}

#[test]
fn an_update_works_while_shoko_runs() {
    let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-running-{id}"));
    fs::create_dir(&root).unwrap();
    let exe = root.join(EXE);
    // Any small program stands in for Shoko: Windows' own ping, waiting a few seconds.
    let system = std::env::var_os("SystemRoot").map_or(PathBuf::from(r"C:\Windows"), PathBuf::from);
    fs::copy(system.join(r"System32\PING.EXE"), &exe).unwrap();
    let mut running = std::process::Command::new(&exe)
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(fs::write(&exe, b"x").is_err(), "a running program can't be written");
    let new = write_stage(&root, EXE, b"MZ new version").unwrap();
    put_in_place(&new, &exe).unwrap();
    assert_eq!(fs::read(&exe).unwrap(), b"MZ new version");
    let names =
        || fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
    let set_aside = names().into_iter().filter(|n| n != EXE).collect::<Vec<_>>();
    assert!(set_aside.len() == 1 && is_stage(&set_aside[0]) && set_aside[0].ends_with(".old"), "{set_aside:?}");
    running.kill().unwrap();
    running.wait().unwrap();
    // The next update (or uninstall) in this checked folder clears it.
    sweep_stages(&root);
    assert_eq!(names(), [EXE]);
    fs::remove_dir_all(&root).unwrap();
}

// Renaming a fresh file also avoids writing through a second hard link.
fn replace(dir: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    let pending = write_stage(dir, name, contents)?;
    rename(&pending, &dir.join(name)).inspect_err(|_| {
        let _ = fs::remove_file(&pending);
    })
}

/// A name beside `name` that nothing has used: `Shoko.exe.<stamp>.new` for a file being written, `.old` for one set
/// aside. A copy a crash left behind never blocks the next install, and `sweep_stages` knows them by their shape.
fn stage_name(dir: &Path, name: &str, kind: &str) -> PathBuf {
    loop {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos() ^ u128::from(std::process::id());
        let path = dir.join(format!("{name}.{stamp:x}.{kind}"));
        if fs::symlink_metadata(&path).is_err() {
            return path;
        }
    }
}

fn write_stage(dir: &Path, name: &str, contents: &[u8]) -> io::Result<PathBuf> {
    use std::io::Write;
    for _ in 0..10 {
        let pending = stage_name(dir, name, "new");
        let mut file = match fs::File::create_new(&pending) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        if let Err(e) = file.write_all(contents).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&pending);
            return Err(e);
        }
        return Ok(pending);
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Whether `file` is one of ours being written or set aside: `<our name>.new` or `.old` (older setups), or
/// `<our name>.<hex>.new` or `.old`.
fn is_stage(file: &str) -> bool {
    [EXE, UNINSTALLER].into_iter().chain(NOTICES.map(|n| n.0)).any(|name| is_stage_of(file, name))
}

fn is_stage_of(file: &str, name: &str) -> bool {
    let Some(rest) = file.strip_prefix(name).and_then(|r| r.strip_prefix('.')) else { return false };
    let stamp = rest.strip_suffix(".new").or_else(|| rest.strip_suffix(".old"));
    matches!(rest, "new" | "old")
        || stamp.is_some_and(|s| !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Only in Shoko's own folder, after it was checked: removes plain files `is_stage` knows. One still in use (a
/// Shoko window open since before the last update) stays until next time.
fn sweep_stages(dir: &Path) {
    sweep(dir, is_stage);
}

fn sweep(dir: &Path, ours: impl Fn(&str) -> bool) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let plain = entry.path().symlink_metadata().is_ok_and(|m| m.is_file() && !shoko_shell::is_link(&m));
        if plain && entry.file_name().to_str().is_some_and(&ours) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Shoko's two programs are there and are programs, or only the uninstaller is (see `missing`). The notices (licence and terms) are no evidence: their text
/// changes between versions and older versions had fewer, so where one is present it only has to be a plain file.
/// The registration is checked as well wherever this decides anything.
fn installation(dir: &Path) -> bool {
    let program = |name| {
        let path = dir.join(name);
        let plain = fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !shoko_shell::is_link(&m));
        let mut start = [0; 2];
        plain
            && fs::File::open(&path).and_then(|mut f| io::Read::read_exact(&mut f, &mut start)).is_ok()
            && start == *b"MZ"
    };
    (program(EXE) || missing(&dir.join(EXE)))
        && program(UNINSTALLER)
        && NOTICES.iter().all(|(name, _)| match fs::symlink_metadata(dir.join(name)) {
            Ok(m) => m.is_file() && !shoko_shell::is_link(&m),
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        })
}

#[test]
fn names_alone_are_not_an_installation() {
    let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-record-{id}"));
    fs::create_dir(&root).unwrap();
    for name in [EXE, UNINSTALLER] {
        fs::File::create_new(root.join(name)).unwrap();
    }
    assert!(!installation(&root), "empty files aren't programs");
    for name in [EXE, UNINSTALLER] {
        fs::write(root.join(name), b"MZ made up").unwrap();
    }
    assert!(installation(&root), "older versions had fewer notices");
    // Notices from an older version, with other text: still Shoko's, so an update or uninstall goes ahead.
    fs::write(root.join("License.txt"), "MIT License\n").unwrap();
    fs::write(root.join("Additional terms.txt"), "# Additional terms, an older wording\n").unwrap();
    assert!(installation(&root));
    fs::remove_file(root.join("License.txt")).unwrap();
    fs::create_dir(root.join("License.txt")).unwrap();
    assert!(!installation(&root), "a folder where a notice should be");
    fs::remove_dir_all(&root).unwrap();
}

/// Folders and a part of the registry of its own for one test, like the self-test. Gone afterwards.
#[cfg(test)]
struct Trial(PathBuf, Places);

#[cfg(test)]
impl Trial {
    fn new(name: &str) -> Trial {
        let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("shoko-{name}-{id}"));
        let mut places = Places::test(&root);
        places.root = format!(r"Software\Shoko-selftest-{name}-{id}\");
        Trial(root, places)
    }

    fn install(&self) -> Result<Option<PathBuf>, String> {
        let (options, job) = (Options::current(&self.1), Shared::default());
        put(&self.1, options, &job, b"MZ made up")?;
        let stays = job.lock().unwrap().stays.take();
        Ok(stays)
    }

    fn registered(&self) -> bool {
        win::reg_get(&self.1.uninstall_key(), "DisplayName").is_some()
            || win::reg_get(&self.1.menus()[0].0, "MUIVerb").is_some()
    }
}

#[cfg(test)]
impl Drop for Trial {
    fn drop(&mut self) {
        win::reg_delete(self.1.root.trim_end_matches('\\'));
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_missing_program_can_be_repaired_and_removed() {
    let trial = Trial::new("missing");
    let exe = trial.1.exe();
    assert_eq!(trial.install(), Ok(None));
    fs::remove_file(&exe).unwrap();
    assert_eq!(trial.install(), Ok(None));
    assert_eq!(fs::read(&exe).unwrap(), b"MZ made up");
    // Something else under that name isn't a missing one.
    fs::write(&exe, "theirs").unwrap();
    assert!(trial.install().is_err() && uninstall(&trial.1, &Default::default()).is_err());
    assert_eq!(fs::read(&exe).unwrap(), b"theirs");
    fs::remove_file(&exe).unwrap();
    assert!(trial.registered());
    fs::create_dir_all(trial.1.work.join("turns")).unwrap();
    uninstall(&trial.1, &Default::default()).unwrap();
    assert!(!trial.registered() && !trial.1.dir.exists() && !trial.1.work.exists());
    assert!(uninstall(&trial.1, &Default::default()).is_err(), "nothing is registered any more");
}

#[test]
fn a_first_try_that_was_cut_off_leaves_nothing() {
    let trial = Trial::new("cut");
    let dir = &trial.1.dir;
    fs::create_dir_all(dir).unwrap();
    let ours = [dir.join("Shoko.exe.18c0ffee.new"), dir.join("Uninstall Shoko.exe.18c0ffee.new")];
    let theirs = [dir.join("LICENSE.txt.new"), dir.join("Shoko.exe.mine.new")];
    ours.iter().chain(&theirs).for_each(|f| fs::write(f, "half").unwrap());
    trial.install().unwrap();
    assert!(!ours.iter().any(|f| f.exists()) && theirs.iter().all(|f| f.exists()));
}

#[test]
fn an_old_folder_that_has_to_stay_is_told() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut trial = Trial::new("moved");
    trial.install().unwrap();
    let old = trial.1.dir.clone();
    // Like a program that runs: it can't be deleted.
    let open = fs::File::options().read(true).share_mode(1).open(trial.1.exe()).unwrap();
    trial.1.dir = trial.0.join("Other").join("Shoko");
    assert_eq!(trial.install(), Ok(Some(old.clone())));
    drop(open);
    assert!(old.join(EXE).exists() && trial.1.exe().exists());
    trial.1.dir = trial.0.join("Third").join("Shoko");
    assert_eq!(trial.install(), Ok(None));
    assert!(!trial.0.join("Other").join("Shoko").exists());
}

#[test]
fn leftovers_never_block_and_go_only_when_ours() {
    let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-stages-{id}"));
    fs::create_dir(&root).unwrap();
    for stale in ["Shoko.exe.new", "Shoko.exe.old", "License.txt.new", "Shoko.exe.1a2b3c.old"] {
        fs::write(root.join(stale), "left by a crash").unwrap();
    }
    let staged = write_stage(&root, EXE, b"MZ new").unwrap();
    assert!(is_stage(staged.file_name().unwrap().to_str().unwrap()));
    replace(&root, "License.txt", b"new text").unwrap();
    assert_eq!(fs::read(root.join("License.txt")).unwrap(), b"new text");
    let theirs = ["Shoko.exe.new.txt", "Shoko.exe.backup", "Shoko.exe.xyz.old", "My.exe.old", "Shoko.exe.old.new"];
    for name in theirs {
        assert!(!is_stage(name), "{name}");
        fs::write(root.join(name), "someone else's").unwrap();
    }
    sweep_stages(&root);
    let mut left: Vec<_> =
        fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    let mut expected: Vec<_> = theirs.iter().map(|n| n.to_string()).chain(["License.txt".to_owned()]).collect();
    expected.sort();
    assert_eq!(left, expected);
    fs::remove_dir_all(&root).unwrap();
}

/// Antivirus likes to look at a new exe for a moment, and nobody can move it meanwhile.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut result = fs::rename(from, to);
    for _ in 0..30 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        result = fs::rename(from, to);
    }
    result
}

fn add_menus(places: &Places) -> Result<(), String> {
    let exe = places.exe().display().to_string();
    for (key, items) in places.menus() {
        let values = [
            ("MUIVerb", "Shoko"),
            ("Icon", &exe),
            ("SubCommands", ""),
            ("MultiSelectModel", "Player"),
            ("NeverDefault", ""),
        ];
        for (name, value) in values {
            win::reg_set(&key, name, Value::Text(value))?;
        }
        for (i, (label, verb)) in items.iter().enumerate() {
            let item = format!(r"{key}\shell\{i}");
            win::reg_set(&item, "MUIVerb", Value::Text(tr(label)))?;
            win::reg_set(&item, "MultiSelectModel", Value::Text("Player"))?;
            let verb = if verb.is_empty() { String::new() } else { format!("{verb} ") };
            win::reg_set(&format!(r"{item}\command"), "", Value::Text(&format!("\"{exe}\" {verb}\"%1\"")))?;
        }
    }
    Ok(())
}

/// Offers Shoko under "Open with" and in Default apps. It never takes over a file type by itself.
fn add_open_with(places: &Places) -> Result<(), String> {
    let exe = places.exe().display().to_string();
    let class = places.class(PROGID);
    win::reg_set(&class, "", Value::Text(tr("Archive||the type of file")))?;
    win::reg_set(&format!(r"{class}\DefaultIcon"), "", Value::Text(&format!("{exe},0")))?;
    win::reg_set(&format!(r"{class}\shell\open\command"), "", Value::Text(&format!("\"{exe}\" \"%1\"")))?;
    let about = places.key(r"Software\Shoko\Capabilities");
    win::reg_set(&about, "ApplicationName", Value::Text("Shoko"))?;
    win::reg_set(&about, "ApplicationDescription", Value::Text(tr("Open and make archives")))?;
    for e in EXTENSIONS {
        win::reg_set(&places.class(&format!(r"{e}\OpenWithProgids")), PROGID, Value::Text(""))?;
        win::reg_set(&format!(r"{about}\FileAssociations"), e, Value::Text(PROGID))?;
    }
    win::reg_set(&places.key(r"Software\RegisteredApplications"), "Shoko", Value::Text(r"Software\Shoko\Capabilities"))
}

fn unregister(places: &Places) {
    for (key, _) in places.menus() {
        win::reg_delete(&key);
    }
    win::reg_delete(&places.class(PROGID));
    win::reg_delete(&places.key(r"Software\Shoko"));
    win::reg_delete_value(&places.key(r"Software\RegisteredApplications"), "Shoko");
    for e in EXTENSIONS {
        // The key is shared with other programs; only our own value goes.
        win::reg_delete_value(&places.class(&format!(r"{e}\OpenWithProgids")), PROGID);
    }
}

pub fn uninstall(places: &Places, job: &Shared) -> Result<(), String> {
    let local = places.local.join("Shoko");
    if !removal_root(&places.dir)
        || !removal_root(&places.roaming.join("Shoko"))
        || !removal_root(&places.copies)
        || !removal_root(&local.join("Problems"))
        || !removal_root(&local.join("spool"))
    {
        return Err(tr("The program or data folder is linked or unreadable. Nothing was removed.").into());
    }
    step(job, 0.05, key("Removing files"));
    let exe = places.exe();
    if !installed(places).is_some_and(|item| same(&item.dir, &places.dir)) {
        return Err(tr("Shoko couldn't confirm its registered location. Nothing was removed.").into());
    }
    remove_files(&places.dir)?;
    step(job, 0.4, key("Removing shortcuts"));
    remove_shortcut(&places.start_menu.join(LINK), &exe);
    remove_shortcut(&places.desktop.join(LINK), &exe);
    step(job, 0.6, key("Removing the right-click menu"));
    unregister(places);
    win::reg_delete(&places.uninstall_key());
    if places.root.is_empty() {
        win::refresh_explorer();
    }
    step(job, 0.85, key("Tidying up"));
    forget(&places.roaming.join("Shoko"), &places.local.join("Shoko"));
    forget_copies(&places.copies);
    forget_work(&places.work);
    step(job, 1.0, shoko_words::key("Done||finished"));
    Ok(())
}

/// Removes the settings, the list of recent archives, the list of problems and the right-click scratch
/// folder. Only files Shoko makes go, never whatever else is there.
///
/// Never assume a linked profile or subfolder belongs to this app.
fn forget(roaming: &Path, local: &Path) {
    let trusted = |dir: &Path| checked_path(dir, true) && dir.is_dir();
    if trusted(roaming) {
        for name in ["recent.txt", "settings.txt"] {
            let _ = fs::remove_file(roaming.join(name));
        }
        let _ = fs::remove_dir(roaming);
    }
    if !trusted(local) {
        return;
    }
    let problems = local.join("Problems");
    if trusted(&problems) {
        // Another program may be reading one of them, so this is tried for a moment.
        for wait in [0, 250, 250, 500] {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            for name in ["problems.txt", "problems.tmp", "open.txt"] {
                let _ = fs::remove_file(problems.join(name));
            }
            if fs::remove_dir(&problems).is_ok() || !problems.exists() {
                break;
            }
        }
    }
    let spool = local.join("spool");
    if trusted(&spool) {
        // Someone may swap a folder for a link right now, so nothing goes but files with Shoko's own names.
        for job in [
            "zip",
            "7z",
            "fast",
            "pack",
            "add",
            "extract-here",
            "extract-own",
            "extract",
            "convert",
            "test",
            "problems",
        ] {
            if !trusted(&spool.join(job)) {
                continue;
            }
            let _ = fs::remove_file(spool.join(job).join("leader"));
            let _ = fs::remove_dir(spool.join(job));
        }
        let _ = fs::remove_dir(spool);
    }
    let _ = fs::remove_dir(local);
}

/// Only verified job contents. A folder doesn't go just because it is named Shoko.
fn forget_copies(copies: &Path) {
    if checked_path(copies, true) {
        shoko_shell::copies::sweep(copies, false);
        let _ = fs::remove_dir(copies);
    }
}

/// The files for taking turns, and notes about work that is over. A note about something that is still there stays, so
/// a later Shoko can find it. Whatever another Shoko has locked is in use.
fn forget_work(work: &Path) {
    let trusted = |dir: &Path| checked_path(dir, true) && dir.is_dir();
    let remove = |path: PathBuf, over: &dyn Fn(&fs::File) -> bool| {
        let plain = path.symlink_metadata().is_ok_and(|m| m.is_file() && !shoko_shell::is_link(&m));
        if plain
            && let Ok(file) = fs::File::options().read(true).write(true).open(&path)
            && file.try_lock().is_ok()
            && over(&file)
        {
            let _ = fs::remove_file(&path);
        }
    };
    if !trusted(work) {
        return;
    }
    let (turns, notes) = (work.join("turns"), work.join("unfinished"));
    if trusted(&turns) {
        for row in 0..64 {
            remove(turns.join(row.to_string()), &|file| file.metadata().is_ok_and(|m| m.len() == 0));
        }
        let _ = fs::remove_dir(turns);
    }
    if trusted(&notes) {
        for note in fs::read_dir(&notes).into_iter().flatten().flatten() {
            let name = note.file_name();
            if let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".work")) {
                remove(note.path(), &|file| work_is_over(file, id));
            }
        }
        let _ = fs::remove_dir(notes);
    }
    let _ = fs::remove_dir(work);
}

/// The note says what it is about, and that is gone, although the folder around it is there. On a drive that was taken
/// out, nobody knows.
fn work_is_over(note: &fs::File, id: &str) -> bool {
    use io::{BufRead, Read};
    let mut lines = io::BufReader::new(note.take(1 << 17)).lines();
    let mut line = || lines.next()?.ok();
    let (Some(head), Some(stamp), Some(path)) = (line(), line(), line()) else { return false };
    let path = Path::new(&path);
    let name = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix(".shoko-"));
    id.len() == 32
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(head.as_str(), "Shoko 2" | "Shoko 3")
        && stamp.parse::<u128>().is_ok()
        && path.is_absolute()
        && name.and_then(|n| n.split_once('-')).is_some_and(|(_, own)| own == id)
        && missing(path)
        && path.parent().is_some_and(|p| p.symlink_metadata().is_ok())
}

/// `link` from `shoko_shell::is_link`: a junction, symbolic link or mount point. A OneDrive folder is not one.
fn ordinary(attributes: u32, link: bool, folder: bool) -> bool {
    !link && (attributes & 0x10 != 0) == folder
}

fn checked_path(path: &Path, folder: bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    if !path.is_absolute() || path.components().any(|c| c == std::path::Component::ParentDir) {
        return false;
    }
    for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(p) {
            Ok(m) if ordinary(m.file_attributes(), shoko_shell::is_link(&m), folder || p != path) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    true
}

fn check_location(dir: &Path) -> Result<(), String> {
    if !checked_path(dir, true)
        || [EXE, UNINSTALLER].into_iter().chain(NOTICES.map(|n| n.0)).any(|name| !checked_path(&dir.join(name), false))
    {
        return Err(tr("Shoko couldn't check its folder or found a link. Check the location and try again.").into());
    }
    Ok(())
}

#[test]
fn only_plain_paths_will_do() {
    assert!(ordinary(0x10, false, true));
    assert!(ordinary(0x80, false, false));
    // A reparse point that isn't a link, like a OneDrive folder or file on demand, is ordinary.
    assert!(ordinary(0x410, false, true) && ordinary(0x420, false, false));
    for flags in [0x400, 0x410, 0x420, 0x1410] {
        assert!(!ordinary(flags, true, true) && !ordinary(flags, true, false));
    }
    assert!(!ordinary(0x10, false, false) && !ordinary(0x80, false, true));
    assert!(check_location(Path::new("relative")).is_err());
    let root = std::env::temp_dir().join("Shoko").join("..").join("another");
    assert!(check_location(&root).is_err());
}

/// Check first, including the parents of a moved installation.
fn remove_files(dir: &Path) -> Result<(), String> {
    check_location(dir)?;
    if !installation(dir) {
        return Err(tr("Shoko couldn't verify its files here. Nothing was removed.").into());
    }
    let exe = dir.join(EXE);
    if exe.exists() {
        fs::remove_file(exe).map_err(|_| tr("Shoko is still open. Close it, then try again.").to_owned())?;
    }
    for name in [UNINSTALLER].into_iter().chain(NOTICES.map(|n| n.0)) {
        let _ = fs::remove_file(dir.join(name));
    }
    sweep_stages(dir);
    let _ = fs::remove_dir(dir);
    Ok(())
}

/// Leaves a shortcut alone if it opens something else.
fn remove_shortcut(link: &Path, exe: &Path) {
    if opens(link, exe) {
        let _ = fs::remove_file(link);
    }
}

pub fn opens(link: &Path, exe: &Path) -> bool {
    win::shortcut_target(link).is_some_and(|t| t.as_os_str().eq_ignore_ascii_case(exe))
}

fn same(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(at: &Path, to: &Path) {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(at).arg(to).output();
        assert!(made.unwrap().status.success());
    }

    /// The folders as Shoko leaves them, and a file of someone else's beside the list of problems.
    fn fill(root: &Path) {
        for (file, text) in [
            (r"roaming\settings.txt", "theme=Windows"),
            (r"roaming\recent.txt", ""),
            (r"local\Problems\problems.txt", ""),
            (r"local\Problems\open.txt", "1"),
            (r"local\spool\zip\leader", ""),
            (r"local\spool\problems\leader", ""),
        ] {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
    }

    #[test]
    fn only_verified_temporary_copies_go() {
        let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("shoko-copies-{id}"));
        let copies = root.join("Shoko");
        let dir = copies.join("take-abcdef012345");
        fs::create_dir_all(&dir).unwrap();
        fs::File::create_new(dir.join("page")).unwrap();
        fs::File::create_new(copies.join("keep")).unwrap();
        forget_copies(&copies);
        assert!(dir.join("page").exists());
        shoko_shell::copies::finished(&dir, &["page".into()].into());
        forget_copies(&copies);
        assert!(!dir.exists() && copies.join("keep").exists());
    }

    #[test]
    fn finished_work_is_forgotten_and_the_rest_stays() {
        let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("shoko-work-{id}"));
        let work = root.join("Shoko-work");
        let (turns, notes) = (work.join("turns"), work.join("unfinished"));
        let fill = || {
            fs::create_dir_all(&turns).unwrap();
            fs::create_dir_all(&notes).unwrap();
            for row in ["0", "63"] {
                fs::write(turns.join(row), "").unwrap();
            }
        };
        let note = |n: u32, folder: &Path| {
            let (id, at) = (format!("{n:032x}"), notes.join(format!("{n:032x}.work")));
            let path = folder.join(format!(".shoko-partial-{id}"));
            fs::write(&at, format!("Shoko 3\n5\n{}\narchive ?\n", path.display())).unwrap();
            (at, path)
        };
        fill();
        note(1, &root);
        forget_work(&work);
        assert!(!work.exists());

        fill();
        let (over, _) = note(1, &root);
        let (open, path) = note(2, &root);
        fs::write(path, "half").unwrap();
        let (away, _) = note(3, &root.join("a drive that was taken out"));
        let (busy, _) = note(4, &root);
        let held = fs::File::open(&busy).unwrap();
        held.lock().unwrap();
        let row = fs::File::open(turns.join("63")).unwrap();
        row.lock().unwrap();
        let theirs = [turns.join("64"), turns.join("1"), notes.join("theirs.work"), work.join("theirs.txt")];
        theirs.iter().for_each(|f| fs::write(f, "theirs").unwrap());
        forget_work(&work);
        assert!(!over.exists() && !turns.join("0").exists());
        assert!([open, away, busy, turns.join("63")].iter().chain(&theirs).all(|f| f.exists()));
        drop((held, row));

        // Never through a link.
        let (mine, other) = (root.join("mine"), root.join("linked"));
        fs::create_dir(&mine).unwrap();
        link(&other, &work);
        forget_work(&other);
        link(&mine.join("turns"), &turns);
        forget_work(&mine);
        assert!(turns.join("63").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_linked_install_folder_is_left_alone() {
        let root = std::env::temp_dir().join(format!("shoko-install-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (dir, other) = (root.join("Shoko"), root.join("other"));
        fs::create_dir_all(&other).unwrap();
        for name in [EXE, UNINSTALLER, "LICENSE.txt", "theirs.txt"] {
            fs::write(other.join(name), "made up").unwrap();
        }
        link(&dir, &other);
        remove_files(&dir).unwrap_err();
        let left = |d: &Path| fs::read_dir(d).unwrap().count();
        assert!(other.join(EXE).exists() && other.join(UNINSTALLER).exists());
        assert_eq!(left(&other), 4);
        assert!(fs::symlink_metadata(&dir).unwrap().is_symlink());
        // A real folder goes as before.
        fs::remove_dir(&dir).unwrap_or_else(|_| drop(fs::remove_file(&dir)));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(EXE), "MZ made up").unwrap();
        fs::write(dir.join(UNINSTALLER), "MZ made up").unwrap();
        for (name, text) in NOTICES {
            fs::write(dir.join(name), text).unwrap();
        }
        remove_files(&dir).unwrap();
        assert!(!dir.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_stays_and_links_lead_nowhere() {
        let root = std::env::temp_dir().join(format!("shoko-forget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (mine, other) = (root.join("mine"), root.join("other"));
        let (roaming, local) = (mine.join("roaming"), mine.join("local"));
        fill(&mine);
        forget(&roaming, &local);
        assert!(!roaming.exists() && !local.exists());
        // Someone else's file stays, and the folder with it.
        fill(&mine);
        fs::write(local.join(r"Problems\theirs.txt"), "x").unwrap();
        forget(&roaming, &local);
        let left = |d: &Path| fs::read_dir(d).unwrap().map(|f| f.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!((left(&local), left(&local.join("Problems"))), (vec!["Problems".into()], vec!["theirs.txt".into()]));
        fs::remove_dir_all(&local).unwrap();
        // Only what is surely Shoko's goes from the scratch folder too.
        fill(&mine);
        fs::write(local.join(r"spool\zip\theirs.txt"), "x").unwrap();
        fs::write(local.join(r"spool\theirs.txt"), "x").unwrap();
        forget(&roaming, &local);
        assert!(local.join(r"spool\zip\theirs.txt").exists() && local.join(r"spool\theirs.txt").exists());
        fs::remove_dir_all(&local).unwrap();

        // Links in place of the folders: nothing behind them is touched.
        fill(&other);
        link(&roaming, &other.join("roaming"));
        link(&local, &other.join("local"));
        forget(&roaming, &local);
        assert!(other.join(r"roaming\settings.txt").exists() && other.join(r"local\Problems\problems.txt").exists());
        assert!(other.join(r"local\spool\zip\leader").exists());

        // The same one folder further down.
        fs::remove_dir_all(&mine).unwrap();
        fill(&other);
        fs::create_dir_all(&local).unwrap();
        link(&local.join("Problems"), &other.join(r"local\Problems"));
        link(&local.join("spool"), &other.join(r"local\spool"));
        forget(&roaming, &local);
        assert!(other.join(r"local\Problems\problems.txt").exists());
        assert!(other.join(r"local\spool\zip\leader").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Check before closing the app, changing registration or removing any shortcuts.
/// A missing leaf is normal. An unreadable or redirected ancestor is not.
fn removal_root(root: &std::path::Path) -> bool {
    removal_chain(root, |p| match std::fs::symlink_metadata(p) {
        Ok(m) => m.is_dir() && !shoko_shell::is_link(&m),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    })
}
fn removal_chain(root: &std::path::Path, check: impl FnMut(&std::path::Path) -> bool) -> bool {
    use std::path::{Component, Prefix};
    root.is_absolute()
        && matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && root.file_name().is_some()
        && !root.to_string_lossy().split(['/', '\\']).skip(1).any(|s| s.contains(':') || s.ends_with([' ', '.']))
        && root.ancestors().collect::<Vec<_>>().into_iter().rev().all(check)
}

#[test]
fn removing_stops_before_a_linked_root() {
    use std::path::Path;
    let root = Path::new(r"Q:\Sample\Books\Local");
    assert!(removal_chain(root, |_| true));
    for denied in root.ancestors() {
        let mut reached = false;
        assert!(!removal_chain(root, |p| {
            assert!(!reached);
            reached = p == denied;
            !reached
        }));
        assert!(reached);
    }
    for bad in [r"relative", r"Q:\Sample\..\Local", r"Q:\Sample. \Local", r"Q:\", r"\\server\share\App"] {
        assert!(!removal_chain(Path::new(bad), |_| true));
    }
}
