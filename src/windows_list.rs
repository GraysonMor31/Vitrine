//! Reads the open windows, the way Alt+Tab chooses them, and acts on them.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_LWIN,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SetForegroundWindow,
    ShowWindow, GWL_EXSTYLE, GW_OWNER, SC_MINIMIZE, SW_RESTORE, WM_CLOSE, WM_SYSCOMMAND,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::buttons::OpenWindow;

fn handle(id: isize) -> HWND {
    HWND(id as *mut c_void)
}

/// Looking up a window's program costs a cross-process call, so remember it.
#[derive(Default)]
pub struct WindowList {
    known: HashMap<(isize, u32), OpenWindow>,
}

impl WindowList {
    /// Taskbar windows, front-most first.
    pub fn read(&mut self) -> Vec<OpenWindow> {
        let mut found: Vec<isize> = Vec::new();
        let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut _ as isize)) };

        let mut known = HashMap::new();
        let open = found
            .into_iter()
            .filter_map(|id| {
                let mut process = 0;
                unsafe { GetWindowThreadProcessId(handle(id), Some(&mut process)) };
                if process == std::process::id() {
                    return None;
                }
                let window = self.known.remove(&(id, process)).unwrap_or_else(|| OpenWindow {
                    id,
                    exe: program(process),
                    app_id: app_id(handle(id)).or_else(|| package_app_id(process)),
                });
                known.insert((id, process), window.clone());
                Some(window)
            })
            .collect();
        self.known = known;
        open
    }
}

unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
    if on_taskbar(hwnd) {
        // SAFETY: `read` passes a live Vec and EnumWindows is synchronous.
        let found = unsafe { &mut *(list.0 as *mut Vec<isize>) };
        found.push(hwnd.0 as isize);
    }
    true.into()
}

fn on_taskbar(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if style & WS_EX_APPWINDOW.0 == 0 {
            if style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 {
                return false;
            }
            if GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()) {
                return false;
            }
        }
        // Cloaked windows are suspended Store apps or on another desktop.
        let mut cloaked = 0u32;
        let asked = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        );
        asked.is_err() || cloaked == 0
    }
}

/// Full path of a process's program, or empty when Windows will not say.
pub fn program(process: u32) -> String {
    unsafe {
        let Ok(opened) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else {
            return String::new();
        };
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let asked = QueryFullProcessImageNameW(
            opened,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(opened);
        match asked {
            Ok(()) => String::from_utf16_lossy(&buffer[..length as usize]),
            Err(_) => String::new(),
        }
    }
}

fn app_id(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?.to_string();
        (!value.is_empty()).then_some(value)
    }
}

/// Packaged apps often leave their windows unlabelled, but the process knows.
/// Their program's path changes with every update, so the id is what to pin.
fn package_app_id(process: u32) -> Option<String> {
    unsafe {
        let opened = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        let asked =
            GetApplicationUserModelId(opened, &mut length, Some(PWSTR(buffer.as_mut_ptr())));
        let _ = CloseHandle(opened);
        // The length counts the closing zero.
        let length = (length as usize).checked_sub(1)?;
        (asked == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buffer[..length]))
    }
}

/// Whether a window belongs to the media player Windows calls `player`: an
/// application id, or for some desktop programs a file name, with or without
/// `.exe`.
fn is_player(player: &str, window: &OpenWindow) -> bool {
    let file = window.exe.rsplit('\\').next().unwrap_or_default();
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    window.app_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(player))
        || (!file.is_empty()
            && (file.eq_ignore_ascii_case(player) || stem.eq_ignore_ascii_case(player)))
}

/// The front-most window of a media player, if it has one.
pub fn player(player: &str) -> Option<isize> {
    let open = WindowList::default().read();
    open.iter().find(|window| is_player(player, window)).map(|window| window.id)
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow() }.0 as isize
}

