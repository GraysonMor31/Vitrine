//! Vitrine's own right-click menu, drawn on glass like the rest.
//!
//! [`show`] works like `TrackPopupMenu`: it runs its own message loop until
//! something is chosen or the menu is dismissed. The menu windows never take
//! focus, so whoever opened it keeps the keyboard; the mouse is captured, so a
//! click anywhere else closes it.

use std::time::{Duration, Instant};

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, KillTimer,
    PostQuitMessage, SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage, MSG,
    SW_SHOWNOACTIVATE, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

use crate::draw::{fade, fill, font, single_line, symbols, text, text_width};
use crate::glass::{draw_glass, Bounds, Glass, Renderer};
use crate::layout::{place_menu, place_submenu, MenuLayout};
use crate::theme::Theme;

pub const SETTINGS: usize = 1;
pub const QUIT: usize = 3;
pub const TASKBAR: usize = 4;
pub const NEW_WINDOW: usize = 5;
pub const CLOSE_WINDOWS: usize = 6;
pub const PIN: usize = 7;
pub const UNPIN: usize = 8;
pub const NEW_GROUP: usize = 9;
pub const REMOVE_FROM_GROUP: usize = 10;
pub const RENAME_GROUP: usize = 11;
pub const DELETE_GROUP: usize = 12;
pub const RUN_AS_ADMIN: usize = 13;
pub const UNINSTALL: usize = 14;
pub const END_TASK: usize = 15;
pub const RESET_ORDER: usize = 16;
/// Plus the group's position in the list.
pub const GROUP: usize = 100;

pub enum MenuItem {
    Entry { id: usize, label: String, checked: bool },
    Submenu { label: String, items: Vec<MenuItem> },
    Separator,
}

impl MenuItem {
    pub fn entry(id: usize, label: &str) -> Self {
        Self::checked(id, label, false)
    }

    pub fn checked(id: usize, label: &str, checked: bool) -> Self {
        Self::Entry { id, label: label.to_string(), checked }
    }

    fn label(&self) -> &str {
        match self {
            Self::Entry { label, .. } | Self::Submenu { label, .. } => label,
            Self::Separator => "",
        }
    }
}

/// The symbol before an entry, so that it can be found without reading them all.
fn symbol(item: &MenuItem) -> Option<&'static str> {
    let id = match item {
        MenuItem::Entry { checked: true, .. } => return Some("\u{E73E}"),
        MenuItem::Entry { id, .. } => *id,
        MenuItem::Submenu { .. } => return Some("\u{E8B7}"),
        MenuItem::Separator => return None,
    };
    Some(match id {
        SETTINGS => "\u{E713}",
        QUIT => "\u{E7E8}",
        NEW_WINDOW => "\u{E8A7}",
        CLOSE_WINDOWS => "\u{E8BB}",
        PIN => "\u{E718}",
        UNPIN => "\u{E77A}",
        NEW_GROUP => "\u{E8F4}",
        REMOVE_FROM_GROUP => "\u{E738}",
        RENAME_GROUP => "\u{E8AC}",
        DELETE_GROUP | UNINSTALL => "\u{E74D}",
        RUN_AS_ADMIN => "\u{E7EF}",
        END_TASK => "\u{E71A}",
        RESET_ORDER => "\u{E7A7}",
        GROUP.. => "\u{E8B7}",
        _ => return None,
    })
}

const TIMER: usize = 1;
/// Longest label, in units at 96 DPI; longer ones end in an ellipsis.
const WIDEST: f32 = 320.0;
/// How long the pointer may stray over other rows on its way into a submenu.
const GRACE: Duration = Duration::from_millis(250);

/// One open menu window.
struct Panel<'a> {
    glass: Glass,
    items: &'a [MenuItem],
    layout: MenuLayout,
    /// In screen pixels.
    frame: Bounds,
    scale: f32,
    hover: Option<usize>,
}

impl Drop for Panel<'_> {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.glass.hwnd) };
    }
}

