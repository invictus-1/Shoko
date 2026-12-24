// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Hands files to other programs by dragging or copying, sends them to the Recycle Bin, and opens web
//! and settings pages. Also asks Windows how much memory is free and whether Shoko runs as administrator, hears
//! when Windows signs out, and keeps Windows' own error box away. Like `setup/src/win.rs`, this file may make
//! Windows calls that Rust cannot check. It only ever passes on names of files that already exist.
#![cfg(windows)]
#![allow(unsafe_code)]

pub mod copies;

/// A junction, symbolic link or mount point, read without following it (`symlink_metadata` or an open file).
/// Rust's standard library reads the reparse tag and counts only "name surrogates" (tag bit 0x20000000), so other
/// reparse points, such as OneDrive's files on demand, are ordinary. The same rule as `shoko_core::is_link`.
pub fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Left, top, normal width and height in workspace pixels, followed by the
/// maximized and minimized flags. A minimized window can also restore maximized.
pub type Placement = [i32; 6];

pub fn valid_place([x, y, w, h, big, small]: Placement) -> bool {
    (-500_000..=500_000).contains(&x)
        && (-500_000..=500_000).contains(&y)
        && (1..=100_000).contains(&w)
        && (1..=100_000).contains(&h)
        && matches!(big, 0 | 1)
        && matches!(small, 0 | 1)
}

fn fit(mut p: Placement, area: [i32; 4], dpi: i32) -> Placement {
    let [x, y, w, h] = area;
    p[2] = p[2].max(576 * dpi / 96).min(w);
    p[3] = p[3].max(440 * dpi / 96).min(h);
    if p[0] < x || p[1] < y || p[0] + p[2] > x + w || p[1] + p[3] > y + h {
        p[0] = x + (w - p[2]) / 2;
        p[1] = y + (h - p[3]) / 2;
    }
    p
}

pub fn placement(window: isize) -> Option<Placement> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut state = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: the caller passes the main window and the output lives through this call.
    unsafe { GetWindowPlacement(HWND(window as _), &mut state) }.ok()?;
    let r = state.rcNormalPosition;
    let small = matches!(state.showCmd, 2 | 6 | 7 | 11);
    let big = state.showCmd == SW_SHOWMAXIMIZED.0 as u32 || small && state.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0;
    let p = [r.left, r.top, r.right.checked_sub(r.left)?, r.bottom.checked_sub(r.top)?, big.into(), small.into()];
    valid_place(p).then_some(p)
}

/// Puts the window where it was left. Shoko is only ever started by hand (it never starts with Windows), so like
/// every app in the suite it then opens normally even if it was quit minimized: restored, or maximized if it was
/// maximized before it was minimized.
pub fn restore(window: isize, place: Placement) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*};
    if !valid_place(place) {
        return;
    }
    let hwnd = HWND(window as _);
    let [left, top, w, h, ..] = place;
    let rect = RECT { left, top, right: left + w, bottom: top + h };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the window is owned by this UI thread. All structures live through these calls.
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTOPRIMARY);
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let a = info.rcWork;
        // WINDOWPLACEMENT uses workspace coordinates, including on screens left of the main one.
        let area = [info.rcMonitor.left, info.rcMonitor.top, a.right - a.left, a.bottom - a.top];
        if area[2] <= 0 || area[3] <= 0 {
            return;
        }
        let dpi = (GetDpiForWindow(hwnd) as i32).clamp(96, 768);
        let [left, top, w, h, big, _minimized] = fit(place, area, dpi);
        let mut state = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if GetWindowPlacement(hwnd, &mut state).is_err() {
            return;
        }
        state.rcNormalPosition = RECT { left, top, right: left + w, bottom: top + h };
        state.flags = Default::default();
        state.showCmd = if big == 1 { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL }.0 as u32;
        let _ = SetWindowPlacement(hwnd, &state);
    }
}

