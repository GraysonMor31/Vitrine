//! The panel behind the network and sound symbols: the connection, Bluetooth,
//! the microphone and sound, as Windows' quick settings offers them.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer, WM_APP};

use crate::draw::{fade, fill, font, single_line, symbols, text, text_width};
use crate::flyout::Flyout;
use crate::glass::{draw_glass, Bounds, Renderer};
use crate::network::{self, Link, Wireless};
use crate::radios::{self, Kind};
use crate::sound::{self, AppVolume, Device, Flow, Volume};
use crate::theme::Theme;

/// Posted to the panel when work done away from its thread is finished.
pub const UPDATE_MESSAGE: u32 = WM_APP + 10;
/// Picks up changes made elsewhere while the panel is open.
pub const TIMER: usize = 1;

const WIDTH: f32 = 340.0;
const PAD: f32 = 10.0;
/// The space at the left of a row for its symbol.
const MARK: f32 = 36.0;
/// The part of a slider's row that opens more.
const MORE: f32 = 32.0;
const PERCENT: f32 = 40.0;
/// The room for an app's name beside its slider.
const NAME: f32 = 104.0;
/// More wireless networks than this are left to Windows' list.
const NETWORKS: usize = 8;

const WIRED: char = '\u{E839}';
const WIRELESS: char = '\u{E701}';
const OFFLINE: char = '\u{F384}';
const BLUETOOTH: char = '\u{E702}';
const MICROPHONE: char = '\u{E720}';
const MICROPHONE_OFF: char = '\u{F781}';
const SPEAKER: char = '\u{E7F5}';
const SETTINGS: char = '\u{E713}';
const BACK: char = '\u{E72B}';
const CHEVRON: char = '\u{E76C}';
const CHECK: char = '\u{E73E}';

pub fn link_glyph(link: Link) -> char {
    match link {
        Link::Wired => WIRED,
        Link::Wireless => WIRELESS,
        Link::Offline => OFFLINE,
    }
}

