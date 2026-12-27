//! Window creation and the small Win32 helpers shared by the dock and island.

use windows::core::{w, Result, PCWSTR};
use windows::Win32::UI::WindowsAndMessaging::MF_CHECKED;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    LoadCursorW, RegisterClassW, SetForegroundWindow, SystemParametersInfoW, TrackPopupMenu,
    IDC_ARROW, MA_NOACTIVATE, MF_SEPARATOR, MF_STRING, SPI_GETWORKAREA,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_MOUSEACTIVATE,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

const CLASS: PCWSTR = w!("Vitrine.Overlay");

pub const MENU_SETTINGS: usize = 1;
pub const MENU_RELOAD: usize = 2;
pub const MENU_QUIT: usize = 3;
pub const MENU_TASKBAR: usize = 4;
pub const MENU_NEW_WINDOW: usize = 5;
pub const MENU_CLOSE_WINDOWS: usize = 6;

pub enum MenuItem {
    Entry { id: usize, label: PCWSTR, checked: bool },
    Separator,
}

fn instance() -> Result<HINSTANCE> {
    Ok(unsafe { GetModuleHandleW(None)? }.into())
}

pub fn register_class() -> Result<()> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance()?,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: CLASS,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(windows::core::Error::from_thread());
    }
    Ok(())
}

/// A topmost window that never takes focus, stays off Alt+Tab, and has no
/// bitmap of its own: everything visible comes from the compositor.
pub fn create_overlay(title: PCWSTR) -> Result<HWND> {
    unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            CLASS,
            title,
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance()?),
            None,
        )
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if crate::app::handle(hwnd, message, wparam.0, lparam) {
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Asks for one `WM_MOUSELEAVE` when the pointer leaves the window.
pub fn track_leave(hwnd: HWND) {
    let mut event = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    let _ = unsafe { TrackMouseEvent(&mut event) };
}

/// Client coordinates packed into a mouse message.
pub fn pointer(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xffff) as u16 as i16;
    let y = ((lparam.0 >> 16) & 0xffff) as u16 as i16;
    (x as f32, y as f32)
}

/// The primary monitor minus the Windows taskbar.
pub fn work_area() -> Result<RECT> {
    let mut rect = RECT::default();
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
    }
    Ok(rect)
}

/// True while a game, video or presentation owns the screen.
pub fn fullscreen_app_running() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => {
            state == QUNS_BUSY
                || state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_PRESENTATION_MODE
        }
        Err(_) => false,
    }
}

/// Shows the right-click menu and returns the chosen `MENU_*` id, or 0.
/// This runs its own message loop, so call it with no app state borrowed.
pub fn context_menu(owner: HWND, items: &[MenuItem]) -> Result<usize> {
    unsafe {
        let menu = CreatePopupMenu()?;
        for item in items {
            match *item {
                MenuItem::Entry { id, label, checked } => {
                    let tick = if checked { MF_CHECKED } else { MF_STRING };
                    AppendMenuW(menu, MF_STRING | tick, id, label)?;
                }
                MenuItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?,
            }
        }

        let mut point = POINT::default();
        GetCursorPos(&mut point)?;
        // Without this the menu does not close when clicking elsewhere.
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            owner,
            None,
        );
        DestroyMenu(menu)?;
        Ok(chosen.0 as usize)
    }
}
