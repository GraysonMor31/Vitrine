//! The taskbar: a glass bar that reserves its space like the Windows one, with
//! Start, pinned and running apps, quick settings and a clock.
//!
//! Not yet here: notification-area (tray) icons.

use std::collections::HashMap;

use windows::core::{w, Result};
use windows::Win32::Foundation::{RECT, SYSTEMTIME};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, KillTimer, RegisterShellHookWindow, SetTimer, SM_CXSCREEN, SM_CYSCREEN,
    WM_APP,
};

use crate::buttons::{arrange, click_action, Action, Button, Pin};
use crate::config::Config;
use crate::drag::{self, Drag};
use crate::draw::{fill, font, text};
use crate::feed::Snapshot;
use crate::glass::{draw_rim, Bounds, Glass, Renderer};
use crate::layout::{Align, BarLayout, Target};
use crate::theme::Theme;
use crate::widgets::{self, Change, Click, Painter, Shown};
use crate::windows_list::{self, WindowList};
use crate::{apps, clock, dock, icons, native, win};

/// Sent by the shell to registered app bars.
pub const APPBAR_MESSAGE: u32 = WM_APP + 1;
pub const POLL_TIMER: usize = 3;

const HEIGHT: f32 = 48.0;
const MARGIN: f32 = 6.0;

pub struct Taskbar {
    pub glass: Glass,
    /// True while the Windows taskbar is hidden and ours stands in for it.
    pub active: bool,
    scale: f32,
    size: (f32, f32),
    /// The height chosen in the settings, at 96 DPI. Everything in the bar
    /// grows and shrinks with it.
    height: f32,
    align: Align,
    /// The app button being pressed or dragged, by key.
    drag: Option<Drag<String>>,
    /// The screen space last reserved, to avoid re-announcing it.
    reserved: RECT,
    clock_24h: bool,
    pins: Vec<Pin>,
    buttons: Vec<Button>,
    windows: WindowList,
    foreground: isize,
    /// By button key. `None` means no icon could be loaded.
    icons: HashMap<String, Option<ID2D1Bitmap>>,
    hover: Option<Target>,
    /// The part of the player under the pointer.
    media_hover: Option<widgets::Button>,
    shown: Shown,
    tracking: bool,
    time: (String, String),
}