/// A speaker with as many waves as the volume is loud.
pub fn volume_glyph(volume: Option<&Volume>) -> char {
    match volume {
        None => '\u{E74F}',
        Some(volume) if volume.muted => '\u{E74F}',
        Some(volume) if volume.level <= 0.0 => '\u{E992}',
        Some(volume) if volume.level < 0.33 => '\u{E993}',
        Some(volume) if volume.level < 0.66 => '\u{E994}',
        Some(_) => '\u{E995}',
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Main,
    Network,
    Sound,
    Spatial,
}

impl Page {
    fn parent(self) -> Self {
        match self {
            Self::Spatial => Self::Sound,
            _ => Self::Main,
        }
    }
}

/// What a slider changes.
#[derive(Clone, Debug, PartialEq)]
enum Channel {
    Output,
    App(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    Go(Page),
    Radio(Kind, bool),
    MuteMicrophone(bool),
    Mute(Channel, bool),
    Output(String),
    Sonic(bool),
    Connect(String),
    Disconnect,
    Settings(&'static str),
    QuickSettings,
}

#[derive(Clone, Debug, PartialEq)]
struct Tile {
    glyph: char,
    label: String,
    on: bool,
    act: Act,
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    glyph: Option<char>,
    label: String,
    /// A second, quieter line under the label. Empty for most.
    under: String,
    detail: String,
    checked: bool,
    act: Option<Act>,
}

impl Entry {
    /// The usual row: a symbol and words that do something.
    fn row(glyph: char, label: &str, act: Act) -> Row {
        Row::Entry(Self {
            glyph: Some(glyph),
            label: label.into(),
            under: String::new(),
            detail: String::new(),
            checked: false,
            act: Some(act),
        })
    }
}

/// Splits a device's full name into what it is and whose it is: "Speakers
/// (2- Maker Headset)" reads as "Speakers" over "Maker Headset".
fn split_device(name: &str) -> (&str, &str) {
    let Some((what, whose)) = name.strip_suffix(')').and_then(|name| name.split_once(" (")) else {
        return (name, "");
    };
    // Windows numbers devices of one make: "2- ".
    let numbered = whose.split_once("- ").filter(|(n, _)| n.parse::<u32>().is_ok());
    (what, numbered.map_or(whose, |(_, rest)| rest))
}

#[derive(Clone, Debug, PartialEq)]
struct Slider {
    channel: Channel,
    /// Empty for the volume of everything, which needs no name.
    name: String,
    volume: Volume,
    more: Option<Page>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// The top of a page other than the first, which leads back, with the
    /// Windows settings page it stands in for.
    Header(&'static str, Option<Act>),
    Heading(&'static str),
    Tiles(Vec<Tile>),
    Entry(Entry),
    Slider(Slider),
    Note(&'static str),
    Line,
    /// The bottom of the first page: a cog at its end.
    Footer(Act),
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Header(..) => 40.0,
            Self::Heading(_) => 26.0,
            Self::Tiles(_) => 66.0,
            Self::Entry(entry) if entry.under.is_empty() => 36.0,
            Self::Entry(_) => 48.0,
            Self::Slider(_) => 40.0,
            Self::Note(_) => 42.0,
            Self::Line => 9.0,
            Self::Footer(_) => 32.0,
        }
    }
}

/// What the radios say, which is asked away from the panel's thread.
#[derive(Clone, Debug, Default, PartialEq)]
struct Radios {
    wireless: Option<bool>,
    bluetooth: Option<bool>,
    devices: Vec<String>,
}

#[derive(Default)]
struct State {
    link: Link,
    network: Option<String>,
    output: Option<Volume>,
    microphone: Option<Volume>,
    outputs: Vec<Device>,
    current: String,
    apps: Vec<AppVolume>,
    sonic: Option<bool>,
    wireless: Wireless,
    radios: Radios,
    /// Windows would not switch the spatial sound.
    refused: bool,
}

fn main_rows(state: &State) -> Vec<Row> {
    let mut rows = vec![connection(state, Some(Act::Go(Page::Network)))];

    let mut tiles = Vec::new();
    if let Some(on) = state.radios.wireless {
        let act = Act::Radio(Kind::Wireless, !on);
        tiles.push(Tile { glyph: WIRELESS, label: "Wi-Fi".into(), on, act });
    }
    if let Some(on) = state.radios.bluetooth {
        let device = state.radios.devices.first().filter(|_| on);
        let label = device.cloned().unwrap_or_else(|| "Bluetooth".into());
        tiles.push(Tile { glyph: BLUETOOTH, label, on, act: Act::Radio(Kind::Bluetooth, !on) });
    }
    if let Some(microphone) = &state.microphone {
        let on = !microphone.muted;
        let (glyph, label) = if on {
            (MICROPHONE, "Microphone")
        } else {
            (MICROPHONE_OFF, "Mic muted")
        };
        tiles.push(Tile { glyph, label: label.into(), on, act: Act::MuteMicrophone(on) });
    }
    if !tiles.is_empty() {
        rows.push(Row::Tiles(tiles));
    }

    match &state.output {
        Some(volume) => rows.push(Row::Slider(Slider {
            channel: Channel::Output,
            name: String::new(),
            volume: volume.clone(),
            more: Some(Page::Sound),
        })),
        None => rows.push(Row::Note("No sound device")),
    }
    rows.push(Row::Footer(Act::QuickSettings));
    rows
}

/// The line saying what the computer is connected to.
fn connection(state: &State, act: Option<Act>) -> Row {
    let label = match state.link {
        Link::Wired => "Ethernet",
        Link::Wireless => "Wi-Fi",
        Link::Offline => "Not connected",
    };
    Row::Entry(Entry {
        glyph: Some(link_glyph(state.link)),
        label: label.into(),
        under: String::new(),
        detail: state.network.clone().unwrap_or_default(),
        checked: false,
        act,
    })
}

fn network_rows(state: &State) -> Vec<Row> {
    let settings = Act::Settings("ms-settings:network-status");
    let mut rows = vec![Row::Header("Network", Some(settings)), connection(state, None)];
    match &state.wireless {
        Wireless::Absent => {}
        _ if state.radios.wireless == Some(false) => {
            rows.push(Row::Line);
            let on = Act::Radio(Kind::Wireless, true);
            rows.push(Entry::row(WIRELESS, "Turn Wi-Fi on", on));
        }
        Wireless::Hidden => {
            rows.push(Row::Line);
            rows.push(Row::Note("Windows lists Wi-Fi networks only when location access is on."));
            let settings = Act::Settings("ms-settings:privacy-location");
            rows.push(Entry::row(SETTINGS, "Open location settings", settings));
        }
        Wireless::Networks(networks) => {
            rows.push(Row::Heading("Wi-Fi"));
            if networks.is_empty() {
                rows.push(Row::Note("Looking for networks"));
            }
            rows.extend(networks.iter().take(NETWORKS).map(|network| {
                let (detail, act) = if network.connected {
                    ("Disconnect".to_string(), Act::Disconnect)
                } else if let Some(profile) = &network.profile {
                    (format!("{}%", network.signal), Act::Connect(profile.clone()))
                } else {
                    // Windows asks for the password and keeps it.
                    (format!("{}%", network.signal), Act::Settings("ms-settings:network-wifi"))
                };
                Row::Entry(Entry {
                    glyph: Some(WIRELESS),
                    label: network.name.clone(),
                    under: String::new(),
                    detail,
                    checked: network.connected,
                    act: Some(act),
                })
            }));
        }
    }
    rows
}

fn sound_rows(state: &State) -> Vec<Row> {
    let settings = Act::Settings("ms-settings:sound");
    let mut rows = vec![Row::Header("Sound", Some(settings)), Row::Heading("Output")];
    rows.extend(state.outputs.iter().map(|device| {
        let (what, whose) = split_device(&device.name);
        Row::Entry(Entry {
            glyph: Some(SPEAKER),
            label: what.into(),
            under: whose.into(),
            detail: String::new(),
            checked: device.id == state.current,
            act: Some(Act::Output(device.id.clone())),
        })
    }));
    if let Some(on) = state.sonic {
        rows.push(Row::Entry(Entry {
            glyph: Some('\u{E995}'),
            label: "Spatial sound".into(),
            under: String::new(),
            detail: if on { "Windows Sonic" } else { "Off" }.into(),
            checked: false,
            act: Some(Act::Go(Page::Spatial)),
        }));
    }
    rows.push(Row::Heading("Volume mixer"));
    if state.apps.is_empty() {
        rows.push(Row::Note("No app is playing sound"));
    }
    rows.extend(state.apps.iter().map(|app| {
        Row::Slider(Slider {
            channel: Channel::App(app.key.clone()),
            name: app.name.clone(),
            volume: app.volume.clone(),
            more: None,
        })
    }));
    rows
}

fn spatial_rows(state: &State) -> Vec<Row> {
    let on = state.sonic == Some(true);
    let choice = |label: &str, value: bool| {
        Row::Entry(Entry {
            glyph: None,
            label: label.into(),
            under: String::new(),
            detail: String::new(),
            checked: on == value,
            act: Some(Act::Sonic(value)),
        })
    };
    let mut rows = vec![
        Row::Header("Spatial sound", None),
        choice("Off", false),
        choice("Windows Sonic for Headphones", true),
    ];
    if state.refused {
        rows.push(Row::Line);
        rows.push(Row::Note("Windows did not allow the change. It can be made in its settings."));
        let settings = Act::Settings("ms-settings:sound-defaultoutputproperties");
        rows.push(Entry::row(SETTINGS, "Open sound settings", settings));
    }
    rows
}

fn rows(page: Page, state: &State) -> Vec<Row> {
    match page {
        Page::Main => main_rows(state),
        Page::Network => network_rows(state),
        Page::Sound => sound_rows(state),
        Page::Spatial => spatial_rows(state),
    }
}

/// Where each row goes and how tall the whole is, at 96 DPI.
fn lay(rows: &[Row]) -> (Vec<Bounds>, f32) {
    let mut y = PAD;
    let areas = rows
        .iter()
        .map(|row| {
            let area = Bounds { x: PAD, y, w: WIDTH - PAD * 2.0, h: row.height() };
            y += area.h;
            area
        })
        .collect();
    (areas, y + PAD)
}

/// The part of a slider's row its bar runs along, after any name.
fn track(area: Bounds, slider: &Slider) -> Bounds {
    let name = if slider.name.is_empty() { 0.0 } else { NAME };
    let end = if slider.more.is_some() { MORE } else { 0.0 };
    Bounds { x: area.x + MARK + name, w: area.w - MARK - name - end - PERCENT, ..area }
}

fn level_at(track: Bounds, x: f32) -> f32 {
    ((x - track.x) / track.w).clamp(0.0, 1.0)
}

fn tiles(area: Bounds, count: usize) -> Vec<Bounds> {
    let gap = 6.0;
    let wide = (area.w - gap * (count as f32 - 1.0)) / count as f32;
    (0..count)
        .map(|at| Bounds { x: area.x + at as f32 * (wide + gap), y: area.y + 3.0, w: wide, h: 60.0 })
        .collect()
}

/// The part of the panel under the pointer: a row and a part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spot {
    row: usize,
    part: usize,
}

#[derive(Debug, PartialEq)]
enum Hit {
    Act(Act),
    Slide(Channel, f32),
}

fn hit(page: Page, rows: &[Row], x: f32, y: f32) -> Option<(Spot, Hit)> {
    let (areas, _) = lay(rows);
    let row = areas.iter().position(|area| area.contains(x, y))?;
    let area = areas[row];
    let spot = |part| Spot { row, part };
    match &rows[row] {
        Row::Header(_, settings) => match settings {
            Some(settings) if x >= area.x + area.w - MORE => {
                Some((spot(1), Hit::Act(settings.clone())))
            }
            _ => Some((spot(0), Hit::Act(Act::Go(page.parent())))),
        },
        Row::Footer(act) => {
            (x >= area.x + area.w - MORE).then(|| (spot(0), Hit::Act(act.clone())))
        }
        Row::Entry(entry) => Some((spot(0), Hit::Act(entry.act.clone()?))),
        Row::Tiles(found) => {
            let part = tiles(area, found.len()).iter().position(|tile| tile.contains(x, y))?;
            Some((spot(part), Hit::Act(found[part].act.clone())))
        }
        Row::Slider(slider) => {
            if x < area.x + MARK {
                let mute = Act::Mute(slider.channel.clone(), !slider.volume.muted);
                return Some((spot(0), Hit::Act(mute)));
            }
            match slider.more {
                Some(more) if x >= area.x + area.w - MORE => {
                    Some((spot(2), Hit::Act(Act::Go(more))))
                }
                _ => {
                    let track = track(area, slider);
                    // A click on the name is not a volume of nothing.
                    if !slider.name.is_empty() && x < track.x - 8.0 {
                        return None;
                    }
                    Some((spot(1), Hit::Slide(slider.channel.clone(), level_at(track, x))))
                }
            }
        }
        Row::Heading(_) | Row::Note(_) | Row::Line => None,
    }
}

/// What a click asks of the caller.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Stay,
    /// Opens a page of Windows' settings.
    Open(&'static str),
    /// Windows' own quick settings.
    QuickSettings,
    Dismiss,
}

static RADIOS: Mutex<Option<Radios>> = Mutex::new(None);
static REFUSED: AtomicBool = AtomicBool::new(false);

/// Does `work` on a thread of its own, reads the radios again and tells the
/// panel.
fn away(panel: HWND, work: impl FnOnce() + Send + 'static) {
    let panel = panel.0 as isize;
    std::thread::spawn(move || unsafe {
        let ready = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        work();
        let found = Radios {
            wireless: radios::on(Kind::Wireless),
            bluetooth: radios::on(Kind::Bluetooth),
            devices: radios::connected(),
        };
        *RADIOS.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
        let panel = HWND(panel as *mut c_void);
        let _ = PostMessageW(Some(panel), UPDATE_MESSAGE, WPARAM(0), LPARAM(0));
        if ready {
            CoUninitialize();
        }
    });
}

fn report<T>(what: &str, result: Result<T>) {
    if let Err(error) = result {
        crate::app::log(&format!("{what}: {error}"));
    }
}

pub struct Quick {
    pub fly: Flyout,
    page: Page,
    state: State,
    rows: Vec<Row>,
    /// How far down the page has been wheeled, at 96 DPI.
    scroll: f32,
    hover: Option<Spot>,
    pointer: (f32, f32),
    /// The slider being dragged.
    drag: Option<Channel>,
    /// The height last asked for, in pixels.
    wanted: f32,
}

impl Quick {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            fly: Flyout::new(renderer, w!("Vitrine Quick Settings"))?,
            page: Page::Main,
            state: State::default(),
            rows: Vec::new(),
            scroll: 0.0,
            hover: None,
            pointer: (0.0, 0.0),
            drag: None,
            wanted: 0.0,
        })
    }

    pub fn open(&mut self, centre: i32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.fly.prepare(centre);
        self.page = Page::Main;
        self.scroll = 0.0;
        self.hover = None;
        self.wanted = 0.0;
        REFUSED.store(false, Ordering::Relaxed);
        self.gather();
        self.fly.open = true;
        self.show_rows(renderer, theme)?;
        self.fly.show();
        unsafe { SetTimer(Some(self.fly.glass.hwnd), TIMER, 1000, None) };
        away(self.fly.glass.hwnd, || {});
        Ok(())
    }

    pub fn close(&mut self) -> Result<()> {
        if !self.fly.open {
            return Ok(());
        }
        let _ = unsafe { KillTimer(Some(self.fly.glass.hwnd), TIMER) };
        self.drag = None;
        self.fly.close()
    }

    pub fn dismiss(&mut self) -> Result<()> {
        self.fly.dismiss()?;
        // The flyout is closed by now, so this only stops the timer.
        let _ = unsafe { KillTimer(Some(self.fly.glass.hwnd), TIMER) };
        self.drag = None;
        Ok(())
    }

    /// Reads what the page shows. Lists are read only for the page with them.
    fn gather(&mut self) {
        let state = &mut self.state;
        state.link = network::link();
        state.network = network::name();
        state.output = sound::volume(Flow::Output);
        state.microphone = sound::volume(Flow::Microphone);
        match self.page {
            Page::Network => state.wireless = network::wireless(),
            Page::Sound | Page::Spatial => {
                (state.outputs, state.current) = sound::outputs();
                state.apps = sound::apps();
                state.sonic = sound::sonic();
            }
            Page::Main => {}
        }
        if let Some(radios) = RADIOS.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            state.radios = radios;
        }
        state.refused = REFUSED.load(Ordering::Relaxed);
    }

    /// Lays the page out from what is known and paints it.
    fn show_rows(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.fly.open {
            return Ok(());
        }
        self.rows = rows(self.page, &self.state);
        let s = self.fly.scale;
        let height = lay(&self.rows).1 * s;
        if height != self.wanted {
            self.wanted = height;
            self.fly.fit(WIDTH * s, height, theme)?;
        }
        self.scroll = self.scroll.clamp(0.0, ((height - self.fly.size.1) / s).max(0.0));
        self.render(renderer, theme)
    }

    /// Reads everything again: something may have changed elsewhere.
    pub fn refresh(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.fly.open || self.drag.is_some() {
            return Ok(());
        }
        self.gather();
        self.show_rows(renderer, theme)
    }

    /// From the window's pixels to the page's units.
    fn units(&self, x: f32, y: f32) -> (f32, f32) {
        (x / self.fly.scale, y / self.fly.scale + self.scroll)
    }

    fn at(&self, x: f32, y: f32) -> Option<(Spot, Hit)> {
        let (x, y) = self.units(x, y);
        hit(self.page, &self.rows, x, y)
    }

    fn slide(&mut self, channel: &Channel, level: f32) {
        match channel {
            Channel::Output => {
                let Some(volume) = &mut self.state.output else { return };
                report("volume", sound::set_level(level));
                // Raising the volume is asking to hear it.
                if volume.muted {
                    report("mute", sound::set_muted(Flow::Output, false));
                }
                *volume = Volume { level, muted: false };
            }
            Channel::App(key) => {
                let Some(app) = self.state.apps.iter_mut().find(|app| app.key == *key) else {
                    return;
                };
                report("volume", sound::set_app_level(key, level));
                if app.volume.muted {
                    report("mute", sound::set_app_muted(key, false));
                }
                app.volume = Volume { level, muted: false };
            }
        }
    }

    fn perform(&mut self, act: Act, renderer: &Renderer, theme: &Theme) -> Result<Reply> {
        let panel = self.fly.glass.hwnd;
        match act {
            Act::Go(page) => {
                self.page = page;
                self.scroll = 0.0;
                self.hover = None;
                REFUSED.store(false, Ordering::Relaxed);
                if page == Page::Network {
                    network::scan();
                }
            }
            Act::Radio(kind, on) => {
                // Shown at once; the radio's own answer follows.
                if let Some(radios) = RADIOS.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
                {
                    match kind {
                        Kind::Wireless => radios.wireless = Some(on),
                        Kind::Bluetooth => radios.bluetooth = Some(on),
                    }
                }
                away(panel, move || match radios::set(kind, on) {
                    Ok(true) => {}
                    Ok(false) => crate::app::log("radio: Windows did not allow the change"),
                    Err(error) => crate::app::log(&format!("radio: {error}")),
                });
            }
            Act::MuteMicrophone(muted) => {
                report("microphone", sound::set_muted(Flow::Microphone, muted));
            }
            Act::Mute(Channel::Output, muted) => {
                report("mute", sound::set_muted(Flow::Output, muted));
            }
            Act::Mute(Channel::App(key), muted) => {
                report("mute", sound::set_app_muted(&key, muted));
            }
            Act::Output(id) => report("sound output", sound::set_output(&id)),
            Act::Sonic(on) => away(panel, move || {
                let allowed = sound::set_sonic(on).unwrap_or_else(|error| {
                    crate::app::log(&format!("spatial sound: {error}"));
                    false
                });
                REFUSED.store(!allowed, Ordering::Relaxed);
            }),
            Act::Connect(profile) => {
                if !network::connect(&profile) {
                    crate::app::log("Wi-Fi: Windows did not start the connection");
                }
            }
            Act::Disconnect => network::disconnect(),
            Act::Settings(page) => return Ok(Reply::Open(page)),
            Act::QuickSettings => return Ok(Reply::QuickSettings),
        }
        self.refresh(renderer, theme)?;
        Ok(Reply::Stay)
    }

    pub fn press(&mut self, x: f32, y: f32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if let Some((_, Hit::Slide(channel, level))) = self.at(x, y) {
            unsafe { SetCapture(self.fly.glass.hwnd) };
            self.slide(&channel, level);
            self.drag = Some(channel);
            self.show_rows(renderer, theme)?;
        }
        Ok(())
    }

    pub fn release(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<Reply> {
        if self.drag.take().is_some() {
            let _ = unsafe { ReleaseCapture() };
            return Ok(Reply::Stay);
        }
        match self.at(x, y) {
            Some((_, Hit::Act(act))) => self.perform(act, renderer, theme),
            _ => Ok(Reply::Stay),
        }
    }

    pub fn capture_lost(&mut self) {
        self.drag = None;
    }

    pub fn pointer_moved(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        self.fly.track();
        self.pointer = (x, y);
        self.fly.glass.glow(Some((x, y)), self.fly.scale, theme);
        if let Some(channel) = self.drag.clone() {
            let (x, _) = self.units(x, y);
            let (areas, _) = lay(&self.rows);
            let found = self.rows.iter().zip(areas).find_map(|(row, area)| match row {
                Row::Slider(slider) if slider.channel == channel => Some(track(area, slider)),
                _ => None,
            });
            if let Some(track) = found {
                self.slide(&channel, level_at(track, x));
                self.show_rows(renderer, theme)?;
            }
            return Ok(());
        }
        let hover = self.at(x, y).map(|(spot, _)| spot);
        if hover != self.hover {
            self.hover = hover;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.fly.left();
        self.hover = None;
        self.fly.glass.glow(None, self.fly.scale, theme);
        self.render(renderer, theme)
    }

    /// Over a slider the wheel turns it; elsewhere it scrolls a long page.
    pub fn wheel(&mut self, notches: f32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let over = match self.at(self.pointer.0, self.pointer.1) {
            Some((spot, _)) => match &self.rows[spot.row] {
                Row::Slider(slider) => Some((slider.channel.clone(), slider.volume.level)),
                _ => None,
            },
            None => None,
        };
        match over {
            Some((channel, level)) => {
                self.slide(&channel, (level + notches * 0.02).clamp(0.0, 1.0));
            }
            None => {
                self.scroll -= notches * 48.0;
                // The highlight jumps with its row rather than trailing it.
                self.fly.glass.lens(None, 0.0, theme.hover);
            }
        }
        self.show_rows(renderer, theme)
    }

    pub fn key(&mut self, key: VIRTUAL_KEY, renderer: &Renderer, theme: &Theme) -> Result<Reply> {
        if key != VK_ESCAPE {
            return Ok(Reply::Stay);
        }
        if self.page == Page::Main {
            return Ok(Reply::Dismiss);
        }
        self.perform(Act::Go(self.page.parent()), renderer, theme)
    }

    fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.fly.open {
            return Ok(());
        }
        let s = self.fly.scale;
        let (panel, radius) = (self.fly.panel(), self.fly.radius());
        let fonts = Fonts::new(renderer, s)?;
        let (areas, _) = lay(&self.rows);
        let Self { fly, rows, hover, scroll, .. } = self;
        let lit = hover.and_then(|spot| {
            let row = rows.get(spot.row)?;
            let area = areas.get(spot.row)?;
            let area = Bounds { y: area.y - *scroll, ..*area };
            let area = lit(row, area, spot.part)?;
            Some(Bounds { x: area.x * s, y: area.y * s, w: area.w * s, h: area.h * s })
        });
        fly.glass.lens(lit, 8.0 * s, theme.hover);
        fly.glass.draw(|target| {
            draw_glass(target, panel, radius, theme, s.max(1.0))?;
            let brush = Brush { target, renderer, fonts: &fonts, theme, s };
            for (at, (row, area)) in rows.iter().zip(&areas).enumerate() {
                let area = Bounds { y: area.y - *scroll, ..*area };
                let hovered = hover.filter(|spot| spot.row == at).map(|spot| spot.part);
                brush.row(row, area, hovered)?;
            }
            Ok(())
        })
    }
}

