// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Shoko and Saihai in Windows 11's own right-click menu, instead of under "Show more options".
//!
//! Windows only lets signed packages in there, so this DLL comes with two: `build-support/menu.ps1` makes and
//! installs them. It runs in a process of its own, never inside Explorer. It changes nothing: it looks up where
//! the apps are, reads the names of the chosen files, and starts the app with them.
#![cfg(windows)]

#[path = "../../setup/src/items.rs"]
mod items;

use items::{ARCHIVE_MENU, EXTENSIONS, FILE_MENU};
use shoko_words::tr;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_NOTIMPL, E_POINTER, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Shell::{
    ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand, IEnumExplorerCommand_Impl,
    IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BOOL, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Ref, Result, implement};

const SHOKO: GUID = GUID::from_u128(0x7c1f0f0e_5a39_4f0b_9d57_2f6f7f0a5b01);
const SAIHAI: GUID = GUID::from_u128(0x7c1f0f0e_5a39_4f0b_9d57_2f6f7f0a5b02);

/// Looking at more than this would keep the menu waiting. The rest is taken to be alike.
const LOOK_AT: u32 = 100;
/// Windows allows 32,767 characters. More files go to a second Shoko, which hands them to the first.
const LONGEST: usize = 30_000;

#[derive(Clone, Copy)]
enum Verb {
    /// The submenu.
    Shoko,
    /// Label, what Shoko is told, and whether it is for archives.
    Item(&'static str, &'static str, bool),
    Saihai,
}

fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut bytes = size_of_val(&buffer) as u32;
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // SAFETY: Windows is told the buffer's size in bytes, writes no further, and ends the text with a zero.
    let found = unsafe {
        RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes))
    };
    found.is_ok().then(|| String::from_utf16_lossy(buffer.split(|&c| c == 0).next().unwrap_or_default()))
}

/// Where an app is, from its entry under Installed apps. Gone when the app is, and its menu with it.
fn program(root: HKEY, name: &str, exe: &str) -> Option<PathBuf> {
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{name}");
    let exe = PathBuf::from(text(root, &key, "InstallLocation")?).join(exe);
    (exe.is_absolute() && exe.is_file()).then_some(exe)
}

fn extension(path: &Path) -> String {
    path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy().to_lowercase()))
}

fn is_archive(path: &Path) -> bool {
    EXTENSIONS.contains(&extension(path).as_str()) && !path.is_dir()
}

/// How many are chosen, and the first of them. Empty if some have no place on the disk.
fn chosen(items: Ref<IShellItemArray>, most: u32) -> (u32, Vec<PathBuf>) {
    let Some(items) = items.as_ref() else { return (0, vec![]) };
    // SAFETY: each name is ours to free, once, after copying it.
    unsafe {
        let count = items.GetCount().unwrap_or(0);
        let one = |i| -> Result<PathBuf> {
            let name = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = std::os::windows::ffi::OsStringExt::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.0.cast()));
            let path: std::ffi::OsString = path;
            Ok(path.into())
        };
        (count, (0..count.min(most)).map(one).collect::<Result<_>>().unwrap_or_default())
    }
}

impl Verb {
    fn exe(self) -> Option<PathBuf> {
        match self {
            Verb::Saihai => program(HKEY_LOCAL_MACHINE, "Saihai", "saihai.exe"),
            _ => program(HKEY_CURRENT_USER, "Shoko", "Shoko.exe"),
        }
    }

    fn fits(self, count: u32, files: &[PathBuf]) -> bool {
        if files.is_empty() {
            return false;
        }
        match self {
            Verb::Shoko | Verb::Saihai => self.exe().is_some() && (count == 1 || matches!(self, Verb::Shoko)),
            Verb::Item(_, verb, archives) => {
                let one_only = verb.is_empty();
                files.iter().all(|f| is_archive(f)) == archives
                    && !(one_only && count > 1)
                    && !(verb == "--convert" && files.iter().all(|f| matches!(extension(f).as_str(), ".7z" | ".cb7")))
            }
        }
    }

