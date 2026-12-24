// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Every Windows call the installer makes that Rust cannot check. The only other file in Shoko allowed
//! to make such calls is `shell/src/lib.rs`.
//! Plain inputs go in, plain values come out, and no pointer outlives the call it was made for.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile,
    STGM_READ,
};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{
    DefSubclassProc, FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, FOLDERID_RoamingAppData, IShellLinkW,
    KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, SetWindowSubclass,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowPos, SystemParametersInfoW, WM_NCCALCSIZE,
};
use windows::core::{HSTRING, Interface, PCWSTR};

/// Libraries loaded from now on come from Windows' own folder, never from beside this exe.
pub fn only_windows_libraries() {
    // SAFETY: only sets a flag for this process.
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}

/// Never replace someone else's file when moving a running setup out of the way.
pub fn move_new(source: &Path, destination: &Path) -> bool {
    // SAFETY: both path strings remain alive until the synchronous call returns.
    unsafe {
        windows::Win32::Storage::FileSystem::MoveFileW(
            &HSTRING::from(source.as_os_str()),
            &HSTRING::from(destination.as_os_str()),
        )
        .is_ok()
    }
}

pub enum Folder {
    StartMenu,
    Desktop,
    Local,
    Roaming,
}

pub fn folder(which: Folder) -> Option<PathBuf> {
    let id = match which {
        Folder::StartMenu => &FOLDERID_Programs,
        Folder::Desktop => &FOLDERID_Desktop,
        Folder::Local => &FOLDERID_LocalAppData,
        Folder::Roaming => &FOLDERID_RoamingAppData,
    };
    // SAFETY: on success Windows returns a terminated string that is ours to free, once, after copying it.
    let path = unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        path
    };
    path.map(PathBuf::from).filter(|p| p.is_absolute())
}

pub fn make_shortcut(link: &Path, target: &Path, about: &str) -> windows::core::Result<()> {
    // SAFETY: COM is started on this thread first, and every string outlives the call it is passed to.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(&HSTRING::from(target.as_os_str()))?;
        shell.SetDescription(&HSTRING::from(about))?;
        shell.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        shell.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
    }
}

pub fn shortcut_target(link: &Path) -> Option<PathBuf> {
    let mut text = [0u16; 1024];
    // SAFETY: as above; GetPath is given the buffer's real length.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        shell.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(link.as_os_str()), STGM_READ).ok()?;
        shell.GetPath(&mut text, std::ptr::null_mut(), 0).ok()?;
    }
    Some(PathBuf::from(until_zero(&text))).filter(|p| !p.as_os_str().is_empty())
}

fn until_zero(text: &[u16]) -> String {
    String::from_utf16_lossy(text.split(|&c| c == 0).next().unwrap_or_default())
}

/// Tells Explorer to reload file types and menus.
pub fn refresh_explorer() {
    // SAFETY: this event takes no data.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) }
}

/// Whether "Animation effects" is on in Windows' settings.
pub fn animations() -> bool {
    let mut on = 1i32;
    // SAFETY: this query writes one BOOL, and `on` is one.
    let asked = unsafe {
        let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), none)
    };
    asked.is_err() || on != 0
}

/// AMD's OpenGL driver can show nothing at all in a window that is all content and no frame, so one row of
/// pixels at the bottom counts as frame.
pub fn leave_a_row_free(window: isize) {
    let window = HWND(window as _);
    // SAFETY: called on the window's own thread, and `leave_a_row` lives as long as the program.
    unsafe {
        let _ = SetWindowSubclass(window, Some(leave_a_row), 1, 0);
        let same = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED;
        let _ = SetWindowPos(window, None, 0, 0, 0, 0, same);
    }
}

extern "system" fn leave_a_row(h: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    // SAFETY: with a true `w`, Windows passes a structure that starts with the window's RECT and may be written to.
    unsafe {
        if message == WM_NCCALCSIZE && w.0 != 0 {
            (*(l.0 as *mut RECT)).bottom -= 1;
            return LRESULT(0);
        }
        DefSubclassProc(h, message, w, l)
    }
}

/// Windows 11's rounded corners and shadow, which a borderless window does not get by itself.
pub fn round_corners(window: isize) {
    let corners = DWMWCP_ROUND;
    // SAFETY: the attribute is read from `corners`, whose size is given. A stale window only returns an error.
    unsafe {
        let size = size_of_val(&corners) as u32;
        let _ =
            DwmSetWindowAttribute(HWND(window as _), DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corners).cast(), size);
    }
}

// ---------------------------------------------------------------- registry, current user only

pub enum Value<'a> {
    Text(&'a str),
    Number(u32),
}

/// Sets one value, creating the key. An empty name is the key's default value.
pub fn reg_set(key: &str, name: &str, value: Value) -> Result<(), String> {
    let (kind, bytes) = match value {
        Value::Text(t) => (REG_SZ, t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()),
        Value::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
    };
    // SAFETY: the handle is used only if opening succeeded, and closed once.
    let result = unsafe {
        let mut handle = HKEY::default();
        let (key, flags) = (HSTRING::from(key), REG_OPTION_NON_VOLATILE);
        let hive = HKEY_CURRENT_USER;
        let mut result = RegCreateKeyExW(hive, &key, None, PCWSTR::null(), flags, KEY_WRITE, None, &mut handle, None);
        if result == ERROR_SUCCESS {
            result = RegSetValueExW(handle, &HSTRING::from(name), None, kind, Some(&bytes));
            let _ = RegCloseKey(handle);
        }
        result
    };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(shoko_words::fill("Windows refused a registry change (error {code}).", &[("code", &result.0)]))
    }
}

pub fn reg_get(key: &str, name: &str) -> Option<String> {
    let mut text = vec![0u16; 4096];
    let mut bytes = (text.len() * 2) as u32;
    // SAFETY: Windows is told the buffer's size in bytes and writes no further.
    let result = unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let out = Some(text.as_mut_ptr().cast());
        RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, out, Some(&mut bytes))
    };
    (result == ERROR_SUCCESS).then(|| until_zero(&text))
}

/// Removes a key and everything in it.
pub fn reg_delete(key: &str) {
    // An empty name would mean the whole user hive.
    assert!(key.contains('\\'));
    // SAFETY: only passes a string.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
    }
}

pub fn reg_delete_value(key: &str, name: &str) {
    // SAFETY: only passes strings.
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name));
    }
}