struct Fonts {
    body: IDWriteTextFormat,
    strong: IDWriteTextFormat,
    small: IDWriteTextFormat,
    /// The second line of a row.
    caption: IDWriteTextFormat,
    /// Centred, for tiles and figures.
    label: IDWriteTextFormat,
    detail: IDWriteTextFormat,
    icons: IDWriteTextFormat,
}

impl Fonts {
    fn new(renderer: &Renderer, s: f32) -> Result<Self> {
        let dwrite = &renderer.dwrite;
        let line = |size: f32, weight| -> Result<IDWriteTextFormat> {
            let style = font(dwrite, size * s, weight)?;
            single_line(dwrite, &style)?;
            Ok(style)
        };
        let body = line(13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let strong = line(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        // Wraps, for notes.
        let small = font(dwrite, 12.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
        let label = line(11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let detail = line(12.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let caption = line(11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        unsafe {
            caption.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            body.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            strong.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            small.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            detail.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
        let icons = symbols(dwrite, 16.0 * s)?;
        Ok(Self { body, strong, small, caption, label, detail, icons })
    }
}

/// Black or white, whichever reads on `color`.
fn on(color: D2D1_COLOR_F) -> D2D1_COLOR_F {
    let light = 0.299 * color.r + 0.587 * color.g + 0.114 * color.b > 0.6;
    let value = if light { 0.0 } else { 1.0 };
    D2D1_COLOR_F { r: value, g: value, b: value, a: 1.0 }
}

/// Where the highlight goes for a part of a row. Tiles and the knob of a
/// slider light up by themselves.
fn lit(row: &Row, area: Bounds, part: usize) -> Option<Bounds> {
    let mark = Bounds { w: MARK, ..area };
    let end = Bounds { x: area.x + area.w - MORE, w: MORE, ..area };
    match row {
        Row::Header(..) => Some(if part == 0 { mark } else { end }),
        Row::Footer(_) => Some(end),
        Row::Entry(_) => Some(area),
        Row::Slider(_) => match part {
            0 => Some(mark),
            2 => Some(end),
            _ => None,
        },
        _ => None,
    }
}

/// What it takes to paint a row. Areas are given at 96 DPI.
struct Brush<'a> {
    target: &'a windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    renderer: &'a Renderer,
    fonts: &'a Fonts,
    theme: &'a Theme,
    s: f32,
}

impl Brush<'_> {
    fn scaled(&self, area: Bounds) -> Bounds {
        let s = self.s;
        Bounds { x: area.x * s, y: area.y * s, w: area.w * s, h: area.h * s }
    }

    fn fill(&self, area: Bounds, radius: f32, color: D2D1_COLOR_F) -> Result<()> {
        fill(self.target, self.scaled(area), radius * self.s, color)
    }

    fn text(
        &self,
        value: &str,
        style: &IDWriteTextFormat,
        area: Bounds,
        color: D2D1_COLOR_F,
    ) -> Result<()> {
        text(self.target, value, style, self.scaled(area), color)
    }

    fn glyph(&self, glyph: char, area: Bounds, color: D2D1_COLOR_F) -> Result<()> {
        self.text(&glyph.to_string(), &self.fonts.icons, area, color)
    }

    fn row(&self, row: &Row, area: Bounds, hovered: Option<usize>) -> Result<()> {
        let theme = self.theme;
        let mark = Bounds { w: MARK, ..area };
        let end = Bounds { x: area.x + area.w - MORE, w: MORE, ..area };
        match row {
            Row::Header(title, settings) => {
                self.glyph(BACK, mark, theme.text)?;
                let words =
                    Bounds { x: area.x + MARK + 4.0, w: area.w - MARK - MORE - 4.0, ..area };
                self.text(title, &self.fonts.strong, words, theme.text)?;
                if settings.is_some() {
                    self.glyph(SETTINGS, end, theme.subtle)?;
                }
                Ok(())
            }
            Row::Footer(_) => self.glyph(SETTINGS, end, theme.subtle),
            Row::Heading(title) => {
                let words = Bounds { x: area.x + 8.0, w: area.w - 8.0, ..area };
                self.text(title, &self.fonts.strong, words, theme.subtle)
            }
            Row::Note(note) => {
                let words = Bounds { x: area.x + 8.0, w: area.w - 16.0, ..area };
                self.text(note, &self.fonts.small, words, theme.subtle)
            }
            Row::Line => {
                let line = Bounds { x: area.x + 4.0, y: area.y + 4.0, w: area.w - 8.0, h: 1.0 };
                self.fill(line, 0.0, theme.rim)
            }
            Row::Entry(entry) => {
                if let Some(glyph) = entry.glyph {
                    self.glyph(glyph, mark, theme.text)?;
                }
                let opens = matches!(entry.act, Some(Act::Go(_)));
                let mut right = area.x + area.w - 8.0;
                if opens || entry.checked {
                    let (glyph, color) = if opens {
                        (CHEVRON, theme.subtle)
                    } else {
                        (CHECK, theme.accent)
                    };
                    self.glyph(glyph, end, color)?;
                    right = end.x;
                }
                let left = area.x + if entry.glyph.is_some() { MARK + 4.0 } else { 10.0 };
                if !entry.detail.is_empty() {
                    let dwrite = &self.renderer.dwrite;
                    let width = text_width(dwrite, &entry.detail, &self.fonts.body)? / self.s;
                    let width = width.min((right - left) / 2.0);
                    let detail = Bounds { x: right - width, w: width, ..area };
                    self.text(&entry.detail, &self.fonts.detail, detail, theme.subtle)?;
                    right = detail.x - 8.0;
                }
                let words = Bounds { x: left, w: right - left, ..area };
                if entry.under.is_empty() {
                    return self.text(&entry.label, &self.fonts.body, words, theme.text);
                }
                let top = Bounds { y: words.y + 6.0, h: 19.0, ..words };
                self.text(&entry.label, &self.fonts.body, top, theme.text)?;
                let below = Bounds { y: words.y + 24.0, h: 17.0, ..words };
                self.text(&entry.under, &self.fonts.caption, below, theme.subtle)
            }
            Row::Tiles(found) => {
                for (at, (tile, spot)) in found.iter().zip(tiles(area, found.len())).enumerate() {
                    let back = if tile.on { theme.accent } else { theme.hover };
                    self.fill(spot, 10.0, back)?;
                    if hovered == Some(at) {
                        self.fill(spot, 10.0, theme.hover)?;
                    }
                    let ink = if tile.on { on(theme.accent) } else { theme.text };
                    self.glyph(tile.glyph, Bounds { y: spot.y + 4.0, h: 32.0, ..spot }, ink)?;
                    let words = Bounds {
                        x: spot.x + 6.0,
                        y: spot.y + 36.0,
                        w: spot.w - 12.0,
                        h: 18.0,
                    };
                    self.text(&tile.label, &self.fonts.label, words, ink)?;
                }
                Ok(())
            }
            Row::Slider(slider) => {
                self.glyph(volume_glyph(Some(&slider.volume)), mark, theme.text)?;
                if !slider.name.is_empty() {
                    let name = Bounds { x: area.x + MARK + 4.0, w: NAME - 16.0, ..area };
                    self.text(&slider.name, &self.fonts.body, name, theme.text)?;
                }

                let track = track(area, slider);
                let level = slider.volume.level.clamp(0.0, 1.0);
                let middle = track.y + track.h / 2.0;
                let bar = Bounds { y: middle - 2.0, h: 4.0, ..track };
                self.fill(bar, 2.0, fade(theme.subtle, 0.5))?;
                let color = if slider.volume.muted { theme.subtle } else { theme.accent };
                self.fill(Bounds { w: bar.w * level, ..bar }, 2.0, color)?;
                let knob = if hovered == Some(1) { 16.0 } else { 14.0 };
                let spot = Bounds {
                    x: track.x + track.w * level - knob / 2.0,
                    y: middle - knob / 2.0,
                    w: knob,
                    h: knob,
                };
                self.fill(spot, knob / 2.0, color)?;

                // A little clear of the knob at the far end.
                let figure = Bounds { x: track.x + track.w + 4.0, w: PERCENT, ..area };
                let percent = format!("{}", (level * 100.0).round());
                self.text(&percent, &self.fonts.label, figure, theme.subtle)?;
                if slider.more.is_some() {
                    self.glyph(CHEVRON, end, theme.text)?;
                }
                Ok(())
            }
        }
    }
}

/// The panel is never shown and nothing is ever performed: these would change
/// your sound and network.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::network::Network;
    use crate::testing;

    fn state() -> State {
        let volume = |level| Volume { level, muted: false };
        State {
            link: Link::Wired,
            network: Some("Home".into()),
            output: Some(volume(0.5)),
            microphone: Some(volume(1.0)),
            outputs: vec![
                Device { id: "a".into(), name: "Speakers".into() },
                Device { id: "b".into(), name: "Headset".into() },
            ],
            current: "b".into(),
            apps: vec![AppVolume { key: "p".into(), name: "Player".into(), volume: volume(0.2) }],
            sonic: Some(false),
            radios: Radios {
                wireless: Some(false),
                bluetooth: Some(true),
                devices: vec!["Mouse".into()],
            },
            ..State::default()
        }
    }

    fn acts(rows: &[Row]) -> Vec<Act> {
        rows.iter()
            .flat_map(|row| match row {
                Row::Entry(entry) => entry.act.clone().into_iter().collect(),
                Row::Tiles(found) => found.iter().map(|tile| tile.act.clone()).collect(),
                Row::Footer(act) => vec![act.clone()],
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn the_first_page_offers_what_there_is() {
        let shown = acts(&main_rows(&state()));
        assert!(shown.contains(&Act::Radio(Kind::Wireless, true)));
        assert!(shown.contains(&Act::Radio(Kind::Bluetooth, false)));
        assert!(shown.contains(&Act::MuteMicrophone(true)));
        let tiles = main_rows(&state()).into_iter().find_map(|row| match row {
            Row::Tiles(found) => Some(found),
            _ => None,
        });
        assert_eq!(tiles.unwrap()[1].label, "Mouse");

        // With no radios, microphone or speakers there is still the network.
        let bare = main_rows(&State::default());
        assert!(!bare.iter().any(|row| matches!(row, Row::Tiles(_) | Row::Slider(_))));
        assert_eq!(acts(&bare), [Act::Go(Page::Network), Act::QuickSettings]);
    }

    #[test]
    fn wireless_networks_are_joined_left_or_handed_to_windows() {
        let network = |name: &str, connected, saved: bool| Network {
            name: name.into(),
            signal: 60,
            connected,
            profile: saved.then(|| name.into()),
        };
        let mut state = state();
        state.radios.wireless = Some(true);
        state.wireless = Wireless::Networks(vec![
            network("Mine", true, true),
            network("Saved", false, true),
            network("New", false, false),
        ]);
        let shown = acts(&network_rows(&state));
        assert_eq!(
            shown[..3],
            [
                Act::Disconnect,
                Act::Connect("Saved".into()),
                Act::Settings("ms-settings:network-wifi"),
            ]
        );

        state.wireless = Wireless::Hidden;
        let shown = acts(&network_rows(&state));
        assert_eq!(shown[0], Act::Settings("ms-settings:privacy-location"));
        state.radios.wireless = Some(false);
        assert_eq!(acts(&network_rows(&state))[0], Act::Radio(Kind::Wireless, true));
        // No adapter, nothing to say about wireless.
        state.wireless = Wireless::Absent;
        assert_eq!(acts(&network_rows(&state)).len(), 0);
    }

    #[test]
    fn spatial_sound_is_offered_only_where_it_works() {
        let mut state = state();
        let spatial = Act::Go(Page::Spatial);
        assert!(acts(&sound_rows(&state)).contains(&spatial));
        state.sonic = None;
        assert!(!acts(&sound_rows(&state)).contains(&spatial));

        state.sonic = Some(true);
        let checked: Vec<bool> = spatial_rows(&state)
            .iter()
            .filter_map(|row| match row {
                Row::Entry(entry) => Some(entry.checked),
                _ => None,
            })
            .collect();
        assert_eq!(checked, [false, true]);
        state.refused = true;
        assert!(acts(&spatial_rows(&state))
            .contains(&Act::Settings("ms-settings:sound-defaultoutputproperties")));
    }

    #[test]
    fn a_slider_is_muted_turned_and_opened_by_its_parts() {
        let rows = main_rows(&state());
        let (areas, height) = lay(&rows);
        assert!(height > areas.iter().map(|area| area.h).sum::<f32>());
        let at = rows.iter().position(|row| matches!(row, Row::Slider(_))).unwrap();
        let (area, Row::Slider(slider)) = (areas[at], &rows[at]) else { panic!() };
        let y = area.y + area.h / 2.0;
        let click = |x| hit(Page::Main, &rows, x, y).map(|(_, hit)| hit);

        let mute = Act::Mute(Channel::Output, true);
        assert_eq!(click(area.x + 5.0), Some(Hit::Act(mute)));
        let track = track(area, slider);
        let half = Hit::Slide(Channel::Output, 0.5);
        assert_eq!(click(track.x + track.w / 2.0), Some(half));
        assert_eq!(click(area.x + area.w - 5.0), Some(Hit::Act(Act::Go(Page::Sound))));
        assert_eq!((level_at(track, 0.0), level_at(track, 999.0)), (0.0, 1.0));
    }

    #[test]
    fn the_top_of_a_page_leads_back() {
        for (page, back) in [
            (Page::Network, Page::Main),
            (Page::Sound, Page::Main),
            (Page::Spatial, Page::Sound),
        ] {
            let rows = rows(page, &state());
            let found = hit(page, &rows, PAD + 5.0, PAD + 5.0).map(|(_, hit)| hit);
            assert_eq!(found, Some(Hit::Act(Act::Go(back))));
        }
    }

    #[test]
    fn a_cog_opens_the_settings_behind_a_page() {
        let end = WIDTH - PAD - 5.0;
        let at = |page, y| hit(page, &rows(page, &state()), end, y).map(|(_, hit)| hit);
        let settings = |page| Some(Hit::Act(Act::Settings(page)));
        assert_eq!(at(Page::Sound, PAD + 5.0), settings("ms-settings:sound"));
        assert_eq!(at(Page::Network, PAD + 5.0), settings("ms-settings:network-status"));
        let height = lay(&main_rows(&state())).1;
        assert_eq!(at(Page::Main, height - PAD - 5.0), Some(Hit::Act(Act::QuickSettings)));
    }

    #[test]
    fn a_device_is_named_on_two_lines() {
        let split = split_device("Speakers (2- Maker Headset (USB))");
        assert_eq!(split, ("Speakers", "Maker Headset (USB)"));
        assert_eq!(split_device("Line (Audio - Pro)"), ("Line", "Audio - Pro"));
        assert_eq!(split_device("Headphones"), ("Headphones", ""));
    }

    #[test]
    fn the_symbols_follow_the_volume() {
        let at = |level, muted| volume_glyph(Some(&Volume { level, muted }));
        assert_eq!(at(0.9, true), volume_glyph(None));
        assert_ne!(at(0.1, false), at(0.9, false));
        assert_ne!(link_glyph(Link::Wired), link_glyph(Link::Offline));
    }

    #[test]
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut quick = Quick::new(renderer).unwrap();
        quick.state = state();
        quick.state.radios.wireless = Some(true);
        quick.state.sonic = Some(true);
        quick.state.outputs = vec![
            Device { id: "a".into(), name: "LG ULTRAWIDE (NVIDIA High Definition Audio)".into() },
            Device {
                id: "b".into(),
                name: "Speakers (2- CORSAIR HS65 SURROUND USB Adapter)".into(),
            },
        ];
        let app = |name: &str, level| AppVolume {
            key: name.into(),
            name: name.into(),
            volume: Volume { level, muted: false },
        };
        quick.state.apps = vec![app("Mozilla Firefox", 1.0), app("System sounds", 0.6)];
        quick.state.wireless = Wireless::Networks(vec![
            Network { name: "Home".into(), signal: 90, connected: true, profile: None },
            Network { name: "Neighbour".into(), signal: 40, connected: false, profile: None },
        ]);
        let tint = theme.solid_tint(209);
        for (name, page) in [
            ("quick-main", Page::Main),
            ("quick-network", Page::Network),
            ("quick-sound", Page::Sound),
            ("quick-spatial", Page::Spatial),
        ] {
            quick.page = page;
            let (width, height) = (WIDTH, lay(&rows(page, &quick.state)).1);
            testing::look(name, (width, height), tint, 14.0, || {
                quick.fly.open = true;
                quick.fly.scale = 1.0;
                quick.fly.size = (width, height);
                quick.wanted = height;
                quick.show_rows(renderer, &theme).unwrap();
            });
        }
        quick.fly.open = false;
    }

    #[test]
    fn every_page_is_painted() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let mut quick = Quick::new(renderer).unwrap();
        quick.state = state();
        quick.state.refused = true;
        quick.state.wireless = Wireless::Hidden;
        // Painted, never shown.
        quick.fly.open = true;
        for page in [Page::Main, Page::Network, Page::Sound, Page::Spatial] {
            quick.page = page;
            quick.wanted = 0.0;
            quick.show_rows(renderer, &theme).unwrap();
            quick.pointer_moved(60.0, 60.0, renderer, &theme).unwrap();
        }
        quick.pointer_left(renderer, &theme).unwrap();
        quick.fly.open = false;
    }
}
