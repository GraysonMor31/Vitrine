//! Window creation and the small Win32 helpers shared by the panels.

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsZoomed, GWL_EXSTYLE,
    GWL_STYLE, MF_CHECKED, WINDOW_EX_STYLE, WS_CAPTION,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    LoadCursorW, RegisterClassW, SetForegroundWindow, SystemParametersInfoW, TrackPopupMenu,
    HMENU, IDC_ARROW, MA_NOACTIVATE, MF_POPUP, MF_SEPARATOR, MF_STRING, SPI_GETWORKAREA,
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
pub const MENU_PIN: usize = 7;
pub const MENU_UNPIN: usize = 8;
pub const MENU_NEW_GROUP: usize = 9;
pub const MENU_REMOVE_FROM_GROUP: usize = 10;
pub const MENU_RENAME_GROUP: usize = 11;
pub const MENU_DELETE_GROUP: usize = 12;
/// Plus the group's position in the list.
pub const MENU_GROUP: usize = 100;

pub enum MenuItem {
    Entry { id: usize, label: HSTRING, checked: bool },
    Submenu { label: HSTRING, items: Vec<MenuItem> },
    Separator,
}

impl MenuItem {
    pub fn entry(id: usize, label: &str) -> Self {
        Self::checked(id, label, false)
    }

    pub fn checked(id: usize, label: &str, checked: bool) -> Self {
        // A lone ampersand would underline the next letter instead of showing.
        Self::Entry { id, label: label.replace('&', "&&").into(), checked }
    }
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
    create(title, WS_EX_NOACTIVATE)
}

/// The same, but it can be activated, so it can be typed into.
pub fn create_popup(title: PCWSTR) -> Result<HWND> {
    create(title, WINDOW_EX_STYLE(0))
}

fn create(title: PCWSTR, focus: WINDOW_EX_STYLE) -> Result<HWND> {
    unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP | focus,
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
    if message == WM_MOUSEACTIVATE
        && unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_NOACTIVATE.0 != 0
    {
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
        Ok(state) if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE => {
            true
        }
        // "Busy" is also reported for see-through overlays from recorders and
        // GPU tools, so check the window actually in use.
        Ok(state) => state == QUNS_BUSY && foreground_fills_screen(),
        Err(_) => false,
    }
}

/// Whether the window in use covers its whole monitor.
pub fn foreground_fills_screen() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut class = [0u16; 64];
        let length = GetClassNameW(hwnd, &mut class) as usize;
        // The desktop covers the screen too.
        let class = String::from_utf16_lossy(&class[..length]);
        if class == "Progman" || class == "WorkerW" {
            return false;
        }
        // A maximised window reaches every edge when the taskbar auto-hides.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if IsZoomed(hwnd).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let mut window = RECT::default();
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetWindowRect(hwnd, &mut window).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor)
                .as_bool()
        {
            return false;
        }
        let screen = monitor.rcMonitor;
        window.left <= screen.left
            && window.top <= screen.top
            && window.right >= screen.right
            && window.bottom >= screen.bottom
    }
}

/// Destroying the menu returned also destroys its submenus.
fn build_menu(items: &[MenuItem]) -> Result<HMENU> {
    unsafe {
        let menu = CreatePopupMenu()?;
        for item in items {
            match item {
                MenuItem::Entry { id, label, checked } => {
                    let tick = if *checked { MF_CHECKED } else { MF_STRING };
                    AppendMenuW(menu, MF_STRING | tick, *id, label)?;
                }
                MenuItem::Submenu { label, items } => {
                    let inner = build_menu(items)?;
                    AppendMenuW(menu, MF_POPUP, inner.0 as usize, label)?;
                }
                MenuItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?,
            }
        }
        Ok(menu)
    }
}

/// Shows the right-click menu and returns the chosen `MENU_*` id, or 0.
/// This runs its own message loop, so call it with no app state borrowed.
pub fn context_menu(owner: HWND, items: &[MenuItem]) -> Result<usize> {
    unsafe {
        let menu = build_menu(items)?;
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