/// The next row that can be chosen from `from`, going `down` or up and around.
fn next_row(items: &[MenuItem], from: Option<usize>, down: bool) -> Option<usize> {
    let count = items.len();
    let start = from.unwrap_or(if down { count.wrapping_sub(1) } else { 0 });
    (1..=count)
        .map(|by| (start + if down { by } else { count - by }) % count)
        .find(|&at| !matches!(items[at], MenuItem::Separator))
}

fn label_style(renderer: &Renderer, scale: f32) -> Result<IDWriteTextFormat> {
    let style = font(&renderer.dwrite, 13.0 * scale, DWRITE_FONT_WEIGHT_NORMAL)?;
    single_line(&renderer.dwrite, &style)?;
    unsafe { style.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)? };
    Ok(style)
}

impl<'a> Panel<'a> {
    /// `position` picks the top left corner once the size is known.
    fn open(
        renderer: &Renderer,
        theme: &Theme,
        items: &'a [MenuItem],
        near: POINT,
        position: impl FnOnce((f32, f32), f32) -> (f32, f32),
    ) -> Result<Self> {
        let mut glass = Glass::new(renderer, w!("Vitrine Menu"))?;
        // Moved there first, so that the DPI is that monitor's.
        glass.place(near.x, near.y, 1, 1)?;
        let scale = unsafe { GetDpiForWindow(glass.hwnd) } as f32 / 96.0;

        let style = label_style(renderer, scale)?;
        let mut widest: f32 = 0.0;
        for item in items {
            widest = widest.max(text_width(&renderer.dwrite, item.label(), &style)?);
        }
        let separators: Vec<bool> =
            items.iter().map(|item| matches!(item, MenuItem::Separator)).collect();
        let layout = MenuLayout::new(&separators, widest.min(WIDEST * scale), scale);

        let (w, h) = (layout.width, layout.height);
        let (x, y) = position((w, h), scale);
        glass.place(x as i32, y as i32, w as i32, h as i32)?;
        glass.set_tint(theme.solid_tint(217))?;
        let inside = Bounds { x: 0.0, y: 0.0, w, h };
        glass.set_panel(inside, 10.0 * scale)?;
        glass.set_input_region(inside, 10.0 * scale);

        let frame = Bounds { x: x.trunc(), y: y.trunc(), w, h };
        let panel = Self { glass, items, layout, frame, scale, hover: None };
        panel.render(renderer, theme)?;
        let _ = unsafe { ShowWindow(panel.glass.hwnd, SW_SHOWNOACTIVATE) };
        panel.glass.enter(6.0 * scale, 120);
        Ok(panel)
    }

    fn contains(&self, point: POINT) -> bool {
        let (x, y) = (point.x as f32 - self.frame.x, point.y as f32 - self.frame.y);
        x >= 0.0 && y >= 0.0 && x < self.frame.w && y < self.frame.h
    }

    /// The row under a screen point that can be chosen.
    fn row_at(&self, point: POINT) -> Option<usize> {
        let (x, y) = (point.x as f32 - self.frame.x, point.y as f32 - self.frame.y);
        self.layout.hit(x, y).filter(|&at| !matches!(self.items[at], MenuItem::Separator))
    }

