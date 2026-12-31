//! What the island holds besides the clock: weather, to-dos, notes and a focus
//! timer. The island owns the window and its shape; this lays out, draws and
//! works the tabs inside it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_ALIASED};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, KillTimer, PostMessageW, SetForegroundWindow, SetTimer, MB_ICONASTERISK,
    WM_APP,
};

use crate::config::{Config, Setting, Units};
use crate::draw::{colored, fade, fill, font, single_line, symbols, text};
use crate::edit::{Editor, Go};
use crate::focus::{Focus, Phase};
use crate::glass::{draw_rim, Bounds, Renderer};
use crate::textbox::Lines;
use crate::theme::Theme;
use crate::weather::{self, Report};
use crate::{clipboard, todo};

/// Posted to the island when a forecast has arrived.
pub const WEATHER_MESSAGE: u32 = WM_APP + 7;
/// Posted to the island when it has lost the keyboard.
pub const DISMISS_MESSAGE: u32 = WM_APP + 8;
pub const FOCUS_TIMER: usize = 10;
pub const SAVE_TIMER: usize = 11;

// Sizes are in units at 96 DPI.
/// The open island.
pub const OPEN: (f32, f32) = (340.0, 478.0);
/// The row of tabs under the clock while the island is pointed at.
pub const TAB_ROW: f32 = 44.0;
/// How far the pages sit below where they are laid out, to clear the header.
const DOWN: f32 = 8.0;
/// The bottom of a page.
const HEIGHT: f32 = 470.0;
/// Room between a box's edge and its words.
const PAD: f32 = 9.0;
/// How long a forecast is good for.
const STALE: Duration = Duration::from_secs(15 * 60);

/// What the island is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Clock,
    /// The clock card, with the tabs under it.
    Card,
    Open,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Weather,
    Tasks,
    Notes,
    Focus,
}

