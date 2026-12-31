//! Hiding the Windows taskbar, and above all getting it back.
//!
//! The original setting is written to a file *before* anything changes. It is
//! restored by whichever of these happens first: a normal quit, a session end,
//! the guard process noticing we died, the next start, or `vitrine --restore`.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, IsWindowVisible, PostThreadMessageW, ShowWindow,
    SW_HIDE, SW_SHOWNA, WM_QUIT,
};

use crate::{tray as tray_window, win, windows_list};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The process that hid the taskbar.
    pub owner: u32,
    /// The `ABM_GETSTATE` flags from before we touched them.
    pub state: u32,
}

impl Saved {
    fn to_text(self) -> String {
        format!("{} {}", self.owner, self.state)
    }

    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        let owner = parts.next()?.parse().ok()?;
        let state = parts.next()?.parse().ok()?;
        Some(Self { owner, state })
    }
}

fn state_path() -> PathBuf {
    crate::app::data_dir().join("taskbar-restore.txt")
}

fn read_saved() -> Option<Saved> {
    Saved::parse(&std::fs::read_to_string(state_path()).ok()?)
}

/// Explorer's taskbar. Other shells put a window of the same class in front of
/// it to receive tray icons, so the owning program has to match too.
pub fn tray() -> Option<HWND> {
    let mut after = None;
    while let Ok(hwnd) =
        unsafe { FindWindowExW(None, after, w!("Shell_TrayWnd"), PCWSTR::null()) }
    {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
        if windows_list::program(process).to_lowercase().ends_with("\\explorer.exe") {
            return Some(hwnd);
        }
        after = Some(hwnd);
    }
    None
}

/// Every app bar request Vitrine makes, sent straight to Explorer even while
/// our tray window stands in front of it.
pub fn appbar(message: u32, data: &mut APPBARDATA) -> usize {
    tray_window::aside(|| unsafe { SHAppBarMessage(message, data) })
}

fn appbar_data() -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        ..Default::default()
    }
}

fn set_state(state: u32) {
    let Some(hwnd) = tray() else { return };
    let mut data = appbar_data();
    data.hWnd = hwnd;
    data.lParam = LPARAM(state as isize);
    appbar(ABM_SETSTATE, &mut data);
}

fn set_visible(visible: bool) {
    let Some(hwnd) = tray() else { return };
    let shown = unsafe { IsWindowVisible(hwnd) }.as_bool();
    if shown != visible {
        let _ = unsafe { ShowWindow(hwnd, if visible { SW_SHOWNA } else { SW_HIDE }) };
    }
}

/// Saves the current setting, starts the guard, then hides the primary taskbar.
/// Nothing is changed unless both of the first two succeed.
pub fn hide() -> Result<(), String> {
    let hwnd = tray().ok_or("the Windows taskbar was not found")?;
    // Hidden with no record of ours means another shell is in charge. Taking
    // over would leave neither of us able to put things back correctly.
    if read_saved().is_none() && !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return Err("another program is already hiding the Windows taskbar".into());
    }
    let mut data = appbar_data();
    let current = appbar(ABM_GETSTATE, &mut data) as u32;
    // A file left by a crash holds the real original; do not overwrite it with
    // the auto-hide state we set ourselves.
    let state = read_saved().map_or(current, |saved| saved.state);
    let owner = std::process::id();

    std::fs::create_dir_all(crate::app::data_dir()).map_err(|e| e.to_string())?;
    std::fs::write(state_path(), Saved { owner, state }.to_text()).map_err(|e| e.to_string())?;
    if let Err(error) = spawn(&["--guard-launch", &owner.to_string()]) {
        let _ = std::fs::remove_file(state_path());
        return Err(format!("cannot start the restore guard: {error}"));
    }

    // Auto-hide releases the screen space; hiding removes the sliver.
    set_state(state | ABS_AUTOHIDE);
    set_visible(false);
    Ok(())
}

/// A restarted Explorer has a fresh taskbar, which needs both steps again.
pub fn hide_again() {
    if let Some(saved) = read_saved() {
        set_state(saved.state | ABS_AUTOHIDE);
        set_visible(false);
    }
}

/// Windows brings the taskbar back now and then, for instance with Start.
pub fn keep_hidden() {
    set_visible(false);
}