    fn set_hover(&mut self, row: Option<usize>, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if row != self.hover {
            self.hover = row;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    /// The glow under a pointer at a screen point.
    fn light(&mut self, point: POINT, theme: &Theme) {
        let at = (point.x as f32 - self.frame.x, point.y as f32 - self.frame.y);
        self.glass.glow(Some(at), self.scale, theme);
    }

    fn step(&self, down: bool) -> Option<usize> {
        next_row(self.items, self.hover, down)
    }

    fn render(&self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let s = self.scale;
        let panel = Bounds { x: 0.0, y: 0.0, w: self.frame.w, h: self.frame.h };
        let style = label_style(renderer, s)?;
        let mark = symbols(&renderer.dwrite, 13.0 * s)?;
        let lit = self.hover.and_then(|at| self.layout.rows.get(at).copied());
        self.glass.lens(lit, 6.0 * s, theme.hover);
        self.glass.draw(|target| {
            draw_glass(target, panel, 10.0 * s, theme, s.max(1.0))?;
            for (item, &row) in self.items.iter().zip(&self.layout.rows) {
                if let MenuItem::Separator = item {
                    let line = Bounds {
                        x: row.x + 8.0 * s,
                        y: row.y + row.h / 2.0,
                        w: row.w - 16.0 * s,
                        h: s.max(1.0),
                    };
                    fill(target, line, 0.0, fade(theme.subtle, 0.35))?;
                    continue;
                }
                let words = Bounds { x: row.x + 34.0 * s, w: row.w - 56.0 * s, ..row };
                text(target, item.label(), &style, words, theme.text)?;
                if let Some(glyph) = symbol(item) {
                    let on = matches!(item, MenuItem::Entry { checked: true, .. });
                    let color = if on { theme.accent } else { theme.subtle };
                    let spot = Bounds { x: row.x + 8.0 * s, w: 18.0 * s, ..row };
                    text(target, glyph, &mark, spot, color)?;
                }
                if let MenuItem::Submenu { .. } = item {
                    let spot = Bounds { x: row.x + row.w - 24.0 * s, w: 20.0 * s, ..row };
                    text(target, "\u{E76C}", &mark, spot, theme.subtle)?;
                }
            }
            Ok(())
        })
    }
}

fn work_area_at(point: POINT) -> Bounds {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let area = if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        info.rcWork
    } else {
        RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
    };
    Bounds {
        x: area.left as f32,
        y: area.top as f32,
        w: (area.right - area.left) as f32,
        h: (area.bottom - area.top) as f32,
    }
}

/// The open menu and, at most, one submenu.
struct Menu<'a, 'b> {
    renderer: &'b Renderer,
    theme: &'b Theme,
    area: Bounds,
    root: Panel<'a>,
    /// With the row of the root menu it belongs to.
    sub: Option<(usize, Panel<'a>)>,
    /// A change of submenu waiting out the grace period.
    pending: Option<(Instant, Option<usize>)>,
}

impl<'a> Menu<'a, '_> {
    /// Opens the submenu of `row` of the root menu, or closes any.
    fn show_sub(&mut self, row: Option<usize>) -> Result<()> {
        self.pending = None;
        if self.sub.as_ref().map(|(at, _)| *at) == row {
            return Ok(());
        }
        self.sub = None;
        let items: &'a [MenuItem] = self.root.items;
        let Some(at) = row else { return Ok(()) };
        let MenuItem::Submenu { items: inner, .. } = &items[at] else { return Ok(()) };
        let parent = self.root.frame;
        let row_top = parent.y + self.root.layout.rows[at].y;
        let near = POINT { x: parent.x as i32, y: parent.y as i32 };
        let area = self.area;
        let panel = Panel::open(self.renderer, self.theme, inner, near, |size, scale| {
            place_submenu(parent, row_top - 6.0 * scale, size, area)
        })?;
        self.sub = Some((at, panel));
        Ok(())
    }

    fn pointer(&mut self, point: POINT) -> Result<()> {
        let (renderer, theme) = (self.renderer, self.theme);
        self.root.light(point, theme);
        if let Some((at, sub)) = &mut self.sub {
            sub.light(point, theme);
            if sub.contains(point) {
                let at = *at;
                sub.set_hover(sub.row_at(point), renderer, theme)?;
                self.pending = None;
                return self.root.set_hover(Some(at), renderer, theme);
            }
        }
        let row = self.root.row_at(point);
        self.root.set_hover(row, renderer, theme)?;
        let Some(row) = row else { return Ok(()) };
        let wanted = matches!(self.root.items[row], MenuItem::Submenu { .. }).then_some(row);
        match &self.sub {
            None => self.show_sub(wanted)?,
            Some((at, _)) if Some(*at) == wanted => self.pending = None,
            Some(_) => {
                if self.pending.is_none_or(|(_, waiting)| waiting != wanted) {
                    self.pending = Some((Instant::now(), wanted));
                }
            }
        }
        Ok(())
    }

