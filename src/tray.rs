//! The tray icons of programs running in the background.
//!
//! Programs hand their icons to whatever window is called `Shell_TrayWnd`.
//! While Vitrine's taskbar stands in for Windows', a window of that name of ours
//! sits in front of Explorer's: it keeps a copy of each icon and passes every
//! message on, so Windows misses nothing and still has them all when ours goes.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CopyIcon, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
    GetWindowThreadProcessId, IsWindow, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SendMessageTimeoutW, SendNotifyMessageW, SetTimer, SetWindowPos, HICON,
    HWND_BOTTOM, HWND_BROADCAST, HWND_TOPMOST, MSG, MSGFLT_ALLOW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::native;

/// Posted to the window given to [`start`] when the icons change.
pub const CHANGED_MESSAGE: u32 = WM_APP + 9;

const CLASS: PCWSTR = w!("Shell_TrayWnd");

/// Marks the data of a tray message.
const COOKIE: u32 = 0x3475_3423;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;
/// Sent for a plain choice by programs that asked for the newer behaviour.
const NIN_SELECT: u32 = 0x400;

/// Handles cross between 32 and 64-bit programs as 32 bits, sign-extended.
fn handle(value: u32) -> *mut c_void {
    value as i32 as isize as *mut c_void
}

/// An icon of our own: the program may destroy its one at any time.
pub struct Picture(isize);

impl Picture {
    fn copy(of: HICON) -> Option<Self> {
        unsafe { CopyIcon(of) }.ok().map(|icon| Self(icon.0 as isize))
    }

    pub fn icon(&self) -> HICON {
        HICON(self.0 as *mut c_void)
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        let _ = unsafe { DestroyIcon(self.icon()) };
    }
}

/// How a program names one of its icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Named([u8; 16]),
    Numbered(u32, u32),
}

/// What a tray message says.
#[derive(Debug, Default)]
struct Notice {
    what: u32,
    window: u32,
    id: u32,
    flags: u32,
    callback: u32,
    icon: u32,
    tip: String,
    state: u32,
    mask: u32,
    version: u32,
    guid: [u8; 16],
}

impl Notice {
    fn key(&self) -> Key {
        if self.flags & NIF_GUID != 0 {
            Key::Named(self.guid)
        } else {
            Key::Numbered(self.window, self.id)
        }
    }
}

/// Reads the data of a tray message: the cookie, what to do, then Windows'
/// description of the icon with 32-bit handles. Older programs send less of it.
fn parse(data: &[u8]) -> Option<Notice> {
    let word = |at: usize| {
        data.get(at..at + 4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap_or_default()))
    };
    if word(0)? != COOKIE {
        return None;
    }
    let tip: Vec<u16> = data
        .get(32..)
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .take(128)
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&unit| unit != 0)
        .collect();
    let mut guid = [0; 16];
    if let Some(bytes) = data.get(944..960) {
        guid.copy_from_slice(bytes);
    }
    Some(Notice {
        what: word(4)?,
        window: word(12)?,
        id: word(16)?,
        flags: word(20)?,
        callback: word(24).unwrap_or(0),
        icon: word(28).unwrap_or(0),
        tip: String::from_utf16_lossy(&tip),
        state: word(288).unwrap_or(0),
        mask: word(292).unwrap_or(0),
        version: word(808).unwrap_or(0),
        guid,
    })
}

struct Entry<P> {
    key: Key,
    serial: u64,
    window: u32,
    id: u32,
    callback: u32,
    version: u32,
    hidden: bool,
    tip: String,
    picture: Option<P>,
}

/// Each new picture gets a number, so that whoever draws it can tell.
static SERIAL: AtomicU64 = AtomicU64::new(1);

