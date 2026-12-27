//! The island: a clock pill at the top that grows into a status card on hover.

use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::config::Config;
use crate::draw::{fade, font, text};
use crate::glass::{draw_rim, Bounds, Glass, Renderer};
use crate::spring::Spring;
use crate::theme::Theme;
use crate::{clock, win};

const ANIMATION_TIMER: usize = 1;
pub const CLOCK_TIMER: usize = 2;

const COLLAPSED: (f32, f32) = (168.0, 34.0);
const EXPANDED: (f32, f32) = (340.0, 112.0);

pub struct Island {
    pub glass: Glass,
    scale: f32,
    clock_24h: bool,
    open: Spring,
    tracking: bool,
    last_tick: Option<Instant>,
    /// What is on screen, so the clock timer only repaints on a change.
    shown: Lines,
}

#[derive(Default, PartialEq)]
struct Lines {
    time: String,
    date: String,
    status: String,
}

impl Island {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            glass: Glass::new(renderer, w!("Vitrine Island"))?,
            scale: 1.0,
            clock_24h: false,
            open: Spring::new(0.0, 300.0, 28.0),
            tracking: false,
            last_tick: None,
            shown: Lines::default(),
        })
    }

    pub fn configure(&mut self, config: &Config, theme: &Theme) -> Result<()> {
        self.clock_24h = config.clock_24h;
        self.scale = unsafe { GetDpiForWindow(self.glass.hwnd) } as f32 / 96.0;
        let s = self.scale;
        let work = win::work_area()?;
        // A little slack for the spring's overshoot.
        let width = ((EXPANDED.0 + 16.0) * s) as i32;
        let height = ((EXPANDED.1 + 12.0) * s) as i32;
        let x = work.left + (work.right - work.left - width) / 2;
        let y = work.top + (8.0 * s) as i32;
        self.glass.place(x, y, width, height)?;
        self.glass.set_tint(theme.tint)?;
        unsafe { SetTimer(Some(self.glass.hwnd), CLOCK_TIMER, 1000, None) };
        Ok(())
    }

    fn panel(&self) -> (Bounds, f32) {
        let s = self.scale;
        let t = self.open.value;
        let mix = |a: f32, b: f32| (a + (b - a) * t) * s;
        let w = mix(COLLAPSED.0, EXPANDED.0);
        let h = mix(COLLAPSED.1, EXPANDED.1);
        let window_w = (EXPANDED.0 + 16.0) * s;
        let radius = mix(COLLAPSED.1 / 2.0, 28.0).min(h / 2.0);
        (Bounds { x: (window_w - w) / 2.0, y: 0.0, w, h }, radius)
    }

    fn lines(&self) -> Lines {
        let now = unsafe { GetLocalTime() };
        let mut status = Vec::new();

        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
            status.push(format!("Memory {}%", memory.dwMemoryLoad));
        }

        let mut power = SYSTEM_POWER_STATUS::default();
        // 255 means unknown, and flag 128 means there is no battery.
        if unsafe { GetSystemPowerStatus(&mut power) }.is_ok()
            && power.BatteryLifePercent <= 100
            && power.BatteryFlag & 128 == 0
        {
            status.push(format!("Battery {}%", power.BatteryLifePercent));
        }

        Lines {
            time: clock::time(now.wHour, now.wMinute, self.clock_24h),
            date: clock::date(now.wDayOfWeek, now.wMonth, now.wDay),
            status: status.join("   "),
        }
    }

    /// Whether anything visible has changed. The pill shows only the time.
    fn stale(&self) -> bool {
        let lines = self.lines();
        if self.open.value < 0.5 {
            lines.time != self.shown.time
        } else {
            lines != self.shown
        }
    }

    pub fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let (panel, radius) = self.panel();
        self.glass.set_panel(panel, radius)?;
        self.glass.set_input_region(panel, radius);
        self.shown = self.lines();

        let s = self.scale;
        let t = self.open.value.clamp(0.0, 1.0);
        let lines = &self.shown;
        let dwrite = &renderer.dwrite;
        self.glass.draw(|target| {
            draw_rim(target, panel, radius, theme.rim, s.max(1.0))?;
            // Cross-fade: the small clock leaves as the card arrives.
            if t < 0.5 {
                let style = font(dwrite, 14.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
                text(target, &lines.time, &style, panel, fade(theme.text, 1.0 - t * 2.0))?;
            } else {
                let alpha = (t - 0.5) * 2.0;
                let row = |top: f32, height: f32| Bounds {
                    x: panel.x,
                    y: panel.y + top * s,
                    w: panel.w,
                    h: height * s,
                };
                let large = font(dwrite, 36.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
                let small = font(dwrite, 13.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
                text(target, &lines.time, &large, row(10.0, 48.0), fade(theme.text, alpha))?;
                text(target, &lines.date, &small, row(60.0, 20.0), fade(theme.text, alpha))?;
                text(target, &lines.status, &small, row(82.0, 20.0), fade(theme.subtle, alpha))?;
            }
            Ok(())
        })
    }

    fn animate(&mut self) {
        if self.last_tick.is_none() {
            self.last_tick = Some(Instant::now());
            unsafe { SetTimer(Some(self.glass.hwnd), ANIMATION_TIMER, 15, None) };
        }
    }

    pub fn pointer_moved(&mut self) {
        if !self.tracking {
            win::track_leave(self.glass.hwnd);
            self.tracking = true;
        }
        if self.open.target != 1.0 {
            self.open.target = 1.0;
            self.animate();
        }
    }

    pub fn pointer_left(&mut self) {
        self.tracking = false;
        self.open.target = 0.0;
        self.animate();
    }

    pub fn timer(&mut self, id: usize, renderer: &Renderer, theme: &Theme) -> Result<()> {
        match (id, self.last_tick) {
            (ANIMATION_TIMER, Some(last)) => {
                let now = Instant::now();
                if self.open.step((now - last).as_secs_f32()) {
                    self.last_tick = Some(now);
                } else {
                    self.last_tick = None;
                    let _ = unsafe { KillTimer(Some(self.glass.hwnd), ANIMATION_TIMER) };
                }
                self.render(renderer, theme)
            }
            (CLOCK_TIMER, _) if self.stale() => self.render(renderer, theme),
            _ => Ok(()),
        }
    }
}

