//! The settings window: glass like the panels, with everything the settings
//! file holds, and the wallpaper.
//!
//! It draws and reads input. What the user asks for comes back as a
//! [`Request`], which the app carries out.

use std::cell::Cell;
use std::collections::HashMap;

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, PostMessageW, SetForegroundWindow, ShowWindow, HTCAPTION, HTCLIENT, SW_HIDE,
    SW_SHOW, WM_APP,
};
use windows_numerics::Vector2;

use crate::color::Rgb;
use crate::config::{self, expand_env, Config, Setting, ThemeChoice};
use crate::draw::{fade, fill, font, single_line, text};
use crate::glass::{draw_glass, draw_rim, Bounds, Glass, Renderer};
use crate::layout::Align;
use crate::theme::{self, Theme};
use crate::update;
use crate::wallpaper::{self, Fit};
use crate::{apps, icons, win};

/// Posted to the window when more previews are waiting to be loaded.
pub const REPAINT_MESSAGE: u32 = WM_APP + 4;

const WIDTH: f32 = 820.0;
const HEIGHT: f32 = 600.0;
/// The strip along the top that drags the window.
const TITLE: f32 = 52.0;
const SIDEBAR: f32 = 190.0;
/// Previews loaded in one paint, so that the window stays responsive.
const PER_PAINT: usize = 4;

const ACCENTS: [Rgb; 8] = [
    Rgb(0x4c, 0x9a, 0xff),
    Rgb(0x8b, 0x5c, 0xf6),
    Rgb(0xec, 0x48, 0x99),
    Rgb(0xf4, 0x3f, 0x5e),
    Rgb(0xf5, 0x9e, 0x0b),
    Rgb(0x22, 0xc5, 0x5e),
    Rgb(0x14, 0xb8, 0xa6),
    Rgb(0x94, 0xa3, 0xb8),
];

const GLASSES: [Rgb; 8] = [
    Rgb(0x18, 0x18, 0x1c),
    Rgb(0x0f, 0x17, 0x2a),
    Rgb(0x24, 0x17, 0x38),
    Rgb(0x0d, 0x26, 0x26),
    Rgb(0x2b, 0x15, 0x1a),
    Rgb(0x1f, 0x29, 0x37),
    Rgb(0xf3, 0xf3, 0xf6),
    Rgb(0xe8, 0xe0, 0xd2),
];

const MINUTE: u32 = 60_000;
const INTERVALS: [(&str, Option<u32>); 5] = [
    ("Off", None),
    ("1 min", Some(MINUTE)),
    ("10 min", Some(10 * MINUTE)),
    ("1 hour", Some(60 * MINUTE)),
    ("1 day", Some(24 * 60 * MINUTE)),
];

thread_local! {
    static WINDOW: Cell<isize> = const { Cell::new(0) };
}

/// Answers `WM_NCHITTEST` for the settings window: Windows drags it by the top
/// strip, left of the close button.
pub fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<u32> {
    if WINDOW.get() != hwnd.0 as isize {
        return None;
    }
    let mut frame = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut frame).ok()? };
    let strip = TITLE * unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    // Screen coordinates, unlike other mouse messages.
    let (x, y) = win::pointer(lparam);
    let caption = y - (frame.top as f32) < strip && x < frame.right as f32 - strip;
    Some(if caption { HTCAPTION } else { HTCLIENT })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Taskbar,
    Island,
    Pins,
    Wallpaper,
    Updates,
}

const PAGES: [(Page, &str); 6] = [
    (Page::Appearance, "Appearance"),
    (Page::Taskbar, "Taskbar"),
    (Page::Island, "Island and dock"),
    (Page::Pins, "Pinned apps"),
    (Page::Wallpaper, "Wallpaper"),
    (Page::Updates, "Updates"),
];

/// What the app should do after the window has had some input.
pub enum Request {
    Stay,
    Redraw,
    Close,
    /// Show this without writing it down: a slider is being dragged.
    Preview(Setting),
    /// Write to the settings file and apply.
    Save(Vec<Setting>),
    MovePin(usize, usize),
    RemovePin(usize),
    OpenFile,
    Reload,
    // These open a picker or talk to Explorer.
    AddPin,
    AddFolderPin,
    LoadWallpaper,
    ChooseFolder,
    AnotherPicture,
    SetWallpaper { monitor: Option<String>, path: String },
    SetFit(Fit),
    Slideshow(Option<u32>),
    CheckForUpdate,
    InstallUpdate(update::Release),
    /// Open the page saying what a release changes.
    ReleaseNotes(String),
}

/// Which colour the sliders are editing.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Glass,
    Accent,
}

#[derive(Clone, Copy, PartialEq)]
enum Slider {
    Tint,
    IconSize,
    Magnification,
    TaskbarSize,
    Hue(Part),
    Saturation(Part),
    Brightness(Part),
}

#[derive(Clone)]
enum Act {
    Close,
    Show(Page),
    Set(Setting),
    Custom(Part),
    Slide(Slider),
    PinUp(usize),
    PinDown(usize),
    PinRemove(usize),
    AddPin,
    AddFolderPin,
    OpenFile,
    Reload,
    ChooseFolder,
    AnotherPicture,
    Picture(usize),
    Fit(Fit),
    Monitor(Option<usize>),
    Slideshow(Option<u32>),
    CheckForUpdate,
    InstallUpdate,
    ReleaseNotes,
}

