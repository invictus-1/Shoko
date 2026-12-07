//! Hands files to other programs by dragging or copying, and opens web and settings pages. Like `setup/src/win.rs`, this file may make
//! Windows calls that Rust cannot check. It only ever passes on names of files that already exist.
#![cfg(windows)]
#![allow(unsafe_code)]

use std::path::PathBuf;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE, OleFlushClipboard, OleInitialize, OleSetClipboard,
};
use windows::Win32::UI::Shell::{
    BHID_DataObject, Common::ITEMIDLIST, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Result, w};

/// Shoko's page under Default apps. Windows only lets people change that themselves.
pub const DEFAULT_APPS: &str = "ms-settings:defaultapps?registeredAppUser=Shoko";

/// Opens a page. Not through explorer.exe, which splits addresses at an equals sign. Only for
/// addresses Shoko makes itself, since this would start a program just as happily.
pub fn open(page: &str) -> bool {
    // SAFETY: the text outlives the call. Above 32 means it worked.
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(page), None, None, SW_SHOWNORMAL).0 as usize > 32 }
}

/// Windows' own name for a file. Freed once, when dropped.
struct Item(*const ITEMIDLIST);

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: the pointer came from ILCreateFromPathW and nothing uses it after this.
        unsafe { ILFree(Some(self.0)) }
    }
}

fn bundle(files: &[PathBuf]) -> Result<IDataObject> {
    // SAFETY: each string outlives its call. Missing files give a null pointer, which is left out.
    let items = files.iter().map(|f| Item(unsafe { ILCreateFromPathW(&HSTRING::from(f.as_os_str())) }));
    let items: Vec<Item> = items.filter(|i| !i.0.is_null()).collect();
    let list: Vec<*const ITEMIDLIST> = items.iter().map(|i| i.0).collect();
    // SAFETY: Windows copies the list, and `items` keeps every entry alive until after the call.
    unsafe { SHCreateShellItemArrayFromIDLists(&list)?.BindToHandler(None, &BHID_DataObject) }
}

/// Lets the user drop `files` somewhere and returns when they let go. Call it on the window's thread
/// while the mouse button is down. True if something took them.
pub fn drag(files: &[PathBuf], may_move: bool) -> bool {
    let allowed = if may_move { DROPEFFECT_COPY | DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
    // SAFETY: OLE is started on this thread first, and the bundle lives until the call returns.
    let dropped = unsafe {
        let _ = OleInitialize(None);
        bundle(files).and_then(|data| SHDoDragDrop(None, &data, None, allowed))
    };
    dropped.is_ok_and(|effect| effect != DROPEFFECT_NONE)
}

/// Puts `files` on the clipboard, to paste in Explorer.
pub fn copy(files: &[PathBuf]) -> bool {
    // SAFETY: as above. Flushing hands the data to Windows, so it outlives Shoko.
    unsafe {
        let _ = OleInitialize(None);
        bundle(files).and_then(|data| OleSetClipboard(&data)).and_then(|()| OleFlushClipboard()).is_ok()
    }
}