/// Takes a message into the list. Returns whether it was about an icon that is
/// now, or was until now, in the list.
fn apply<P>(entries: &mut Vec<Entry<P>>, notice: &Notice, copy: impl Fn(u32) -> Option<P>) -> bool {
    let key = notice.key();
    let at = entries.iter().position(|entry| entry.key == key);
    let at = match (notice.what, at) {
        (NIM_DELETE, Some(at)) => {
            entries.remove(at);
            return true;
        }
        (NIM_SETVERSION, Some(at)) => {
            entries[at].version = notice.version;
            return true;
        }
        (NIM_ADD | NIM_MODIFY, Some(at)) => at,
        // A change to an icon added before we were here is as good as adding
        // it, if it brings the picture.
        (what, None) if what == NIM_ADD || (what == NIM_MODIFY && notice.flags & NIF_ICON != 0) => {
            entries.push(Entry {
                key,
                serial: SERIAL.fetch_add(1, Ordering::Relaxed),
                window: notice.window,
                id: notice.id,
                callback: 0,
                version: 0,
                hidden: false,
                tip: String::new(),
                picture: None,
            });
            entries.len() - 1
        }
        _ => return false,
    };
    let entry = &mut entries[at];
    entry.window = notice.window;
    entry.id = notice.id;
    if notice.flags & NIF_MESSAGE != 0 {
        entry.callback = notice.callback;
    }
    if notice.flags & NIF_ICON != 0 {
        entry.picture = copy(notice.icon);
        entry.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    }
    if notice.flags & NIF_TIP != 0 {
        entry.tip = notice.tip.clone();
    }
    if notice.flags & NIF_STATE != 0 && notice.mask & NIS_HIDDEN != 0 {
        entry.hidden = notice.state & NIS_HIDDEN != 0;
    }
    true
}

static ENTRIES: Mutex<Vec<Entry<Picture>>> = Mutex::new(Vec::new());
static NOTIFY: AtomicIsize = AtomicIsize::new(0);

fn entries() -> MutexGuard<'static, Vec<Entry<Picture>>> {
    ENTRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An icon to show, with its own copy of the picture.
pub struct Item {
    pub serial: u64,
    window: u32,
    id: u32,
    callback: u32,
    version: u32,
    pub tip: String,
    pub picture: Picture,
}

fn alive(window: u32) -> bool {
    unsafe { IsWindow(Some(HWND(handle(window)))) }.as_bool()
}

