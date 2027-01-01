//! What the island holds besides the clock: weather, to-dos, notes and a focus
//! timer. The island owns the window and its shape; this lays out, draws and
//! works the tabs inside it.

mod keys;
mod pages;
mod paint;
mod pointer;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, KillTimer, PostMessageW, SetTimer, MB_ICONASTERISK, WM_APP,
};

use crate::config::{Config, Units};
use crate::edit::Editor;
use crate::focus::Focus;
use crate::glass::Bounds;
use crate::weather::{self, Report};
use crate::todo;

use paint::Drawn;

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
}
