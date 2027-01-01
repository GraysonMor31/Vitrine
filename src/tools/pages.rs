//! What is on each view, as boxes to be drawn and clicked.

use std::time::Instant;

use crate::focus::Phase;
use crate::glass::Bounds;
use crate::weather;

use super::{Act, Field, Tab, Tools, View, DOWN, HEIGHT, TABS, TAB_ROW};

pub(super) enum Look {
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

pub(super) struct Control {
    pub(super) area: Bounds,
    pub(super) look: Look,
    pub(super) act: Option<Act>,
    /// Moves with the list and is clipped to it.
    pub(super) scrolls: bool,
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

impl Tools {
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
    pub(super) fn controls(&self) -> Vec<Control> {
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
    pub(super) fn list_view(&self) -> Bounds {
        let s = self.scale;
        let y = self.frame.y + (92.0 + DOWN) * s;
        Bounds { x: self.frame.x, y, w: self.frame.w, h: (HEIGHT - 144.0) * s }
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<Act> {
        let view = self.list_view();
        self.controls()
            .iter()
            .rev()
            .filter(|c| c.area.contains(x, y) && (!c.scrolls || view.contains(x, y)))
            .find_map(|c| c.act)
    }
}