enum Widget {
    Heading(String),
    Note(String),
    /// Faded when it has nothing to do.
    Button(String),
    Tab { label: &'static str, selected: bool },
    Choice { label: String, selected: bool },
    Toggle { label: &'static str, on: bool },
    /// `None` is "automatic".
    Swatch { color: Option<Rgb>, selected: bool },
    Custom { selected: bool },
    Slider { label: &'static str, value: String, fraction: f32 },
    ColorTrack { slider: Slider, fraction: f32 },
    Pin { name: String, path: String, icon: String, missing: bool },
    Preview { path: String, current: bool },
}

struct Control {
    area: Bounds,
    widget: Widget,
    act: Option<Act>,
    /// Stays put while the page scrolls.
    fixed: bool,
}

struct PinRow {
    name: String,
    path: String,
    /// What its picture is taken from.
    icon: String,
    missing: bool,
}

/// Places the controls of a page from the top down, in units at 96 DPI.
struct Column {
    controls: Vec<Control>,
    x: f32,
    y: f32,
    width: f32,
}

impl Column {
    fn put(&mut self, area: Bounds, widget: Widget, act: Option<Act>) {
        self.controls.push(Control { area, widget, act, fixed: false });
    }

    /// One control across the page.
    fn row(&mut self, height: f32, gap: f32, widget: Widget, act: Option<Act>) {
        let area = Bounds { x: self.x, y: self.y, w: self.width, h: height };
        self.put(area, widget, act);
        self.y += height + gap;
    }

    fn heading(&mut self, label: &str) {
        self.y += 6.0;
        self.row(22.0, 8.0, Widget::Heading(label.to_string()), None);
    }

    fn note(&mut self, words: impl Into<String>) {
        self.row(20.0, 8.0, Widget::Note(words.into()), None);
    }

    /// Controls of one width side by side.
    fn line(&mut self, w: f32, h: f32, gap: f32, items: Vec<(Widget, Option<Act>)>) {
        let mut x = self.x;
        for (widget, act) in items {
            if x + w > self.x + self.width {
                x = self.x;
                self.y += h + gap;
            }
            self.put(Bounds { x, y: self.y, w, h }, widget, act);
            x += w + gap;
        }
        self.y += h + 14.0;
    }

    fn choices(&mut self, w: f32, items: impl IntoIterator<Item = (String, bool, Act)>) {
        let items = items
            .into_iter()
            .map(|(label, selected, act)| (Widget::Choice { label, selected }, Some(act)))
            .collect();
        self.line(w, 32.0, 8.0, items);
    }

    fn slider(&mut self, label: &'static str, value: String, fraction: f32, slider: Slider) {
        let widget = Widget::Slider { label, value, fraction };
        self.row(46.0, 10.0, widget, Some(Act::Slide(slider)));
    }
}

/// Where the groove of a slider lies within its control.
fn groove(area: Bounds, color: bool, s: f32) -> Bounds {
    if color {
        Bounds { x: area.x, y: area.y + (area.h - 12.0 * s) / 2.0, w: area.w, h: 12.0 * s }
    } else {
        Bounds { x: area.x, y: area.y + area.h - 12.0 * s, w: area.w, h: 6.0 * s }
    }
}

fn inside(area: Bounds, x: f32, y: f32) -> bool {
    x >= area.x && x < area.x + area.w && y >= area.y && y < area.y + area.h
}

pub struct Settings {
    pub glass: Glass,
    pub open: bool,
    scale: f32,
    size: (f32, f32),
    page: Page,
    scroll: f32,
    /// Which control the pointer is over.
    hover: Option<usize>,
    /// The slider being dragged, its groove and where the pointer last was.
    drag: Option<(Slider, Bounds, f32)>,
    /// The colour whose sliders are showing.
    picker: Option<Part>,
    hsv: (f32, f32, f32),
    pins: Vec<PinRow>,
    folder: String,
    pictures: Vec<String>,
    wallpaper: wallpaper::State,
    /// Kept while the window is closed: a download carries on.
    pub update: update::Status,
    /// The display being chosen for; `None` is all of them.
    monitor: Option<usize>,
    icons: HashMap<String, Option<ID2D1Bitmap>>,
    previews: HashMap<String, Option<ID2D1Bitmap>>,
    tracking: bool,
}

impl Settings {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        let glass = Glass::window(renderer, w!("Vitrine Settings"))?;
        WINDOW.set(glass.hwnd.0 as isize);
        Ok(Self {
            glass,
            open: false,
            scale: 1.0,
            size: (1.0, 1.0),
            page: Page::Appearance,
            scroll: 0.0,
            hover: None,
            drag: None,
            picker: None,
            hsv: (0.0, 0.0, 0.0),
            pins: Vec::new(),
            folder: String::new(),
            pictures: Vec::new(),
            wallpaper: wallpaper::State::default(),
            update: update::Status::default(),
            monitor: None,
            icons: HashMap::new(),
            previews: HashMap::new(),
            tracking: false,
        })
    }

    /// Brings the window up, in the middle of the screen if it was closed.
    pub fn open(&mut self, config: &Config, theme: &Theme, renderer: &Renderer) -> Result<()> {
        let hwnd = self.glass.hwnd;
        self.set_pins(config);
        if !self.open {
            self.page = Page::Appearance;
            self.scroll = 0.0;
            self.picker = None;
            self.scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
            let work = win::work_area()?;
            let (room_w, room_h) = (work.right - work.left, work.bottom - work.top);
            let width = ((WIDTH * self.scale) as i32).min(room_w);
            let height = ((HEIGHT * self.scale) as i32).min(room_h);
            let x = work.left + (room_w - width) / 2;
            let y = work.top + (room_h - height) / 2;
            self.glass.place_normal(x, y, width, height)?;
            self.shape(width, height)?;
            self.open = true;
        }
        self.render(config, theme, renderer)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
        self.glass.enter(14.0 * self.scale, 180);
        Ok(())
    }

    fn shape(&mut self, width: i32, height: i32) -> Result<()> {
        self.size = (width as f32, height as f32);
        let panel = self.panel();
        let radius = 14.0 * self.scale;
        self.glass.set_panel(panel, radius)?;
        self.glass.set_input_region(panel, radius);
        Ok(())
    }

    /// The window moved to a display with another scale.
    pub fn rescale(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.scale = unsafe { GetDpiForWindow(self.glass.hwnd) } as f32 / 96.0;
        let mut frame = RECT::default();
        unsafe { GetWindowRect(self.glass.hwnd, &mut frame)? };
        let width = (WIDTH * self.scale) as i32;
        let height = (HEIGHT * self.scale) as i32;
        self.glass.place_normal(frame.left, frame.top, width, height)?;
        self.icons.clear();
        self.previews.clear();
        self.shape(width, height)
    }

    pub fn close(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.open = false;
        self.drag = None;
        self.tracking = false;
        let _ = unsafe { ShowWindow(self.glass.hwnd, SW_HIDE) };
        // Pictures and the drawing surface are most of what the window costs.
        self.icons.clear();
        self.previews.clear();
        self.pictures = Vec::new();
        self.glass.place_normal(0, 0, 1, 1)
    }

    pub fn set_pins(&mut self, config: &Config) {
        let expand = |raw: &str| expand_env(raw, |name| std::env::var(name).ok());
        let groups = config::gather(&config.groups);
        self.pins = config
            .pins
            .iter()
            .map(|raw| {
                if let Some(name) = config::group_pin(raw) {
                    // Pictured by its first app.
                    let held = groups.iter().find(|(known, _)| known == name);
                    let icon = held.and_then(|(_, paths)| paths.first()).map(|p| expand(p));
                    return PinRow {
                        name: name.to_string(),
                        path: "Start menu group".to_string(),
                        missing: icon.is_none(),
                        icon: icon.unwrap_or_default(),
                    };
                }
                let path = expand(raw);
                let missing = !apps::exists(&path);
                PinRow { name: apps::label(&path), icon: path.clone(), path, missing }
            })
            .collect();
    }

    pub fn set_wallpaper(
        &mut self,
        folder: String,
        pictures: Vec<String>,
        state: wallpaper::State,
    ) {
        if folder != self.folder {
            self.previews.clear();
        }
        self.folder = folder;
        self.pictures = pictures;
        if self.monitor.is_some_and(|at| at >= state.monitors.len()) {
            self.monitor = None;
        }
        self.wallpaper = state;
    }

    fn panel(&self) -> Bounds {
        Bounds { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 }
    }

    /// The part of the window the page scrolls in.
    fn view(&self) -> Bounds {
        let s = self.scale;
        Bounds {
            x: SIDEBAR * s,
            y: TITLE * s,
            w: self.size.0 - SIDEBAR * s,
            h: self.size.1 - (TITLE + 12.0) * s,
        }
    }

    fn swatches(&self, page: &mut Column, part: Part, chosen: Option<Rgb>) {
        let presets = match part {
            Part::Glass => &GLASSES,
            Part::Accent => &ACCENTS,
        };
        let setting = |color| match part {
            Part::Glass => Setting::GlassColor(color),
            Part::Accent => Setting::Accent(color),
        };
        let open = self.picker == Some(part);
        let mut items: Vec<(Widget, Option<Act>)> = [None]
            .into_iter()
            .chain(presets.iter().copied().map(Some))
            .map(|color| {
                let selected = !open && color == chosen;
                (Widget::Swatch { color, selected }, Some(Act::Set(setting(color))))
            })
            .collect();
        let own = chosen.is_some_and(|color| !presets.contains(&color));
        items.push((Widget::Custom { selected: open || own }, Some(Act::Custom(part))));
        page.line(34.0, 34.0, 12.0, items);

        if open {
            let (hue, saturation, value) = self.hsv;
            let tracks = [
                (Slider::Hue(part), hue / 360.0),
                (Slider::Saturation(part), saturation),
                (Slider::Brightness(part), value),
            ];
            for (slider, fraction) in tracks {
                let widget = Widget::ColorTrack { slider, fraction };
                page.row(22.0, 8.0, widget, Some(Act::Slide(slider)));
            }
        }
    }

    fn appearance(&self, page: &mut Column, config: &Config) {
        page.heading("Theme");
        let themes = [
            (ThemeChoice::Auto, "Follow Windows"),
            (ThemeChoice::Dark, "Dark"),
            (ThemeChoice::Light, "Light"),
        ];
        page.choices(
            130.0,
            themes.map(|(choice, label)| {
                let selected = config.glass_color.is_none() && config.theme == choice;
                (label.to_string(), selected, Act::Set(Setting::Theme(choice)))
            }),
        );
        page.heading("Glass color");
        self.swatches(page, Part::Glass, config.glass_color);
        page.heading("Accent color");
        self.swatches(page, Part::Accent, config.accent);
        page.y += 6.0;
        let percent = format!("{:.0}%", config.tint * 100.0);
        page.slider("Glass opacity", percent, config.tint, Slider::Tint);
    }

    fn taskbar(&self, page: &mut Column, config: &Config) {
        page.heading("Taskbar");
        let toggle = |label, on| Widget::Toggle { label, on };
        page.row(
            34.0,
            6.0,
            toggle("Use Vitrine taskbar", config.taskbar),
            Some(Act::Set(Setting::Taskbar(!config.taskbar))),
        );
        page.note("Replaces the Windows taskbar and the dock.");
        page.row(
            34.0,
            6.0,
            toggle("24-hour clock", config.clock_24h),
            Some(Act::Set(Setting::Clock24h(!config.clock_24h))),
        );
        page.y += 8.0;
        let aligns = [
            (Align::Center, "Apps in the center"),
            (Align::Left, "Apps on the left"),
        ];
        page.choices(
            170.0,
            aligns.map(|(align, label)| {
                let selected = config.taskbar_align == align;
                (label.to_string(), selected, Act::Set(Setting::TaskbarAlign(align)))
            }),
        );
        let size = config.taskbar_size;
        let fraction = (size - 36.0) / 36.0;
        page.slider("Taskbar size", format!("{size:.0}"), fraction, Slider::TaskbarSize);
        page.note("Drag a piece of the taskbar to move it. Right-click the bar to reset.");
        page.heading("Widgets");
        page.note("These also show on the dock, and the player in the island.");
        page.row(
            34.0,
            6.0,
            toggle("CPU, GPU, memory and network", config.stats),
            Some(Act::Set(Setting::Stats(!config.stats))),
        );
        page.row(
            34.0,
            6.0,
            toggle("Player for what is playing", config.media),
            Some(Act::Set(Setting::Media(!config.media))),
        );
    }

    fn island_and_dock(&self, page: &mut Column, config: &Config) {
        let toggle = |label, on| Widget::Toggle { label, on };
        page.heading("Island");
        page.note("Point at the clock at the top for its tabs.");
        page.row(
            34.0,
            6.0,
            toggle("Weather, to-dos, notes and focus timer", config.island_tabs),
            Some(Act::Set(Setting::IslandTabs(!config.island_tabs))),
        );
        page.heading("Dock");
        page.note("Shown while the Vitrine taskbar is off.");
        let size = config.icon_size;
        page.slider("Icon size", format!("{size:.0}"), (size - 24.0) / 72.0, Slider::IconSize);
        let grow = config.magnification;
        let percent = format!("{:.0}%", grow * 100.0);
        page.slider("Magnify on hover", percent, grow, Slider::Magnification);
    }

    fn pinned(&self, page: &mut Column) {
        page.heading("Pinned apps");
        page.note("Shown in this order. You can also drag them where they appear.");
        let count = self.pins.len();
        for (at, pin) in self.pins.iter().enumerate() {
            let (x, y, width) = (page.x, page.y, page.width);
            let widget = Widget::Pin {
                name: pin.name.clone(),
                path: pin.path.clone(),
                icon: pin.icon.clone(),
                missing: pin.missing,
            };
            page.put(Bounds { x, y, w: width - 120.0, h: 44.0 }, widget, None);
            let buttons = [
                ("\u{2191}", (at > 0).then_some(Act::PinUp(at))),
                ("\u{2193}", (at + 1 < count).then_some(Act::PinDown(at))),
                ("\u{2715}", Some(Act::PinRemove(at))),
            ];
            for (slot, (label, act)) in buttons.into_iter().enumerate() {
                let left = x + width - 108.0 + slot as f32 * 38.0;
                let area = Bounds { x: left, y: y + 6.0, w: 32.0, h: 32.0 };
                page.put(area, Widget::Button(label.to_string()), act);
            }
            page.y += 50.0;
        }
        page.y += 6.0;
        let buttons = [("Add app or file", Act::AddPin), ("Add folder", Act::AddFolderPin)];
        let buttons = buttons
            .map(|(label, act)| (Widget::Button(label.to_string()), Some(act)))
            .into();
        page.line(150.0, 34.0, 10.0, buttons);
    }

    fn wallpapers(&self, page: &mut Column) {
        page.heading("Wallpaper");
        page.note(self.folder.clone());
        let buttons = [
            ("Choose folder", Act::ChooseFolder),
            ("Use another picture", Act::AnotherPicture),
        ];
        let buttons = buttons
            .map(|(label, act)| (Widget::Button(label.to_string()), Some(act)))
            .into();
        page.line(170.0, 34.0, 10.0, buttons);

        page.heading("Fit");
        let fit = self.wallpaper.fit;
        page.choices(
            86.0,
            Fit::ALL.map(|f| (f.label().to_string(), f == fit, Act::Fit(f))),
        );
        if self.wallpaper.monitors.len() > 1 {
            page.heading("Display");
            let displays = (0..self.wallpaper.monitors.len()).map(|at| {
                let label = format!("Display {}", at + 1);
                (label, self.monitor == Some(at), Act::Monitor(Some(at)))
            });
            let all = ("All".to_string(), self.monitor.is_none(), Act::Monitor(None));
            page.choices(96.0, [all].into_iter().chain(displays));
        }
        page.heading("Slideshow of this folder");
        let running = self.wallpaper.slideshow;
        page.choices(
            86.0,
            INTERVALS.map(|(label, every)| {
                (label.to_string(), every == running, Act::Slideshow(every))
            }),
        );

        page.heading("Pictures");
        if self.pictures.is_empty() {
            page.note("No pictures in this folder.");
            return;
        }
        let gap = 10.0;
        let w = (page.width - gap * 2.0) / 3.0;
        let h = (w * 9.0 / 16.0).floor();
        let current = &self.wallpaper.current;
        let previews = self
            .pictures
            .iter()
            .enumerate()
            .map(|(at, path)| {
                let shown = match self.monitor {
                    Some(monitor) => current.get(monitor).is_some_and(|c| same(c, path)),
                    None => current.iter().any(|c| same(c, path)),
                };
                let widget = Widget::Preview { path: path.clone(), current: shown };
                (widget, Some(Act::Picture(at)))
            })
            .collect();
        page.line(w, h, gap, previews);
    }

    fn updates(&self, page: &mut Column) {
        use update::Status;

        page.heading("Updates");
        page.note(format!("You have Vitrine {}.", update::VERSION));
        let status = match &self.update {
            Status::Idle => "Nothing is checked until you ask.".to_string(),
            Status::Checking => "Checking\u{2026}".to_string(),
            Status::Newest => "That is the newest version.".to_string(),
            Status::Found(release) => format!("Vitrine {} is available.", release.version),
            Status::Downloading(release) => {
                format!("Downloading Vitrine {}\u{2026}", release.version)
            }
            Status::Installing => "Setup is running. Vitrine closes to install it.".to_string(),
            Status::Failed(why, _) => why.clone(),
        };
        page.note(status);

        let busy = self.update.busy();
        let button = |label: String, act: Act| (Widget::Button(label), (!busy).then_some(act));
        let mut buttons = Vec::new();
        if let Some(release) = self.update.offer() {
            buttons.push(button(format!("Update to {}", release.version), Act::InstallUpdate));
            buttons.push(button("What is new".to_string(), Act::ReleaseNotes));
        }
        buttons.push(button("Check for updates".to_string(), Act::CheckForUpdate));
        page.y += 6.0;
        page.line(170.0, 34.0, 10.0, buttons);
    }

    /// Everything in the window, where it is on screen.
    fn controls(&self, config: &Config) -> Vec<Control> {
        let s = self.scale;
        let (width, height) = (self.size.0 / s, self.size.1 / s);
        let mut page = Column {
            controls: Vec::new(),
            x: SIDEBAR + 26.0,
            y: TITLE,
            width: width - SIDEBAR - 52.0,
        };
        match self.page {
            Page::Appearance => self.appearance(&mut page, config),
            Page::Taskbar => self.taskbar(&mut page, config),
            Page::Island => self.island_and_dock(&mut page, config),
            Page::Pins => self.pinned(&mut page),
            Page::Wallpaper => self.wallpapers(&mut page),
            Page::Updates => self.updates(&mut page),
        }
        let mut controls = page.controls;

        let mut fixed = |area, widget, act| {
            controls.push(Control { area, widget, act: Some(act), fixed: true });
        };
        let side = |y| Bounds { x: 12.0, y, w: SIDEBAR - 24.0, h: 36.0 };
        for (at, (page, label)) in PAGES.into_iter().enumerate() {
            let tab = Widget::Tab { label, selected: self.page == page };
            fixed(side(TITLE + 6.0 + at as f32 * 40.0), tab, Act::Show(page));
        }
        let file = Widget::Button("Open settings file".to_string());
        fixed(side(height - 92.0), file, Act::OpenFile);
        let reload = Widget::Button("Reload".to_string());
        fixed(side(height - 48.0), reload, Act::Reload);
        let close = Bounds { x: width - 44.0, y: 8.0, w: 36.0, h: 36.0 };
        fixed(close, Widget::Button("\u{2715}".to_string()), Act::Close);

        for control in &mut controls {
            let a = control.area;
            control.area = Bounds { x: a.x * s, y: a.y * s, w: a.w * s, h: a.h * s };
            if !control.fixed {
                control.area.y -= self.scroll;
            }
        }
        controls
    }

    fn max_scroll(&self, controls: &[Control]) -> f32 {
        let view = self.view();
        let bottom = controls
            .iter()
            .filter(|c| !c.fixed)
            .map(|c| c.area.y + c.area.h + self.scroll)
            .fold(0.0, f32::max);
        (bottom + 8.0 * self.scale - (view.y + view.h)).max(0.0)
    }

    /// The control under the pointer that does something.
    fn hit(&self, controls: &[Control], x: f32, y: f32) -> Option<usize> {
        controls.iter().position(|c| {
            c.act.is_some() && inside(c.area, x, y) && (c.fixed || inside(self.view(), x, y))
        })
    }

    /// The setting a slider stands at with the pointer at `x`.
    fn slide(&mut self, x: f32) -> Option<Setting> {
        let (slider, track, _) = self.drag?;
        self.drag = Some((slider, track, x));
        let fraction = ((x - track.x) / track.w).clamp(0.0, 1.0);
        let hundredths = (fraction * 100.0).round() / 100.0;
        let part = match slider {
            Slider::Tint => return Some(Setting::Tint(hundredths)),
            Slider::IconSize => return Some(Setting::IconSize((24.0 + fraction * 72.0).round())),
            Slider::Magnification => return Some(Setting::Magnification(hundredths)),
            Slider::TaskbarSize => {
                return Some(Setting::TaskbarSize((36.0 + fraction * 36.0).round()));
            }
            Slider::Hue(part) => {
                self.hsv.0 = fraction * 359.0;
                part
            }
            Slider::Saturation(part) => {
                self.hsv.1 = fraction;
                part
            }
            Slider::Brightness(part) => {
                self.hsv.2 = fraction;
                part
            }
        };
        let (hue, saturation, value) = self.hsv;
        let color = Some(Rgb::from_hsv(hue, saturation, value));
        Some(match part {
            Part::Glass => Setting::GlassColor(color),
            Part::Accent => Setting::Accent(color),
        })
    }

    pub fn pointer_down(&mut self, x: f32, y: f32, config: &Config) -> Request {
        let controls = self.controls(config);
        let Some(control) = self.hit(&controls, x, y).and_then(|at| controls.get(at)) else {
            return Request::Stay;
        };
        let Some(Act::Slide(slider)) = control.act else { return Request::Stay };
        let color = matches!(control.widget, Widget::ColorTrack { .. });
        self.drag = Some((slider, groove(control.area, color, self.scale), x));
        unsafe { SetCapture(self.glass.hwnd) };
        self.slide(x).map_or(Request::Stay, Request::Preview)
    }

    pub fn pointer_moved(&mut self, x: f32, y: f32, config: &Config) -> Request {
        if !self.tracking {
            win::track_leave(self.glass.hwnd);
            self.tracking = true;
        }
        if self.drag.is_some() {
            return self.slide(x).map_or(Request::Stay, Request::Preview);
        }
        let under = self.hit(&self.controls(config), x, y);
        if under == self.hover {
            return Request::Stay;
        }
        self.hover = under;
        Request::Redraw
    }

    pub fn pointer_left(&mut self) -> Request {
        self.tracking = false;
        if self.hover.take().is_some() {
            Request::Redraw
        } else {
            Request::Stay
        }
    }

    pub fn pointer_up(&mut self, x: f32, y: f32, config: &Config, theme: &Theme) -> Request {
        if self.drag.is_some() {
            let setting = self.slide(x);
            self.drag = None;
            let _ = unsafe { ReleaseCapture() };
            return setting.map_or(Request::Stay, |setting| Request::Save(vec![setting]));
        }
        let mut controls = self.controls(config);
        let Some(at) = self.hit(&controls, x, y) else { return Request::Stay };
        let Some(act) = controls.swap_remove(at).act else { return Request::Stay };
        match act {
            Act::Close => Request::Close,
            Act::Show(page) => {
                self.page = page;
                self.scroll = 0.0;
                self.picker = None;
                self.hover = None;
                match page {
                    Page::Wallpaper => Request::LoadWallpaper,
                    _ => Request::Redraw,
                }
            }
            Act::Set(setting) => {
                if matches!(setting, Setting::GlassColor(_) | Setting::Accent(_)) {
                    self.picker = None;
                }
                match setting {
                    // A chosen glass colour would hide the theme.
                    Setting::Theme(_) => {
                        self.picker = None;
                        Request::Save(vec![setting, Setting::GlassColor(None)])
                    }
                    _ => Request::Save(vec![setting]),
                }
            }
            Act::Custom(part) => {
                if self.picker == Some(part) {
                    self.picker = None;
                } else {
                    let now = match part {
                        Part::Glass => Rgb(theme.tint.R, theme.tint.G, theme.tint.B),
                        Part::Accent => rgb(theme.accent),
                    };
                    self.hsv = now.to_hsv();
                    self.picker = Some(part);
                }
                Request::Redraw
            }
            Act::Slide(_) => Request::Stay,
            Act::PinUp(at) => Request::MovePin(at, at - 1),
            Act::PinDown(at) => Request::MovePin(at, at + 1),
            Act::PinRemove(at) => Request::RemovePin(at),
            Act::AddPin => Request::AddPin,
            Act::AddFolderPin => Request::AddFolderPin,
            Act::OpenFile => Request::OpenFile,
            Act::Reload => Request::Reload,
            Act::ChooseFolder => Request::ChooseFolder,
            Act::AnotherPicture => Request::AnotherPicture,
            Act::Picture(at) => match self.pictures.get(at) {
                Some(path) => {
                    Request::SetWallpaper { monitor: self.chosen_monitor(), path: path.clone() }
                }
                None => Request::Stay,
            },
            Act::Fit(fit) => Request::SetFit(fit),
            Act::Monitor(monitor) => {
                self.monitor = monitor;
                Request::Redraw
            }
            Act::Slideshow(every) => Request::Slideshow(every),
            Act::CheckForUpdate => {
                self.update = update::Status::Checking;
                Request::CheckForUpdate
            }
            Act::InstallUpdate => match self.update.offer().cloned() {
                Some(release) => {
                    self.update = update::Status::Downloading(release.clone());
                    Request::InstallUpdate(release)
                }
                None => Request::Stay,
            },
            Act::ReleaseNotes => match self.update.offer() {
                Some(release) => Request::ReleaseNotes(release.page()),
                None => Request::Stay,
            },
        }
    }

    /// Something else took the mouse in the middle of a drag: keep where it was.
    pub fn drag_lost(&mut self) -> Request {
        let Some((_, _, x)) = self.drag else { return Request::Stay };
        let setting = self.slide(x);
        self.drag = None;
        setting.map_or(Request::Stay, |setting| Request::Save(vec![setting]))
    }

    /// The device path of the display being chosen for.
    pub fn chosen_monitor(&self) -> Option<String> {
        self.monitor.and_then(|at| self.wallpaper.monitors.get(at)).cloned()
    }

    /// The folder whose pictures are on show.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    pub fn key(&mut self, key: VIRTUAL_KEY) -> Request {
        if key == VK_ESCAPE {
            Request::Close
        } else {
            Request::Stay
        }
    }

    /// `notches` of the mouse wheel, positive away from the user.
    pub fn wheel(&mut self, notches: f32, config: &Config) -> Request {
        let max = self.max_scroll(&self.controls(config));
        let scroll = (self.scroll - notches * 80.0 * self.scale).clamp(0.0, max);
        if scroll == self.scroll {
            return Request::Stay;
        }
        self.scroll = scroll;
        self.hover = None;
        Request::Redraw
    }

    pub fn render(&mut self, config: &Config, theme: &Theme, renderer: &Renderer) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.glass.set_tint(theme.solid_tint(209))?;
        let mut controls = self.controls(config);
        let max = self.max_scroll(&controls);
        if self.scroll > max {
            self.scroll = max;
            controls = self.controls(config);
        }
        let panel = self.panel();
        let view = self.view();
        let s = self.scale;
        let hover = self.hover;
        let scroll = self.scroll;
        let hsv = self.hsv;

        let mut icons = std::mem::take(&mut self.icons);
        let mut previews = std::mem::take(&mut self.previews);
        // Only what is on screen is kept.
        let seen = |area: Bounds| area.y + area.h > view.y && area.y < view.y + view.h;
        previews.retain(|path, _| {
            controls.iter().any(|c| {
                matches!(&c.widget, Widget::Preview { path: p, .. } if p == path) && seen(c.area)
            })
        });
        let mut budget = PER_PAINT;
        let mut waiting = false;

        let drawn = self.glass.draw(|target| {
            let paint = Paint { target, renderer, theme, s };
            draw_glass(target, panel, 14.0 * s, theme, s.max(1.0))?;
            let name = Bounds { x: 24.0 * s, y: 0.0, w: SIDEBAR * s, h: TITLE * s };
            paint.words("Vitrine settings", name, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, theme.text)?;
            let divider = Bounds {
                x: SIDEBAR * s,
                y: 12.0 * s,
                w: s.max(1.0),
                h: panel.h - 24.0 * s,
            };
            fill(target, divider, 0.0, fade(theme.subtle, 0.25))?;

            for (at, control) in controls.iter().enumerate() {
                if !control.fixed {
                    continue;
                }
                paint.control(control, hover == Some(at), hsv, &mut icons, None)?;
            }
            unsafe { target.PushAxisAlignedClip(&view.rect(), D2D1_ANTIALIAS_MODE_ALIASED) };
            let page = (|| {
                for (at, control) in controls.iter().enumerate() {
                    if control.fixed || !seen(control.area) {
                        continue;
                    }
                    let mut preview = None;
                    if let Widget::Preview { path, .. } = &control.widget {
                        if !previews.contains_key(path) {
                            if budget == 0 {
                                waiting = true;
                            } else {
                                budget -= 1;
                                let size = SIZE {
                                    cx: control.area.w.ceil() as i32,
                                    cy: control.area.h.ceil() as i32,
                                };
                                let loaded =
                                    icons::thumbnail(target, &renderer.wic, path, size).ok();
                                previews.insert(path.clone(), loaded);
                            }
                        }
                        preview = previews.get(path).and_then(Option::as_ref);
                    }
                    paint.control(control, hover == Some(at), hsv, &mut icons, preview)?;
                }
                Ok::<_, windows::core::Error>(())
            })();
            // Popped even after a failure, or the next paint fails too.
            unsafe { target.PopAxisAlignedClip() };
            page?;

            if max > 0.0 {
                let length = (view.h * view.h / (view.h + max)).max(24.0 * s);
                let thumb = Bounds {
                    x: panel.w - 9.0 * s,
                    y: view.y + (view.h - length) * (scroll / max),
                    w: 3.0 * s,
                    h: length,
                };
                fill(target, thumb, 1.5 * s, fade(theme.subtle, 0.6))?;
            }
            Ok(())
        });
        self.icons = icons;
        self.previews = previews;
        if waiting {
            let _ = unsafe {
                PostMessageW(Some(self.glass.hwnd), REPAINT_MESSAGE, WPARAM(0), LPARAM(0))
            };
        }
        drawn
    }
}