const TABS: [(Tab, &str); 4] = [
    (Tab::Weather, "\u{E753}"),
    (Tab::Tasks, "\u{E9D5}"),
    (Tab::Notes, "\u{E70B}"),
    (Tab::Focus, "\u{E916}"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Task,
    Notes,
    City,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Show(Tab),
    Close,
    Type(Field),
    Check(usize),
    Remove(usize),
    ClearDone,
    Start,
    Reset,
    Skip,
    Work(u32),
    Rest(u32),
    ChangeCity,
    Units,
    Refresh,
}

enum Look {
    Tab { glyph: &'static str, selected: bool },
    Symbol(&'static str),
    Label { words: String, size: f32, strong: bool, faint: bool, centred: bool },
    Value(String),
    /// Faint words over several lines.
    Note(String),
    Emoji { symbol: &'static str, size: f32 },
    Button { label: String, selected: bool },
    Field(Field),
    Check { done: bool },
    Task { words: String, done: bool },
    Bar(f32),
}

struct Control {
    area: Bounds,
    look: Look,
    act: Option<Act>,
    /// Moves with the list and is clipped to it.
    scrolls: bool,
}

#[derive(Default)]
struct Page {
    controls: Vec<Control>,
}

impl Page {
    fn put(&mut self, x: f32, y: f32, w: f32, h: f32, look: Look, act: Option<Act>) {
        self.controls.push(Control { area: Bounds { x, y, w, h }, look, act, scrolls: false });
    }

    fn label(&mut self, x: f32, y: f32, w: f32, h: f32, words: impl Into<String>, size: f32) {
        let words = words.into();
        let look = Look::Label { words, size, strong: false, faint: false, centred: false };
        self.put(x, y, w, h, look, None);
    }

    fn faint(&mut self, x: f32, y: f32, w: f32, words: impl Into<String>) {
        let words = words.into();
        let look = Look::Label { words, size: 12.0, strong: false, faint: true, centred: false };
        self.put(x, y, w, 20.0, look, None);
    }

    fn centred(&mut self, x: f32, y: f32, w: f32, h: f32, words: impl Into<String>, size: f32) {
        let words = words.into();
        let look = Look::Label { words, size, strong: true, faint: false, centred: true };
        self.put(x, y, w, h, look, None);
    }

    fn button(&mut self, x: f32, y: f32, w: f32, label: &str, selected: bool, act: Act) {
        let look = Look::Button { label: label.to_string(), selected };
        self.put(x, y, w, 32.0, look, Some(act));
    }
}

/// The box last drawn, which is what clicks and arrow keys are measured in.
struct Drawn {
    field: Field,
    area: Bounds,
    /// Where the words start, before any scrolling moved them.
    origin: (f32, f32),
    lines: Lines,
}

/// A forecast, and the city and unit it was asked for with.
type Answer = ((String, bool), std::result::Result<Report, String>);

/// Reads a file the panel keeps. `None` means it is there and cannot be read,
/// so it must not be written over.
fn read_kept(path: &Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(words) => Some(words),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(error) => {
            crate::app::log(&format!("cannot read {}: {error}", path.display()));
            None
        }
    }
}

/// Replaces a file whole, so that a crash part way leaves the old one.
fn write_kept(path: &Path, words: &str) {
    let new = path.with_extension("new");
    let written = std::fs::write(&new, words).and_then(|()| std::fs::rename(&new, path));
    if let Err(error) = written {
        crate::app::log(&format!("cannot save {}: {error}", path.display()));
    }
}

fn held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

pub struct Tools {
    /// The island's window.
    owner: HWND,
    enabled: bool,
    view: View,
    tab: Tab,
    typing: Option<Field>,
    scale: f32,
    /// Where the island comes to rest in this view, in window pixels.
    frame: Bounds,
    /// The time shown beside the tabs.
    pub time: String,
    hover: Option<Act>,
    selecting: bool,
    scroll: f32,
    max_scroll: f32,
    /// Scroll to the caret at the next paint.
    follow: bool,
    drawn: Option<Drawn>,
    /// The window that had the keyboard before the panel.
    previous: isize,

    folder: PathBuf,
    tasks: Vec<todo::Item>,
    /// `false` when the file could not be read.
    tasks_kept: bool,
    task: Editor,
    notes: Editor,
    notes_kept: bool,
    unsaved: bool,

    city: String,
    new_city: Editor,
    changing_city: bool,
    units: Units,
    report: Option<Report>,
    trouble: Option<String>,
    tried: Option<Instant>,
    fetching: bool,
    inbox: Arc<Mutex<Option<Answer>>>,

    focus: Focus,
    /// What the timer last painted, to paint only on a change.
    ticked: String,
}

impl Tools {
    pub fn new(owner: HWND, folder: PathBuf) -> Self {
        let tasks = read_kept(&folder.join("todos.txt"));
        let notes = read_kept(&folder.join("notes.txt"));
        Self {
            owner,
            enabled: false,
            view: View::Clock,
            tab: Tab::Tasks,
            typing: None,
            scale: 1.0,
            frame: Bounds { x: 0.0, y: 0.0, w: 1.0, h: 1.0 },
            time: String::new(),
            hover: None,
            selecting: false,
            scroll: 0.0,
            max_scroll: 0.0,
            follow: false,
            drawn: None,
            previous: 0,
            folder,
            tasks_kept: tasks.is_some(),
            tasks: todo::parse(&tasks.unwrap_or_default()),
            task: Editor::default(),
            notes_kept: notes.is_some(),
            notes: Editor::new(notes.unwrap_or_default().replace("\r\n", "\n")),
            unsaved: false,
            city: String::new(),
            new_city: Editor::default(),
            changing_city: false,
            units: Units::Auto,
            report: None,
            trouble: None,
            tried: None,
            fetching: false,
            inbox: Arc::default(),
            focus: Focus::default(),
            ticked: String::new(),
        }
    }

    /// Whether the island is to offer the tabs.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn view(&self) -> View {
        self.view
    }

    /// How long is left, while a focus or break is under way.
    pub fn countdown(&self) -> Option<String> {
        self.focus.under_way().then(|| self.focus.clock(Instant::now()))
    }

    pub fn configure(&mut self, config: &Config) {
        self.enabled = config.island_tabs;
        if self.city != config.weather_city || self.units != config.weather_units {
            self.city = config.weather_city.clone();
            self.units = config.weather_units;
            (self.report, self.trouble, self.tried) = (None, None, None);
        }
        self.focus.work_minutes = config.focus_minutes;
        self.focus.break_minutes = config.break_minutes;
        if !self.enabled && self.view == View::Open {
            self.close();
        }
        self.want_weather();
    }

    /// Where the island will be once it has stopped moving.
    pub fn place(&mut self, frame: Bounds, scale: f32) {
        (self.frame, self.scale) = (frame, scale);
    }

    /// The pointer is on the island, or has left it. An open tab stays.
    pub fn point(&mut self, on: bool) {
        if self.view != View::Open {
            self.view = if on { View::Card } else { View::Clock };
        }
        if !on {
            self.hover = None;
        }
    }

    /// Opens on a tab. It takes the keyboard only if the caller then asks.
    fn open(&mut self, tab: Tab) {
        self.tab = tab;
        (self.scroll, self.max_scroll) = (0.0, 0.0);
        self.follow = true;
        self.changing_city = false;
        self.typing = match tab {
            Tab::Tasks => Some(Field::Task),
            Tab::Notes => Some(Field::Notes),
            Tab::Weather if self.city.is_empty() => Some(Field::City),
            _ => None,
        };
        self.view = View::Open;
        self.hover = None;
        self.want_weather();
    }

    /// Back to the clock, saving what was typed.
    fn close(&mut self) {
        self.flush();
        self.typing = None;
        self.changing_city = false;
        self.selecting = false;
        self.drawn = None;
        self.hover = None;
        self.view = View::Clock;
    }

    /// The island has lost the keyboard to something else. Returns whether that
    /// closed it.
    pub fn dismiss(&mut self) -> bool {
        if self.view != View::Open || unsafe { GetForegroundWindow() } == self.owner {
            return false;
        }
        self.close();
        true
    }

    /// Writes the notes if they have changed.
    pub fn flush(&mut self) {
        let _ = unsafe { KillTimer(Some(self.owner), SAVE_TIMER) };
        if std::mem::take(&mut self.unsaved) && self.notes_kept {
            write_kept(&self.folder.join("notes.txt"), self.notes.text());
        }
    }

    fn save_tasks(&self) {
        if self.tasks_kept {
            write_kept(&self.folder.join("todos.txt"), &todo::write(&self.tasks));
        }
    }

    fn weather_key(&self) -> (String, bool) {
        (self.city.clone(), weather::fahrenheit(self.units))
    }

    /// Fetches the forecast if it is on show and old.
    fn want_weather(&mut self) {
        let shown = self.view == View::Open && self.tab == Tab::Weather;
        let fresh = self.tried.is_some_and(|at| at.elapsed() < STALE);
        if !shown || fresh || self.fetching || self.city.is_empty() {
            return;
        }
        self.fetching = true;
        let key = self.weather_key();
        let inbox = Arc::clone(&self.inbox);
        let window = self.owner.0 as isize;
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let answer = weather::fetch(&key.0, key.1);
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some((key, answer));
            }
            let window = HWND(window as *mut _);
            let _ = unsafe {
                PostMessageW(Some(window), WEATHER_MESSAGE, WPARAM(0), LPARAM(0))
            };
        });
    }

    /// A forecast has arrived. Returns whether there is something to repaint.
    pub fn weather_arrived(&mut self) -> bool {
        let Some((key, answer)) = self.inbox.lock().ok().and_then(|mut slot| slot.take()) else {
            return false;
        };
        self.fetching = false;
        if key != self.weather_key() {
            // The city changed while it was on its way.
            self.want_weather();
        } else {
            self.tried = Some(Instant::now());
            match answer {
                Ok(report) => (self.report, self.trouble) = (Some(report), None),
                Err(trouble) => self.trouble = Some(trouble),
            }
        }
        true
    }

    fn run_timer(&self) {
        let hwnd = Some(self.owner);
        unsafe {
            if self.focus.running() {
                SetTimer(hwnd, FOCUS_TIMER, 200, None);
            } else {
                let _ = KillTimer(hwnd, FOCUS_TIMER);
            }
        }
    }

    /// Returns whether anything on the island changed.
    pub fn timer(&mut self, id: usize) -> bool {
        if id == SAVE_TIMER {
            self.flush();
            return false;
        }
        if id != FOCUS_TIMER {
            return false;
        }
        let now = Instant::now();
        if self.focus.tick(now).is_some() {
            self.run_timer();
            let _ = unsafe { MessageBeep(MB_ICONASTERISK) };
            // Shown without taking the keyboard from what is being typed.
            if self.enabled && self.typing.is_none() {
                self.open(Tab::Focus);
            }
            return true;
        }
        // The time left shows on the island whichever view it is in.
        let seen = self.focus.clock(now);
        if seen == self.ticked {
            return false;
        }
        self.ticked = seen;
        true
    }

    // Layout, in units from the window's top left.

    fn weather_page(&self, page: &mut Page, x: f32, w: f32) {
        if self.city.is_empty() || self.changing_city {
            let note = "Type your city to see its weather. The name is sent to \
                        open-meteo.com, and nothing is sent before that.";
            page.put(x, 52.0, w, 56.0, Look::Note(note.to_string()), None);
            let look = Look::Field(Field::City);
            page.put(x, 116.0, w, 36.0, look, Some(Act::Type(Field::City)));
            page.faint(x, 160.0, w, "Enter to save. Add a state or country after a comma.");
            return;
        }
        let Some(report) = &self.report else {
            let words = match &self.trouble {
                Some(trouble) => trouble.clone(),
                None => "Getting the forecast\u{2026}".to_string(),
            };
            page.put(x, 52.0, w, 60.0, Look::Note(words), None);
            page.button(x, HEIGHT - 48.0, 120.0, "Change city", false, Act::ChangeCity);
            page.button(x + 128.0, HEIGHT - 48.0, 90.0, "Try again", false, Act::Refresh);
            return;
        };
        page.faint(x, 46.0, w, report.place.clone());
        let symbol = weather::symbol(report.code, report.day);
        page.put(x, 72.0, 72.0, 72.0, Look::Emoji { symbol, size: 46.0 }, None);
        let degrees = |value: f64| format!("{:.0}\u{B0}", value.round() + 0.0);
        page.label(x + 88.0, 70.0, w - 88.0, 52.0, degrees(report.temperature), 42.0);
        page.label(x + 88.0, 122.0, w - 88.0, 22.0, weather::describe(report.code), 14.0);
        let unit = if weather::fahrenheit(self.units) { "F" } else { "C" };
        page.faint(x, 152.0, w, format!("Feels like {}{unit}", degrees(report.feels)));
        for (at, day) in report.days.iter().enumerate() {
            let y = 184.0 + at as f32 * 34.0;
            let name = if at == 0 { "Today" } else { day.name };
            page.label(x, y, 80.0, 30.0, name, 13.0);
            let symbol = weather::symbol(day.code, true);
            page.put(x + 92.0, y, 32.0, 30.0, Look::Emoji { symbol, size: 17.0 }, None);
            let range = format!("{}   {}", degrees(day.low), degrees(day.high));
            page.put(x + w - 110.0, y, 110.0, 30.0, Look::Value(range), None);
        }
        if let Some(trouble) = &self.trouble {
            page.faint(x, HEIGHT - 76.0, w, trouble.clone());
        }
        page.button(x, HEIGHT - 48.0, 120.0, "Change city", false, Act::ChangeCity);
        let other = if unit == "F" { "Use \u{B0}C" } else { "Use \u{B0}F" };
        page.button(x + 128.0, HEIGHT - 48.0, 76.0, other, false, Act::Units);
        page.button(x + 212.0, HEIGHT - 48.0, 76.0, "Refresh", false, Act::Refresh);
    }

    fn tasks_page(&self, page: &mut Page, x: f32, w: f32) {
        if !self.tasks_kept {
            let words = "todos.txt could not be read, so it is left alone.";
            page.put(x, 52.0, w, 60.0, Look::Note(words.to_string()), None);
            return;
        }
        page.put(x, 48.0, w, 36.0, Look::Field(Field::Task), Some(Act::Type(Field::Task)));
        if self.tasks.is_empty() {
            page.faint(x, 100.0, w, "Nothing to do.");
        }
        for (at, item) in self.tasks.iter().enumerate() {
            let y = 92.0 + at as f32 * 34.0;
            let first = page.controls.len();
            let row = Look::Task { words: item.text.clone(), done: item.done };
            page.put(x, y, w, 32.0, row, Some(Act::Check(at)));
            let check = Look::Check { done: item.done };
            page.put(x + 4.0, y + 7.0, 18.0, 18.0, check, Some(Act::Check(at)));
            let cross = Look::Symbol("\u{E711}");
            page.put(x + w - 30.0, y + 2.0, 28.0, 28.0, cross, Some(Act::Remove(at)));
            page.controls[first..].iter_mut().for_each(|c| c.scrolls = true);
        }
        if self.tasks.iter().any(|item| item.done) {
            page.button(x, HEIGHT - 44.0, 150.0, "Clear completed", false, Act::ClearDone);
        }
    }

    fn notes_page(&self, page: &mut Page, x: f32, w: f32) {
        if !self.notes_kept {
            let words = "notes.txt could not be read, so it is left alone.";
            page.put(x, 52.0, w, 60.0, Look::Note(words.to_string()), None);
            return;
        }
        let look = Look::Field(Field::Notes);
        page.put(x, 48.0, w, HEIGHT - 64.0, look, Some(Act::Type(Field::Notes)));
    }

    fn focus_page(&self, page: &mut Page, x: f32, w: f32) {
        let now = Instant::now();
        let focus = &self.focus;
        let phase = match focus.phase {
            Phase::Work => "Focus",
            Phase::Break => "Break",
        };
        page.centred(x, 54.0, w, 22.0, phase, 14.0);
        page.centred(x, 80.0, w, 76.0, focus.clock(now), 58.0);
        page.put(x, 166.0, w, 6.0, Look::Bar(focus.progress(now)), None);
        let third = (w - 16.0) / 3.0;
        let start = match (focus.running(), focus.under_way()) {
            (true, _) => "Pause",
            (false, true) => "Resume",
            (false, false) => "Start",
        };
        page.button(x, 190.0, third, start, true, Act::Start);
        page.button(x + third + 8.0, 190.0, third, "Reset", false, Act::Reset);
        page.button(x + (third + 8.0) * 2.0, 190.0, third, "Skip", false, Act::Skip);

        page.faint(x, 244.0, w, "Focus length");
        for (at, minutes) in [15, 25, 50].into_iter().enumerate() {
            let left = x + at as f32 * (third + 8.0);
            let chosen = focus.work_minutes == minutes;
            let label = format!("{minutes} min");
            page.button(left, 268.0, third, &label, chosen, Act::Work(minutes));
        }
        page.faint(x, 312.0, w, "Break length");
        for (at, minutes) in [5, 10, 15].into_iter().enumerate() {
            let left = x + at as f32 * (third + 8.0);
            let chosen = focus.break_minutes == minutes;
            let label = format!("{minutes} min");
            page.button(left, 336.0, third, &label, chosen, Act::Rest(minutes));
        }
        let finished = match focus.finished {
            1 => "1 focus session finished".to_string(),
            n => format!("{n} focus sessions finished"),
        };
        page.faint(x, 390.0, w, finished);
    }

    /// Everything on show, in window pixels.
    fn controls(&self) -> Vec<Control> {
        let mut page = Page::default();
        let s = self.scale;
        let (width, height) = (self.frame.w / s, self.frame.h / s);
        let tab = |page: &mut Page, at: usize, x: f32, y: f32, w: f32| {
            let (tab, glyph) = TABS[at];
            let selected = self.view == View::Open && self.tab == tab;
            page.put(x, y, w, 36.0, Look::Tab { glyph, selected }, Some(Act::Show(tab)));
        };
        match self.view {
            View::Card if self.enabled => {
                let w = (width - 24.0) / TABS.len() as f32;
                for at in 0..TABS.len() {
                    tab(&mut page, at, 12.0 + at as f32 * w, height - TAB_ROW, w);
                }
            }
            View::Open => {
                page.label(18.0, 10.0, 64.0, 32.0, self.time.clone(), 14.0);
                for at in 0..TABS.len() {
                    tab(&mut page, at, 86.0 + at as f32 * 48.0, 8.0, 44.0);
                }
                let cross = Look::Symbol("\u{E711}");
                page.put(width - 40.0, 12.0, 28.0, 28.0, cross, Some(Act::Close));
                let first = page.controls.len();
                let (x, w) = (16.0, width - 32.0);
                match self.tab {
                    Tab::Weather => self.weather_page(&mut page, x, w),
                    Tab::Tasks => self.tasks_page(&mut page, x, w),
                    Tab::Notes => self.notes_page(&mut page, x, w),
                    Tab::Focus => self.focus_page(&mut page, x, w),
                }
                page.controls[first..].iter_mut().for_each(|c| c.area.y += DOWN);
            }
            _ => {}
        }
        for control in &mut page.controls {
            let a = control.area;
            let (x, y) = (self.frame.x + a.x * s, self.frame.y + a.y * s);
            control.area = Bounds { x, y, w: a.w * s, h: a.h * s };
            if control.scrolls {
                control.area.y -= self.scroll;
            }
        }
        page.controls
    }

    /// The part of the window the to-do list scrolls in.
    fn list_view(&self) -> Bounds {
        let s = self.scale;
        let y = self.frame.y + (92.0 + DOWN) * s;
        Bounds { x: self.frame.x, y, w: self.frame.w, h: (HEIGHT - 144.0) * s }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Act> {
        let view = self.list_view();
        self.controls()
            .iter()
            .rev()
            .filter(|c| c.area.contains(x, y) && (!c.scrolls || view.contains(x, y)))
            .find_map(|c| c.act)
    }

    fn editor(&mut self, field: Field) -> &mut Editor {
        match field {
            Field::Task => &mut self.task,
            Field::Notes => &mut self.notes,
            Field::City => &mut self.new_city,
        }
    }

    /// The byte position in the drawn box's text under a point in the window.
    fn position_at(&mut self, x: f32, y: f32) -> Option<(Field, usize)> {
        let drawn = self.drawn.as_ref()?;
        let field = drawn.field;
        let units = drawn.lines.at(x - drawn.origin.0, y - drawn.origin.1);
        Some((field, self.editor(field).byte(units)))
    }

    /// Returns whether there is something to repaint.
    pub fn pointer_moved(&mut self, x: f32, y: f32) -> bool {
        if self.selecting {
            if let Some((field, at)) = self.position_at(x, y) {
                self.editor(field).place(at, true);
                self.follow = true;
                return true;
            }
        }
        let hover = self.hit(x, y);
        std::mem::replace(&mut self.hover, hover) != hover
    }

    /// Returns whether there is something to repaint.
    pub fn press(&mut self, x: f32, y: f32) -> bool {
        let Some(Act::Type(field)) = self.hit(x, y) else { return false };
        self.typing = Some(field);
        let _ = unsafe { SetFocus(Some(self.owner)) };
        if let Some((field, at)) = self.position_at(x, y) {
            self.editor(field).place(at, held(VK_SHIFT));
            self.selecting = true;
            unsafe { SetCapture(self.owner) };
        }
        true
    }

    /// Takes the keyboard for the tab just opened, remembering who had it.
    /// The island must be able to be activated by now.
    pub fn take_keyboard(&mut self) {
        let front = unsafe { GetForegroundWindow() };
        if front != self.owner {
            self.previous = front.0 as isize;
        }
        unsafe {
            let _ = SetForegroundWindow(self.owner);
            let _ = SetFocus(Some(self.owner));
        }
    }

    /// A click. Returns a setting to be saved.
    pub fn release(&mut self, x: f32, y: f32) -> Option<Setting> {
        if std::mem::take(&mut self.selecting) {
            let _ = unsafe { ReleaseCapture() };
            return None;
        }
        let act = self.hit(x, y)?;
        let mut save = None;
        match act {
            Act::Show(tab) if self.view == View::Open && self.tab == tab => {
                self.close();
                self.view = View::Card;
            }
            Act::Show(tab) => {
                self.flush();
                self.open(tab);
            }
            Act::Close => self.close(),
            Act::Type(_) => {}
            Act::Check(at) => {
                if let Some(item) = self.tasks.get_mut(at) {
                    item.done = !item.done;
                    self.save_tasks();
                }
            }
            Act::Remove(at) => {
                if at < self.tasks.len() {
                    self.tasks.remove(at);
                    self.save_tasks();
                }
            }
            Act::ClearDone => {
                self.tasks.retain(|item| !item.done);
                self.scroll = 0.0;
                self.save_tasks();
            }
            Act::Start => {
                self.focus.toggle(Instant::now());
                self.run_timer();
            }
            Act::Reset => {
                self.focus.reset();
                self.run_timer();
            }
            Act::Skip => {
                self.focus.skip();
                self.run_timer();
            }
            Act::Work(minutes) => {
                self.focus.work_minutes = minutes;
                save = Some(Setting::FocusMinutes(minutes));
            }
            Act::Rest(minutes) => {
                self.focus.break_minutes = minutes;
                save = Some(Setting::BreakMinutes(minutes));
            }
            Act::ChangeCity => {
                self.changing_city = true;
                self.new_city = Editor::new(self.city.clone());
                self.new_city.select_all();
                self.typing = Some(Field::City);
            }
            Act::Units => {
                let other = if weather::fahrenheit(self.units) {
                    Units::Celsius
                } else {
                    Units::Fahrenheit
                };
                save = Some(Setting::WeatherUnits(other));
            }
            Act::Refresh => {
                (self.tried, self.trouble) = (None, None);
                self.want_weather();
            }
        }
        self.hover = self.hit(x, y);
        save
    }

    /// Something else took the mouse in the middle of a selection.
    pub fn capture_lost(&mut self) {
        self.selecting = false;
    }

    /// Notes are written a moment after the typing stops.
    fn edited(&mut self, field: Field) {
        self.follow = true;
        if field == Field::Notes {
            self.unsaved = true;
            unsafe { SetTimer(Some(self.owner), SAVE_TIMER, 800, None) };
        }
    }

    /// Where the caret goes for Up, Down, Home and End, which follow the lines
    /// as they are wrapped on screen.
    fn vertical(&mut self, key: VIRTUAL_KEY) -> Option<usize> {
        let drawn = self.drawn.as_ref()?;
        let field = drawn.field;
        let caret = match field {
            Field::Task => &self.task,
            Field::Notes => &self.notes,
            Field::City => &self.new_city,
        };
        let spot = drawn.lines.caret(caret.units(caret.caret()));
        let middle = spot.y + spot.h / 2.0;
        let units = match key {
            VK_HOME => drawn.lines.at(0.0, middle),
            VK_END => drawn.lines.at(1.0e6, middle),
            VK_UP if middle - spot.h < 0.0 => 0,
            VK_UP => drawn.lines.at(spot.x, middle - spot.h),
            _ if middle + spot.h > drawn.lines.height() => u32::MAX,
            _ => drawn.lines.at(spot.x, middle + spot.h),
        };
        Some(self.editor(field).byte(units))
    }

    /// Returns whether there is something to repaint.
    pub fn key(&mut self, key: VIRTUAL_KEY) -> bool {
        if self.view != View::Open {
            return false;
        }
        if key == VK_ESCAPE {
            if std::mem::take(&mut self.changing_city) {
                self.typing = None;
            } else {
                self.close();
                if self.previous != 0 {
                    let _ = unsafe { SetForegroundWindow(HWND(self.previous as *mut _)) };
                }
            }
            return true;
        }
        let Some(field) = self.typing else { return false };
        // AltGr reads as Ctrl with Alt, and types a letter: not a shortcut.
        let ctrl = held(VK_CONTROL) && !held(VK_MENU);
        let shift = held(VK_SHIFT);
        let owner = self.owner;
        match key {
            VK_LEFT => self.editor(field).go(if ctrl { Go::WordLeft } else { Go::Left }, shift),
            VK_RIGHT => self.editor(field).go(if ctrl { Go::WordRight } else { Go::Right }, shift),
            VK_HOME if ctrl => self.editor(field).go(Go::Start, shift),
            VK_END if ctrl => self.editor(field).go(Go::End, shift),
            VK_HOME | VK_END | VK_UP | VK_DOWN => {
                if let Some(at) = self.vertical(key) {
                    self.editor(field).place(at, shift);
                }
            }
            VK_DELETE => {
                self.editor(field).delete(ctrl);
                self.edited(field);
            }
            VIRTUAL_KEY(letter) if ctrl => match char::from(letter as u8) {
                'A' => self.editor(field).select_all(),
                'C' | 'X' => {
                    let words = self.editor(field).selected().to_string();
                    if !words.is_empty() && clipboard::set(owner, &words).is_ok() && letter == 0x58
                    {
                        self.editor(field).cut();
                        self.edited(field);
                    }
                }
                'V' => {
                    if let Some(mut words) = clipboard::get(owner) {
                        if field != Field::Notes {
                            words = words.trim().replace('\n', " ");
                        }
                        self.editor(field).insert(&words);
                        self.edited(field);
                    }
                }
                'Z' => {
                    self.editor(field).undo();
                    self.edited(field);
                }
                _ => return false,
            },
            _ => return false,
        }
        self.follow = true;
        true
    }

    /// A UTF-16 unit typed. Returns a setting to be saved.
    pub fn character(&mut self, unit: u16) -> Option<Setting> {
        let field = self.typing?;
        let mut save = None;
        match unit {
            0x08 => self.editor(field).backspace(false),
            // Ctrl+Backspace.
            0x7f => self.editor(field).backspace(true),
            0x0d => match field {
                Field::Notes => self.notes.insert("\n"),
                Field::Task => {
                    let words = self.task.text().trim().to_string();
                    if !words.is_empty() {
                        self.tasks.push(todo::Item { done: false, text: words });
                        self.task.take();
                        self.save_tasks();
                        // Down to where the new one is.
                        self.scroll = f32::MAX;
                    }
                }
                Field::City => {
                    let city = self.new_city.text().trim().to_string();
                    if !city.is_empty() {
                        self.changing_city = false;
                        self.typing = None;
                        save = Some(Setting::WeatherCity(city));
                    }
                }
            },
            0..0x20 => return None,
            _ => self.editor(field).unit(unit),
        }
        self.edited(field);
        save
    }

    /// Returns whether there is something to repaint.
    pub fn wheel(&mut self, notches: f32) -> bool {
        let scroll = (self.scroll - notches * 48.0 * self.scale).clamp(0.0, self.max_scroll);
        if scroll == self.scroll {
            return false;
        }
        self.scroll = scroll;
        self.follow = false;
        true
    }

    /// Lays out the box on show and moves it to keep the caret in sight.
    fn lay_out(&mut self, renderer: &Renderer, controls: &[Control]) -> Result<Option<Drawn>> {
        let Some((field, area)) = controls.iter().find_map(|c| match c.look {
            Look::Field(field) => Some((field, c.area)),
            _ => None,
        }) else {
            return Ok(None);
        };
        let s = self.scale;
        let wrap = field == Field::Notes;
        let pad = PAD * s;
        let room = (area.w - pad * 2.0, area.h - pad * 2.0);
        let editor = match field {
            Field::Task => &self.task,
            Field::Notes => &self.notes,
            Field::City => &self.new_city,
        };
        let width = if wrap { room.0 } else { 100_000.0 };
        let lines = Lines::new(&renderer.dwrite, editor.text(), 14.0 * s, width, wrap)?;
        let caret = lines.caret(editor.units(editor.caret()));
        let origin = if wrap {
            let max = (lines.height() - room.1).max(0.0);
            self.max_scroll = max;
            if self.follow {
                self.scroll = self.scroll.max(caret.y + caret.h - room.1).min(caret.y);
            }
            self.scroll = self.scroll.clamp(0.0, max);
            (area.x + pad, area.y + pad - self.scroll)
        } else {
            let left = (caret.x - room.0 + s).max(0.0);
            (area.x + pad - left, area.y + (area.h - caret.h) / 2.0)
        };
        Ok(Some(Drawn { field, area, origin, lines }))
    }

    /// Draws the view's controls with `paint`, which receives what draws them.
    /// Laying out comes first, since it may move the scroll.
    pub fn draw(
        &mut self,
        theme: &Theme,
        renderer: &Renderer,
        paint: impl FnOnce(&dyn Fn(&ID2D1RenderTarget) -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        if self.view == View::Open && self.tab == Tab::Tasks {
            let rows = self.tasks.len() as f32 * 34.0 * self.scale;
            self.max_scroll = (rows - self.list_view().h).max(0.0);
            self.scroll = self.scroll.clamp(0.0, self.max_scroll);
        }
        let controls = self.controls();
        let drawn = self.lay_out(renderer, &controls)?;
        // Laying out may have moved the scroll, which the boxes do not.
        self.follow = false;

        let view = self.list_view();
        let painted = paint(&|target| {
            let brush = Paint { tools: self, target, renderer, theme, drawn: drawn.as_ref() };
            for control in controls.iter().filter(|c| !c.scrolls) {
                brush.control(control)?;
            }
            unsafe { target.PushAxisAlignedClip(&view.rect(), D2D1_ANTIALIAS_MODE_ALIASED) };
            let list = controls.iter().filter(|c| c.scrolls).try_for_each(|c| brush.control(c));
            // Popped even after a failure, or the next paint fails too.
            unsafe { target.PopAxisAlignedClip() };
            list
        });
        self.drawn = drawn;
        painted
    }
}

/// What every control is drawn with.
struct Paint<'a> {
    tools: &'a Tools,
    target: &'a ID2D1RenderTarget,
    renderer: &'a Renderer,
    theme: &'a Theme,
    drawn: Option<&'a Drawn>,
}

