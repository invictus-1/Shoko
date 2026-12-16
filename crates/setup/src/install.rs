// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What the setup changes on the PC, and how it changes it back. Everything is per user. Every
//! location is in `Places`, so the self-test can point all of them somewhere harmless.

use crate::items::{ARCHIVE_MENU, EXTENSIONS, FILE_MENU};
use crate::win::{self, Folder, Value};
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
            let items = if matches!(*e, ".7z" | ".cb7") { &ARCHIVE_MENU[..5] } else { &ARCHIVE_MENU[..] };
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
    (dir.is_absolute() && dir.join(EXE).is_file()).then_some(Installed { dir, version })
}

#[derive(Default)]
pub struct Progress {
    pub done: f32,
    /// Each step with where it begins.
    pub steps: Vec<(f32, &'static str)>,
    pub result: Option<Result<(), String>>,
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
        return Err("This setup was built without Shoko inside.".into());
    }
    zstd::decode_all(PACKED).map_err(|_| "This setup is damaged. Download it again.".into())
}

pub fn install(places: &Places, options: Options, job: &Shared) -> Result<(), String> {
    step(job, 0.02, "Unpacking");
    let bytes = payload()?;
    step(job, 0.3, "Copying files");
    let (dir, exe) = (&places.dir, places.exe());
    if !dir.is_absolute() {
        return Err("Choose a folder in Options.".into());
    }
    let cant = |e: io::Error| match e.kind() {
        io::ErrorKind::PermissionDenied => {
            format!("Setup can't write to {}. Choose another folder in Options.", dir.display())
        }
        _ => format!("Setup couldn't write to {} ({e}).", dir.display()),
    };
    check_location(dir)?;
    fs::create_dir_all(dir).map_err(cant)?;
    check_location(dir)?;
    let new = dir.join("Shoko.exe.new");
    {
        use std::io::Write;
        let mut pending = fs::File::create_new(&new).map_err(cant)?;
        pending.write_all(&bytes).and_then(|()| pending.sync_all()).map_err(cant)?;
    }
    if exe.exists() {
        // A running exe can be renamed but not replaced. Shoko deletes the old one when it next starts.
        let old = dir.join("Shoko.exe.old");
        let _ = fs::remove_file(&old);
        if rename(&exe, &old).is_err() {
            let _ = fs::remove_file(&new);
            return Err("Shoko is busy. Close it, then try again.".into());
        }
        if let Err(e) = rename(&new, &exe) {
            // Better the old one than none.
            let _ = rename(&old, &exe);
            let _ = fs::remove_file(&new);
            return Err(cant(e));
        }
        let _ = fs::remove_file(&old);
    } else {
        rename(&new, &exe).map_err(cant)?;
    }
    if let Some(old) = installed(places).filter(|o| !same(&o.dir, dir)) {
        // The old place may be a link too, so the same care as when uninstalling.
        let _ = remove_files(&old.dir, shoko_shell::raised());
    }
    for (name, text) in NOTICES {
        fs::write(dir.join(name), text).map_err(cant)?;
    }
    let uninstaller = dir.join(UNINSTALLER);
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if !same(&me, &uninstaller) {
        fs::copy(me, &uninstaller).map_err(cant)?;
    }

    step(job, 0.6, "Adding shortcuts");
    for (on, folder) in [(options.start_menu, &places.start_menu), (options.desktop, &places.desktop)] {
        let link = folder.join(LINK);
        if on {
            let _ = fs::create_dir_all(folder);
            win::make_shortcut(&link, &exe, "Open and make archives")
                .map_err(|e| format!("A shortcut couldn't be made ({e})."))?;
        } else {
            remove_shortcut(&link, &exe);
        }
    }

    step(job, 0.75, "Setting up the right-click menu");
    unregister(places);
    if options.menu {
        add_menus(places)?;
    }
    if options.open_with {
        add_open_with(places)?;
    }

    step(job, 0.9, "Registering with Windows");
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
    step(job, 1.0, "Done");
    Ok(())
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
            win::reg_set(&item, "MUIVerb", Value::Text(label))?;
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
    win::reg_set(&class, "", Value::Text("Archive"))?;
    win::reg_set(&format!(r"{class}\DefaultIcon"), "", Value::Text(&format!("{exe},0")))?;
    win::reg_set(&format!(r"{class}\shell\open\command"), "", Value::Text(&format!("\"{exe}\" \"%1\"")))?;
    let about = places.key(r"Software\Shoko\Capabilities");
    win::reg_set(&about, "ApplicationName", Value::Text("Shoko"))?;
    win::reg_set(&about, "ApplicationDescription", Value::Text("Open and make archives"))?;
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
    step(job, 0.05, "Removing files");
    let exe = places.exe();
    let raised = shoko_shell::raised();
    remove_files(&places.dir, raised)?;
    step(job, 0.4, "Removing shortcuts");
    remove_shortcut(&places.start_menu.join(LINK), &exe);
    remove_shortcut(&places.desktop.join(LINK), &exe);
    step(job, 0.6, "Removing the right-click menu");
    unregister(places);
    win::reg_delete(&places.uninstall_key());
    if places.root.is_empty() {
        win::refresh_explorer();
    }
    step(job, 0.85, "Tidying up");
    forget(&places.roaming.join("Shoko"), &places.local.join("Shoko"), raised);
    forget_copies(&places.copies, raised);
    step(job, 1.0, "Done");
    Ok(())
}

