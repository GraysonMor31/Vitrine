//! Typing into the boxes.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME,
    VK_LEFT, VK_MENU, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, SetTimer};

use crate::clipboard;
use crate::config::Setting;
use crate::edit::{Editor, Go};
use crate::todo;

use super::{Field, Tools, View, SAVE_TIMER};

pub(super) fn held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

impl Tools {
    pub(super) fn editor(&mut self, field: Field) -> &mut Editor {
        match field {
            Field::Task => &mut self.task,
            Field::Notes => &mut self.notes,
            Field::City => &mut self.new_city,
        }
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
}
