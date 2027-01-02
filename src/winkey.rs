//! A tap of the Windows key opens Vitrine's Start menu instead of Windows'.
//! Held with any other key it does what it always has.
//!
//! A low-level keyboard hook notes whether anything else was pressed while the
//! key was down. Nothing typed is kept. Windows does not show the hook what is
//! typed into a program run as administrator, so there its own menu still opens.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostMessageW, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE,
    WH_KEYBOARD_LL, WM_APP, WM_KEYUP, WM_QUIT, WM_SYSKEYUP,
};

/// Posted to the taskbar when the Windows key has been tapped.
pub const TAPPED_MESSAGE: u32 = WM_APP + 12;

/// Marks the key presses sent from here, which are not to be looked at again.
const OURS: usize = 0x5649_5452;

/// A key Windows gives no meaning. Pressed while the Windows key is down, it
/// makes that a shortcut, so letting go opens nothing.
const MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

static NOTIFY: AtomicIsize = AtomicIsize::new(0);
/// Off while the bar is hidden, for a full-screen program.
static TAKING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TAP: Cell<Tap> = Cell::default();
}

/// Whether the Windows key is down, and still on its own.
#[derive(Clone, Copy, Default)]
struct Tap {
    key: Option<VIRTUAL_KEY>,
    alone: bool,
}

impl Tap {
    /// `repeat` means the key was down already, and `others` that Ctrl, Shift,
    /// Alt or the other Windows key is.
    fn press(&mut self, key: VIRTUAL_KEY, repeat: bool, others: bool) {
        if key != VK_LWIN && key != VK_RWIN {
            self.alone = false;
        } else if !repeat {
            // Starts again even if a release was missed, as on locking.
            *self = Self { key: Some(key), alone: !others };
        }
    }

    /// Returns whether this ends a tap of the Windows key by itself.
    fn release(&mut self, key: VIRTUAL_KEY) -> bool {
        if self.key != Some(key) {
            return false;
        }
        self.key = None;
        std::mem::take(&mut self.alone)
    }
}

/// Whether a tap is to open Vitrine's menu just now, or Windows'.
pub fn take(on: bool) {
    TAKING.store(on, Ordering::Relaxed);
}

fn down(key: VIRTUAL_KEY) -> bool {
    // Asked from the hook, this is how things stood before the key in hand.
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

/// Sends the Windows key's release, with the mask before it, in place of the
/// real one. Returns whether Windows took it: if not, the real one has to go
/// through, or the key would stay down.
///
/// Having sent input is also what lets the menu take the keyboard.
fn let_go(key: VIRTUAL_KEY) -> bool {
    let input = |key: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: key, dwFlags: flags, dwExtraInfo: OURS, ..Default::default() },
        },
    };
    let inputs = [
        input(MASK, KEYBD_EVENT_FLAGS(0)),
        input(MASK, KEYEVENTF_KEYUP),
        input(key, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

/// Takes in one key. Returns whether Windows is not to see it.
fn watch(key: VIRTUAL_KEY, released: bool) -> bool {
    let mut tap = TAP.get();
    if !released {
        let others = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            .any(|&other| other != key && down(other));
        tap.press(key, down(key), others);
        TAP.set(tap);
        return false;
    }
    let tapped = tap.release(key);
    // Stored first: sending the release comes back through here.
    TAP.set(tap);
    if !tapped || !TAKING.load(Ordering::Relaxed) || !let_go(key) {
        return false;
    }
    let window = HWND(NOTIFY.load(Ordering::Relaxed) as *mut c_void);
    let _ = unsafe { PostMessageW(Some(window), TAPPED_MESSAGE, WPARAM(0), LPARAM(0)) };
    true
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: Windows passes this structure with every key.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if event.dwExtraInfo != OURS {
            let released = matches!(wparam.0 as u32, WM_KEYUP | WM_SYSKEYUP);
            if watch(VIRTUAL_KEY(event.vkCode as u16), released) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Watches for as long as it lives, on a thread of its own: Windows holds every
/// key press until the hook answers, and gives up on one that is slow.
pub struct WinKey {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl WinKey {
    pub fn start(notify: HWND) -> Option<Self> {
        NOTIFY.store(notify.0 as isize, Ordering::Relaxed);
        let (ready, started) = mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let mut message = MSG::default();
            // Makes the queue, so that the request to quit cannot be lost.
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            let hooked = GetModuleHandleW(PCWSTR::null()).and_then(|module| {
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(module.into()), 0)
            });
            let hooked = match hooked {
                Ok(hooked) => hooked,
                Err(error) => {
                    crate::app::log(&format!("windows key: {error}"));
                    return;
                }
            };
            let _ = ready.send(GetCurrentThreadId());
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
            let _ = UnhookWindowsHookEx(hooked);
        });
        Some(Self { thread_id: started.recv().ok()?, thread: Some(thread) })
    }
}

impl Drop for WinKey {
    fn drop(&mut self) {
        let asked =
            unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();
        if let Some(thread) = self.thread.take().filter(|_| asked) {
            let _ = thread.join();
        }
    }
}

/// The hook is never installed here: it would act on the real keyboard.
#[cfg(test)]
mod tests {
    use super::*;

    const R: VIRTUAL_KEY = VIRTUAL_KEY(b'R' as u16);

    #[test]
    fn a_tap_alone_counts_once() {
        let mut tap = Tap::default();
        tap.press(VK_LWIN, false, false);
        // Held long enough to repeat.
        tap.press(VK_LWIN, true, false);
        assert!(tap.release(VK_LWIN));
        assert!(!tap.release(VK_LWIN));
    }

    #[test]
    fn a_shortcut_is_left_to_windows() {
        let mut tap = Tap::default();
        tap.press(VK_LWIN, false, false);
        tap.press(R, false, false);
        assert!(!tap.release(R));
        // Still down, and repeating, after the other key has gone.
        tap.press(VK_LWIN, true, false);
        assert!(!tap.release(VK_LWIN));
    }

    #[test]
    fn pressed_after_another_key_it_is_a_shortcut() {
        let mut tap = Tap::default();
        tap.press(VK_RWIN, false, true);
        assert!(!tap.release(VK_RWIN));
    }

    #[test]
    fn both_windows_keys_together_open_nothing() {
        let mut tap = Tap::default();
        tap.press(VK_LWIN, false, false);
        tap.press(VK_RWIN, false, true);
        assert!(!tap.release(VK_RWIN));
        assert!(!tap.release(VK_LWIN));
    }

    #[test]
    fn a_missed_release_does_not_stick() {
        let mut tap = Tap::default();
        tap.press(VK_LWIN, false, false);
        // Win+L: the releases go to the lock screen, which the hook cannot see.
        tap.press(VIRTUAL_KEY(b'L' as u16), false, false);
        tap.press(VK_LWIN, false, false);
        assert!(tap.release(VK_LWIN));
    }
}