#[test]
fn normal_rectangle_survives_a_missing_monitor() {
    let p = [-1500, 100, 1200, 800, 1, 1];
    assert_eq!(fit(p, [-1920, 0, 1920, 1040], 96), p);
    assert_eq!(fit(p, [0, 0, 1920, 1040], 96), [360, 120, 1200, 800, 1, 1]);
    assert_eq!(fit([0, 0, 1, 1, 0, 0], [0, 0, 1600, 900], 144), [0, 0, 864, 660, 0, 0]);
    assert_eq!(fit(p, [0, 0, 960, 720], 96), [0, 0, 960, 720, 1, 1]);
    assert!(!valid_place([i32::MAX, 0, 1, 1, 1, 1]));
    assert!(!valid_place([0, 0, 800, 600, 0, 2]));
}

use shoko_words::tr;
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use windows::Win32::Foundation::{
    CloseHandle, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_ABORT, ERROR_ALREADY_EXISTS,
    FILETIME, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, S_OK, WPARAM,
};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType, TokenElevationTypeFull,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IDataObject,
};
use windows::Win32::System::Console::{
    ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode, THREAD_ERROR_MODE,
};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropSource, IDropSource_Impl, OleFlushClipboard,
    OleInitialize, OleSetClipboard,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcessToken,
};
use windows::Win32::UI::Shell::{
    BHID_DataObject, Common::ITEMIDLIST, DefSubclassProc, FOF_NO_UI, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    ILCreateFromPathW, ILFree, IProgressDialog, IShellItem, IShellItemArray, PROGDLG_AUTOTIME,
    SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SetWindowSubclass, ShellExecuteW, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DisableProcessWindowsGhosting, GetCursorPos, GetWindowThreadProcessId, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
    MessageBoxW, SW_SHOWNORMAL, WM_ENDSESSION, WindowFromPoint,
};
use windows::core::{BOOL, GUID, HRESULT, HSTRING, PCWSTR, Ref, Result, implement, w};

/// Shoko's page under Default apps. Windows only lets people change that themselves.
pub const DEFAULT_APPS: &str = "ms-settings:defaultapps?registeredAppUser=Shoko";

/// Opens a page. Not through explorer.exe, which splits addresses at an equals sign. Only for
/// addresses Shoko makes itself, since this would start a program just as happily.
pub fn open(page: &str) -> bool {
    // SAFETY: the text outlives the call. Above 32 means it worked.
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(page), None, None, SW_SHOWNORMAL).0 as usize > 32 }
}

/// Runs `start`, which starts a program. If that program's file is damaged, Windows would show a box of
/// its own and hold Shoko up until someone closes it. This way the start just fails.
pub fn quietly<T>(start: impl FnOnce() -> T) -> T {
    let mut before = THREAD_ERROR_MODE(0);
    // SAFETY: changes how this thread hears about errors, and puts it back.
    unsafe {
        let set = SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, Some(&mut before)).is_ok();
        let result = start();
        if set {
            let _ = SetThreadErrorMode(before, None);
        }
        result
    }
}

/// How long ago Windows started this process. Nothing if it can't say.
pub fn running_for() -> std::time::Duration {
    let (mut born, mut unused) = (FILETIME::default(), [FILETIME::default(); 3]);
    let [a, b, c] = &mut unused;
    // SAFETY: four places for a time each, all of them alive during the call.
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut born, a, b, c) }.is_err() {
        return std::time::Duration::ZERO;
    }
    // Both count tenths of a microsecond since 1601. Rust's clock starts 1970.
    let born = u64::from(born.dwHighDateTime) << 32 | u64::from(born.dwLowDateTime);
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    std::time::Duration::from_nanos(now.saturating_sub(born).saturating_mul(100))
}

#[test]
fn a_process_knows_its_age() {
    let before = running_for();
    std::thread::sleep(std::time::Duration::from_millis(30));
    let after = running_for();
    assert!(after - before >= std::time::Duration::from_millis(25) && after < std::time::Duration::from_secs(600));
}