    /// The command lines that cover all the files.
    fn lines(self, files: &[PathBuf]) -> Vec<String> {
        let verb = match self {
            Verb::Saihai => "--locking",
            Verb::Item(_, verb, _) => verb,
            Verb::Shoko => return vec![],
        };
        let mut lines: Vec<String> = Vec::new();
        for file in files {
            let file = file.display().to_string();
            // A backslash before the closing quote would cancel it.
            let quoted = format!(" \"{file}{}\"", if file.ends_with('\\') { "\\" } else { "" });
            match lines.last_mut().filter(|l| l.encode_utf16().count() + quoted.encode_utf16().count() < LONGEST) {
                Some(line) => line.push_str(&quoted),
                None => lines.push(format!("{verb}{quoted}").trim_start().to_owned()),
            }
        }
        lines
    }
}

#[implement(IExplorerCommand)]
struct Command(Verb);

impl IExplorerCommand_Impl for Command_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        let title = match self.0 {
            Verb::Shoko => "Shoko",
            Verb::Item(label, ..) => tr(label),
            Verb::Saihai => tr("What's locking this?"),
        };
        // SAFETY: copies the text; Explorer frees the copy.
        unsafe { SHStrDupW(&HSTRING::from(title)) }
    }
    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        let exe = match self.0 {
            Verb::Item(..) => None,
            verb => verb.exe(),
        };
        let icon = format!("{},0", exe.ok_or(E_NOTIMPL)?.display());
        // SAFETY: as above.
        unsafe { SHStrDupW(&HSTRING::from(icon)) }
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(GUID::zeroed())
    }
    fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
        let (count, files) = chosen(items, LOOK_AT);
        Ok(if self.0.fits(count, &files) { ECS_ENABLED.0 } else { ECS_HIDDEN.0 } as u32)
    }
    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        let (_, files) = chosen(items, u32::MAX);
        let exe = HSTRING::from(self.0.exe().ok_or(E_NOTIMPL)?.as_os_str());
        for line in self.0.lines(&files) {
            // SAFETY: both strings outlive the call.
            unsafe { ShellExecuteW(None, PCWSTR::null(), &exe, &HSTRING::from(line), PCWSTR::null(), SW_SHOWNORMAL) };
        }
        Ok(())
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(if matches!(self.0, Verb::Shoko) { ECF_HASSUBCOMMANDS.0 } else { ECF_DEFAULT.0 } as u32)
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        if !matches!(self.0, Verb::Shoko) {
            return Err(E_NOTIMPL.into());
        }
        let item = |archives| move |&(label, verb): &(&'static str, &'static str)| Verb::Item(label, verb, archives);
        let all = ARCHIVE_MENU.iter().map(item(true)).chain(FILE_MENU.iter().map(item(false))).collect();
        Ok(Items { all, next: Default::default() }.into())
    }
}

#[implement(IEnumExplorerCommand)]
struct Items {
    all: Vec<Verb>,
    next: std::sync::atomic::AtomicUsize,
}

impl IEnumExplorerCommand_Impl for Items_Impl {
    fn Next(&self, want: u32, out: *mut Option<IExplorerCommand>, got: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mut given = 0;
        while given < want {
            let at = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(&verb) = self.all.get(at) else { break };
            // SAFETY: Explorer gave room for `want` of them, and what is there now is not ours to drop.
            unsafe { out.add(given as usize).write(Some(Command(verb).into())) };
            given += 1;
        }
        if !got.is_null() {
            // SAFETY: checked just now.
            unsafe { got.write(given) };
        }
        if given == want { S_OK } else { S_FALSE }
    }
    fn Skip(&self, count: u32) -> Result<()> {
        self.next.fetch_add(count as usize, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn Reset(&self) -> Result<()> {
        self.next.store(0, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        let next = self.next.load(std::sync::atomic::Ordering::Relaxed).into();
        Ok(Items { all: self.all.clone(), next }.into())
    }
}

#[implement(IClassFactory)]
struct Factory(Verb);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<windows::core::IUnknown>,
        id: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let command: IExplorerCommand = Command(self.0).into();
        // SAFETY: both pointers come from Windows, and `query` checks them.
        unsafe { command.query(id, out).ok() }
    }
    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

/// # Safety
/// Called by Windows with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(class: *const GUID, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if class.is_null() || id.is_null() || out.is_null() {
        return E_POINTER;
    }
    shoko_words::speak(None);
    // SAFETY: checked just now.
    unsafe {
        out.write(std::ptr::null_mut());
        let verb = match *class {
            SHOKO => Verb::Shoko,
            SAIHAI => Verb::Saihai,
            _ => return CLASS_E_CLASSNOTAVAILABLE,
        };
        let factory: IClassFactory = Factory(verb).into();
        factory.query(id, out)
    }
}