/// The icons to show, in the order their programs added them.
pub fn items() -> Vec<Item> {
    let mut entries = entries();
    // A program that crashed never takes its icon back.
    entries.retain(|entry| alive(entry.window));
    entries
        .iter()
        .filter(|entry| !entry.hidden)
        .filter_map(|entry| {
            Some(Item {
                serial: entry.serial,
                window: entry.window,
                id: entry.id,
                callback: entry.callback,
                version: entry.version,
                tip: entry.tip.clone(),
                picture: Picture::copy(entry.picture.as_ref()?.icon())?,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Left,
    Right,
    Double,
}

/// What Explorer tells a program about a click on its icon.
fn notifications(click: Click, version: u32) -> Vec<u32> {
    let newer = version >= 3;
    match click {
        Click::Left if newer => vec![WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        Click::Left => vec![WM_LBUTTONDOWN, WM_LBUTTONUP],
        Click::Right if newer => vec![WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        Click::Right => vec![WM_RBUTTONDOWN, WM_RBUTTONUP],
        Click::Double => vec![WM_LBUTTONDBLCLK, WM_LBUTTONUP],
    }
}

/// The two values sent with one of those, which depend on what the program
/// asked for: the newest programs are also told where the pointer is.
fn values(version: u32, id: u32, message: u32, x: i32, y: i32) -> (usize, isize) {
    if version >= 4 {
        let place = (x as u32 & 0xffff) | ((y as u32 & 0xffff) << 16);
        let what = (message & 0xffff) | ((id & 0xffff) << 16);
        (place as usize, what as i32 as isize)
    } else {
        (id as usize, message as isize)
    }
}

/// Passes a click on an icon to its program.
pub fn click(item: &Item, click: Click) {
    if item.callback == 0 {
        return;
    }
    let window = HWND(handle(item.window));
    let mut pointer = POINT::default();
    let mut process = 0;
    unsafe {
        let _ = GetCursorPos(&mut pointer);
        GetWindowThreadProcessId(window, Some(&mut process));
        // So that its menu or window may come to the front.
        let _ = AllowSetForegroundWindow(process);
    }
    for message in notifications(click, item.version) {
        let (wparam, lparam) = values(item.version, item.id, message, pointer.x, pointer.y);
        let _ = unsafe {
            SendNotifyMessageW(window, item.callback, WPARAM(wparam), LPARAM(lparam))
        };
    }
}

/// Our window while there is one, and how many calls are waiting for it to stay
/// out of the way.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static ASIDE: AtomicUsize = AtomicUsize::new(0);

/// Ticks of the timer still to pass before programs are asked for their icons,
/// or none when there is nothing to ask.
static ASKING: AtomicU32 = AtomicU32::new(0);
const QUIET: u32 = 3;

/// Asks programs for their icons once we have stayed in front for a moment:
/// an icon handed over while we stand aside goes past us.
pub fn ask() {
    ASKING.store(QUIET, Ordering::SeqCst);
}

/// One tick of the wait. Returns whether it is time to ask.
fn due(waiting: &AtomicU32) -> bool {
    waiting.try_update(Ordering::SeqCst, Ordering::SeqCst, |ticks| ticks.checked_sub(1)) == Ok(1)
}

/// Runs `call` with our window behind Explorer's, so that it reaches Explorer
/// directly. Passed on by a window of our own process, the taskbar's request
/// for its screen space is lost.
pub fn aside<T>(call: impl FnOnce() -> T) -> T {
    if ASKING.load(Ordering::SeqCst) > 0 {
        ask();
    }
    ASIDE.fetch_add(1, Ordering::SeqCst);
    let window = HWND(WINDOW.load(Ordering::SeqCst) as *mut c_void);
    if !window.is_invalid() {
        lower(window);
    }
    let answer = call();
    if ASIDE.fetch_sub(1, Ordering::SeqCst) == 1 && !window.is_invalid() {
        raise(window);
    }
    answer
}

/// Passes a message on to Explorer and returns its answer.
fn forward(wparam: WPARAM, lparam: LPARAM) -> isize {
    let Some(explorer) = native::tray() else { return 0 };
    let mut answer = 0;
    unsafe {
        SendMessageTimeoutW(
            explorer,
            WM_COPYDATA,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            3000,
            Some(&mut answer),
        );
    }
    answer as isize
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COPYDATA => {
            // SAFETY: Windows passes a valid structure, and its data stays in
            // place until the message is answered.
            let data = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
            let mut added = false;
            // 1 is a tray icon; the rest, such as app bars, are only passed on.
            if data.dwData == 1 && !data.lpData.is_null() {
                let bytes = unsafe {
                    std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize)
                };
                if let Some(notice) = parse(bytes) {
                    let copy = |icon| Picture::copy(HICON(handle(icon)));
                    let kept = apply(&mut entries(), &notice, copy);
                    added = kept && notice.what == NIM_ADD;
                    if kept {
                        let notify = HWND(NOTIFY.load(Ordering::Relaxed) as *mut c_void);
                        let _ = unsafe {
                            PostMessageW(Some(notify), CHANGED_MESSAGE, WPARAM(0), LPARAM(0))
                        };
                    }
                }
            }
            let answer = forward(wparam, lparam);
            // Explorer turns down an icon it already has, which the program
            // has just handed us for the first time.
            LRESULT(if added { 1 } else { answer })
        }
        WM_TIMER => {
            if ASIDE.load(Ordering::SeqCst) != 0 {
                return LRESULT(0);
            }
            // Explorer puts itself back in front now and then.
            if unsafe { FindWindowW(CLASS, PCWSTR::null()) }.ok() != Some(hwnd) {
                raise(hwnd);
            }
            if due(&ASKING) {
                // What Explorer says when it starts, which programs answer by
                // adding their icons.
                unsafe {
                    let message = RegisterWindowMessageW(w!("TaskbarCreated"));
                    let _ = SendNotifyMessageW(HWND_BROADCAST, message, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn order(hwnd: HWND, after: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    let _ = unsafe { SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, flags) };
}

fn raise(hwnd: HWND) {
    order(hwnd, HWND_TOPMOST);
}

fn lower(hwnd: HWND) {
    order(hwnd, HWND_BOTTOM);
}

fn create() -> windows::core::Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        // Fails harmlessly the second time the taskbar is turned on.
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        // Programs run as administrator may tell us about their icons too.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        raise(hwnd);
        SetTimer(Some(hwnd), 1, 250, None);
        Ok(hwnd)
    }
}

/// Stands in front of Explorer for as long as it lives. It has a thread of its
/// own, so that programs are never kept waiting by what the panels are doing.
pub struct Tray {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    /// Starts listening and asks programs to hand over their icons again.
    pub fn start(notify: HWND) -> Option<Self> {
        NOTIFY.store(notify.0 as isize, Ordering::Relaxed);
        let (made, window) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let hwnd = match create() {
                Ok(hwnd) => hwnd,
                Err(error) => {
                    crate::app::log(&format!("tray: {error}"));
                    return;
                }
            };
            let _ = made.send(hwnd.0 as isize);
            unsafe {
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                    DispatchMessageW(&message);
                }
            }
        });
        let window = window.recv().ok()?;
        WINDOW.store(window, Ordering::SeqCst);
        ask();
        Some(Self { window, thread: Some(thread) })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        WINDOW.store(0, Ordering::SeqCst);
        ASKING.store(0, Ordering::SeqCst);
        let hwnd = HWND(self.window as *mut c_void);
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        entries().clear();
    }
}

/// The window is never made here: it would come between the running programs
/// and Explorer.
#[cfg(test)]
mod tests {
    use super::*;

    /// A message as a program's would arrive.
    fn message(what: u32, id: u32, flags: u32, tip: &str) -> Vec<u8> {
        let mut data = vec![0; 960];
        let mut put = |at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        for (at, value) in [(0, COOKIE), (4, what), (8, 952), (12, 77), (16, id), (20, flags)] {
            put(at, value);
        }
        put(24, 0x8001);
        put(28, 5);
        put(288, NIS_HIDDEN);
        put(292, NIS_HIDDEN);
        put(808, 4);
        for (at, unit) in tip.encode_utf16().enumerate() {
            data[32 + at * 2..34 + at * 2].copy_from_slice(&unit.to_le_bytes());
        }
        data[944] = 9;
        data
    }

    fn take(entries: &mut Vec<Entry<u32>>, data: &[u8]) -> bool {
        apply(entries, &parse(data).unwrap(), Some)
    }

    #[test]
    fn a_message_is_read_and_a_strange_one_ignored() {
        let notice = parse(&message(NIM_ADD, 3, NIF_ICON | NIF_TIP, "Sync")).unwrap();
        assert_eq!((notice.window, notice.id, notice.callback, notice.icon), (77, 3, 0x8001, 5));
        assert_eq!((notice.tip.as_str(), notice.version), ("Sync", 4));
        assert_eq!(notice.key(), Key::Numbered(77, 3));
        let named = parse(&message(NIM_ADD, 3, NIF_GUID, "")).unwrap();
        assert!(matches!(named.key(), Key::Named(guid) if guid[0] == 9));
        assert!(parse(&[0; 64]).is_none() && parse(&[]).is_none());
        // An old program's shorter description.
        assert_eq!(parse(&message(NIM_ADD, 3, 0, "")[..40]).unwrap().version, 0);
    }

    #[test]
    fn icons_are_added_changed_and_taken_away() {
        let mut entries = Vec::new();
        let flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        assert!(take(&mut entries, &message(NIM_ADD, 1, flags, "One")));
        // Only what a change says it holds is changed.
        assert!(take(&mut entries, &message(NIM_MODIFY, 1, NIF_STATE, "Other")));
        assert_eq!((entries.len(), entries[0].tip.as_str(), entries[0].hidden), (1, "One", true));
        assert!(take(&mut entries, &message(NIM_SETVERSION, 1, 0, "")));
        assert_eq!(entries[0].version, 4);
        let before = entries[0].serial;
        assert!(take(&mut entries, &message(NIM_MODIFY, 1, NIF_ICON, "")));
        assert!(entries[0].serial > before);

        // Unknown icons: a change with a picture adds one, without does not.
        assert!(!take(&mut entries, &message(NIM_MODIFY, 2, NIF_TIP, "Two")));
        assert!(take(&mut entries, &message(NIM_MODIFY, 2, NIF_ICON, "")));
        assert!(!take(&mut entries, &message(NIM_DELETE, 9, 0, "")));
        assert!(take(&mut entries, &message(NIM_DELETE, 1, 0, "")));
        assert_eq!((entries.len(), entries[0].id), (1, 2));
    }

    #[test]
    fn icons_are_asked_for_once_after_a_quiet_moment() {
        let waiting = AtomicU32::new(QUIET);
        let ticks: Vec<bool> = (0..5).map(|_| due(&waiting)).collect();
        assert_eq!(ticks, [false, false, true, false, false]);
    }

    #[test]
    fn clicks_are_told_as_the_program_asked() {
        assert_eq!(notifications(Click::Left, 0), [WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert_eq!(notifications(Click::Left, 4).last(), Some(&NIN_SELECT));
        assert_eq!(notifications(Click::Right, 3).last(), Some(&WM_CONTEXTMENU));
        assert_eq!(values(0, 7, WM_LBUTTONUP, 10, 20), (7, WM_LBUTTONUP as isize));
        let (place, what) = values(4, 7, WM_LBUTTONUP, 10, 20);
        assert_eq!((place, what), (10 | (20 << 16), (WM_LBUTTONUP | (7 << 16)) as isize));
    }
}