/// Whether someone chose "Run as administrator". Not where Windows gives every program those rights.
pub fn raised() -> bool {
    let (mut token, mut kind, mut size) = (HANDLE::default(), TOKEN_ELEVATION_TYPE(0), 0);
    let room = size_of::<TOKEN_ELEVATION_TYPE>() as u32;
    // SAFETY: the answer fits in `kind`, whose size is given, and the token is closed once.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return true;
        }
        let into = Some((&raw mut kind).cast());
        let asked = GetTokenInformation(token, TokenElevationType, into, room, &mut size);
        let _ = CloseHandle(token);
        asked.is_err() || kind == TokenElevationTypeFull
    }
}

/// How a Shoko with an administrator's rights says that it won't go on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Refusal {
    /// Another program reads the answer.
    Silent,
    /// Explorer starts one Shoko for each selected file. One message is enough.
    Once,
    Message,
}

/// The code to end with right away if someone chose "Run as administrator". What Shoko writes for one person would
/// then go wherever a link leads that any program of that person may put there. Ask before anything is read or written.
pub fn refused(how: Refusal) -> Option<i32> {
    let (tell, code) = refusal(raised(), how)?;
    if tell {
        normal_start(how == Refusal::Once);
    }
    Some(code)
}

/// Whether to show the message, and the code to end with. Somebody who was told needs no error as well.
fn refusal(raised: bool, how: Refusal) -> Option<(bool, i32)> {
    raised.then_some((how != Refusal::Silent, i32::from(how == Refusal::Silent)))
}

#[test]
fn only_a_raised_start_is_refused() {
    for how in [Refusal::Silent, Refusal::Once, Refusal::Message] {
        assert_eq!(refusal(false, how), None);
    }
    assert_eq!(refusal(true, Refusal::Silent), Some((false, 1)));
    assert_eq!(refusal(true, Refusal::Once), Some((true, 0)));
    assert_eq!(refusal(true, Refusal::Message), Some((true, 0)));
}

fn normal_start(once: bool) {
    let text = HSTRING::from(tr(
        "Close this window and open Shoko normally, without Run as administrator. This also applies to setup and removal.",
    ));
    // SAFETY: plain calls, and the text lives longer than they do. Windows takes the mutex back when the program ends.
    unsafe {
        let _shown = CreateMutexW(None, false, w!("Local\\Shoko normal start"));
        if once && GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        MessageBoxW(None, &text, w!("Shoko"), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    }
}

/// Calls `then` with the window when Windows signs out or shuts down: it ends Shoko without the usual way out. Call it on
/// the window's own thread.
pub fn at_sign_out(window: isize, then: fn(isize)) {
    // SAFETY: `heard` lives as long as the program, and gets `then` back as it was.
    let _ = unsafe { SetWindowSubclass(HWND(window as _), Some(heard), 1, then as usize) };
}

extern "system" fn heard(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, then: usize) -> LRESULT {
    // SAFETY: `then` is the function `at_sign_out` was given. The rest goes on as it came.
    unsafe {
        if message == WM_ENDSESSION && w.0 != 0 {
            std::mem::transmute::<usize, fn(isize)>(then)(window.0 as isize);
        }
        DefSubclassProc(window, message, w, l)
    }
}

/// Memory no program is using, in bytes. 0 if Windows doesn't say.
pub fn free_memory() -> u64 {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: Windows fills in `status`, whose size is set as it asks.
    let asked = unsafe { GlobalMemoryStatusEx(&mut status) };
    asked.map_or(0, |()| status.ullAvailPhys)
}

/// Runs `ask` while the console does not show what is typed. Does nothing for a pipe.
pub fn unseen<T>(ask: impl FnOnce() -> T) -> T {
    let mut mode = Default::default();
    // SAFETY: the handle belongs to this process, and Windows fills in `mode`.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE).ok().filter(|h| GetConsoleMode(*h, &mut mode).is_ok()) };
    // SAFETY: the same handle, with a mode Windows just gave.
    let set = |mode| input.map(|h| unsafe { SetConsoleMode(h, mode) });
    set(mode & !ENABLE_ECHO_INPUT);
    let answer = ask();
    set(mode);
    answer
}

/// Windows' own name for a file. Freed once, when dropped.
struct Item(*const ITEMIDLIST);

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: the pointer came from ILCreateFromPathW and nothing uses it after this.
        unsafe { ILFree(Some(self.0)) }
    }
}

