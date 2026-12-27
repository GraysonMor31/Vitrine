//! The dock: pinned items along the bottom, magnified under the pointer.

use std::path::Path;
use std::time::Instant;

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, SW_SHOWNORMAL};

use crate::config::{expand_env, Config};
use crate::glass::{draw_rim, Bounds, Glass, Renderer};
use crate::layout::{arrange, DockMetrics, Slot};
use crate::spring::Spring;
use crate::theme::Theme;
use crate::{icons, win};

const ANIMATION_TIMER: usize = 1;

struct Pin {
    path: String,
    /// Loaded on first paint. `Some(None)` means the shell had no icon.
    icon: Option<Option<ID2D1Bitmap>>,
}

pub struct Dock {
    pub glass: Glass,
    pins: Vec<Pin>,
    metrics: DockMetrics,
    scale: f32,
    window: (f32, f32),
    pointer_x: f32,
    hover: Spring,
    tracking: bool,
    last_tick: Option<Instant>,
}

impl Dock {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            glass: Glass::new(renderer, w!("Vitrine Dock"))?,
            pins: Vec::new(),
            metrics: DockMetrics { icon: 48.0, gap: 8.0, pad: 10.0, magnify: 0.45 },
            scale: 1.0,
            window: (1.0, 1.0),
            pointer_x: 0.0,
            hover: Spring::new(0.0, 380.0, 34.0),
            tracking: false,
            last_tick: None,
        })
    }

    /// Applies settings and positions the window. Also used when the screen changes.
    pub fn configure(&mut self, config: &Config, theme: &Theme) -> Result<()> {
        self.pins = config
            .pins
            .iter()
            .map(|raw| expand_env(raw, |name| std::env::var(name).ok()))
            .filter(|path| Path::new(path).exists())
            .map(|path| Pin { path, icon: None })
            .collect();

        self.scale = unsafe { GetDpiForWindow(self.glass.hwnd) } as f32 / 96.0;
        let s = self.scale;
        self.metrics = DockMetrics {
            icon: config.icon_size * s,
            gap: 8.0 * s,
            pad: 10.0 * s,
            magnify: config.magnification,
        };

        let work = win::work_area()?;
        let headroom = self.metrics.icon * self.metrics.magnify + 4.0 * s;
        let width = self.metrics.max_width(self.pins.len()).ceil();
        let height = (self.metrics.panel_height() + headroom).ceil();
        self.window = (width, height);
        let x = work.left + (work.right - work.left - width as i32) / 2;
        let y = work.bottom - height as i32 - (8.0 * s) as i32;
        self.glass.place(x, y, width as i32, height as i32)?;
        self.glass.set_tint(theme.tint)
    }

    fn slots(&self) -> (Vec<Slot>, Bounds) {
        let (slots, width) = arrange(
            &self.metrics,
            self.pins.len(),
            self.window.0 / 2.0,
            self.pointer_x,
            self.hover.value,
        );
        let height = self.metrics.panel_height();
        let panel = Bounds {
            x: (self.window.0 - width) / 2.0,
            y: self.window.1 - height,
            w: width,
            h: height,
        };
        (slots, panel)
    }

    fn radius(&self) -> f32 {
        18.0 * self.scale
    }

    /// Bottom edge shared by all icons.
    fn baseline(&self) -> f32 {
        self.window.1 - self.metrics.pad
    }

    pub fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let (slots, panel) = self.slots();
        let radius = self.radius();
        self.glass.set_panel(panel, radius)?;

        // While magnified, the icons above the panel must catch the mouse too.
        if self.hover.value > 0.01 {
            let region = Bounds { x: panel.x, y: 0.0, w: panel.w, h: self.window.1 };
            self.glass.set_input_region(region, radius);
        } else {
            self.glass.set_input_region(panel, radius);
        }

        let baseline = self.baseline();
        let texture = (self.metrics.icon * (1.0 + self.metrics.magnify)).ceil() as i32;
        let hairline = self.scale.max(1.0);
        let pins = &mut self.pins;
        self.glass.draw(|target| {
            draw_rim(target, panel, radius, theme.rim, hairline)?;
            for (pin, slot) in pins.iter_mut().zip(&slots) {
                let icon = pin.icon.get_or_insert_with(|| {
                    icons::load(target, &renderer.wic, &pin.path, texture).ok()
                });
                let area = Bounds {
                    x: slot.left,
                    y: baseline - slot.size,
                    w: slot.size,
                    h: slot.size,
                };
                if let Some(bitmap) = icon {
                    unsafe {
                        target.DrawBitmap(
                            &*bitmap,
                            Some(&area.rect()),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    }
                } else {
                    // A visible placeholder, so the item can still be clicked.
                    draw_rim(target, area, slot.size / 4.0, theme.accent, hairline * 2.0)?;
                }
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

    pub fn pointer_moved(&mut self, x: f32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.tracking {
            win::track_leave(self.glass.hwnd);
            self.tracking = true;
        }
        // Windows can repeat a move when the input region changes; repainting
        // for it would change the region again, forever.
        if x == self.pointer_x && self.hover.target == 1.0 {
            return Ok(());
        }
        self.pointer_x = x;
        if self.hover.target != 1.0 {
            self.hover.target = 1.0;
            self.animate();
        }
        // While the timer runs, it does the painting.
        if self.last_tick.is_none() {
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn pointer_left(&mut self) {
        self.tracking = false;
        self.hover.target = 0.0;
        self.animate();
    }

    pub fn timer(&mut self, id: usize, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let (ANIMATION_TIMER, Some(last)) = (id, self.last_tick) else {
            return Ok(());
        };
        let now = Instant::now();
        if self.hover.step((now - last).as_secs_f32()) {
            self.last_tick = Some(now);
        } else {
            // At rest: stop the timer so idle CPU use is zero.
            self.last_tick = None;
            let _ = unsafe { KillTimer(Some(self.glass.hwnd), ANIMATION_TIMER) };
        }
        self.render(renderer, theme)
    }

    pub fn click(&self, x: f32, y: f32) {
        let (slots, _) = self.slots();
        let baseline = self.baseline();
        let hit = slots.iter().position(|slot| {
            x >= slot.left && x < slot.left + slot.size && y >= baseline - slot.size && y <= baseline
        });
        if let Some(pin) = hit.and_then(|index| self.pins.get(index)) {
            open(&pin.path);
        }
    }
}

/// Opens a path the same way double-clicking it in Explorer would.
pub fn open(path: &str) {
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}