/// Removes the settings, the list of recent archives, the list of problems and the right-click scratch
/// folder. Only files Shoko makes go, never whatever else is there.
///
/// Never assume a linked profile or subfolder belongs to this app.
fn forget(roaming: &Path, local: &Path, _raised: bool) {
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
        for job in ["zip", "7z", "fast", "add", "extract-here", "convert", "test", "problems"] {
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

/// Removes the temporary copies of files that came out of archives. Whatever another program has open
/// stays. If there is a link in the folder or in its place, only the link goes.
fn forget_copies(copies: &Path, raised: bool) {
    for wait in [0, 250, 250, 500] {
        std::thread::sleep(std::time::Duration::from_millis(wait));
        clear(copies, raised);
        if fs::symlink_metadata(copies).is_err() {
            return;
        }
    }
}

fn clear(dir: &Path, raised: bool) {
    // Stops at the first file that is in use, so then the others are tried one by one. Not with an
    // administrator's rights: someone could put a link in the way between two steps.
    if fs::remove_dir_all(dir).is_ok() || raised || !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    for item in fs::read_dir(dir).into_iter().flatten().flatten() {
        match item.file_type() {
            Ok(kind) if kind.is_dir() => clear(&item.path(), raised),
            _ => drop(fs::remove_file(item.path())),
        }
    }
    let _ = fs::remove_dir(dir);
}

fn ordinary(attributes: u32, folder: bool) -> bool {
    attributes & 0x400 == 0 && (attributes & 0x10 != 0) == folder
}

fn checked_path(path: &Path, folder: bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    if !path.is_absolute() || path.components().any(|c| c == std::path::Component::ParentDir) {
        return false;
    }
    for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(p) {
            Ok(m) if ordinary(m.file_attributes(), folder || p != path) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    true
}

fn check_location(dir: &Path) -> Result<(), String> {
    if !checked_path(dir, true)
        || [EXE, "Shoko.exe.old", "Shoko.exe.new", UNINSTALLER]
            .into_iter()
            .chain(NOTICES.map(|n| n.0))
            .any(|name| !checked_path(&dir.join(name), false))
    {
        return Err("Shoko couldn't check its folder or found a link. Check the location and try again.".into());
    }
    Ok(())
}

#[test]
fn both_modes_require_plain_paths() {
    assert!(ordinary(0x10, true));
    assert!(ordinary(0x80, false));
    for flags in [0x400, 0x410, 0x420, 0x1410] {
        assert!(!ordinary(flags, true) && !ordinary(flags, false));
    }
    assert!(check_location(Path::new("relative")).is_err());
    let root = std::env::temp_dir().join("Shoko").join("..").join("another");
    assert!(check_location(&root).is_err());
}

/// Check first in both modes, including the parents of a moved installation.
fn remove_files(dir: &Path, _raised: bool) -> Result<(), String> {
    check_location(dir)?;
    let exe = dir.join(EXE);
    if exe.exists() {
        fs::remove_file(exe).map_err(|_| "Shoko is still open. Close it, then try again.".to_owned())?;
    }
    for name in ["Shoko.exe.old", "Shoko.exe.new", UNINSTALLER].into_iter().chain(NOTICES.map(|n| n.0)) {
        let _ = fs::remove_file(dir.join(name));
    }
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
    fn temporary_copies_go_too() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!("shoko-copies-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (copies, mine) = (root.join("Shoko"), root.join("mine"));
        let fill = || {
            fs::create_dir_all(copies.join(r"take-1\album")).unwrap();
            for file in [r"take-1\album\a.txt", r"take-1\album\b.txt", r"take-1\album\c.txt", r"take-1\d.txt"] {
                fs::write(copies.join(file), "x").unwrap();
            }
            // Opened files are read-only.
            let opened = copies.join("18f0");
            fs::create_dir_all(&opened).unwrap();
            fs::write(opened.join("e.txt"), "x").unwrap();
            let mut rights = fs::metadata(opened.join("e.txt")).unwrap().permissions();
            rights.set_readonly(true);
            fs::set_permissions(opened.join("e.txt"), rights).unwrap();
        };
        fs::create_dir_all(&mine).unwrap();
        fs::write(mine.join("photo.txt"), "x").unwrap();
        for raised in [false, true] {
            fill();
            link(&copies.join("link"), &mine);
            forget_copies(&copies, raised);
            assert!(!copies.exists() && mine.join("photo.txt").exists());
            link(&copies, &mine);
            forget_copies(&copies, raised);
            assert!(fs::symlink_metadata(&copies).is_err() && mine.join("photo.txt").exists());
        }
        // One is open in another program: the rest goes.
        fill();
        let held = copies.join(r"take-1\album\b.txt");
        let open = fs::File::options().read(true).share_mode(1).open(&held).unwrap();
        forget_copies(&copies, false);
        assert!(held.exists());
        let left = |d: &Path| fs::read_dir(d).unwrap().count();
        assert_eq!((left(&copies), left(&copies.join("take-1")), left(held.parent().unwrap())), (1, 1, 1));
        drop(open);
        forget_copies(&copies, false);
        assert!(!copies.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_linked_install_folder_is_left_alone_in_both_modes() {
        let root = std::env::temp_dir().join(format!("shoko-install-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (dir, other) = (root.join("Shoko"), root.join("other"));
        fs::create_dir_all(&other).unwrap();
        for name in [EXE, UNINSTALLER, "LICENSE.txt", "theirs.txt"] {
            fs::write(other.join(name), "made up").unwrap();
        }
        link(&dir, &other);
        remove_files(&dir, true).unwrap_err();
        let left = |d: &Path| fs::read_dir(d).unwrap().count();
        assert!(other.join(EXE).exists() && other.join(UNINSTALLER).exists());
        assert_eq!(left(&other), 4);
        assert!(fs::symlink_metadata(&dir).unwrap().is_symlink());
        remove_files(&dir, false).unwrap_err();
        assert!(other.join(EXE).exists() && other.join(UNINSTALLER).exists());
        assert_eq!(left(&other), 4);
        // A real folder goes as before, with an administrator's rights too.
        fs::remove_dir(&dir).unwrap_or_else(|_| drop(fs::remove_file(&dir)));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(EXE), "made up").unwrap();
        remove_files(&dir, true).unwrap();
        assert!(!dir.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_stays_and_links_lead_nowhere() {
        let root = std::env::temp_dir().join(format!("shoko-forget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (mine, other) = (root.join("mine"), root.join("other"));
        let (roaming, local) = (mine.join("roaming"), mine.join("local"));
        for raised in [false, true] {
            fill(&mine);
            forget(&roaming, &local, raised);
            assert!(!roaming.exists() && !local.exists());
        }
        // Someone else's file stays, and the folder with it.
        fill(&mine);
        fs::write(local.join(r"Problems\theirs.txt"), "x").unwrap();
        forget(&roaming, &local, false);
        let left = |d: &Path| fs::read_dir(d).unwrap().map(|f| f.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!((left(&local), left(&local.join("Problems"))), (vec!["Problems".into()], vec!["theirs.txt".into()]));
        fs::remove_dir_all(&local).unwrap();
        // With an administrator's rights, only what is surely Shoko's goes from the scratch folder too.
        fill(&mine);
        fs::write(local.join(r"spool\zip\theirs.txt"), "x").unwrap();
        fs::write(local.join(r"spool\theirs.txt"), "x").unwrap();
        forget(&roaming, &local, true);
        assert!(local.join(r"spool\zip\theirs.txt").exists() && local.join(r"spool\theirs.txt").exists());
        fs::remove_dir_all(&local).unwrap();

        // Links in place of the folders: an administrator's rights aren't used behind them.
        fill(&other);
        link(&roaming, &other.join("roaming"));
        link(&local, &other.join("local"));
        forget(&roaming, &local, true);
        assert!(other.join(r"roaming\settings.txt").exists() && other.join(r"local\Problems\problems.txt").exists());
        assert!(other.join(r"local\spool\zip\leader").exists());
        // The same stop applies without administrator rights.
        forget(&roaming, &local, false);
        assert!(other.join(r"roaming\settings.txt").exists() && other.join(r"local\Problems").exists());

        // The same one folder further down.
        fs::remove_dir_all(&mine).unwrap();
        fill(&other);
        fs::create_dir_all(&local).unwrap();
        link(&local.join("Problems"), &other.join(r"local\Problems"));
        link(&local.join("spool"), &other.join(r"local\spool"));
        forget(&roaming, &local, true);
        assert!(other.join(r"local\Problems\problems.txt").exists());
        assert!(other.join(r"local\spool\zip\leader").exists());
        forget(&roaming, &local, false);
        assert!(other.join(r"local\spool").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
