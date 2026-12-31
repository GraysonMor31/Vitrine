//! A small glass panel that opens above the taskbar, takes the keyboard, and
//! closes when something else is turned to.

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW, WM_APP,
};

use crate::glass::{Bounds, Glass, Renderer};
use crate::theme::Theme;
use crate::win;

/// Posted to a panel that has lost the keyboard, to close it.
pub const DISMISS_MESSAGE: u32 = WM_APP + 11;

pub struct Flyout {
    pub glass: Glass,
    pub open: bool,
    /// Pixels to a unit at 96 DPI.
    pub scale: f32,
    pub size: (f32, f32),
    /// The screen position it is centred over.
    centre: i32,
    /// The window that had the keyboard before the panel took it.
    previous: HWND,
    tracking: bool,
}

impl Flyout {
    pub fn new(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Ok(Self {
            glass: Glass::popup(renderer, title)?,
            open: false,
            scale: 1.0,
            size: (1.0, 1.0),
            centre: 0,
            previous: HWND::default(),
            tracking: false,
        })
    }

    pub fn panel(&self) -> Bounds {
        Bounds { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 }
    }

    pub fn radius(&self) -> f32 {
        14.0 * self.scale
    }

    /// Gets ready to open centred over `centre`, and returns the scale to lay
    /// the contents out at.
    pub fn prepare(&mut self, centre: i32) -> f32 {
        self.centre = centre;
        self.scale = unsafe { GetDpiForWindow(self.glass.hwnd) } as f32 / 96.0;
        self.scale
    }

    /// Takes on a size, in pixels, staying just above the taskbar and on the
    /// screen.
    pub fn fit(&mut self, width: f32, height: f32, theme: &Theme) -> Result<()> {
        let work = win::work_area()?;
        let gap = (4.0 * self.scale) as i32;
        let width = (width as i32).min(work.right - work.left - gap * 2);
        let height = (height as i32).min(work.bottom - work.top - gap * 2);
        let x = (self.centre - width / 2).clamp(work.left + gap, work.right - gap - width);
        self.glass.place(x, work.bottom - height - gap, width, height)?;
        // The words must stay readable over whatever is behind.
        self.glass.set_tint(theme.solid_tint(209))?;
        self.size = (width as f32, height as f32);
        let (panel, radius) = (self.panel(), self.radius());
        self.glass.set_panel(panel, radius)?;
        self.glass.set_input_region(panel, radius);
        Ok(())
    }

    /// Puts it on screen with the keyboard, once it has been sized and drawn.
    pub fn show(&mut self) {
        let hwnd = self.glass.hwnd;
        self.open = true;
        unsafe {
            self.previous = GetForegroundWindow();
            let _ = ShowWindow(hwnd, SW_SHOW);
            // Allowed because the click that got us here was ours.
            if !SetForegroundWindow(hwnd).as_bool() {
                crate::app::log("panel: Windows did not give it the keyboard");
            }
            let _ = SetFocus(Some(hwnd));
        }
        self.glass.enter(16.0 * self.scale, 180);
    }

    pub fn close(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.open = false;
        self.tracking = false;
        let _ = unsafe { ShowWindow(self.glass.hwnd, SW_HIDE) };
        // The drawing surface is most of what a closed panel would cost.
        self.glass.place(0, 0, 1, 1)
    }

    /// Closes, handing the keyboard back if the panel still has it.
    pub fn dismiss(&mut self) -> Result<()> {
        if self.open && unsafe { GetForegroundWindow() } == self.glass.hwnd {
            let _ = unsafe { SetForegroundWindow(self.previous) };
        }
        self.close()
    }

    /// Asks to be told when the pointer leaves, once per visit.
    pub fn track(&mut self) {
        if !self.tracking {
            win::track_leave(self.glass.hwnd);
            self.tracking = true;
        }
    }

    pub fn left(&mut self) {
        self.tracking = false;
    }
}