fn array(files: &[PathBuf]) -> Result<IShellItemArray> {
    // SAFETY: each string outlives its call. Missing files give a null pointer, which is left out.
    let items = files.iter().map(|f| Item(unsafe { ILCreateFromPathW(&HSTRING::from(f.as_os_str())) }));
    let items: Vec<Item> = items.filter(|i| !i.0.is_null()).collect();
    let list: Vec<*const ITEMIDLIST> = items.iter().map(|i| i.0).collect();
    // SAFETY: Windows copies the list, and `items` keeps every entry alive until after the call.
    unsafe { SHCreateShellItemArrayFromIDLists(&list) }
}

fn bundle(files: &[PathBuf]) -> Result<IDataObject> {
    // SAFETY: the array lives until the call returns.
    unsafe { array(files)?.BindToHandler(None, &BHID_DataObject) }
}

/// Lets the user drop a copy of `files` somewhere and returns when they let go. Call it on the window's thread
/// while the mouse button is down. True if something took them.
pub fn drag(files: &[PathBuf]) -> bool {
    start_drag(files, false, None)
}

/// Like `drag`, for files that are still empty. `fill` runs when the user lets go over a place that
/// takes them, and returns whether they are ready. Nothing is dropped if not.
pub fn drag_late(files: &[PathBuf], fill: impl FnMut() -> bool + 'static) -> bool {
    start_drag(files, true, Some(Source::new(Box::new(fill))))
}