pub fn activate(id: isize) {
    let hwnd = handle(id);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn minimize(id: isize) {
    post(id, WM_SYSCOMMAND, SC_MINIMIZE as usize);
}

fn file_name(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or_default().to_lowercase()
}

/// Whether "End task" may end this program. Ending Explorer would take the
/// desktop and the Windows shell with it.
fn may_end(process: u32, program: &str) -> bool {
    process != 0 && process != std::process::id() && file_name(program) != "explorer.exe"
}

/// Every process of the packaged app with this id.
fn of_package(id: &str) -> Vec<u32> {
    let mut processes = vec![0u32; 4096];
    let mut used = 0;
    let size = (processes.len() * size_of::<u32>()) as u32;
    if unsafe { K32EnumProcesses(processes.as_mut_ptr(), size, &mut used) }.as_bool() {
        processes.truncate(used as usize / size_of::<u32>());
    } else {
        processes.clear();
    }
    processes.retain(|&process| package_app_id(process).as_deref() == Some(id));
    processes
}

/// The processes "End task" would end for an app's windows.
pub fn processes(windows: &[isize], app_id: Option<&str>) -> Vec<u32> {
    let mut found = Vec::new();
    for &id in windows {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(handle(id), Some(&mut process)) };
        // A Store app's window is often drawn by a host that serves them all,
        // so it is the app's own processes that are wanted.
        if file_name(&program(process)) == "applicationframehost.exe" {
            found.extend(app_id.into_iter().flat_map(of_package));
        } else {
            found.push(process);
        }
    }
    found.sort_unstable();
    found.dedup();
    found.retain(|&process| may_end(process, &program(process)));
    found
}

/// Ends a process at once: it gets no chance to save anything.
pub fn end(process: u32) -> windows::core::Result<()> {
    unsafe {
        let opened = OpenProcess(PROCESS_TERMINATE, false, process)?;
        let ended = TerminateProcess(opened, 1);
        let _ = CloseHandle(opened);
        ended
    }
}

/// Asks politely, as the close button does.
pub fn close(id: isize) {
    post(id, WM_CLOSE, 0);
}

fn post(id: isize, message: u32, wparam: usize) {
    let _ = unsafe { PostMessageW(Some(handle(id)), message, WPARAM(wparam), LPARAM(0)) };
}

/// Presses the Windows key with `letter`, to open Windows' own quick settings
/// (A) or notifications (N).
pub fn windows_key(letter: char) {
    let key = |key: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() },
        },
    };
    let down = KEYBD_EVENT_FLAGS(0);
    // Virtual-key codes for letters are their upper-case ASCII values.
    let code = VIRTUAL_KEY(letter.to_ascii_uppercase() as u16);
    let inputs = [
        key(VK_LWIN, down),
        key(code, down),
        key(code, KEYEVENTF_KEYUP),
        key(VK_LWIN, KEYEVENTF_KEYUP),
    ];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    fn a_player_is_found_by_id_or_program() {
        let window = |exe: &str, id: Option<&str>| super::OpenWindow {
            id: 1,
            exe: exe.to_string(),
            app_id: id.map(str::to_string),
        };
        let edge = window("C:\\Edge\\msedge.exe", Some("MSEdge"));
        assert!(super::is_player("msedge", &edge));
        assert!(super::is_player("Spotify.exe", &window("C:\\a\\Spotify.exe", None)));
        assert!(!super::is_player("Spotify.exe", &edge));
        assert!(!super::is_player("", &window("", None)));
    }
    #[test]
    fn a_process_knows_its_program() {
        let own = std::env::current_exe().unwrap();
        assert!(super::program(std::process::id()).eq_ignore_ascii_case(&own.to_string_lossy()));
        assert_eq!(super::program(0), "");
    }

    #[test]
    fn end_task_spares_the_shell_and_itself() {
        assert!(!super::may_end(4321, "C:\\Windows\\Explorer.EXE"));
        assert!(!super::may_end(std::process::id(), "C:\\vitrine.exe"));
        assert!(!super::may_end(0, ""));
        assert!(super::may_end(4321, "C:\\Games\\game.exe"));
    }

    #[test]
    fn a_process_is_ended() {
        use std::os::windows::process::CommandExt;
        // A program of our own that would otherwise wait half a minute.
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .creation_flags(0x0800_0000) // No window.
            .spawn()
            .unwrap();
        super::end(child.id()).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(1));
    }

    /// Changes nothing. Run with `-- --ignored --nocapture` to see which
    /// windows would get a button.
    #[test]
    #[ignore = "reads the live desktop"]
    fn list_taskbar_windows() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for window in super::WindowList::default().read() {
            println!("{} | app id: {:?}", window.exe, window.app_id);
        }
    }
}