    /// A button released at `point`. Returns the chosen id.
    fn release(&mut self, point: POINT) -> Result<Option<usize>> {
        if let Some((_, sub)) = &self.sub {
            if sub.contains(point) {
                return Ok(sub.row_at(point).and_then(|at| match &sub.items[at] {
                    MenuItem::Entry { id, .. } => Some(*id),
                    _ => None,
                }));
            }
        }
        let Some(row) = self.root.row_at(point) else { return Ok(None) };
        match &self.root.items[row] {
            MenuItem::Entry { id, .. } => Ok(Some(*id)),
            _ => {
                self.show_sub(Some(row))?;
                Ok(None)
            }
        }
    }

    /// Returns `Some` when the menu is finished with: the chosen id, or 0.
    fn key(&mut self, key: VIRTUAL_KEY) -> Result<Option<usize>> {
        let (renderer, theme) = (self.renderer, self.theme);
        // Keys go to the submenu once something in it is picked out.
        let in_sub = self.sub.as_ref().is_some_and(|(_, sub)| sub.hover.is_some());
        let active = match &mut self.sub {
            Some((_, sub)) if in_sub => sub,
            _ => &mut self.root,
        };
        match key {
            VK_UP | VK_DOWN => {
                let next = active.step(key == VK_DOWN);
                active.set_hover(next, renderer, theme)?;
                if !in_sub {
                    self.show_sub(None)?;
                }
            }
            VK_RIGHT | VK_RETURN => {
                let Some(row) = active.hover else { return Ok(None) };
                match &active.items[row] {
                    MenuItem::Entry { id, .. } if key == VK_RETURN => return Ok(Some(*id)),
                    MenuItem::Submenu { .. } => {
                        self.show_sub(Some(row))?;
                        if let Some((_, sub)) = &mut self.sub {
                            let first = sub.step(true);
                            sub.set_hover(first, renderer, theme)?;
                        }
                    }
                    _ => {}
                }
            }
            VK_LEFT | VK_ESCAPE if self.sub.is_some() => self.show_sub(None)?,
            VK_ESCAPE => return Ok(Some(0)),
            _ => {}
        }
        Ok(None)
    }

    fn run(&mut self, foreground: HWND) -> Result<usize> {
        let mut message = MSG::default();
        // A press outside closes the menu on release, so that the release does
        // not then act on whatever is underneath.
        let mut leaving = false;
        loop {
            if unsafe { GetMessageW(&mut message, None, 0, 0) }.0 <= 0 {
                // Meant for the main loop, so hand it back.
                unsafe { PostQuitMessage(message.wParam.0 as i32) };
                return Ok(0);
            }
            let ours = message.hwnd == self.root.glass.hwnd
                || self.sub.as_ref().is_some_and(|(_, sub)| message.hwnd == sub.glass.hwnd);
            match message.message {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    if let Some(chosen) = self.key(VIRTUAL_KEY(message.wParam.0 as u16))? {
                        return Ok(chosen);
                    }
                }
                // Not to be typed into whatever is underneath.
                WM_CHAR | WM_KEYUP | WM_SYSKEYUP | WM_MOUSEWHEEL => {}
                WM_MOUSEMOVE if ours => self.pointer(message.pt)?,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if ours => {
                    let inside = self.root.contains(message.pt)
                        || self.sub.as_ref().is_some_and(|(_, sub)| sub.contains(message.pt));
                    leaving = !inside;
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP if ours && leaving => return Ok(0),
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP if ours => {
                    if let Some(chosen) = self.release(message.pt)? {
                        return Ok(chosen);
                    }
                }
                WM_TIMER if ours => {
                    if let Some((since, row)) = self.pending {
                        if since.elapsed() >= GRACE {
                            self.show_sub(row)?;
                        }
                    }
                }
                _ => unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                },
            }
            // Something else took over, with Alt+Tab for instance.
            let captured = unsafe { GetCapture() } == self.root.glass.hwnd;
            if !captured || unsafe { GetForegroundWindow() } != foreground {
                return Ok(0);
            }
        }
    }
}