impl Taskbar {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            glass: Glass::new(renderer, w!("Vitrine Taskbar"))?,
            active: false,
            scale: 1.0,
            size: (1.0, 1.0),
            height: HEIGHT,
            align: Align::Center,
            drag: None,
            reserved: RECT::default(),
            clock_24h: false,
            pins: Vec::new(),
            buttons: Vec::new(),
            windows: WindowList::default(),
            foreground: 0,
            icons: HashMap::new(),
            hover: None,
            media_hover: None,
            shown: Shown::default(),
            tracking: false,
            time: Default::default(),
        })
    }

    fn appbar(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.glass.hwnd,
            uCallbackMessage: APPBAR_MESSAGE,
            uEdge: ABE_BOTTOM,
            ..Default::default()
        }
    }

    /// Hides the Windows taskbar (the first time) and takes its place.
    pub fn enable(&mut self, config: &Config, theme: &Theme) -> std::result::Result<(), String> {
        if !self.active {
            native::hide()?;
            let mut data = self.appbar();
            unsafe {
                SHAppBarMessage(ABM_NEW, &mut data);
                // Tells us when windows open and close, between polls.
                let _ = RegisterShellHookWindow(self.glass.hwnd);
                SetTimer(Some(self.glass.hwnd), POLL_TIMER, 500, None);
            }
            self.active = true;
        }

        self.clock_24h = config.clock_24h;
        self.height = config.taskbar_size;
        self.align = config.taskbar_align;
        self.shown.want_stats = config.stats;
        self.shown.want_media = config.media;
        self.pins = apps::present(&config.pins)
            .into_iter()
            .map(|path| Pin { exe: apps::target(&path), path })
            .collect();
        self.icons.clear();
        self.read();
        self.place().map_err(|e| e.to_string())?;
        self.glass.set_tint(theme.tint).map_err(|e| e.to_string())
    }

    /// Gives the space back and restores the Windows taskbar.
    pub fn disable(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.drag = None;
        self.reserved = RECT::default();
        let mut data = self.appbar();
        unsafe {
            SHAppBarMessage(ABM_REMOVE, &mut data);
            let _ = KillTimer(Some(self.glass.hwnd), POLL_TIMER);
        }
        native::restore();
    }

    /// Explorer restarted: it has forgotten our space and shows its taskbar.
    pub fn reattach(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        self.reserved = RECT::default();
        let mut data = self.appbar();
        unsafe { SHAppBarMessage(ABM_NEW, &mut data) };
        native::hide_again();
        self.place()
    }

    /// Reserves the bottom strip of the primary monitor and sits in it.
    pub fn place(&mut self) -> Result<()> {
        self.scale = unsafe { GetDpiForWindow(self.glass.hwnd) } as f32 / 96.0;
        let margin = (MARGIN * self.scale) as i32;
        let height = (self.height * self.scale) as i32;
        let (screen_w, screen_h) =
            unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };

        let strip = height + margin * 2;
        let mut data = self.appbar();
        data.rc = RECT { left: 0, top: screen_h - strip, right: screen_w, bottom: screen_h };
        unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut data) };
        data.rc.top = data.rc.bottom - strip;
        // Setting an unchanged space would still notify every window.
        if data.rc != self.reserved {
            unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
            self.reserved = data.rc;
        }

        let width = data.rc.right - data.rc.left - margin * 2;
        self.size = (width as f32, height as f32);
        self.glass.place(data.rc.left + margin, data.rc.top + margin, width, height)
    }

    /// Pixels to one unit of the bar's contents, which are drawn for a bar of
    /// the usual height.
    fn unit(&self) -> f32 {
        self.scale * self.height / HEIGHT
    }

    fn layout(&self) -> BarLayout {
        let unit = self.unit();
        let widgets = self.shown.widths(unit);
        BarLayout::new(self.size.0, self.size.1, self.buttons.len(), unit, self.align, widgets)
    }

    /// New figures, or news of what is playing.
    pub fn take(&mut self, latest: Snapshot, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.shown.take(latest) != Change::Nothing {
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    fn media_at(&self, x: f32, y: f32) -> Option<widgets::Button> {
        widgets::media_hit(self.layout().media?, self.unit(), x, y)
    }

    /// Refreshes windows and clock. Returns whether anything visible changed.
    pub fn read(&mut self) -> bool {
        let previous: Vec<String> = self.buttons.iter().map(|b| b.key.clone()).collect();
        let buttons = arrange(&self.pins, &self.windows.read(), &previous);
        let foreground = windows_list::foreground();

        let now: SYSTEMTIME = unsafe { GetLocalTime() };
        let time = (
            clock::time(now.wHour, now.wMinute, self.clock_24h),
            clock::short_date(now.wDayOfWeek, now.wMonth, now.wDay),
        );

        let changed = buttons != self.buttons || foreground != self.foreground || time != self.time;
        self.icons.retain(|key, _| buttons.iter().any(|b| b.key == *key));
        self.buttons = buttons;
        self.foreground = foreground;
        self.time = time;
        changed
    }

    pub fn update(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        native::keep_hidden();
        if self.read() {
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let layout = self.layout();
        let hairline = self.scale.max(1.0);
        let s = self.unit();
        let panel = Bounds { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 };
        let radius = 14.0 * s;
        self.glass.set_panel(panel, radius)?;
        self.glass.set_input_region(panel, radius);

        // A button being dragged stays lit wherever it has got to.
        let held = self.drag.as_ref().filter(|drag| drag.moving);
        let held = held.and_then(|drag| self.buttons.iter().position(|b| b.key == drag.item));

        let Self { glass, buttons, icons, hover, media_hover, shown, foreground, time, .. } = self;
        glass.draw(|target| {
            draw_rim(target, panel, radius, theme.rim, hairline)?;

            let hovered = match *hover {
                _ if held.is_some() => held.and_then(|i| layout.apps.get(i).copied()),
                Some(Target::Start) => Some(layout.start),
                Some(Target::QuickSettings) => Some(layout.quick),
                Some(Target::Clock) => Some(layout.clock),
                Some(Target::App(i)) => layout.apps.get(i).copied(),
                // The widgets light up their own parts.
                Some(Target::Media | Target::Stats) | None => None,
            };
            if let Some(area) = hovered {
                fill(target, area, 8.0 * s, theme.hover)?;
            }

            start_glyph(target, layout.start, s, theme)?;
            sliders_glyph(target, layout.quick, s, theme)?;

            let painter = Painter { target, renderer, theme, u: s };
            let Shown { latest, cover, .. } = shown;
            if let (Some(area), Some(playing)) = (layout.media, &latest.playing) {
                painter.media(area, playing, *media_hover, cover)?;
            }
            if let Some(area) = layout.stats {
                painter.stats(area, latest, *hover == Some(Target::Stats))?;
            }

            for (button, area) in buttons.iter().zip(&layout.apps) {
                let icon = icons.entry(button.key.clone()).or_insert_with(|| {
                    let texture = (26.0 * s).ceil() as i32;
                    button
                        .icons
                        .iter()
                        .find_map(|source| icons::load(target, &renderer.wic, source, texture).ok())
                });
                let edge = (24.0 * s).min(area.w);
                let spot = centred(*area, edge, edge);
                match icon {
                    Some(bitmap) => unsafe {
                        target.DrawBitmap(
                            &*bitmap,
                            Some(&spot.rect()),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    },
                    None => draw_rim(target, spot, edge / 4.0, theme.accent, s * 2.0)?,
                }
                if !button.windows.is_empty() {
                    let front = button.windows.contains(foreground);
                    let w = (if front { 16.0 } else { 6.0 } * s).min(area.w);
                    let mark = Bounds {
                        x: area.x + (area.w - w) / 2.0,
                        y: area.y + area.h - 3.0 * s,
                        w,
                        h: 3.0 * s,
                    };
                    let color = if front { theme.accent } else { theme.subtle };
                    fill(target, mark, 1.5 * s, color)?;
                }
            }

            let large = font(&renderer.dwrite, 13.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let small = font(&renderer.dwrite, 11.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
            let half = layout.clock.h / 2.0;
            let top = Bounds { h: half, ..layout.clock };
            let bottom = Bounds { y: layout.clock.y + half, h: half, ..layout.clock };
            text(target, &time.0, &large, top, theme.text)?;
            text(target, &time.1, &small, bottom, theme.subtle)
        })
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
        if let Some(held) = &mut self.drag {
            if held.follow(x, y, slack) {
                if self.carry(x) {
                    self.render(renderer, theme)?;
                }
                return Ok(());
            }
        }
        let hover = self.layout().hit(x, y);
        let media = self.media_at(x, y);
        if hover != self.hover || media != self.media_hover {
            self.hover = hover;
            self.media_hover = media;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    /// The button went down: perhaps the start of a drag.
    pub fn press(&mut self, x: f32, y: f32) {
        let Some(button) = self.button_at(x, y) else { return };
        self.drag = Some(Drag::new(button.key, x, y));
        unsafe { SetCapture(self.glass.hwnd) };
    }

    /// Moves the dragged button under the pointer. Pinned buttons trade places
    /// with pinned ones, and running ones with running ones. Returns whether
    /// anything moved.
    fn carry(&mut self, x: f32) -> bool {
        let Some(held) = &self.drag else { return false };
        let Some(from) = self.buttons.iter().position(|b| b.key == held.item) else {
            return false;
        };
        // Pins come first.
        let pinned = self.buttons.iter().take_while(|b| b.pin.is_some()).count();
        let section = if from < pinned { 0..pinned } else { pinned..self.buttons.len() };
        let layout = self.layout();
        let Some(slots) = layout.apps.get(section.clone()) else { return false };
        let level = slots.first().map_or(0.0, |slot| slot.y + slot.h / 2.0);
        let Some(to) = drag::nearest(slots, x, level).map(|at| section.start + at) else {
            return false;
        };
        if to == from {
            return false;
        }
        drag::shift(&mut self.buttons, from, to);
        if from < pinned {
            // The pinned buttons are the pins, one for one.
            drag::shift(&mut self.pins, from, to);
        }
        true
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

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.tracking = false;
        self.hover = None;
        self.media_hover = None;
        self.render(renderer, theme)
    }

    /// Acts on the click, or says what the caller is to do about it.
    pub fn click(&mut self, x: f32, y: f32) -> Click {
        match self.layout().hit(x, y) {
            Some(Target::Start) => return Click::Start,
            Some(Target::Media) => {
                return self.media_at(x, y).map_or(Click::Done, Click::Media);
            }
            Some(Target::Stats) => return Click::Stats,
            Some(Target::QuickSettings) => windows_list::windows_key('a'),
            Some(Target::Clock) => windows_list::windows_key('n'),
            Some(Target::App(index)) => {
                let Some(button) = self.buttons.get(index) else { return Click::Done };
                // Read now: the poll may be half a second old.
                match click_action(&button.windows, windows_list::foreground()) {
                    Action::Launch => dock::open(&button.launch),
                    Action::Activate(id) => windows_list::activate(id),
                    Action::Minimize(id) => windows_list::minimize(id),
                }
            }
            None => {}
        }
        Click::Done
    }
    /// The app button under the pointer, if any.
    pub fn button_at(&self, x: f32, y: f32) -> Option<Button> {
        match self.layout().hit(x, y) {
            Some(Target::App(index)) => self.buttons.get(index).cloned(),
            _ => None,
        }
    }
}

fn centred(area: Bounds, w: f32, h: f32) -> Bounds {
    Bounds { x: area.x + (area.w - w) / 2.0, y: area.y + (area.h - h) / 2.0, w, h }
}

/// A three-by-three grid of dots.
fn start_glyph(target: &ID2D1RenderTarget, area: Bounds, s: f32, theme: &Theme) -> Result<()> {
    let grid = centred(area, 18.0 * s, 18.0 * s);
    for row in 0..3 {
        for column in 0..3 {
            let dot = Bounds {
                x: grid.x + column as f32 * 7.0 * s,
                y: grid.y + row as f32 * 7.0 * s,
                w: 4.0 * s,
                h: 4.0 * s,
            };
            fill(target, dot, 2.0 * s, theme.text)?;
        }
    }
    Ok(())
}

/// Two sliders, standing for quick settings.
fn sliders_glyph(target: &ID2D1RenderTarget, area: Bounds, s: f32, theme: &Theme) -> Result<()> {
    let grid = centred(area, 18.0 * s, 14.0 * s);
    for (row, knob) in [(0.0, 11.0), (8.0, 3.0)] {
        let track = Bounds { x: grid.x, y: grid.y + (row + 2.0) * s, w: grid.w, h: 2.0 * s };
        fill(target, track, s, theme.subtle)?;
        let dot = Bounds { x: grid.x + knob * s, y: grid.y + row * s, w: 6.0 * s, h: 6.0 * s };
        fill(target, dot, 3.0 * s, theme.text)?;
    }
    Ok(())
}

/// Never turns the bar on, which would hide the Windows taskbar, and never
/// clicks an app or the clock, which would act on the desktop.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::buttons::OpenWindow;
    use crate::media::NowPlaying;
    use crate::testing;

    /// A bar of two pins and two other running apps, 1400 wide at 96 DPI.
    fn bar() -> Taskbar {
        let mut bar = Taskbar::new(testing::renderer()).unwrap();
        bar.size = (1400.0, 48.0);
        bar.pins = ["C:\\a.exe", "C:\\b.exe"]
            .map(|path| Pin { path: path.into(), exe: None })
            .into();
        let window = |id, exe: &str| OpenWindow { id, exe: exe.into(), app_id: None };
        let open = [window(1, "C:\\c.exe"), window(2, "C:\\d.exe")];
        bar.buttons = arrange(&bar.pins, &open, &[]);
        bar
    }

    fn middle(area: Bounds) -> (f32, f32) {
        (area.x + area.w / 2.0, area.y + area.h / 2.0)
    }

    fn keys(bar: &Taskbar) -> Vec<&str> {
        bar.buttons.iter().map(|button| button.key.as_str()).collect()
    }

    fn drag(bar: &mut Taskbar, from: usize, to: usize) {
        let theme = crate::theme::current(&Config::default());
        let layout = bar.layout();
        let ((x, y), (to, _)) = (middle(layout.apps[from]), middle(layout.apps[to]));
        bar.press(x, y);
        bar.pointer_moved(to, y, testing::renderer(), &theme).unwrap();
    }

    #[test]
    fn everything_grows_with_the_chosen_height() {
        let mut bar = bar();
        assert_eq!(bar.unit(), 1.0);
        bar.height = 72.0;
        bar.size.1 = 72.0;
        assert_eq!(bar.unit(), 1.5);
        assert_eq!(bar.layout().clock.w, 150.0);
    }

    #[test]
    fn start_and_the_figures_are_left_to_the_app() {
        let mut bar = bar();
        bar.shown.want_stats = true;
        let layout = bar.layout();
        let (x, y) = middle(layout.start);
        assert_eq!(bar.click(x, y), Click::Start);
        let (x, y) = middle(layout.stats.unwrap());
        assert_eq!(bar.click(x, y), Click::Stats);
        assert_eq!(bar.click(1.0, 1.0), Click::Done);
    }

    #[test]
    fn the_player_is_clicked_by_its_parts() {
        let mut bar = bar();
        bar.shown.want_media = true;
        bar.shown.latest.playing = Some(NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: String::new(),
            playing: false,
            can_previous: true,
            can_next: true,
            art: None,
        });
        let area = bar.layout().media.unwrap();
        let next = Click::Media(widgets::Button::Next);
        assert_eq!(bar.click(area.x + area.w - 10.0, area.y + area.h / 2.0), next);
    }

    #[test]
    fn the_button_under_the_pointer_is_found() {
        let bar = bar();
        let (x, y) = middle(bar.layout().apps[2]);
        assert_eq!(bar.button_at(x, y).map(|b| b.key), Some("c:\\c.exe".into()));
        let (x, y) = middle(bar.layout().start);
        assert!(bar.button_at(x, y).is_none());
    }

    #[test]
    fn a_dragged_pin_stays_among_the_pins() {
        let mut bar = bar();
        // Towards the last running app: only as far as the last pin.
        drag(&mut bar, 0, 3);
        assert_eq!(keys(&bar), ["c:\\b.exe", "c:\\a.exe", "c:\\c.exe", "c:\\d.exe"]);
        assert_eq!(bar.release(), Some(vec!["C:\\b.exe".into(), "C:\\a.exe".into()]));
    }

    #[test]
    fn a_dragged_running_app_stays_among_the_others() {
        let mut bar = bar();
        drag(&mut bar, 3, 0);
        assert_eq!(keys(&bar), ["c:\\a.exe", "c:\\b.exe", "c:\\d.exe", "c:\\c.exe"]);
        assert_eq!(bar.release(), Some(vec!["C:\\a.exe".into(), "C:\\b.exe".into()]));
    }

    #[test]
    fn a_press_that_stays_put_is_a_click_and_a_lost_drag_is_told() {
        let mut bar = bar();
        let (x, y) = middle(bar.layout().apps[0]);
        bar.press(x, y);
        assert_eq!(bar.release(), None);
        drag(&mut bar, 0, 1);
        assert!(bar.cancel_drag());
        assert!(!bar.cancel_drag());
    }

    #[test]
    fn reading_keeps_the_pins_first() {
        let mut bar = bar();
        assert!(bar.read());
        assert_eq!(&keys(&bar)[..2], ["c:\\a.exe", "c:\\b.exe"]);
        assert!(!bar.time.0.is_empty());
    }

    #[test]
    fn a_bar_that_is_off_does_nothing() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut bar = bar();
        bar.disable();
        bar.reattach().unwrap();
        bar.update(renderer, &theme).unwrap();
        bar.render(renderer, &theme).unwrap();
        assert!(!bar.active);
    }

    #[test]
    fn the_bar_paints_all_it_holds() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut bar = bar();
        bar.glass.place(0, 0, 1400, 48).unwrap();
        bar.shown.want_stats = true;
        bar.shown.want_media = true;
        // Only so that it paints: nothing of the desktop is touched.
        bar.active = true;
        let mut latest = Snapshot::default();
        latest.playing = Some(NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: "someone".into(),
            playing: true,
            can_previous: false,
            can_next: true,
            art: None,
        });
        bar.foreground = 1;
        bar.take(latest, renderer, &theme).unwrap();
        for x in [20.0, 700.0, 1380.0] {
            bar.pointer_moved(x, 24.0, renderer, &theme).unwrap();
        }
        bar.pointer_left(renderer, &theme).unwrap();
        bar.active = false;
    }
}
