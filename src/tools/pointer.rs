//! Pointing, clicking, selecting and scrolling.

use std::time::Instant;

use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};

use crate::config::{Setting, Units};
use crate::edit::Editor;
use crate::weather;

use super::keys::held;
use super::{Act, Field, Tools, View};

impl Tools {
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
}