/// Shows the menu at the pointer and returns the chosen id, or 0. It runs its
/// own message loop, so call it with no app state borrowed.
pub fn show(
    owner: HWND,
    items: &[MenuItem],
    renderer: &Renderer,
    theme: &Theme,
) -> Result<usize> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point)? };
    let area = work_area_at(point);
    let root = Panel::open(renderer, theme, items, point, |size, _| {
        place_menu((point.x as f32, point.y as f32), size, area)
    })?;
    let mut menu = Menu { renderer, theme, area, root, sub: None, pending: None };

    let window = menu.root.glass.hwnd;
    let foreground = unsafe {
        // Capture only reaches other programs' clicks from the front.
        let _ = SetForegroundWindow(owner);
        SetCapture(window);
        SetTimer(Some(window), TIMER, 100, None);
        GetForegroundWindow()
    };
    let chosen = menu.run(foreground);
    unsafe {
        let _ = KillTimer(Some(window), TIMER);
        let _ = ReleaseCapture();
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn rows() -> Vec<MenuItem> {
        vec![
            MenuItem::entry(PIN, "Pin"),
            MenuItem::Separator,
            MenuItem::checked(TASKBAR, "Use Vitrine taskbar", true),
            MenuItem::Submenu { label: "Groups".into(), items: Vec::new() },
        ]
    }

    #[test]
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&crate::config::Config::default());
        let items = vec![
            MenuItem::entry(NEW_WINDOW, "New window"),
            MenuItem::entry(PIN, "Pin to taskbar"),
            MenuItem::Separator,
            MenuItem::entry(CLOSE_WINDOWS, "Close all windows"),
            MenuItem::entry(END_TASK, "End task"),
        ];
        let separators: Vec<bool> =
            items.iter().map(|item| matches!(item, MenuItem::Separator)).collect();
        let layout = MenuLayout::new(&separators, 120.0, 1.0);
        let size = (layout.width, layout.height);
        let panel = Panel {
            glass: Glass::new(renderer, w!("Vitrine Menu")).unwrap(),
            items: &items,
            layout,
            frame: Bounds { x: 0.0, y: 0.0, w: size.0, h: size.1 },
            scale: 1.0,
            hover: Some(1),
        };
        testing::look("menu", size, theme.solid_tint(217), 10.0, || {
            panel.render(renderer, &theme).unwrap();
        });
    }

    #[test]
    fn arrows_skip_separators_and_go_round() {
        let rows = rows();
        assert_eq!(next_row(&rows, None, true), Some(0));
        assert_eq!(next_row(&rows, None, false), Some(3));
        assert_eq!(next_row(&rows, Some(0), true), Some(2));
        assert_eq!(next_row(&rows, Some(2), false), Some(0));
        assert_eq!(next_row(&rows, Some(3), true), Some(0));
        assert_eq!(next_row(&rows, Some(0), false), Some(3));
        assert_eq!(next_row(&[], None, true), None);
        assert_eq!(next_row(&[MenuItem::Separator], None, false), None);
    }

    #[test]
    fn rows_are_labelled_and_ticked_as_made() {
        let rows = rows();
        let labels: Vec<&str> = rows.iter().map(MenuItem::label).collect();
        assert_eq!(labels, ["Pin", "", "Use Vitrine taskbar", "Groups"]);
        assert!(matches!(rows[0], MenuItem::Entry { id: PIN, checked: false, .. }));
        assert!(matches!(rows[2], MenuItem::Entry { id: TASKBAR, checked: true, .. }));
    }

    #[test]
    fn a_panel_finds_the_row_under_the_pointer() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&crate::config::Config::default());
        let rows = rows();
        let mut panel = Panel {
            glass: Glass::new(renderer, w!("Vitrine Menu")).unwrap(),
            items: &rows,
            layout: MenuLayout::new(&[false, true, false, false], 100.0, 1.0),
            frame: Bounds { x: 500.0, y: 300.0, w: 208.0, h: 117.0 },
            scale: 1.0,
            hover: None,
        };
        let at = |y| POINT { x: 520, y };
        assert!(panel.contains(at(310)) && !panel.contains(at(299)));
        assert_eq!(panel.row_at(at(310)), Some(0));
        // The separator cannot be chosen.
        assert_eq!(panel.row_at(at(342)), None);
        assert_eq!(panel.row_at(at(355)), Some(2));

        panel.set_hover(panel.row_at(at(355)), renderer, &theme).unwrap();
        assert_eq!(panel.hover, Some(2));
        assert_eq!(panel.step(true), Some(3));
    }
}
