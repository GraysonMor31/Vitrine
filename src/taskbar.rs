//! The taskbar: a glass bar that reserves its space like the Windows one, with
//! Start, pinned and running apps, the background apps, network and sound, and
//! a clock.

use std::collections::HashMap;
use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Foundation::{RECT, SYSTEMTIME};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, GetWindowRect, KillTimer, RegisterShellHookWindow, SetTimer, SM_CXSCREEN,
    SM_CYSCREEN, WM_APP,
};

use crate::buttons::{arrange, click_action, Action, Button, Pin};
use crate::config::{self, Config};
use crate::drag::{self, Drag};
use crate::draw::{fill, font, symbols, text};
use crate::feed::Snapshot;
use crate::folder::Entry;
use crate::frames::Frames;
use crate::glass::{animations, draw_glass, draw_rim, Bounds, Glass, Renderer};
use crate::layout::{usual_order, Align, BarLayout, Order, Section, Target};
use crate::network::{self, Link};
use crate::quick::{link_glyph, volume_glyph};
use crate::sound::{self, Flow, Volume};
use crate::spring::Spring;
use crate::theme::Theme;
use crate::tray::{self, Tray};
use crate::widgets::{self, Change, Click, Painter, Shown};
use crate::windows_list::{self, WindowList};
use crate::winkey::WinKey;
use crate::{apps, clock, dock, icons, native, win};

/// Sent by the shell to registered app bars.
pub const APPBAR_MESSAGE: u32 = WM_APP + 1;
pub const POLL_TIMER: usize = 3;
/// Ticks once a frame while something is dragged or gliding.
const GLIDE_TIMER: usize = 4;

const HEIGHT: f32 = 48.0;
const MARGIN: f32 = 6.0;

/// What the pointer has hold of.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Held {
    /// An app button, by key.
    App(String),
    /// A whole piece of the bar.
    Piece(Section),
}

