//! Window creation and the small Win32 helpers shared by the panels.

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, IsZoomed, LoadCursorW, RegisterClassW, SetWindowLongPtrW,
    SystemParametersInfoW, GWL_EXSTYLE,
    GWL_STYLE, IDC_ARROW, MA_NOACTIVATE, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WINDOW_EX_STYLE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// The class of every window of Vitrine's.
pub const CLASS: PCWSTR = w!("Vitrine.Overlay");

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

const PANEL: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0);

/// A topmost window that never takes focus, stays off Alt+Tab, and has no
/// bitmap of its own: everything visible comes from the compositor.
pub fn create_overlay(title: PCWSTR) -> Result<HWND> {
    create(title, PANEL | WS_EX_NOACTIVATE)
}

/// The same, but it can be activated, so it can be typed into.
pub fn create_popup(title: PCWSTR) -> Result<HWND> {
    create(title, PANEL)
}

/// Lets a panel take focus when clicked, or stops it doing so.
pub fn set_activatable(hwnd: HWND, yes: bool) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let never = WS_EX_NOACTIVATE.0 as isize;
        let next = if yes { style & !never } else { style | never };
        if next != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        }
    }
}

/// An ordinary application window, still drawn by the compositor.
pub fn create_window(title: PCWSTR) -> Result<HWND> {
    create(title, WS_EX_APPWINDOW)
}

fn create(title: PCWSTR, style: WINDOW_EX_STYLE) -> Result<HWND> {
    unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | style,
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
    // Answered here: Windows then moves the window itself, with nothing of
    // ours borrowed while it does.
    if message == WM_NCHITTEST {
        if let Some(hit) = crate::settings::hit_test(hwnd, lparam) {
            return LRESULT(hit as isize);
        }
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

/// How far the wheel turned, in notches, positive away from the user.
pub fn wheel_notches(wparam: usize) -> f32 {
    // The high word is signed, in units of 120 to a notch.
    f32::from((wparam >> 16) as u16 as i16) / 120.0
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
        // Overlays from recorders, GPU tools and remote control cover the
        // screen but let clicks through to what is under them.
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 {
            return false;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn mouse_positions_are_signed() {
        let packed = |x: i16, y: i16| LPARAM(((y as u16 as isize) << 16) | x as u16 as isize);
        assert_eq!(pointer(packed(10, 20)), (10.0, 20.0));
        // Left of or above the window, as during a drag.
        assert_eq!(pointer(packed(-5, -300)), (-5.0, -300.0));
    }

    #[test]
    fn a_panel_takes_focus_only_when_allowed() {
        testing::renderer();
        let overlay = create_overlay(w!("Vitrine test")).unwrap();
        let never = || unsafe { GetWindowLongPtrW(overlay, GWL_EXSTYLE) } as u32 & WS_EX_NOACTIVATE.0;
        assert_ne!(never(), 0);
        set_activatable(overlay, true);
        assert_eq!(never(), 0);
        set_activatable(overlay, false);
        assert_ne!(never(), 0);

        for window in [create_popup(w!("a")).unwrap(), create_window(w!("b")).unwrap()] {
            let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
            assert_eq!(style & WS_EX_NOACTIVATE.0, 0);
        }
    }

    #[test]
    fn the_work_area_has_room_in_it() {
        let area = work_area().unwrap();
        assert!(area.right > area.left && area.bottom > area.top);
    }
}
