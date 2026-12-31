//! The dock: pinned items along the bottom, magnified under the pointer.

use std::time::Instant;

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::config::Config;
use crate::drag::{self, Drag};
use crate::draw::fill;
use crate::feed::Snapshot;
use crate::frames::Frames;
use crate::glass::{draw_glass, draw_rim, Bounds, Glass, Renderer};
use crate::layout::{arrange, DockMetrics, Slot};
use crate::spring::Spring;
use crate::theme::Theme;
use crate::widgets::{self, Change, Click, Painter, Shown};
use crate::{apps, icons, win};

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
    /// Ticks the animation while something is moving.
    frames: Option<Frames>,
    /// The pin being pressed or dragged, by path.
    drag: Option<Drag<String>>,
    shown: Shown,
    /// Pixels to a unit of the widgets, which grow a little with the icons.
    unit: f32,
    /// The part of the player, or the figures, under the pointer.
    media_hover: Option<widgets::Button>,
    stats_hover: bool,
}

/// Where everything in the dock is just now, in window pixels.
struct Areas {
    slots: Vec<Slot>,
    panel: Bounds,
    media: Option<Bounds>,
    stats: Option<Bounds>,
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
            frames: None,
            drag: None,
            shown: Shown::default(),
            unit: 1.0,
            media_hover: None,
            stats_hover: false,
        })
    }

    /// Applies settings and positions the window. Also used when the screen changes.
    pub fn configure(&mut self, config: &Config, theme: &Theme) -> Result<()> {
        self.pins = apps::present(&config.pins)
            .into_iter()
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

        self.unit = s * (config.icon_size / 48.0).clamp(0.8, 1.4);
        self.shown.want_stats = config.stats;
        self.shown.want_media = config.media;
        self.place()?;
        self.glass.set_tint(theme.tint)
    }

    /// Sizes the window for what is in the dock and puts it at the bottom.
    fn place(&mut self) -> Result<()> {
        let s = self.scale;
        let work = win::work_area()?;
        let headroom = self.metrics.icon * self.metrics.magnify + 4.0 * s;
        let (left, right) = self.sides();
        let width = (self.metrics.max_width(self.pins.len()) + left + right).ceil();
        let height = (self.metrics.panel_height() + headroom).ceil();
        self.window = (width, height);
        let x = work.left + (work.right - work.left - width as i32) / 2;
        let y = work.bottom - height as i32 - (8.0 * s) as i32;
        self.glass.place(x, y, width as i32, height as i32)
    }

    /// The room taken left of the icons, by the player, and right of them, by
    /// the figures.
    fn sides(&self) -> (f32, f32) {
        let [media, stats] = self.shown.widths(self.unit);
        let side = |width: f32| if width > 0.0 { width + self.metrics.pad } else { 0.0 };
        (side(media), side(stats))
    }

    /// The middle of the icons, which the widgets may push off centre.
    fn center(&self) -> f32 {
        let (left, right) = self.sides();
        (self.window.0 + left - right) / 2.0
    }

    fn areas(&self) -> Areas {
        let (slots, width) = arrange(
            &self.metrics,
            self.pins.len(),
            self.center(),
            self.pointer_x,
            self.hover.value,
        );
        let (left, right) = self.sides();
        let (width, height) = (left + width + right, self.metrics.panel_height());
        let panel = Bounds {
            x: (self.window.0 - width) / 2.0,
            y: self.window.1 - height,
            w: width,
            h: height,
        };
        let h = widgets::HEIGHT * self.unit;
        let [media_width, stats_width] = self.shown.widths(self.unit);
        let widget = |x: f32, w: f32| {
            (w > 0.0).then(|| Bounds { x, y: panel.y + (panel.h - h) / 2.0, w, h })
        };
        let pad = self.metrics.pad;
        Areas {
            slots,
            panel,
            media: widget(panel.x + pad, media_width),
            stats: widget(panel.x + panel.w - pad - stats_width, stats_width),
        }
    }

    /// New figures, or news of what is playing.
    pub fn take(
        &mut self,
        latest: Snapshot,
        visible: bool,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        let change = self.shown.take(latest);
        if !visible || change == Change::Nothing {
            return Ok(());
        }
        if change == Change::Layout {
            self.place()?;
        }
        self.render(renderer, theme)
    }
    fn radius(&self) -> f32 {
        18.0 * self.scale
    }

    /// Bottom edge shared by all icons.
    fn baseline(&self) -> f32 {
        self.window.1 - self.metrics.pad
    }

    pub fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let Areas { slots, panel, media, stats } = self.areas();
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
        let Self { pins, shown, media_hover, stats_hover, unit, .. } = self;
        let (u, pad) = (*unit, self.metrics.pad);
        self.glass.draw(|target| {
            draw_glass(target, panel, radius, theme, hairline)?;

            let painter = Painter { target, renderer, theme, u };
            let Shown { latest, cover, .. } = shown;
            // A hairline between each widget and the icons.
            let divider = |x: f32| {
                let line = Bounds { x, y: panel.y + pad, w: hairline, h: panel.h - pad * 2.0 };
                fill(target, line, 0.0, theme.hover)
            };
            if let (Some(area), Some(playing)) = (media, &latest.playing) {
                divider(area.x + area.w + pad)?;
                painter.media(area, playing, *media_hover, cover)?;
            }
            if let Some(area) = stats {
                divider(area.x - pad)?;
                painter.stats(area, latest, *stats_hover)?;
            }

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
            self.frames = Some(Frames::start(self.glass.hwnd, ANIMATION_TIMER));
        }
    }

    pub fn pointer_moved(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        if !self.tracking {
            win::track_leave(self.glass.hwnd);
            self.tracking = true;
        }
        let slack = drag::SLACK * self.scale;
        // Over a widget the icons rest, so that it holds still to be clicked.
        let areas = self.areas();
        let dragging = self.drag.as_ref().is_some_and(|held| held.moving);
        let media = areas.media.filter(|_| !dragging);
        let media = media.and_then(|area| widgets::media_hit(area, self.unit, x, y));
        let stats = !dragging && areas.stats.is_some_and(|area| area.contains(x, y));
        let lit = media != self.media_hover || stats != self.stats_hover;
        (self.media_hover, self.stats_hover) = (media, stats);
        if media.is_some() || stats {
            if self.hover.target != 0.0 {
                self.hover.target = 0.0;
                self.animate();
            }
            if lit && self.last_tick.is_none() {
                self.render(renderer, theme)?;
            }
            return Ok(());
        }
        let moved = self.drag.as_mut().is_some_and(|held| held.follow(x, y, slack)) && self.carry(x);
        // Windows can repeat a move when the input region changes; repainting
        // for it would change the region again, forever.
        if x == self.pointer_x && self.hover.target == 1.0 && !moved && !lit {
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
        (self.media_hover, self.stats_hover) = (None, false);
        self.hover.target = 0.0;
        self.animate();
    }

    pub fn timer(&mut self, id: usize, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let (ANIMATION_TIMER, Some(last)) = (id, self.last_tick) else {
            return Ok(());
        };
        if let Some(frames) = &self.frames {
            frames.taken();
        }
        let now = Instant::now();
        if self.hover.step((now - last).as_secs_f32()) {
            self.last_tick = Some(now);
        } else {
            // At rest: stop the timer so idle CPU use is zero.
            self.last_tick = None;
            self.frames = None;
        }
        self.render(renderer, theme)
    }

    /// The pin whose icon is under the pointer.
    fn pin_at(&self, x: f32, y: f32) -> Option<&Pin> {
        let slots = self.areas().slots;
        let baseline = self.baseline();
        let hit = slots.iter().position(|slot| {
            x >= slot.left && x < slot.left + slot.size && y >= baseline - slot.size && y <= baseline
        });
        hit.and_then(|index| self.pins.get(index))
    }

    /// Opens the pin clicked, or says what the caller is to do about a widget.
    pub fn click(&self, x: f32, y: f32) -> Click {
        let areas = self.areas();
        if let Some(button) =
            areas.media.and_then(|area| widgets::media_hit(area, self.unit, x, y))
        {
            return Click::Media(button);
        }
        if areas.stats.is_some_and(|area| area.contains(x, y)) {
            return Click::Stats;
        }
        if let Some(pin) = self.pin_at(x, y) {
            open(&pin.path);
        }
        Click::Done
    }
    /// The button went down: perhaps the start of a drag.
    pub fn press(&mut self, x: f32, y: f32) {
        let Some(pin) = self.pin_at(x, y) else { return };
        self.drag = Some(Drag::new(pin.path.clone(), x, y));
        unsafe { SetCapture(self.glass.hwnd) };
    }

    /// Moves the dragged pin to where the pointer is. Returns whether it moved.
    fn carry(&mut self, x: f32) -> bool {
        let Some(held) = &self.drag else { return false };
        let Some(from) = self.pins.iter().position(|pin| pin.path == held.item) else {
            return false;
        };
        // Judged by where the icons rest, which magnifying does not disturb.
        let (slots, _) = arrange(&self.metrics, self.pins.len(), self.center(), x, 0.0);
        let resting: Vec<Bounds> = slots
            .iter()
            .map(|slot| Bounds { x: slot.left, y: 0.0, w: slot.size, h: 0.0 })
            .collect();
        match drag::nearest(&resting, x, 0.0) {
            Some(to) if to != from => {
                drag::shift(&mut self.pins, from, to);
                true
            }
            _ => false,
        }
    }

    /// The button came up. After a drag, returns the order the pins are now
    /// in; `None` means it was a click.
    pub fn release(&mut self) -> Option<Vec<String>> {
        let held = self.drag.take()?;
        let _ = unsafe { ReleaseCapture() };
        if held.moving {
            // Let go outside the window, this reports the pointer gone at once.
            win::track_leave(self.glass.hwnd);
        }
        held.moving.then(|| self.pins.iter().map(|pin| pin.path.clone()).collect())
    }

    /// Something else took the mouse. Returns whether a drag was under way.
    pub fn cancel_drag(&mut self) -> bool {
        self.drag.take().is_some_and(|held| held.moving)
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

/// No test clicks a pin: that would open it.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::NowPlaying;
    use crate::testing;

    /// A dock of these pins in a window of a set size, at 96 DPI.
    fn dock(pins: &[&str]) -> Dock {
        let mut dock = Dock::new(testing::renderer()).unwrap();
        dock.pins = pins
            .iter()
            .map(|path| Pin { path: path.to_string(), icon: Some(None) })
            .collect();
        dock.metrics = DockMetrics { icon: 48.0, gap: 8.0, pad: 10.0, magnify: 0.5 };
        dock.window = (900.0, 92.0);
        dock.glass.place(0, 0, 900, 92).unwrap();
        dock
    }

    /// The middle of the resting icon at `at`.
    fn icon(dock: &Dock, at: usize) -> (f32, f32) {
        let slot = dock.areas().slots[at];
        (slot.left + slot.size / 2.0, dock.baseline() - 4.0)
    }

    fn paths(dock: &Dock) -> Vec<&str> {
        dock.pins.iter().map(|pin| pin.path.as_str()).collect()
    }

    fn song() -> NowPlaying {
        NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: "someone".into(),
            playing: true,
            can_previous: true,
            can_next: false,
            art: Some(std::sync::Arc::new(testing::bmp(8, 8))),
        }
    }

    #[test]
    fn widgets_widen_the_panel_and_push_the_icons_aside() {
        let mut dock = dock(&["a", "b"]);
        let alone = dock.areas();
        assert_eq!(alone.panel.x + alone.panel.w / 2.0, 450.0);
        assert!(alone.media.is_none() && alone.stats.is_none());

        dock.shown.want_stats = true;
        let areas = dock.areas();
        let added = widgets::STATS_WIDTH + dock.metrics.pad;
        assert_eq!(areas.panel.w, alone.panel.w + added);
        assert_eq!(dock.center(), 450.0 - added / 2.0);
        let stats = areas.stats.unwrap();
        assert!(areas.slots[1].left + areas.slots[1].size < stats.x);
        assert_eq!(dock.click(stats.x + 1.0, stats.y + 1.0), Click::Stats);

        dock.shown.want_media = true;
        dock.shown.latest.playing = Some(song());
        let media = dock.areas().media.unwrap();
        assert!(media.x + media.w < dock.areas().slots[0].left);
        let click = dock.click(media.x + 4.0, media.y + 4.0);
        assert_eq!(click, Click::Media(widgets::Button::Open));
        assert_eq!(dock.click(1.0, 1.0), Click::Done);
    }

    #[test]
    fn the_pointer_finds_the_icon_under_it() {
        let dock = dock(&["a", "b", "c"]);
        let (x, y) = icon(&dock, 1);
        assert_eq!(dock.pin_at(x, y).map(|pin| pin.path.as_str()), Some("b"));
        assert!(dock.pin_at(x, 2.0).is_none());
        assert!(dock.pin_at(1.0, y).is_none());
    }

    #[test]
    fn a_pin_dragged_along_takes_the_others_place() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut dock = dock(&["a", "b", "c"]);
        let ((x, y), (to, _)) = (icon(&dock, 0), icon(&dock, 2));

        dock.press(x, y);
        dock.pointer_moved(to, y, renderer, &theme).unwrap();
        assert_eq!(paths(&dock), ["b", "c", "a"]);
        assert_eq!(dock.release(), Some(vec!["b".into(), "c".into(), "a".into()]));
    }

    #[test]
    fn a_press_that_stays_put_is_a_click_and_a_lost_drag_is_told() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut dock = dock(&["a", "b"]);
        let (x, y) = icon(&dock, 0);

        dock.press(x, y);
        assert_eq!(dock.release(), None);
        dock.press(x, y);
        assert!(!dock.cancel_drag());
        dock.press(x, y);
        dock.pointer_moved(x + 20.0, y, renderer, &theme).unwrap();
        assert!(dock.cancel_drag());
        assert_eq!(paths(&dock), ["a", "b"]);
    }

    #[test]
    fn magnifying_settles_and_stops() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut dock = dock(&["a", "b"]);
        dock.shown.want_stats = true;
        dock.shown.want_media = true;
        dock.shown.latest.playing = Some(song());
        let (x, y) = icon(&dock, 0);

        dock.pointer_moved(x, y, renderer, &theme).unwrap();
        for _ in 0..500 {
            if dock.last_tick.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            dock.timer(ANIMATION_TIMER, renderer, &theme).unwrap();
        }
        assert!(dock.last_tick.is_none() && dock.hover.value == 1.0);
        assert!(dock.areas().slots[0].size > 60.0);
        dock.pointer_left();
        assert_eq!(dock.hover.target, 0.0);
    }

    #[test]
    fn settings_drop_missing_pins_and_scale_the_icons() {
        let folder = testing::Folder::new();
        let there = folder.file("tool.txt", "");
        let config = Config {
            pins: vec![there.clone(), "C:\\no\\such\\tool.exe".into()],
            icon_size: 64.0,
            magnification: 0.25,
            ..Config::default()
        };
        let mut dock = dock(&[]);
        dock.configure(&config, &crate::theme::current(&config)).unwrap();
        assert_eq!(paths(&dock), [there.as_str()]);
        assert_eq!(dock.metrics.icon, 64.0 * dock.scale);
        assert_eq!(dock.metrics.magnify, 0.25);
    }
}