/// Puts the taskbar back as it was. Does nothing if we never hid it.
pub fn restore() {
    let Some(saved) = read_saved() else { return };
    // Explorer may be restarting; give it a while.
    for _ in 0..120 {
        if tray().is_some() {
            set_state(saved.state);
            set_visible(true);
            let _ = std::fs::remove_file(state_path());
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    // Keep the file, so the next start or `--restore` can try again.
}

fn spawn(args: &[&str]) -> std::io::Result<()> {
    Command::new(std::env::current_exe()?)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(drop)
}

fn is_vitrine(program: &str) -> bool {
    let name = program.rsplit('\\').next().unwrap_or_default();
    name.eq_ignore_ascii_case("vitrine.exe")
}

/// The running Vitrine, as its process and the thread its windows belong to.
fn running() -> Option<(u32, u32)> {
    let mut after = None;
    while let Ok(hwnd) = unsafe { FindWindowExW(None, after, win::CLASS, PCWSTR::null()) } {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
        if process != std::process::id() && is_vitrine(&windows_list::program(process)) {
            return Some((process, thread));
        }
        after = Some(hwnd);
    }
    None
}

/// Asks the running Vitrine to close, as its own Quit does, and waits for it.
/// The installer needs this before it can replace or remove the program.
/// Returns whether none is left running.
fn quit() -> bool {
    let Some((process, thread)) = running() else { return true };
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) }) else {
        return false;
    };
    let gone = unsafe {
        let asked = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)).is_ok();
        let gone = asked && WaitForSingleObject(handle, 15_000) == WAIT_OBJECT_0;
        let _ = CloseHandle(handle);
        gone
    };
    // Its guard leaves just after it, and holds the program file until then.
    std::thread::sleep(std::time::Duration::from_millis(500));
    gone
}

/// Handles the helper command lines. Returns `true` if this process was one of
/// them and should now exit.
pub fn run_helper(args: &[String]) -> bool {
    let owner = || args.get(1).and_then(|a| a.parse::<u32>().ok());
    match args.first().map(String::as_str) {
        Some("--restore") => restore(),
        Some("--quit") => {
            if !quit() {
                std::process::exit(1);
            }
        }
        // Exits at once, so the guard is not in the main process's tree and
        // "End task" on Vitrine does not take it down too.
        Some("--guard-launch") => {
            if let Some(owner) = owner() {
                if let Err(error) = spawn(&["--guard", &owner.to_string()]) {
                    crate::app::log(&format!("guard: {error}"));
                }
            }
        }
        Some("--guard") => {
            if let Some(owner) = owner() {
                guard(owner);
            }
        }
        _ => return false,
    }
    true
}

fn guard(owner: u32) {
    // If the process is already gone, opening fails and we restore at once.
    if let Ok(process) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, owner) } {
        unsafe {
            WaitForSingleObject(process, INFINITE);
            let _ = CloseHandle(process);
        }
    }
    // A newer instance may own the file by now; leave it alone then.
    if read_saved().is_some_and(|saved| saved.owner == owner) {
        restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_state_round_trips_and_rejects_junk() {
        let saved = Saved { owner: 4321, state: 2 };
        assert_eq!(Saved::parse(&saved.to_text()), Some(saved));
        assert_eq!(Saved::parse(""), None);
        assert_eq!(Saved::parse("12"), None);
        assert_eq!(Saved::parse("a b"), None);
    }

    #[test]
    fn only_vitrine_itself_is_asked_to_quit() {
        assert!(is_vitrine("C:\\Program Files\\Vitrine\\Vitrine.EXE"));
        assert!(is_vitrine("vitrine.exe"));
        assert!(!is_vitrine("C:\\x\\vitrine-0f3a.exe"));
        assert!(!is_vitrine("C:\\vitrine.exe\\other.exe"));
        assert!(!is_vitrine(""));
    }

    /// `--restore` and `--quit` are not tried: they would act on the real
    /// taskbar and on the Vitrine that is running.
    #[test]
    fn only_helper_command_lines_are_taken_over() {
        let args = |words: &[&str]| words.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert!(!run_helper(&args(&[])));
        assert!(!run_helper(&args(&["--unknown"])));
        // Without a process to watch there is nothing to do.
        assert!(run_helper(&args(&["--guard"])));
        assert!(run_helper(&args(&["--guard-launch", "not-a-number"])));
    }
}