/// Whether two paths name one file.
fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn rgb(color: D2D1_COLOR_F) -> Rgb {
    let byte = |part: f32| (part * 255.0).round() as u8;
    Rgb(byte(color.r), byte(color.g), byte(color.b))
}

/// What every control is drawn with.
struct Paint<'a> {
    target: &'a ID2D1RenderTarget,
    renderer: &'a Renderer,
    theme: &'a Theme,
    s: f32,
}

impl Paint<'_> {
    fn style(
        &self,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        align: DWRITE_TEXT_ALIGNMENT,
    ) -> Result<IDWriteTextFormat> {
        let style = font(&self.renderer.dwrite, size * self.s, weight)?;
        single_line(&self.renderer.dwrite, &style)?;
        unsafe { style.SetTextAlignment(align)? };
        Ok(style)
    }

    /// Words from the left of `area`.
    fn words(
        &self,
        value: &str,
        area: Bounds,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        color: D2D1_COLOR_F,
    ) -> Result<()> {
        let style = self.style(size, weight, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        text(self.target, value, &style, area, color)
    }

    fn centred(&self, value: &str, area: Bounds, color: D2D1_COLOR_F) -> Result<()> {
        let style = self.style(13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER)?;
        text(self.target, value, &style, area, color)
    }

    fn circle(&self, x: f32, y: f32, radius: f32, color: D2D1_COLOR_F) -> Result<()> {
        let area = Bounds { x: x - radius, y: y - radius, w: radius * 2.0, h: radius * 2.0 };
        fill(self.target, area, radius, color)
    }

    fn gradient(&self, area: Bounds, colors: &[Rgb]) -> Result<()> {
        let last = (colors.len() - 1) as f32;
        let stops: Vec<D2D1_GRADIENT_STOP> = colors
            .iter()
            .enumerate()
            .map(|(at, &color)| D2D1_GRADIENT_STOP {
                position: at as f32 / last,
                color: theme::color(color),
            })
            .collect();
        let ends = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 { X: area.x, Y: area.y },
            endPoint: Vector2 { X: area.x + area.w, Y: area.y },
        };
        let shape = D2D1_ROUNDED_RECT {
            rect: area.rect(),
            radiusX: area.h / 2.0,
            radiusY: area.h / 2.0,
        };
        unsafe {
            let stops = self.target.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let brush = self.target.CreateLinearGradientBrush(&ends, None, &stops)?;
            self.target.FillRoundedRectangle(&shape, &brush);
        }
        Ok(())
    }

    /// Fills `area` with the middle of the picture, keeping its shape.
    fn picture(&self, bitmap: &ID2D1Bitmap, area: Bounds) {
        unsafe {
            let size = bitmap.GetSize();
            let scale = (area.w / size.width).max(area.h / size.height);
            let (w, h) = (area.w / scale, area.h / scale);
            let (left, top) = ((size.width - w) / 2.0, (size.height - h) / 2.0);
            let source = D2D_RECT_F { left, top, right: left + w, bottom: top + h };
            self.target.DrawBitmap(
                bitmap,
                Some(&area.rect()),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&source),
            );
        }
    }

    fn control(
        &self,
        control: &Control,
        hovered: bool,
        hsv: (f32, f32, f32),
        cache: &mut HashMap<String, Option<ID2D1Bitmap>>,
        preview: Option<&ID2D1Bitmap>,
    ) -> Result<()> {
        let Self { target, theme, s, .. } = *self;
        let area = control.area;
        let white = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
        // What reads on top of the accent.
        let on_accent = if rgb(theme.accent).is_light() {
            D2D1_COLOR_F { r: 0.08, g: 0.08, b: 0.1, a: 1.0 }
        } else {
            white
        };
        match &control.widget {
            Widget::Heading(words) => {
                self.words(words, area, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, theme.text)
            }
            Widget::Note(words) => {
                self.words(words, area, 12.0, DWRITE_FONT_WEIGHT_NORMAL, theme.subtle)
            }
            Widget::Button(label) => {
                let live = control.act.is_some();
                fill(target, area, 8.0 * s, fade(theme.hover, if live { 0.8 } else { 0.4 }))?;
                if hovered {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                let color = if live { theme.text } else { fade(theme.subtle, 0.4) };
                self.centred(label, area, color)
            }
            Widget::Tab { label, selected } => {
                if *selected || hovered {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                if *selected {
                    let bar = Bounds {
                        x: area.x,
                        y: area.y + 10.0 * s,
                        w: 3.0 * s,
                        h: area.h - 20.0 * s,
                    };
                    fill(target, bar, 1.5 * s, theme.accent)?;
                }
                let words = Bounds { x: area.x + 14.0 * s, w: area.w - 18.0 * s, ..area };
                self.words(label, words, 13.0, DWRITE_FONT_WEIGHT_NORMAL, theme.text)
            }
            Widget::Choice { label, selected } => {
                let base = if *selected { theme.accent } else { fade(theme.hover, 0.8) };
                fill(target, area, 8.0 * s, base)?;
                if hovered {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                self.centred(label, area, if *selected { on_accent } else { theme.text })
            }
            Widget::Toggle { label, on } => {
                self.words(label, area, 13.0, DWRITE_FONT_WEIGHT_NORMAL, theme.text)?;
                let track = Bounds {
                    x: area.x + area.w - 46.0 * s,
                    y: area.y + (area.h - 22.0 * s) / 2.0,
                    w: 44.0 * s,
                    h: 22.0 * s,
                };
                let base = if *on { theme.accent } else { fade(theme.subtle, 0.35) };
                fill(target, track, 11.0 * s, base)?;
                if hovered {
                    fill(target, track, 11.0 * s, theme.hover)?;
                }
                let x = track.x + if *on { 33.0 } else { 11.0 } * s;
                self.circle(x, track.y + 11.0 * s, 8.0 * s, white)
            }
            Widget::Swatch { color, selected } => {
                match color {
                    Some(color) => fill(target, area, 10.0 * s, theme::color(*color))?,
                    None => {
                        fill(target, area, 10.0 * s, theme.hover)?;
                        self.centred("A", area, theme.text)?;
                    }
                }
                // Keeps a dark swatch apart from dark glass.
                draw_rim(target, area, 10.0 * s, fade(theme.subtle, 0.45), s)?;
                self.ring(area, *selected, hovered)
            }
            Widget::Custom { selected } => {
                fill(target, area, 10.0 * s, theme.hover)?;
                self.centred("+", area, theme.text)?;
                self.ring(area, *selected, hovered)
            }
            Widget::Slider { label, value, fraction } => {
                let words = Bounds { h: 22.0 * s, ..area };
                self.words(label, words, 13.0, DWRITE_FONT_WEIGHT_NORMAL, theme.text)?;
                let style =
                    self.style(12.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
                text(target, value, &style, words, theme.subtle)?;
                let track = groove(area, false, s);
                fill(target, track, track.h / 2.0, fade(theme.subtle, 0.3))?;
                let done = Bounds { w: track.w * fraction.clamp(0.0, 1.0), ..track };
                fill(target, done, track.h / 2.0, theme.accent)?;
                let (x, y) = (done.x + done.w, track.y + track.h / 2.0);
                let radius = if hovered { 9.0 } else { 8.0 } * s;
                self.circle(x, y, radius, theme.accent)?;
                self.circle(x, y, radius - 3.0 * s, white)
            }
            Widget::ColorTrack { slider, fraction } => {
                let (hue, saturation, value) = hsv;
                let colors: Vec<Rgb> = match slider {
                    Slider::Hue(_) => {
                        (0..7).map(|at| Rgb::from_hsv(at as f32 * 60.0, 1.0, 1.0)).collect()
                    }
                    Slider::Saturation(_) => [0.0, 1.0]
                        .map(|to| Rgb::from_hsv(hue, to, value))
                        .to_vec(),
                    _ => [0.0, 1.0].map(|to| Rgb::from_hsv(hue, saturation, to)).to_vec(),
                };
                let track = groove(area, true, s);
                self.gradient(track, &colors)?;
                let x = track.x + track.w * fraction.clamp(0.0, 1.0);
                let y = track.y + track.h / 2.0;
                self.circle(x, y, 9.0 * s, white)?;
                let now = Rgb::from_hsv(hue, saturation, value);
                self.circle(x, y, 6.0 * s, theme::color(now))
            }
            Widget::Pin { name, path, icon: source, missing } => {
                fill(target, area, 8.0 * s, fade(theme.hover, 0.6))?;
                let spot = Bounds {
                    x: area.x + 10.0 * s,
                    y: area.y + (area.h - 24.0 * s) / 2.0,
                    w: 24.0 * s,
                    h: 24.0 * s,
                };
                let icon = cache.entry(source.clone()).or_insert_with(|| {
                    let size = spot.w.ceil() as i32;
                    icons::load(target, &self.renderer.wic, source, size).ok()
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
                    },
                    None => draw_rim(target, spot, 6.0 * s, theme.accent, 2.0 * s)?,
                }
                let left = spot.x + spot.w + 12.0 * s;
                let w = area.x + area.w - left - 8.0 * s;
                let top = Bounds { x: left, y: area.y + 4.0 * s, w, h: 20.0 * s };
                let below = Bounds { y: area.y + 23.0 * s, h: 17.0 * s, ..top };
                self.words(name, top, 13.0, DWRITE_FONT_WEIGHT_NORMAL, theme.text)?;
                let detail = if *missing { format!("Not found: {path}") } else { path.clone() };
                self.words(&detail, below, 11.0, DWRITE_FONT_WEIGHT_NORMAL, theme.subtle)
            }
            Widget::Preview { current, .. } => {
                match preview {
                    Some(bitmap) => self.picture(bitmap, area),
                    None => fill(target, area, 0.0, theme.hover)?,
                }
                if *current {
                    draw_rim(target, area, 2.0 * s, theme.accent, 3.0 * s)
                } else if hovered {
                    draw_rim(target, area, 2.0 * s, theme.text, 2.0 * s)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// The outline of a chosen or pointed-at swatch.
    fn ring(&self, area: Bounds, selected: bool, hovered: bool) -> Result<()> {
        let s = self.s;
        let around = Bounds {
            x: area.x - 4.0 * s,
            y: area.y - 4.0 * s,
            w: area.w + 8.0 * s,
            h: area.h + 8.0 * s,
        };
        if selected {
            draw_rim(self.target, around, 13.0 * s, self.theme.text, 2.0 * s)
        } else if hovered {
            draw_rim(self.target, around, 13.0 * s, self.theme.subtle, s)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    /// The window's contents at 96 DPI, tall enough that nothing scrolls.
    fn window() -> Settings {
        let mut settings = Settings::new(testing::renderer()).unwrap();
        (settings.scale, settings.size) = (1.0, (WIDTH, 2000.0));
        settings
    }

    fn theme() -> Theme {
        theme::current(&Config::default())
    }

    fn middle(area: Bounds) -> (f32, f32) {
        (area.x + area.w / 2.0, area.y + area.h / 2.0)
    }

    /// Where the first control that `wanted` picks is.
    fn spot(settings: &Settings, config: &Config, wanted: impl Fn(&Control) -> bool) -> (f32, f32) {
        let control = settings.controls(config).into_iter().find(|c| wanted(c));
        middle(control.expect("a control like that").area)
    }

    fn click(
        settings: &mut Settings,
        config: &Config,
        wanted: impl Fn(&Control) -> bool,
    ) -> Request {
        let (x, y) = spot(settings, config, wanted);
        settings.pointer_up(x, y, config, &theme())
    }

    fn button(name: &'static str) -> impl Fn(&Control) -> bool {
        move |c| matches!(&c.widget, Widget::Button(label) if label == name)
    }

    fn choice(name: &'static str) -> impl Fn(&Control) -> bool {
        move |c| matches!(&c.widget, Widget::Choice { label, .. } if label == name)
    }

    fn toggle(name: &'static str) -> impl Fn(&Control) -> bool {
        move |c| matches!(&c.widget, Widget::Toggle { label, .. } if *label == name)
    }

    fn tab(name: &'static str) -> impl Fn(&Control) -> bool {
        move |c| matches!(&c.widget, Widget::Tab { label, .. } if *label == name)
    }

    fn saved(request: Request) -> Vec<Setting> {
        match request {
            Request::Save(changes) => changes,
            _ => panic!("nothing was saved"),
        }
    }

    #[test]
    fn the_sidebar_moves_between_pages() {
        let (mut settings, config) = (window(), Config::default());
        let request = click(&mut settings, &config, tab("Taskbar"));
        assert!(matches!(request, Request::Redraw) && settings.page == Page::Taskbar);
        let request = click(&mut settings, &config, tab("Wallpaper"));
        assert!(matches!(request, Request::LoadWallpaper));
        assert!(matches!(click(&mut settings, &config, button("\u{2715}")), Request::Close));
        let open = click(&mut settings, &config, button("Open settings file"));
        assert!(matches!(open, Request::OpenFile));
        assert!(matches!(click(&mut settings, &config, button("Reload")), Request::Reload));
        assert!(matches!(settings.key(VK_ESCAPE), Request::Close));
        assert!(matches!(settings.key(VIRTUAL_KEY(0x41)), Request::Stay));
        assert!(matches!(settings.pointer_up(1.0, 1.0, &config, &theme()), Request::Stay));
    }

    #[test]
    fn switches_and_choices_save_the_other_value() {
        let (mut settings, config) = (window(), Config::default());
        settings.page = Page::Island;
        let tabs = toggle("Weather, to-dos, notes and focus timer");
        assert_eq!(saved(click(&mut settings, &config, tabs)), [Setting::IslandTabs(false)]);
        settings.page = Page::Taskbar;
        for (name, expected) in [
            ("Use Vitrine taskbar", Setting::Taskbar(true)),
            ("24-hour clock", Setting::Clock24h(true)),
            ("CPU, GPU, memory and network", Setting::Stats(false)),
            ("Player for what is playing", Setting::Media(false)),
        ] {
            assert_eq!(saved(click(&mut settings, &config, toggle(name))), [expected]);
        }
        let left = click(&mut settings, &config, choice("Apps on the left"));
        assert_eq!(saved(left), [Setting::TaskbarAlign(Align::Left)]);
    }

    #[test]
    fn an_update_is_checked_for_offered_and_installed() {
        let (mut settings, config) = (window(), Config::default());
        click(&mut settings, &config, tab("Updates"));
        assert!(settings.page == Page::Updates);
        let check = click(&mut settings, &config, button("Check for updates"));
        assert!(matches!(check, Request::CheckForUpdate));
        // Nothing can be pressed twice.
        assert_eq!(settings.update, update::Status::Checking);
        let live = |settings: &Settings, name| {
            let controls = settings.controls(&config);
            controls.iter().find(|c| button(name)(c)).map(|c| c.act.is_some())
        };
        assert_eq!(live(&settings, "Check for updates"), Some(false));

        let release = update::Release::example("9.9.9");
        settings.update = update::Status::Found(release.clone());
        let offered = |c: &Control| matches!(&c.widget, Widget::Button(l) if l == "Update to 9.9.9");
        match click(&mut settings, &config, button("What is new")) {
            Request::ReleaseNotes(page) => assert_eq!(page, release.page()),
            _ => panic!("no page was asked for"),
        }
        let request = click(&mut settings, &config, offered);
        assert!(matches!(request, Request::InstallUpdate(chosen) if chosen == release));
        assert_eq!(settings.update, update::Status::Downloading(release));
        assert_eq!(live(&settings, "Update to 9.9.9"), None);
    }

    #[test]
    fn choosing_a_theme_clears_the_glass_colour() {
        let (mut settings, config) = (window(), Config::default());
        let dark = click(&mut settings, &config, choice("Dark"));
        let expected = [Setting::Theme(ThemeChoice::Dark), Setting::GlassColor(None)];
        assert_eq!(saved(dark), expected);
        let swatch = |c: &Control| {
            matches!(c.act, Some(Act::Set(Setting::Accent(Some(color)))) if color == ACCENTS[0])
        };
        let accent = click(&mut settings, &config, swatch);
        assert_eq!(saved(accent), [Setting::Accent(Some(ACCENTS[0]))]);
    }

    #[test]
    fn a_colour_of_your_own_is_mixed_with_three_sliders() {
        let (mut settings, config) = (window(), Config::default());
        let own = |c: &Control| matches!(c.act, Some(Act::Custom(Part::Accent)));
        let tracks = |settings: &Settings| {
            let controls = settings.controls(&config);
            controls.iter().filter(|c| matches!(c.widget, Widget::ColorTrack { .. })).count()
        };
        assert_eq!(tracks(&settings), 0);
        assert!(matches!(click(&mut settings, &config, own), Request::Redraw));
        assert_eq!(tracks(&settings), 3);

        // Full saturation and brightness, at the start of the hues: red.
        settings.hsv = (0.0, 1.0, 1.0);
        let hue = |c: &Control| matches!(c.act, Some(Act::Slide(Slider::Hue(Part::Accent))));
        let area = settings.controls(&config).into_iter().find(hue).unwrap().area;
        let preview = settings.pointer_down(area.x, middle(area).1, &config);
        let red = Setting::Accent(Some(Rgb(255, 0, 0)));
        assert!(matches!(preview, Request::Preview(change) if change == red));
        let release = settings.pointer_up(area.x, middle(area).1, &config, &theme());
        assert_eq!(saved(release), [red]);

        click(&mut settings, &config, own);
        assert_eq!(tracks(&settings), 0);
    }

    #[test]
    fn a_slider_reads_the_value_under_the_pointer() {
        let mut settings = window();
        let track = Bounds { x: 100.0, y: 0.0, w: 200.0, h: 6.0 };
        let mut at = |slider, x| {
            settings.drag = Some((slider, track, 0.0));
            settings.slide(x)
        };
        assert_eq!(at(Slider::Tint, 150.0), Some(Setting::Tint(0.25)));
        assert_eq!(at(Slider::Tint, -50.0), Some(Setting::Tint(0.0)));
        assert_eq!(at(Slider::Tint, 999.0), Some(Setting::Tint(1.0)));
        assert_eq!(at(Slider::IconSize, 200.0), Some(Setting::IconSize(60.0)));
        assert_eq!(at(Slider::TaskbarSize, 200.0), Some(Setting::TaskbarSize(54.0)));
        assert_eq!(at(Slider::Magnification, 300.0), Some(Setting::Magnification(1.0)));
        for part in [Part::Glass, Part::Accent] {
            for slider in [Slider::Saturation(part), Slider::Brightness(part)] {
                assert!(at(slider, 200.0).is_some());
            }
        }
    }

    #[test]
    fn a_drag_previews_and_saves_where_it_ends() {
        let (mut settings, config) = (window(), Config::default());
        let tint = |c: &Control| matches!(c.act, Some(Act::Slide(Slider::Tint)));
        let (x, y) = spot(&settings, &config, tint);
        assert!(matches!(settings.pointer_down(x, y, &config), Request::Preview(_)));
        let moved = settings.pointer_moved(9999.0, y, &config);
        assert!(matches!(moved, Request::Preview(Setting::Tint(t)) if t == 1.0));
        assert_eq!(saved(settings.drag_lost()), [Setting::Tint(1.0)]);
        assert!(matches!(settings.drag_lost(), Request::Stay));
        // Pressing on nothing that slides starts nothing.
        assert!(matches!(settings.pointer_down(1.0, 1.0, &config), Request::Stay));
        assert!(settings.drag.is_none());
    }

    #[test]
    fn pins_move_and_are_removed_from_their_rows() {
        let (mut settings, config) = (window(), Config::default());
        settings.page = Page::Pins;
        settings.pins = ["a", "b"]
            .map(|name| PinRow {
                name: name.into(),
                path: name.into(),
                icon: name.into(),
                missing: false,
            })
            .into();
        let controls = settings.controls(&config);
        let arrows = |arrow: &str| {
            controls
                .iter()
                .filter(|c| matches!(&c.widget, Widget::Button(label) if label == arrow))
                .map(|c| c.act.is_some())
                .collect::<Vec<bool>>()
        };
        // The first cannot go up, nor the last down.
        assert_eq!(arrows("\u{2191}"), [false, true]);
        assert_eq!(arrows("\u{2193}"), [true, false]);

        let down = click(&mut settings, &config, button("\u{2193}"));
        assert!(matches!(down, Request::MovePin(0, 1)));
        let up = |c: &Control| matches!(c.act, Some(Act::PinUp(1)));
        assert!(matches!(click(&mut settings, &config, up), Request::MovePin(1, 0)));
        let remove = |c: &Control| matches!(c.act, Some(Act::PinRemove(1)));
        assert!(matches!(click(&mut settings, &config, remove), Request::RemovePin(1)));
        let add = click(&mut settings, &config, button("Add app or file"));
        assert!(matches!(add, Request::AddPin));
        let folder = click(&mut settings, &config, button("Add folder"));
        assert!(matches!(folder, Request::AddFolderPin));
    }

    #[test]
    fn pins_that_are_gone_are_marked() {
        let folder = testing::Folder::new();
        let there = folder.file("tool.txt", "");
        let mut settings = window();
        let pins = vec![there.clone(), "C:\\no\\such\\tool.exe".into()];
        settings.set_pins(&Config { pins, ..Config::default() });
        let found: Vec<bool> = settings.pins.iter().map(|pin| pin.missing).collect();
        assert_eq!(found, [false, true]);
        assert_eq!(settings.pins[0].path, there);
    }

    #[test]
    fn a_picture_is_set_on_the_chosen_display() {
        let (mut settings, config) = (window(), Config::default());
        settings.page = Page::Wallpaper;
        let state = wallpaper::State {
            monitors: vec!["left".into(), "right".into()],
            current: vec!["A.jpg".into(), "b.jpg".into()],
            fit: Fit::Fill,
            slideshow: None,
        };
        settings.set_wallpaper("pictures".into(), vec!["a.jpg".into()], state.clone());
        assert_eq!(settings.folder(), "pictures");
        assert_eq!(settings.chosen_monitor(), None);

        let second = |c: &Control| matches!(c.act, Some(Act::Monitor(Some(1))));
        assert!(matches!(click(&mut settings, &config, second), Request::Redraw));
        assert_eq!(settings.chosen_monitor().as_deref(), Some("right"));

        let picture = |c: &Control| matches!(c.act, Some(Act::Picture(0)));
        assert!(matches!(
            click(&mut settings, &config, picture),
            Request::SetWallpaper { monitor: Some(m), path } if m == "right" && path == "a.jpg"
        ));
        let fit = click(&mut settings, &config, choice("Span"));
        assert!(matches!(fit, Request::SetFit(Fit::Span)));
        let every = click(&mut settings, &config, choice("10 min"));
        assert!(matches!(every, Request::Slideshow(Some(ms)) if ms == 10 * MINUTE));
        let folder = click(&mut settings, &config, button("Choose folder"));
        assert!(matches!(folder, Request::ChooseFolder));
        let other = click(&mut settings, &config, button("Use another picture"));
        assert!(matches!(other, Request::AnotherPicture));

        // The display chosen for has been unplugged.
        let one = wallpaper::State { monitors: vec!["left".into()], ..state };
        settings.set_wallpaper("pictures".into(), Vec::new(), one);
        assert_eq!(settings.chosen_monitor(), None);
    }

    #[test]
    fn pointing_redraws_only_when_the_control_changes() {
        let (mut settings, config) = (window(), Config::default());
        let (x, y) = spot(&settings, &config, choice("Dark"));
        assert!(matches!(settings.pointer_moved(x, y, &config), Request::Redraw));
        assert!(matches!(settings.pointer_moved(x + 1.0, y, &config), Request::Stay));
        assert!(matches!(settings.pointer_left(), Request::Redraw));
        assert!(matches!(settings.pointer_left(), Request::Stay));
    }

    #[test]
    fn the_wheel_scrolls_a_long_page_and_stops() {
        let (mut settings, config) = (window(), Config::default());
        settings.page = Page::Taskbar;
        // Nothing to scroll in a window that holds it all.
        assert!(matches!(settings.wheel(-1.0, &config), Request::Stay));
        settings.size.1 = 300.0;
        assert!(matches!(settings.wheel(-1.0, &config), Request::Redraw));
        assert_eq!(settings.scroll, 80.0);
        settings.wheel(-100.0, &config);
        assert_eq!(settings.scroll, settings.max_scroll(&settings.controls(&config)));
        settings.wheel(100.0, &config);
        assert_eq!(settings.scroll, 0.0);
    }

    #[test]
    fn controls_wrap_onto_the_next_line() {
        let mut column = Column { controls: Vec::new(), x: 10.0, y: 0.0, width: 100.0 };
        let button = || (Widget::Button(String::new()), None);
        column.line(40.0, 20.0, 5.0, vec![button(), button(), button()]);
        let places: Vec<(f32, f32)> =
            column.controls.iter().map(|c| (c.area.x, c.area.y)).collect();
        assert_eq!(places, [(10.0, 0.0), (55.0, 0.0), (10.0, 25.0)]);
        assert_eq!(column.y, 25.0 + 20.0 + 14.0);
    }

    #[test]
    fn small_helpers() {
        let area = Bounds { x: 0.0, y: 0.0, w: 100.0, h: 40.0 };
        assert_eq!(groove(area, true, 1.0), Bounds { y: 14.0, h: 12.0, ..area });
        assert_eq!(groove(area, false, 1.0), Bounds { y: 28.0, h: 6.0, ..area });
        assert!(inside(area, 0.0, 0.0) && !inside(area, 100.0, 0.0));
        assert!(same("C:\\A.jpg", "c:\\a.JPG") && !same("a", "b"));
        assert_eq!(rgb(theme::color(Rgb(1, 128, 255))), Rgb(1, 128, 255));
        assert!(hit_test(HWND::default(), LPARAM(0)).is_none());
    }

    #[test]
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let renderer = testing::renderer();
        let mut settings = window();
        settings.size.1 = HEIGHT;
        settings.open = true;
        let config = Config::default();
        settings.pins = ["Explorer", "Notepad"]
            .map(|name| {
                let path = format!("C:\\Windows\\{name}.exe");
                PinRow { name: name.into(), icon: path.clone(), path, missing: false }
            })
            .into();
        settings.wallpaper.monitors = vec!["left".into(), "right".into()];
        settings.folder = "C:\\Users\\me\\Pictures".into();
        settings.update = update::Status::Found(update::Release::example("1.0.0-beta3"));
        for (at, (page, _)) in PAGES.into_iter().enumerate() {
            settings.page = page;
            let tint = theme().solid_tint(209);
            testing::look(&format!("settings-{at}"), (WIDTH, HEIGHT), tint, 14.0, || {
                settings.render(&config, &theme(), renderer).unwrap();
            });
        }
        settings.open = false;
    }

    #[test]
    fn every_page_paints() {
        let folder = testing::Folder::new();
        let renderer = testing::renderer();
        let mut settings = window();
        settings.size.1 = HEIGHT;
        settings.glass.place_normal(0, 0, WIDTH as i32, HEIGHT as i32).unwrap();
        // Painted, but never shown.
        settings.open = true;
        let config = Config::default();
        let gone = || "gone".to_string();
        settings.pins =
            vec![PinRow { name: gone(), path: gone(), icon: gone(), missing: true }];
        let picture = folder.file("a.bmp", testing::bmp(16, 9));
        let state = wallpaper::State { current: vec![picture.clone()], ..Default::default() };
        settings.set_wallpaper(folder.path().to_string_lossy().into(), vec![picture], state);
        settings.picker = Some(Part::Accent);
        settings.hover = Some(0);
        for (page, _) in PAGES {
            settings.page = page;
            settings.render(&config, &theme(), renderer).unwrap();
        }
    }
}