impl Paint<'_> {
    fn words(
        &self,
        value: &str,
        area: Bounds,
        size: f32,
        strong: bool,
        alignment: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
        color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) -> Result<()> {
        let weight =
            if strong { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let style = font(&self.renderer.dwrite, size * self.tools.scale, weight)?;
        single_line(&self.renderer.dwrite, &style)?;
        unsafe { style.SetTextAlignment(alignment)? };
        text(self.target, value, &style, area, color)
    }

    fn control(&self, control: &Control) -> Result<()> {
        let Self { tools, target, renderer, theme, drawn } = *self;
        let s = tools.scale;
        let area = control.area;
        let hovered = control.act.is_some() && control.act == tools.hover;
        match &control.look {
            Look::Tab { glyph, selected } => {
                if *selected || hovered {
                    fill(target, area, 10.0 * s, theme.hover)?;
                }
                let style = symbols(&renderer.dwrite, 18.0 * s)?;
                let color = if *selected { theme.accent } else { theme.text };
                text(target, glyph, &style, area, color)
            }
            Look::Symbol(glyph) => {
                // A row's cross shows only while the row is pointed at.
                if let Some(Act::Remove(at)) = control.act {
                    if tools.hover != Some(Act::Check(at)) && tools.hover != control.act {
                        return Ok(());
                    }
                }
                if hovered {
                    fill(target, area, 7.0 * s, theme.hover)?;
                }
                let style = symbols(&renderer.dwrite, 11.0 * s)?;
                text(target, glyph, &style, area, theme.subtle)
            }
            Look::Label { words, size, strong, faint, centred } => {
                let alignment = if *centred {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                };
                let color = if *faint { theme.subtle } else { theme.text };
                self.words(words, area, *size, *strong, alignment, color)
            }
            Look::Value(words) => {
                let alignment = DWRITE_TEXT_ALIGNMENT_TRAILING;
                self.words(words, area, 13.0, false, alignment, theme.text)
            }
            Look::Note(words) => {
                let lines = Lines::new(&renderer.dwrite, words, 12.0 * s, area.w, true)?;
                lines.draw(target, (area.x, area.y), theme.subtle, None)
            }
            Look::Emoji { symbol, size } => {
                let style = font(&renderer.dwrite, size * s, DWRITE_FONT_WEIGHT_NORMAL)?;
                colored(target, symbol, &style, area, theme.text)
            }
            Look::Button { label, selected } => {
                let base = if *selected { theme.accent } else { fade(theme.hover, 0.8) };
                fill(target, area, 8.0 * s, base)?;
                if hovered {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                // What reads on top of the accent.
                let light = 0.299 * theme.accent.r
                    + 0.587 * theme.accent.g
                    + 0.114 * theme.accent.b
                    > 0.6;
                let mut color = theme.text;
                if *selected {
                    let shade = if light { 0.08 } else { 1.0 };
                    color.r = shade;
                    color.g = shade;
                    color.b = shade;
                    color.a = 1.0;
                }
                let alignment = DWRITE_TEXT_ALIGNMENT_CENTER;
                self.words(label, area, 13.0, false, alignment, color)
            }
            Look::Field(field) => {
                fill(target, area, 8.0 * s, fade(theme.hover, 0.7))?;
                let focused = tools.typing == Some(*field);
                if focused {
                    draw_rim(target, area, 8.0 * s, fade(theme.accent, 0.8), s)?;
                }
                let Some(drawn) = drawn else { return Ok(()) };
                let editor = match field {
                    Field::Task => &tools.task,
                    Field::Notes => &tools.notes,
                    Field::City => &tools.new_city,
                };
                let pad = PAD * s;
                let inner = Bounds {
                    x: drawn.area.x + pad - s,
                    y: drawn.area.y + s,
                    w: drawn.area.w - pad * 2.0 + 2.0 * s,
                    h: drawn.area.h - 2.0 * s,
                };
                unsafe {
                    target.PushAxisAlignedClip(&inner.rect(), D2D1_ANTIALIAS_MODE_ALIASED);
                }
                let written = (|| {
                    if editor.text().is_empty() {
                        let hint = match field {
                            Field::Task => "Add a task, then press Enter",
                            Field::Notes => "Write anything",
                            Field::City => "City",
                        };
                        let lines =
                            Lines::new(&renderer.dwrite, hint, 14.0 * s, inner.w, false)?;
                        lines.draw(target, drawn.origin, fade(theme.subtle, 0.6), None)?;
                    }
                    let (start, end) = editor.selection();
                    let marked = (editor.units(start), editor.units(end));
                    let mark = Some((marked, fade(theme.accent, 0.4)));
                    drawn.lines.draw(target, drawn.origin, theme.text, mark)?;
                    if focused {
                        let caret = drawn.lines.caret(editor.units(editor.caret()));
                        let caret = Bounds {
                            x: drawn.origin.0 + caret.x,
                            y: drawn.origin.1 + caret.y,
                            w: (1.5 * s).max(1.0),
                            h: caret.h,
                        };
                        fill(target, caret, 0.0, theme.text)?;
                    }
                    Ok::<_, windows::core::Error>(())
                })();
                unsafe { target.PopAxisAlignedClip() };
                written
            }
            Look::Check { done } => {
                if *done {
                    fill(target, area, 5.0 * s, theme.accent)?;
                    let style = symbols(&renderer.dwrite, 11.0 * s)?;
                    text(target, "\u{E73E}", &style, area, theme.text)
                } else {
                    draw_rim(target, area, 5.0 * s, theme.subtle, 1.5 * s)
                }
            }
            Look::Task { words, done } => {
                let row = match control.act {
                    Some(Act::Check(at)) => {
                        tools.hover == control.act || tools.hover == Some(Act::Remove(at))
                    }
                    _ => false,
                };
                if row {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                let inside = Bounds { x: area.x + 32.0 * s, w: area.w - 66.0 * s, ..area };
                let color = if *done { fade(theme.subtle, 0.6) } else { theme.text };
                self.words(words, inside, 13.0, false, DWRITE_TEXT_ALIGNMENT_LEADING, color)
            }
            Look::Bar(done) => {
                fill(target, area, area.h / 2.0, fade(theme.subtle, 0.3))?;
                let part = Bounds { w: area.w * done.clamp(0.0, 1.0), ..area };
                fill(target, part, area.h / 2.0, theme.accent)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Folder};
    use crate::weather::Day;

    /// The tabs where the island would have them at 96 DPI, over `folder`.
    fn tools_with(folder: &Folder, config: &Config) -> Tools {
        let mut tools = Tools::new(HWND::default(), folder.path().to_path_buf());
        tools.configure(config);
        tools.place(Bounds { x: 0.0, y: 0.0, w: OPEN.0, h: OPEN.1 }, 1.0);
        tools
    }

    fn tools(folder: &Folder) -> Tools {
        tools_with(folder, &Config::default())
    }

    /// The middle of the first control that does `act`.
    fn spot(tools: &Tools, act: Act) -> (f32, f32) {
        let control = tools.controls().into_iter().find(|c| c.act == Some(act));
        let area = control.expect("a control for it").area;
        (area.x + area.w / 2.0, area.y + area.h / 2.0)
    }

    fn click(tools: &mut Tools, act: Act) -> Option<Setting> {
        let (x, y) = spot(tools, act);
        tools.release(x, y)
    }

    fn type_in(tools: &mut Tools, words: &str) -> Option<Setting> {
        let mut save = None;
        for unit in words.encode_utf16() {
            save = tools.character(unit).or(save);
        }
        save
    }

    fn kept(folder: &Folder, name: &str) -> String {
        std::fs::read_to_string(folder.path().join(name)).unwrap_or_default()
    }

    fn report() -> Report {
        Report {
            place: "Lima".into(),
            temperature: 21.4,
            feels: 20.6,
            code: 2,
            day: true,
            days: vec![Day { name: "Mon", code: 2, high: 23.0, low: 17.0 }],
        }
    }

    #[test]
    fn pointing_shows_the_tabs_and_clicking_opens_and_closes_them() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        assert!(tools.view() == View::Clock && tools.controls().is_empty());

        tools.point(true);
        assert!(tools.view() == View::Card);
        assert_eq!(tools.controls().len(), TABS.len());

        click(&mut tools, Act::Show(Tab::Tasks));
        assert!(tools.view() == View::Open);
        // An open tab stays when the pointer leaves.
        tools.point(false);
        assert!(tools.view() == View::Open);

        click(&mut tools, Act::Show(Tab::Tasks));
        assert!(tools.view() == View::Card);
        click(&mut tools, Act::Show(Tab::Notes));
        click(&mut tools, Act::Close);
        assert!(tools.view() == View::Clock);
    }

    #[test]
    fn switching_the_tabs_off_closes_them() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Focus);
        tools.configure(&Config { island_tabs: false, ..Config::default() });
        assert!(!tools.enabled() && tools.view() == View::Clock);
        tools.point(true);
        assert!(tools.controls().is_empty());
    }

    #[test]
    fn tasks_are_added_ticked_and_removed_and_kept() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Tasks);

        type_in(&mut tools, "milk\r eggs \r   \r");
        assert_eq!(kept(&folder, "todos.txt"), "[ ] milk\n[ ] eggs\n");
        // Adding asks for the end of the list; painting, not done here, would
        // bring that back within it.
        tools.scroll = 0.0;

        click(&mut tools, Act::Check(0));
        assert_eq!(kept(&folder, "todos.txt"), "[x] milk\n[ ] eggs\n");
        click(&mut tools, Act::ClearDone);
        assert_eq!(kept(&folder, "todos.txt"), "[ ] eggs\n");
        click(&mut tools, Act::Remove(0));
        assert_eq!(kept(&folder, "todos.txt"), "");
    }

    #[test]
    fn what_was_kept_is_read_back() {
        let folder = Folder::new();
        folder.file("todos.txt", "[x] done\n[ ] not yet\n");
        folder.file("notes.txt", "one\r\ntwo");
        let tools = tools(&folder);
        assert_eq!(tools.tasks.len(), 2);
        assert_eq!(tools.notes.text(), "one\ntwo");
    }

    #[test]
    fn notes_are_written_after_a_pause_and_on_closing() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Notes);

        type_in(&mut tools, "a\rbc\u{8}");
        assert_eq!(kept(&folder, "notes.txt"), "");
        assert!(!tools.timer(SAVE_TIMER));
        assert_eq!(kept(&folder, "notes.txt"), "a\nb");

        type_in(&mut tools, " more words\u{7f}");
        assert!(tools.key(VK_ESCAPE));
        assert!(tools.view() == View::Clock);
        assert_eq!(kept(&folder, "notes.txt"), "a\nb more ");
    }

    #[test]
    fn other_control_characters_are_ignored() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Notes);
        type_in(&mut tools, "\u{1}\u{9}\u{1b}x");
        assert_eq!(tools.notes.text(), "x");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_written_over() {
        let folder = Folder::new();
        // A folder by that name cannot be read as a file.
        std::fs::create_dir(folder.path().join("todos.txt")).unwrap();
        std::fs::create_dir(folder.path().join("notes.txt")).unwrap();
        let mut tools = tools(&folder);
        assert!(!tools.tasks_kept && !tools.notes_kept);

        tools.open(Tab::Tasks);
        type_in(&mut tools, "lost\r");
        tools.open(Tab::Notes);
        type_in(&mut tools, "lost");
        tools.flush();
        assert!(folder.path().join("todos.txt").is_dir());
        assert!(folder.path().join("notes.txt").is_dir());
    }

    #[test]
    fn the_focus_timer_is_started_and_set() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Focus);
        assert_eq!(tools.countdown(), None);

        click(&mut tools, Act::Start);
        assert_eq!(tools.countdown().as_deref(), Some("25:00"));
        click(&mut tools, Act::Reset);
        assert_eq!(tools.countdown(), None);
        click(&mut tools, Act::Start);
        click(&mut tools, Act::Skip);
        assert!(tools.focus.phase == Phase::Break && tools.countdown().is_none());

        assert_eq!(click(&mut tools, Act::Work(50)), Some(Setting::FocusMinutes(50)));
        assert_eq!(click(&mut tools, Act::Rest(10)), Some(Setting::BreakMinutes(10)));
        assert_eq!((tools.focus.work_minutes, tools.focus.break_minutes), (50, 10));
    }

    #[test]
    fn a_city_is_asked_for_and_saved() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Weather);
        assert!(tools.typing == Some(Field::City));
        assert_eq!(type_in(&mut tools, "  \r"), None);
        assert_eq!(type_in(&mut tools, "Lima\r"), Some(Setting::WeatherCity("Lima".into())));
        assert!(tools.typing.is_none() && !tools.fetching);
    }

    #[test]
    fn a_forecast_offers_the_other_unit_and_a_change_of_city() {
        let folder = Folder::new();
        let config = Config {
            weather_city: "Lima".into(),
            weather_units: Units::Celsius,
            ..Config::default()
        };
        let mut tools = tools_with(&folder, &config);
        // Just asked, so opening the tab does not go to the network.
        tools.tried = Some(Instant::now());
        tools.report = Some(report());
        tools.open(Tab::Weather);
        assert!(!tools.fetching);

        let other = Some(Setting::WeatherUnits(Units::Fahrenheit));
        assert_eq!(click(&mut tools, Act::Units), other);
        click(&mut tools, Act::ChangeCity);
        assert_eq!(tools.new_city.selected(), "Lima");
        // Escape gives up on the change without closing the tab.
        assert!(tools.key(VK_ESCAPE));
        assert!(!tools.changing_city && tools.view() == View::Open);
    }

    #[test]
    fn a_forecast_for_another_city_is_not_shown() {
        let folder = Folder::new();
        let config = Config {
            weather_city: "Lima".into(),
            weather_units: Units::Celsius,
            ..Config::default()
        };
        let mut tools = tools_with(&folder, &config);
        assert!(!tools.weather_arrived());

        let arrive = |tools: &Tools, city: &str, answer| {
            *tools.inbox.lock().unwrap() = Some(((city.to_string(), false), answer));
        };
        arrive(&tools, "Quito", Ok(report()));
        assert!(tools.weather_arrived() && tools.report.is_none());
        arrive(&tools, "Lima", Ok(report()));
        assert!(tools.weather_arrived() && tools.report == Some(report()));
        arrive(&tools, "Lima", Err("no network".into()));
        assert!(tools.weather_arrived());
        // The last forecast stays, with the reason it was not renewed.
        assert!(tools.report.is_some() && tools.trouble.as_deref() == Some("no network"));

        // Another city forgets what was known.
        tools.configure(&Config { weather_city: "Quito".into(), ..config });
        assert!(tools.report.is_none() && tools.trouble.is_none() && tools.tried.is_none());
    }

    #[test]
    fn losing_the_keyboard_closes_an_open_tab_only() {
        let folder = Folder::new();
        // A window that certainly does not have the keyboard.
        let mut tools = Tools::new(HWND(std::ptr::dangling_mut()), folder.path().to_path_buf());
        tools.configure(&Config::default());
        assert!(!tools.dismiss());
        tools.open(Tab::Notes);
        assert!(tools.dismiss() && tools.view() == View::Clock);
    }

    #[test]
    fn the_wheel_stops_at_both_ends() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.max_scroll = 100.0;
        assert!(tools.wheel(-1.0));
        assert_eq!(tools.scroll, 48.0);
        assert!(tools.wheel(-10.0) && tools.scroll == 100.0);
        assert!(tools.wheel(10.0) && tools.scroll == 0.0);
        assert!(!tools.wheel(1.0));
    }

    #[test]
    fn only_a_new_hover_asks_for_a_repaint() {
        let folder = Folder::new();
        let mut tools = tools(&folder);
        tools.open(Tab::Focus);
        let (x, y) = spot(&tools, Act::Start);
        assert!(tools.pointer_moved(x, y));
        assert!(!tools.pointer_moved(x + 1.0, y));
        assert!(tools.pointer_moved(0.0, 0.0));
    }

    #[test]
    fn every_tab_paints_and_a_click_places_the_caret() {
        let folder = Folder::new();
        folder.file("todos.txt", "[x] done\n[ ] not yet\n");
        folder.file("notes.txt", "hello");
        let renderer = testing::renderer();
        let theme = crate::theme::current(&Config::default());
        let canvas = testing::canvas(&renderer.wic, 340, 478);

        let mut tools = tools(&folder);
        tools.report = Some(report());
        tools.point(true);
        tools.draw(&theme, renderer, |paint| paint(&canvas)).unwrap();
        for tab in [Tab::Tasks, Tab::Focus, Tab::Weather, Tab::Notes] {
            tools.open(tab);
            tools.draw(&theme, renderer, |paint| paint(&canvas)).unwrap();
        }

        // Before the first letter of the notes.
        let field = tools.controls().into_iter().find(|c| c.act == Some(Act::Type(Field::Notes)));
        let area = field.unwrap().area;
        assert!(tools.press(area.x + PAD, area.y + PAD + 4.0));
        assert_eq!(tools.notes.caret(), 0);
        tools.pointer_moved(area.x + area.w - 1.0, area.y + PAD + 4.0);
        assert_eq!(tools.notes.selected(), "hello");
        assert_eq!(tools.release(area.x, area.y), None);
        assert!(!tools.selecting);

        assert!(tools.key(VK_HOME));
        assert_eq!(tools.notes.caret(), 0);
        assert!(tools.key(VK_END));
        assert_eq!(tools.notes.caret(), 5);
        unsafe { canvas.EndDraw(None, None) }.unwrap();
    }
}