fn start_drag(files: &[PathBuf], may_move: bool, source: Option<Source>) -> bool {
    let allowed = if may_move { DROPEFFECT_COPY | DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
    let source: Option<IDropSource> = source.map(Into::into);
    // SAFETY: OLE is started on this thread first. The bundle and the source live until the call returns.
    let dropped = unsafe {
        let _ = OleInitialize(None);
        bundle(files).and_then(|data| SHDoDragDrop(None, &data, source.as_ref(), allowed))
    };
    dropped.is_ok_and(|effect| effect != DROPEFFECT_NONE)
}

#[implement(IDropSource)]
struct Source {
    /// It may ask for a password in a window of ours, so it runs only on the thread that started the drag.
    fill: Own<RefCell<Box<dyn FnMut() -> bool>>>,
    /// What the place under the mouse last said it would do.
    effect: AtomicU32,
}

impl Source {
    fn new(fill: Box<dyn FnMut() -> bool>) -> Source {
        Source { fill: Own::new(RefCell::new(fill)), effect: AtomicU32::new(DROPEFFECT_NONE.0) }
    }
}

/// Something only the thread that made it may use. Windows wants objects it can share between threads, but it
/// calls a drag's source only on the thread that started the drag. On any other thread this hands out nothing,
/// and if the last reference goes there, what it holds is left as it is rather than dropped on the wrong thread.
struct Own<T> {
    thread: std::thread::ThreadId,
    value: ManuallyDrop<T>,
}

impl<T> Own<T> {
    fn new(value: T) -> Own<T> {
        // Rust's ID stays unique even if Windows reuses the numeric OS ID.
        Own { thread: std::thread::current().id(), value: ManuallyDrop::new(value) }
    }

    fn mine(&self) -> bool {
        self.thread == std::thread::current().id()
    }

    fn get(&self) -> Option<&T> {
        if self.mine() { Some(&self.value) } else { None }
    }
}

impl<T> Drop for Own<T> {
    fn drop(&mut self) {
        if self.mine() {
            // SAFETY: dropped once, here, and on the thread that made it.
            unsafe { ManuallyDrop::drop(&mut self.value) }
        }
    }
}

// SAFETY: the value is only reached, and only dropped, on the thread that made it (`get` and `drop` check).
unsafe impl<T> Send for Own<T> {}
// SAFETY: as above, so two threads never reach it at once.
unsafe impl<T> Sync for Own<T> {}

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() || !self.fill.mine() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.contains(MK_LBUTTON) {
            return S_OK;
        }
        let wanted = self.effect.load(Relaxed) != DROPEFFECT_NONE.0 && !over_us();
        let ready = wanted && self.fill.get().is_some_and(|f| f.try_borrow_mut().is_ok_and(|mut fill| fill()));
        if ready { DRAGDROP_S_DROP } else { DRAGDROP_S_CANCEL }
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        self.effect.store(effect.0, Relaxed);
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Whether the mouse is over one of our own windows.
fn over_us() -> bool {
    let (mut at, mut owner) = (POINT::default(), 0);
    // SAFETY: plain questions about the mouse and a window, answered into local variables.
    unsafe {
        let _ = GetCursorPos(&mut at);
        GetWindowThreadProcessId(WindowFromPoint(at), Some(&mut owner));
        owner == GetCurrentProcessId()
    }
}

/// Our window can't answer during a drop, and Windows would call it "not responding".
pub fn keep_still() {
    // SAFETY: takes nothing and only changes how Windows shows this program.
    unsafe { DisableProcessWindowsGhosting() }
}

/// Windows' own progress window. It has its own thread, so it works while ours is busy with a drop.
pub struct Progress(IProgressDialog);

impl Progress {
    pub fn new(title: &str) -> Option<Progress> {
        const KIND: GUID = GUID::from_u128(0xf8383852_fcd3_11d1_a6b9_006097df5bd4);
        keep_still();
        // SAFETY: COM is running on this thread during a drag, and the text outlives the calls.
        unsafe {
            let dialog: IProgressDialog = CoCreateInstance(&KIND, None, CLSCTX_ALL).ok()?;
            dialog.SetTitle(w!("Shoko")).ok()?;
            dialog.SetLine(1, &HSTRING::from(title), false, None).ok()?;
            dialog.StartProgressDialog(None, None, PROGDLG_AUTOTIME, None).ok()?;
            Some(Progress(dialog))
        }
    }

    /// False once the user pressed Cancel.
    pub fn update(&self, done: u64, total: u64) -> bool {
        // SAFETY: the dialog is alive as long as `self`.
        unsafe {
            let _ = self.0.SetProgress64(done, total.max(1));
            !self.0.HasUserCancelled().as_bool()
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        // SAFETY: as above.
        let _ = unsafe { self.0.StopProgressDialog() };
    }
}

/// Moves files to the Recycle Bin. Where there is none, such as on most USB sticks, nothing is deleted.
/// True only if all of them are in the bin.
pub fn recycle(files: &[PathBuf]) -> bool {
    let count = Arc::new(AtomicUsize::new(0));
    let sink: IFileOperationProgressSink = Bin(count.clone()).into();
    // SAFETY: COM is started on this thread first and stopped after everything here is gone.
    unsafe {
        let started = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let run = || -> Result<()> {
            let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            work.SetOperationFlags(FOF_NO_UI | FOFX_ADDUNDORECORD | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
            work.Advise(&sink)?;
            work.DeleteItems(&array(files)?)?;
            work.PerformOperations()
        };
        let result = run();
        drop(sink);
        if started {
            CoUninitialize();
        }
        result.is_ok() && count.load(Relaxed) == files.len()
    }
}

/// Stops Windows from deleting for good, and counts what arrived in the bin.
#[implement(IFileOperationProgressSink)]
struct Bin(Arc<AtomicUsize>);

type Thing<'a> = Ref<'a, IShellItem>;

impl IFileOperationProgressSink_Impl for Bin_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Thing) -> Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 { Err(E_ABORT.into()) } else { Ok(()) }
    }
    fn PostDeleteItem(&self, _: u32, _: Thing, result: HRESULT, in_bin: Thing) -> Result<()> {
        if result.is_ok() && in_bin.is_some() {
            self.0.fetch_add(1, Relaxed);
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Thing, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Thing, _: &PCWSTR, _: HRESULT, _: Thing) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Thing, _: Thing, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(&self, _: u32, _: Thing, _: Thing, _: &PCWSTR, _: HRESULT, _: Thing) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Thing, _: Thing, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, _: Thing, _: Thing, _: &PCWSTR, _: HRESULT, _: Thing) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Thing, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Thing, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Thing) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Puts `files` on the clipboard, to paste in Explorer.
pub fn copy(files: &[PathBuf]) -> bool {
    // SAFETY: as above. Flushing hands the data to Windows, so it outlives Shoko.
    unsafe {
        let _ = OleInitialize(None);
        bundle(files).and_then(|data| OleSetClipboard(&data)).and_then(|()| OleFlushClipboard()).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_only_filled_for_a_real_drop() {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let c = calls.clone();
        let fill = move || {
            c.set(c.get() + 1);
            true
        };
        let source: IDropSource = Source::new(Box::new(fill)).into();
        // SAFETY: calls into the object above, the way Windows does.
        unsafe {
            assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)), DRAGDROP_S_CANCEL, "nothing takes it");
            let _ = source.GiveFeedback(DROPEFFECT_COPY);
            assert_eq!(source.QueryContinueDrag(true, MODIFIERKEYS_FLAGS(0)), DRAGDROP_S_CANCEL, "escape");
            assert_eq!(calls.get(), 0);
            assert_eq!(source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)), DRAGDROP_S_DROP);
            assert_eq!(calls.get(), 1);
        }
    }

    /// A thread that has ended can't hand its drag to a new thread that happens to get the same number.
    #[test]
    fn an_exited_owner_cannot_be_replaced() {
        let owner = std::thread::spawn(|| Own::new(String::from("sample"))).join().unwrap();
        assert!(owner.get().is_none());
        for _ in 0..4 {
            std::thread::scope(|scope| scope.spawn(|| assert!(owner.get().is_none())).join().unwrap());
        }
        let local = Own::new(12);
        assert_eq!(local.get(), Some(&12));
    }

    /// The files are filled only on the thread that started the drag, which is where the password is asked.
    #[test]
    fn another_thread_never_fills() {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let c = calls.clone();
        let fill = move || {
            c.set(c.get() + 1);
            true
        };
        let source: IDropSource = Source::new(Box::new(fill)).into();
        use windows::core::Interface;
        let raw = source.into_raw() as usize;
        // SAFETY: calls into the object above, the way Windows does, but from another thread, which then lets go
        // of the last reference to it.
        let answer = std::thread::spawn(move || unsafe {
            let source = IDropSource::from_raw(raw as *mut std::ffi::c_void);
            let _ = source.GiveFeedback(DROPEFFECT_COPY);
            source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0))
        });
        assert_eq!(answer.join().unwrap(), DRAGDROP_S_CANCEL);
        assert_eq!(calls.get(), 0);
    }

    /// Without `quietly`, Windows would show a box here and wait for someone to close it.
    #[test]
    fn a_damaged_program_just_fails_to_start() {
        let exe = std::env::temp_dir().join(format!("shoko-damaged-{}.exe", std::process::id()));
        std::fs::write(&exe, [b"MZ".as_slice(), &[0; 600]].concat()).unwrap();
        let started = quietly(|| std::process::Command::new(&exe).spawn());
        std::fs::remove_file(&exe).unwrap();
        assert!(matches!(started.unwrap_err().raw_os_error(), Some(193 | 216)));
    }

    /// Leaves two small files in the bin, so only on request.
    #[test]
    #[ignore]
    fn bin_takes_files() {
        let files = ["shoko bin test 1.txt", "shoko bin test 2.txt"].map(|n| std::env::temp_dir().join(n));
        files.iter().for_each(|f| std::fs::write(f, "test").unwrap());
        assert!(recycle(&files));
        assert!(files.iter().all(|f| !f.exists()));
        assert!(!recycle(&files), "already gone");
    }
}