/// Stays loaded: the process around it ends by itself when Explorer is done.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(names: &[&str]) -> Vec<&'static str> {
        let files: Vec<PathBuf> = names.iter().map(|n| Path::new(r"C:\none").join(n)).collect();
        let all = ARCHIVE_MENU.iter().map(|i| (i, true)).chain(FILE_MENU.iter().map(|i| (i, false)));
        let fits = all.filter(|(i, a)| Verb::Item(i.0, i.1, *a).fits(files.len() as u32, &files));
        fits.map(|(i, _)| i.1).collect()
    }

    #[test]
    fn the_right_items_show() {
        assert_eq!(
            shown(&["a.ZIP"]),
            ["", "--extract-here", "--extract-own", "--extract", "--test", "--add", "--convert"]
        );
        assert_eq!(shown(&["a.7z"]), ["", "--extract-here", "--extract-own", "--extract", "--test", "--add"]);
        assert_eq!(
            shown(&["a.rar", "b.7z"]),
            ["--extract-here", "--extract-own", "--extract", "--test", "--add", "--convert"]
        );
        assert_eq!(shown(&["a.txt"]), ["--zip", "--7z", "--fast", "--pack", "--add"]);
        assert_eq!(shown(&["a.zip", "folder"]), ["--zip", "--7z", "--fast", "--pack", "--add"]);
        assert!(shown(&[]).is_empty());
    }

    #[test]
    fn every_file_is_passed_on() {
        let files: Vec<PathBuf> = (0..3000).map(|i| format!(r"C:\a folder\file {i}.txt").into()).collect();
        let lines = Verb::Item("", "--zip", false).lines(&files);
        assert!(lines.len() > 1 && lines.iter().all(|l| l.starts_with("--zip \"C:") && l.len() < 32_000));
        assert_eq!(lines.iter().map(|l| l.matches(".txt\"").count()).sum::<usize>(), 3000);
        assert_eq!(Verb::Item("", "", true).lines(&[r"C:\a b.zip".into()]), [r#""C:\a b.zip""#]);
        assert_eq!(Verb::Saihai.lines(&[r"D:\".into()]), [r#"--locking "D:\\""#]);
    }

    /// The whole way Explorer goes, on a real file. The submenu itself needs an installed Shoko, its items don't.
    #[test]
    fn explorer_can_use_it() {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let file = std::env::temp_dir().join(format!("shoko-menu-{}.zip", std::process::id()));
        std::fs::write(&file, "").unwrap();
        for l in shoko_words::Lang::ALL {
            shoko_words::set(l);
            let titles = ARCHIVE_MENU.map(|i| tr(i.0));
            assert!(
                titles.iter().all(|t| !t.contains("||"))
                    && (l == shoko_words::Lang::En || titles[0] != ARCHIVE_MENU[0].0)
            );
            assert_eq!(titles_of(&file, l), titles, "{l:?}");
        }
        std::fs::remove_file(file).unwrap();
    }

    fn titles_of(file: &std::path::Path, language: shoko_words::Lang) -> Vec<String> {
        use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem};
        unsafe {
            let mut out = std::ptr::null_mut();
            DllGetClassObject(&SHOKO, &IClassFactory::IID, &mut out).unwrap();
            // It speaks the language of Windows, which is English in tests.
            shoko_words::set(language);
            let menu: IExplorerCommand = IClassFactory::from_raw(out).CreateInstance(None).unwrap();
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file.as_os_str()), None).unwrap();
            let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item).unwrap();
            assert_eq!(menu.GetFlags().unwrap(), ECF_HASSUBCOMMANDS.0 as u32);
            assert_eq!(menu.GetTitle(&items).unwrap().to_string().unwrap(), "Shoko");
            let (all, mut titles) = (menu.EnumSubCommands().unwrap(), vec![]);
            loop {
                let (mut next, mut got) = ([None, None, None], 0);
                let more = all.Next(&mut next, Some(&mut got));
                for c in next.iter().flatten().filter(|c| c.GetState(&items, true).unwrap() == ECS_ENABLED.0 as u32) {
                    titles.push(c.GetTitle(&items).unwrap().to_string().unwrap());
                }
                if more != S_OK {
                    break titles;
                }
            }
        }
    }
}