/// What a drag has left to be saved.
#[derive(Debug, PartialEq)]
pub enum Moved {
    /// The pins, in the order they are now in.
    Pins(Vec<String>),
    /// The order of the bar's pieces.
    Pieces(Order),
}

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
    order: Order,
    /// What is being pressed or dragged.
    drag: Option<Drag<Held>>,
    /// Where it was taken hold of, in pixels from its left edge.
    grab: f32,
    /// What has been picked up, until it has glided into its place.
    lifted: Option<Held>,
    /// How far right of its place each thing is drawn just now. An app button
    /// is counted from its piece.
    slides: HashMap<Held, Spring>,
    /// Ticks while something is dragged or gliding, and when it last did.
    frames: Option<Frames>,
    ticked: Instant,
    /// The drag has moved since the bar was painted.
    stale: bool,
    /// The screen space last reserved, to avoid re-announcing it.
    reserved: RECT,
    clock_24h: bool,
    pins: Vec<Pin>,
    buttons: Vec<Button>,
    windows: WindowList,
    foreground: isize,
    /// By button key. `None` means no icon could be loaded.
    icons: HashMap<String, Option<ID2D1Bitmap>>,
    /// The unit those were loaded for.
    icon_unit: f32,
    hover: Option<Target>,
    /// The part of the player under the pointer.
    media_hover: Option<widgets::Button>,
    shown: Shown,
    tracking: bool,
    time: (String, String),
    /// How the computer is connected and how loud, for the symbols.
    status: (Link, Option<Volume>),
    /// Takes in the background apps' icons while the bar is on.
    tray: Option<Tray>,
    /// Gives the Windows key to our Start menu while the bar is on.
    win_key: Option<WinKey>,
    /// Explorer's taskbar window when we last hid it.
    explorer: isize,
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
            order: usual_order(Align::Center),
            drag: None,
            grab: 0.0,
            lifted: None,
            slides: HashMap::new(),
            frames: None,
            ticked: Instant::now(),
            stale: false,
            reserved: RECT::default(),
            clock_24h: false,
            pins: Vec::new(),
            buttons: Vec::new(),
            windows: WindowList::default(),
            foreground: 0,
            icons: HashMap::new(),
            icon_unit: 0.0,
            hover: None,
            media_hover: None,
            shown: Shown::default(),
            tracking: false,
            time: Default::default(),
            status: Default::default(),
            tray: None,
            win_key: None,
            explorer: 0,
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
            self.explorer = explorer();
            let mut data = self.appbar();
            native::appbar(ABM_NEW, &mut data);
            unsafe {
                // Tells us when windows open and close, between polls.
                let _ = RegisterShellHookWindow(self.glass.hwnd);
                SetTimer(Some(self.glass.hwnd), POLL_TIMER, 500, None);
            }
            // Windows' own tray is out of reach while its taskbar is hidden.
            self.tray = Tray::start(self.glass.hwnd);
            self.win_key = WinKey::start(self.glass.hwnd);
            self.status = status();
            self.active = true;
        }

        self.clock_24h = config.clock_24h;
        self.height = config.taskbar_size;
        self.align = config.taskbar_align;
        self.order = config.taskbar_order.unwrap_or_else(|| usual_order(self.align));
        self.shown.want_stats = config.stats;
        self.shown.want_media = config.media;
        self.pins = pins(config);
        self.read();
        self.place().map_err(|e| e.to_string())?;
        // Reading it all took a moment, which a glide under way is not to skip.
        self.ticked = Instant::now();
        self.glass.set_tint(theme.tint).map_err(|e| e.to_string())
    }

    /// Gives the space back and restores the Windows taskbar.
    pub fn disable(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.drag = None;
        self.stop_gliding();
        self.reserved = RECT::default();
        let mut data = self.appbar();
        native::appbar(ABM_REMOVE, &mut data);
        let _ = unsafe { KillTimer(Some(self.glass.hwnd), POLL_TIMER) };
        self.tray = None;
        self.win_key = None;
        native::restore();
    }

    /// Explorer restarted: it has forgotten our space and shows its taskbar.
    /// We ask for tray icons with the message it announces that with, so only a
    /// new taskbar of its own counts.
    pub fn reattach(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let explorer = explorer();
        if explorer == self.explorer {
            return Ok(());
        }
        self.explorer = explorer;
        self.reserved = RECT::default();
        let mut data = self.appbar();
        native::appbar(ABM_NEW, &mut data);
        native::hide_again();
        // Programs answered it while its new taskbar was still in front.
        tray::ask();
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
        native::appbar(ABM_QUERYPOS, &mut data);
        data.rc.top = data.rc.bottom - strip;
        // Setting an unchanged space would still notify every window.
        if data.rc != self.reserved {
            native::appbar(ABM_SETPOS, &mut data);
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
        let (w, h) = self.size;
        BarLayout::new(w, h, self.buttons.len(), unit, self.align, self.order, widgets)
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
        self.icons.retain(|key, _| {
            // A group's members are kept under its key, with their own after it.
            let button = key.split('|').next();
            buttons.iter().any(|b| Some(b.key.as_str()) == button)
        });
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
        let now = status();
        let changed = now != self.status;
        self.status = now;
        if self.read() || changed {
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    /// How far from its place `what` is drawn.
    fn offset(&self, what: &Held) -> f32 {
        self.slides.get(what).map_or(0.0, |slide| slide.value)
    }

    /// The layout as it is to be drawn, with what is on its way moved there.
    fn drawn(&self) -> BarLayout {
        let mut layout = self.layout();
        if self.slides.is_empty() {
            return layout;
        }
        for (button, area) in self.buttons.iter().zip(&mut layout.apps) {
            area.x += self.offset(&Held::App(button.key.clone()));
        }
        for section in layout.sections.clone() {
            layout.slide(section, self.offset(&Held::Piece(section)));
        }
        layout
    }

    pub fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let layout = self.drawn();
        let hairline = self.scale.max(1.0);
        let s = self.unit();
        let radius = 14.0 * s;
        if std::mem::replace(&mut self.icon_unit, s) != s {
            self.icons.clear();
        }

        // What has been picked up lies over the rest.
        let top = match self.lifted {
            Some(Held::Piece(section)) => Some(section),
            _ => None,
        };
        let top_app = match &self.lifted {
            Some(Held::App(key)) => self.buttons.iter().position(|b| b.key == *key),
            _ => None,
        };
        let mut stacked = layout.sections.clone();
        stacked.sort_by_key(|&section| Some(section) == top);
        let panels: Vec<Bounds> = stacked.iter().filter_map(|&s| layout.section(s)).collect();
        self.glass.set_panels(&panels, radius)?;
        if self.lifted.is_some() || !self.slides.is_empty() {
            // Cutting the window to the pieces again every frame would cost more.
            let all = Bounds { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 };
            self.glass.set_input_region(all, 0.0);
        } else {
            self.glass.set_input_regions(&panels, radius);
        }

        let lifted = match top_app {
            Some(at) => layout.apps.get(at).map(|&area| (area, 8.0 * s)),
            None => top.and_then(|section| layout.section(section)).map(|area| (area, radius)),
        };

        let Self {
            glass, buttons, icons, hover, media_hover, shown, foreground, time, status, ..
        } = self;
        let hovered = match *hover {
            Some(Target::Start) => Some(layout.start),
            Some(Target::Tray) => Some(layout.tray),
            Some(Target::QuickSettings) => Some(layout.quick),
            Some(Target::Clock) => Some(layout.clock),
            Some(Target::App(i)) => layout.apps.get(i).copied(),
            // The widgets light up their own parts.
            Some(Target::Media | Target::Stats) | None => None,
        };
        match lifted {
            Some((area, round)) => glass.hold(area, round, theme.hover),
            None => glass.lens(hovered, 8.0 * s, theme.hover),
        }
        glass.draw(|target| {
            let painter = Painter { target, renderer, theme, u: s };
            let Shown { latest, cover, .. } = shown;
            for (&section, &panel) in stacked.iter().zip(&panels) {
                if Some(section) == top {
                    // Hides what it is passing over.
                    unsafe {
                        target.PushAxisAlignedClip(&panel.rect(), D2D1_ANTIALIAS_MODE_ALIASED);
                        target.Clear(None);
                        target.PopAxisAlignedClip();
                    }
                }
                draw_glass(target, panel, radius, theme, hairline)?;
                match section {
                    Section::Media => {
                        if let (Some(area), Some(playing)) = (layout.media, &latest.playing) {
                            painter.media(area, playing, *media_hover, cover)?;
                        }
                    }
                    Section::Stats => {
                        if let Some(area) = layout.stats {
                            painter.stats(area, latest, *hover == Some(Target::Stats))?;
                        }
                    }
                    Section::System => {
                        let glyphs = symbols(&renderer.dwrite, 15.0 * s)?;
                        text(target, "\u{E70E}", &glyphs, layout.tray, theme.text)?;
                        let half = layout.quick.w / 2.0;
                        let network =
                            Bounds { x: layout.quick.x + 2.0 * s, w: half, ..layout.quick };
                        let sound =
                            Bounds { x: layout.quick.x + half - 2.0 * s, w: half, ..layout.quick };
                        let link = link_glyph(status.0).to_string();
                        text(target, &link, &glyphs, network, theme.text)?;
                        let loud = volume_glyph(status.1.as_ref()).to_string();
                        text(target, &loud, &glyphs, sound, theme.text)?;

                        let large =
                            font(&renderer.dwrite, 13.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
                        let small = font(&renderer.dwrite, 11.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
                        let half = layout.clock.h / 2.0;
                        let upper = Bounds { h: half, ..layout.clock };
                        let lower = Bounds { y: layout.clock.y + half, h: half, ..layout.clock };
                        text(target, &time.0, &large, upper, theme.text)?;
                        text(target, &time.1, &small, lower, theme.subtle)?;
                    }
                    Section::Apps => {
                        start_glyph(target, layout.start, s, theme)?;
                        let mut apps: Vec<usize> =
                            (0..buttons.len().min(layout.apps.len())).collect();
                        apps.sort_by_key(|&at| Some(at) == top_app);
                        for at in apps {
                            let (button, area) = (&buttons[at], &layout.apps[at]);
                            let edge = (24.0 * s).min(area.w);
                            let spot = centred(*area, edge, edge);
                            // Draws the first of `sources` that has a picture, or
                            // an outline.
                            let mut picture = |key: String, sources: &[String], spot: Bounds| {
                                let icon = icons.entry(key).or_insert_with(|| {
                                    let texture = (spot.w + 2.0 * s).ceil() as i32;
                                    sources.iter().find_map(|source| {
                                        icons::load(target, &renderer.wic, source, texture).ok()
                                    })
                                });
                                match icon {
                                    Some(bitmap) => unsafe {
                                        target.DrawBitmap(
                                            &*bitmap,
                                            Some(&spot.rect()),
                                            1.0,
                                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                            None,
                                        );
                                        Ok(())
                                    },
                                    None => {
                                        draw_rim(target, spot, spot.w / 4.0, theme.accent, s * 2.0)
                                    }
                                }
                            };
                            if button.members.is_empty() {
                                picture(button.key.clone(), &button.icons, spot)?;
                            } else {
                                // A tile holding the group's first four icons.
                                let frame = centred(*area, (30.0 * s).min(area.w), 30.0 * s);
                                fill(target, frame, 8.0 * s, theme.hover)?;
                                let small = (frame.w - 7.0 * s) / 2.0;
                                for (nth, member) in button.members.iter().take(4).enumerate() {
                                    let step = small + 2.0 * s;
                                    let spot = Bounds {
                                        x: frame.x + 2.5 * s + (nth % 2) as f32 * step,
                                        y: frame.y + 2.5 * s + (nth / 2) as f32 * step,
                                        w: small,
                                        h: small,
                                    };
                                    let key = format!("{}|{}", button.key, member.path);
                                    picture(key, std::slice::from_ref(&member.path), spot)?;
                                }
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
                    }
                }
            }
            Ok(())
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
        if self.drag.as_mut().is_some_and(|held| held.follow(x, y, slack)) {
            // The light stays on what is carried, not on the glass under it.
            self.glass.glow(None, self.unit(), theme);
            self.carry(x);
            // The next frame paints it, however often the mouse reports.
            self.stale = true;
            self.animate();
            return Ok(());
        }
        self.glass.glow(Some((x, y)), self.unit(), theme);
        let hover = self.layout().hit(x, y);
        let media = self.media_at(x, y);
        if hover != self.hover || media != self.media_hover {
            self.hover = hover;
            self.media_hover = media;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    /// The button went down: perhaps the start of a drag, of an app button or
    /// else of the piece of the bar under the pointer.
    pub fn press(&mut self, x: f32, y: f32) {
        let held = match self.button_at(x, y) {
            Some(button) => Held::App(button.key),
            None => match self.layout().section_at(x, y) {
                Some(section) => Held::Piece(section),
                None => return,
            },
        };
        let drawn = self.drawn();
        let area = match &held {
            Held::App(key) => {
                let at = self.buttons.iter().position(|b| b.key == *key);
                at.and_then(|at| drawn.apps.get(at).copied())
            }
            Held::Piece(section) => drawn.section(*section),
        };
        let Some(area) = area else { return };
        self.grab = x - area.x;
        self.drag = Some(Drag::new(held, x, y));
        unsafe { SetCapture(self.glass.hwnd) };
    }

    /// Where everything belongs: pieces on the bar, app buttons on their piece.
    fn homes(&self) -> Vec<(Held, f32)> {
        let layout = self.layout();
        let apps = layout.section(Section::Apps).unwrap_or_default();
        let pieces = layout.sections.iter().zip(&layout.panels);
        let pieces = pieces.map(|(&section, panel)| (Held::Piece(section), panel.x));
        let buttons = self.buttons.iter().zip(&layout.apps);
        let buttons =
            buttons.map(|(button, area)| (Held::App(button.key.clone()), area.x - apps.x));
        pieces.chain(buttons).collect()
    }

    /// Carries what is dragged along with the pointer. The others make room:
    /// pinned buttons trade places with pinned ones, and running ones with
    /// running ones; a piece of the bar goes among the other pieces.
    fn carry(&mut self, x: f32) {
        let Some(drag) = &self.drag else { return };
        let held = drag.item.clone();
        if self.lifted.as_ref() != Some(&held) {
            self.lifted = Some(held.clone());
            (self.hover, self.media_hover) = (None, None);
        }
        let before = self.homes();
        let layout = self.layout();
        // Where the held thing belongs, and where the pointer has it.
        let (home, at) = match &held {
            &Held::Piece(section) => {
                let Some(piece) = layout.section(section) else { return };
                let travel = (self.size.0 - piece.w).max(0.0);
                let left = (x - self.grab).clamp(0.0, travel);
                // How far along its travel it is, spread over the whole bar, so
                // that at either end it has passed everything, however wide.
                let passed = if travel > 0.0 { left * self.size.0 / travel } else { x };
                self.order = layout.reorder(self.order, section, passed);
                let home = self.layout().section(section).map_or(piece.x, |piece| piece.x);
                (home, left)
            }
            Held::App(key) => {
                let Some(from) = self.buttons.iter().position(|b| b.key == *key) else { return };
                // Pins come first.
                let pinned = self.buttons.iter().take_while(|b| b.pin.is_some()).count();
                let group = if from < pinned { 0..pinned } else { pinned..self.buttons.len() };
                let Some(slots) = layout.apps.get(group.clone()) else { return };
                let (Some(first), Some(last)) = (slots.first(), slots.last()) else { return };
                let left = (x - self.grab).clamp(first.x, last.x);
                let level = first.y + first.h / 2.0;
                let to = drag::nearest(slots, left + first.w / 2.0, level);
                let to = to.map_or(from, |at| group.start + at);
                if to != from {
                    drag::shift(&mut self.buttons, from, to);
                    if from < pinned {
                        // The pinned buttons are the pins, one for one.
                        drag::shift(&mut self.pins, from, to);
                    }
                }
                (self.layout().apps.get(to).map_or(left, |area| area.x), left)
            }
        };
        self.glide_from(&before);
        let mut slide = resting();
        slide.value = at - home;
        self.slides.insert(held, slide);
    }

    /// Has whatever now belongs somewhere else than `before` glide there.
    fn glide_from(&mut self, before: &[(Held, f32)]) {
        if !animations() {
            return;
        }
        for (what, home) in self.homes() {
            let Some(was) = before.iter().find(|(known, _)| *known == what) else { continue };
            if was.1 != home {
                self.slides.entry(what).or_insert_with(resting).value += was.1 - home;
            }
        }
    }

    /// The button came up. After a drag, returns what is now to be saved;
    /// `None` means it was a click.
    pub fn release(&mut self) -> Option<Moved> {
        let held = self.drag.take()?;
        let _ = unsafe { ReleaseCapture() };
        if held.moving {
            // Let go outside the window, this reports the pointer gone at once.
            win::track_leave(self.glass.hwnd);
            // It glides home from where it was let go.
            if !animations() {
                self.stop_gliding();
            }
            self.stale = true;
            self.animate();
        }
        held.moving.then(|| match held.item {
            Held::App(_) => Moved::Pins(self.pins.iter().map(|pin| pin.path.clone()).collect()),
            Held::Piece(_) => Moved::Pieces(self.order),
        })
    }

    /// Something else took the mouse. Returns whether a drag was under way.
    pub fn cancel_drag(&mut self) -> bool {
        let dragged = self.drag.take().is_some_and(|held| held.moving);
        if dragged {
            self.stop_gliding();
        }
        dragged
    }

    fn animate(&mut self) {
        if self.frames.is_none() {
            self.ticked = Instant::now();
            self.frames = Some(Frames::start(self.glass.hwnd, GLIDE_TIMER));
        }
    }

    /// Puts everything in its place at once.
    fn stop_gliding(&mut self) {
        self.slides.clear();
        self.lifted = None;
        self.frames = None;
    }

    /// A frame has been shown: moves on what is gliding and paints it.
    pub fn timer(&mut self, id: usize, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let (GLIDE_TIMER, Some(frames)) = (id, &self.frames) else {
            return Ok(());
        };
        frames.taken();
        let now = Instant::now();
        let passed = (now - std::mem::replace(&mut self.ticked, now)).as_secs_f32();
        let carried = self.drag.as_ref().filter(|drag| drag.moving).map(|drag| &drag.item);
        let mut stepped = false;
        self.slides.retain(|what, slide| {
            if carried == Some(what) {
                return true;
            }
            stepped = true;
            // Within half a pixel it is there.
            slide.step(passed) && slide.value.abs() >= 0.5
        });
        // A drag holding still keeps the ticks, which then paint nothing.
        let settled = carried.is_none() && self.slides.is_empty();
        if settled {
            self.stop_gliding();
        }
        if std::mem::take(&mut self.stale) || stepped || settled {
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.tracking = false;
        self.hover = None;
        self.media_hover = None;
        self.glass.glow(None, self.unit(), theme);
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
            Some(Target::Tray) => return Click::Tray,
            Some(Target::QuickSettings) => return Click::Quick,
            Some(Target::Clock) => windows_list::windows_key('n'),
            Some(Target::App(index)) => {
                let Some(button) = self.buttons.get(index) else { return Click::Done };
                if !button.members.is_empty() {
                    return Click::Group(index);
                }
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
    /// Where on the screen a panel for the caret, the symbols or a group is
    /// centred.
    pub fn above(&self, what: Click) -> i32 {
        let layout = self.layout();
        let area = match what {
            Click::Tray => layout.tray,
            Click::Group(at) => layout.apps.get(at).copied().unwrap_or(layout.start),
            _ => layout.quick,
        };
        let mut window = RECT::default();
        let _ = unsafe { GetWindowRect(self.glass.hwnd, &mut window) };
        window.left + (area.x + area.w / 2.0) as i32
    }

    /// Where on the screen the piece with Start and the apps is, from its left
    /// edge to its right.
    pub fn start_piece(&self) -> (i32, i32) {
        let piece = self.layout().section(Section::Apps).unwrap_or_default();
        let mut window = RECT::default();
        let _ = unsafe { GetWindowRect(self.glass.hwnd, &mut window) };
        (window.left + piece.x as i32, window.left + (piece.x + piece.w) as i32)
    }

    /// The name and apps of the group whose button is at `at`, each with the
    /// windows it has open now.
    pub fn group(&mut self, at: usize) -> Option<(String, Vec<Entry>)> {
        let button = self.buttons.get(at)?;
        let name = config::group_pin(button.pin.as_deref()?)?.to_string();
        let held = arrange(&button.members, &self.windows.read(), &[]);
        let entries = button.members.iter().zip(held).map(|(member, found)| Entry {
            name: apps::label(&member.path),
            path: member.path.clone(),
            windows: found.windows,
        });
        Some((name, entries.collect()))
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

/// Something in its place, ready to be moved out of it and glide back:
/// briskly, and without overshooting.
fn resting() -> Spring {
    Spring::new(0.0, 520.0, 46.0)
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

/// The pins that are still there: programs and files, and the groups with an
/// app left in them.
fn pins(config: &Config) -> Vec<Pin> {
    let claiming = |path: String| Pin { exe: apps::target(&path), path, members: Vec::new() };
    let groups = config::gather(&config.groups);
    let mut pins: Vec<Pin> = Vec::new();
    for raw in &config.pins {
        let Some(name) = config::group_pin(raw) else {
            pins.extend(apps::present([raw]).into_iter().map(claiming));
            continue;
        };
        let held = groups.iter().find(|(known, _)| known == name);
        let held = held.map(|(_, paths)| apps::present(paths)).unwrap_or_default();
        // Two buttons of one name would move as one.
        if !held.is_empty() && !pins.iter().any(|pin| pin.path == *raw) {
            let members = held.into_iter().map(claiming).collect();
            pins.push(Pin { path: raw.clone(), exe: None, members });
        }
    }
    pins
}

fn explorer() -> isize {
    native::tray().map_or(0, |hwnd| hwnd.0 as isize)
}

fn status() -> (Link, Option<Volume>) {
    (network::link(), sound::volume(Flow::Output))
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
            .map(|path| Pin { path: path.into(), exe: None, members: Vec::new() })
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
        let moved = Moved::Pins(vec!["C:\\b.exe".into(), "C:\\a.exe".into()]);
        assert_eq!(bar.release(), Some(moved));
    }

    #[test]
    fn a_dragged_running_app_stays_among_the_others() {
        let mut bar = bar();
        drag(&mut bar, 3, 0);
        assert_eq!(keys(&bar), ["c:\\a.exe", "c:\\b.exe", "c:\\d.exe", "c:\\c.exe"]);
        let moved = Moved::Pins(vec!["C:\\a.exe".into(), "C:\\b.exe".into()]);
        assert_eq!(bar.release(), Some(moved));
    }

    #[test]
    fn a_dragged_piece_changes_places_and_is_saved() {
        let theme = crate::theme::current(&Config::default());
        let mut bar = bar();
        let layout = bar.layout();
        // Taken by the clock and carried to the left edge.
        let (x, y) = middle(layout.clock);
        bar.press(x, y);
        bar.pointer_moved(2.0, y, testing::renderer(), &theme).unwrap();
        assert_eq!(bar.layout().sections, [Section::System, Section::Apps]);
        let order = [Section::System, Section::Media, Section::Stats, Section::Apps];
        assert_eq!(bar.release(), Some(Moved::Pieces(order)));
        // Start takes its piece along, and a plain press on it is still a click.
        let (x, y) = middle(bar.layout().start);
        bar.press(x, y);
        assert_eq!(bar.release(), None);
        bar.press(x, y);
        bar.pointer_moved(0.0, y, testing::renderer(), &theme).unwrap();
        assert_eq!(bar.layout().sections, [Section::Apps, Section::System]);
        assert!(bar.cancel_drag());
    }

    #[test]
    fn what_is_carried_follows_the_pointer_and_the_rest_glide() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut bar = bar();
        let home = bar.layout();
        let (x, y) = middle(home.clock);
        bar.press(x, y);
        // A little way: nothing changes places, but the piece comes along.
        bar.pointer_moved(x - 20.0, y, renderer, &theme).unwrap();
        let system = |layout: &BarLayout| layout.section(Section::System).unwrap().x;
        assert_eq!(system(&bar.drawn()), system(&home) - 20.0);
        assert_eq!(bar.drawn().clock.x, home.clock.x - 20.0);

        // Past the apps, which are still drawn where they were.
        bar.pointer_moved(2.0, y, renderer, &theme).unwrap();
        assert_eq!(system(&bar.drawn()), 0.0);
        assert_eq!(bar.layout().sections, [Section::System, Section::Apps]);
        assert!(bar.release().is_some());
        let mut ticks = 0;
        while bar.frames.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            bar.timer(GLIDE_TIMER, renderer, &theme).unwrap();
            ticks += 1;
            assert!(ticks < 500, "never came to rest");
        }
        assert!(bar.slides.is_empty() && bar.lifted.is_none());
        assert_eq!(bar.drawn().panels, bar.layout().panels);
    }

    #[test]
    fn a_carried_app_leaves_its_neighbour_to_glide() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut bar = bar();
        let home = bar.layout();
        drag(&mut bar, 0, 1);
        let drawn = bar.drawn();
        // Traded places: the carried one is under the pointer, at the other's
        // slot, and the other starts from where it was.
        assert_eq!(drawn.apps[1].x, home.apps[1].x);
        if animations() {
            assert_eq!(drawn.apps[0].x, home.apps[1].x);
        }
        // A frame later it has moved on towards its new place.
        std::thread::sleep(std::time::Duration::from_millis(20));
        bar.timer(GLIDE_TIMER, renderer, &theme).unwrap();
        assert!(bar.drawn().apps[0].x < home.apps[1].x);
        assert!(bar.cancel_drag());
        assert_eq!(bar.drawn().apps, bar.layout().apps);
    }

    #[test]
    fn a_group_is_pinned_while_it_has_an_app() {
        testing::com();
        let folder = testing::Folder::new();
        let tool = folder.file("tool.exe", "");
        let config = Config {
            pins: vec!["group:Work".into(), "group:Gone".into(), "group:Work".into()],
            groups: vec![("Work".into(), tool.clone()), ("Work".into(), "C:\\no.exe".into())],
            ..Config::default()
        };
        let found = pins(&config);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "group:Work");
        let members: Vec<&str> = found[0].members.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(members, [tool.as_str()]);
    }

    #[test]
    fn a_pinned_group_asks_for_its_panel() {
        let mut bar = bar();
        let member = Pin { path: "C:\\c.exe".into(), exe: None, members: Vec::new() };
        bar.pins.push(Pin { path: "group:Work".into(), exe: None, members: vec![member] });
        bar.buttons = arrange(&bar.pins, &[], &[]);
        let (x, y) = middle(bar.layout().apps[2]);
        assert_eq!(bar.click(x, y), Click::Group(2));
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
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut bar = bar();
        bar.size = (1500.0, 48.0);
        let apps = ["explorer.exe", "System32\\notepad.exe", "System32\\cmd.exe"];
        bar.pins = apps
            .map(|file| Pin {
                path: format!("C:\\Windows\\{file}"),
                exe: None,
                members: Vec::new(),
            })
            .into();
        let member = |file: &str| Pin {
            path: format!("C:\\Windows\\{file}"),
            exe: None,
            members: Vec::new(),
        };
        bar.pins.push(Pin {
            members: vec![member("regedit.exe"), member("System32\\mspaint.exe"), member("hh.exe")],
            ..member("group:Tools")
        });
        let open = [OpenWindow { id: 1, exe: "C:\\Windows\\explorer.exe".into(), app_id: None }];
        bar.buttons = arrange(&bar.pins, &open, &[]);
        bar.foreground = 1;
        bar.shown.want_stats = true;
        bar.shown.want_media = true;
        bar.shown.latest.playing = Some(NowPlaying {
            app: "player".into(),
            title: "A song with a long name".into(),
            artist: "Someone".into(),
            playing: true,
            can_previous: true,
            can_next: true,
            art: None,
        });
        bar.time = ("2:14 PM".into(), "Thu, Dec 31".into());
        bar.status = (Link::Wired, Some(Volume { level: 0.7, muted: false }));
        bar.hover = Some(Target::QuickSettings);
        for (name, align) in [("taskbar", Align::Center), ("taskbar-left", Align::Left)] {
            bar.align = align;
            // An icon belongs to the picture it was loaded for.
            bar.icons.clear();
            let panels = bar.layout().panels;
            testing::look_pieces(name, (1500.0, 48.0), theme.tint, 14.0, &panels, || {
                bar.active = true;
                bar.render(renderer, &theme).unwrap();
            });
        }
        bar.active = false;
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
        let playing = NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: "someone".into(),
            playing: true,
            can_previous: false,
            can_next: true,
            art: None,
        };
        let latest = Snapshot { playing: Some(playing), ..Snapshot::default() };
        bar.foreground = 1;
        bar.take(latest, renderer, &theme).unwrap();
        for x in [20.0, 700.0, 1380.0] {
            bar.pointer_moved(x, 24.0, renderer, &theme).unwrap();
        }
        bar.pointer_left(renderer, &theme).unwrap();
        bar.active = false;
    }
}
