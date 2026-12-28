//! The Start menu: a glass panel with a search box, the pinned apps and every
//! installed app. Unlike the other panels it takes the keyboard while open.

use std::collections::HashMap;

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, PostMessageW, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW, WM_APP,
};

use crate::config::{expand_env, Config};
use crate::draw::{fade, fill, font, single_line, text, text_width};
use crate::glass::{draw_rim, Bounds, Glass, Renderer};
use crate::layout::{Move, StartLayout};
use crate::search::{self, App};
use crate::theme::Theme;
use crate::{apps, icons, win};

/// Posted to the menu's own window, to act once the app state is free.
pub const DISMISS_MESSAGE: u32 = WM_APP + 2;
pub const REFRESH_MESSAGE: u32 = WM_APP + 3;

const WIDTH: f32 = 600.0;
const HEIGHT: f32 = 660.0;
/// Longest search, in characters. Far past any app name anyone types.
const QUERY_LIMIT: usize = 48;

/// What the app should do after the menu has had some input.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Stay,
    /// Close and give the keyboard back to whoever had it.
    Dismiss,
    Open(String),
}

pub struct StartMenu {
    pub glass: Glass,
    pub open: bool,
    scale: f32,
    size: (f32, f32),
    /// Every installed app, kept between openings so the menu appears at once.
    apps: Vec<App>,
    pins: Vec<String>,
    pinned: Vec<App>,
    /// Indices into `apps` that match the query.
    results: Vec<usize>,
    query: String,
    /// The first half of a character typed as two UTF-16 units.
    surrogate: Option<u16>,
    selected: Option<usize>,
    scroll: f32,
    /// Where the pointer last was, to tell movement from repeated messages.
    pointer: (f32, f32),
    tracking: bool,
    /// By path and pixel size. `None` means no icon could be loaded.
    icons: HashMap<(String, i32), Option<ID2D1Bitmap>>,
    /// The window that had the keyboard before the menu took it.
    previous: HWND,
}

impl StartMenu {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            glass: Glass::popup(renderer, w!("Vitrine Start"))?,
            open: false,
            scale: 1.0,
            size: (1.0, 1.0),
            apps: Vec::new(),
            pins: Vec::new(),
            pinned: Vec::new(),
            results: Vec::new(),
            query: String::new(),
            surrogate: None,
            selected: None,
            scroll: 0.0,
            pointer: (-1.0, -1.0),
            tracking: false,
            icons: HashMap::new(),
            previous: HWND::default(),
        })
    }

    /// Shows the menu above the taskbar and takes the keyboard.
    pub fn open(&mut self, config: &Config, theme: &Theme, renderer: &Renderer) -> Result<()> {
        if self.apps.is_empty() {
            self.apps = apps::installed()?;
        }
        self.pins = config
            .pins
            .iter()
            .map(|raw| expand_env(raw, |name| std::env::var(name).ok()))
            .filter(|path| std::path::Path::new(path).exists())
            .collect();
        self.query.clear();
        self.surrogate = None;
        self.pointer = (-1.0, -1.0);
        self.arrange();

        let hwnd = self.glass.hwnd;
        self.scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
        let s = self.scale;
        let work = win::work_area()?;
        let width = ((WIDTH * s) as i32).min(work.right - work.left);
        // Leaves the top of the screen to the island.
        let height = ((HEIGHT * s) as i32).min(work.bottom - work.top - (64.0 * s) as i32);
        let x = work.left + (work.right - work.left - width) / 2;
        let y = work.bottom - height - (4.0 * s) as i32;
        self.glass.place(x, y, width, height)?;
        self.glass.set_tint(theme.tint)?;
        self.size = (width as f32, height as f32);
        let panel = self.panel();
        self.glass.set_panel(panel, self.radius())?;
        self.glass.set_input_region(panel, self.radius());
        self.open = true;
        self.render(renderer, theme)?;

        unsafe {
            self.previous = GetForegroundWindow();
            let _ = ShowWindow(hwnd, SW_SHOW);
            // Allowed because the click that got us here was ours.
            if !SetForegroundWindow(hwnd).as_bool() {
                crate::app::log("start menu: Windows did not give it the keyboard");
            }
            let _ = SetFocus(Some(hwnd));
            // Catch up with installs and removals once it is on screen.
            let _ = PostMessageW(Some(hwnd), REFRESH_MESSAGE, WPARAM(0), LPARAM(0));
        }
        Ok(())
    }

    pub fn close(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.open = false;
        self.tracking = false;
        let _ = unsafe { ShowWindow(self.glass.hwnd, SW_HIDE) };
        // Icons and the drawing surface are most of what the menu costs.
        self.icons.clear();
        self.glass.place(0, 0, 1, 1)
    }

    /// Closes, handing the keyboard back if the menu still has it.
    pub fn dismiss(&mut self) -> Result<()> {
        if self.open && unsafe { GetForegroundWindow() } == self.glass.hwnd {
            let _ = unsafe { SetForegroundWindow(self.previous) };
        }
        self.close()
    }

    pub fn refresh_apps(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        let apps = apps::installed()?;
        if apps != self.apps {
            self.apps = apps;
            self.arrange();
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    /// Rebuilds what is listed after the query or the apps change.
    fn arrange(&mut self) {
        self.pinned = search::pinned(&self.pins, &self.apps, apps::label);
        self.results = search::filter(&self.apps, &self.query);
        let found = self.searching() && !self.results.is_empty();
        self.selected = found.then_some(0);
        self.scroll = 0.0;
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// The grid of pins gives way to the results while searching.
    fn grid(&self) -> &[App] {
        if self.searching() {
            &[]
        } else {
            &self.pinned
        }
    }

    fn item(&self, index: usize) -> Option<&App> {
        let grid = self.grid();
        match index.checked_sub(grid.len()) {
            None => grid.get(index),
            Some(row) => self.results.get(row).and_then(|&i| self.apps.get(i)),
        }
    }

    fn open_item(&self, index: Option<usize>) -> Reply {
        match index.and_then(|index| self.item(index)) {
            Some(app) => Reply::Open(app.path.clone()),
            None => Reply::Stay,
        }
    }

    fn layout(&self) -> StartLayout {
        let (width, height) = self.size;
        StartLayout::new(width, height, self.grid().len(), self.results.len(), self.scale)
    }

    fn panel(&self) -> Bounds {
        Bounds { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 }
    }

    fn radius(&self) -> f32 {
        16.0 * self.scale
    }

    /// A typed UTF-16 unit, including backspace.
    pub fn character(&mut self, unit: u16, renderer: &Renderer, theme: &Theme) -> Result<()> {
        match unit {
            0x08 => {
                self.query.pop();
            }
            // Ctrl+Backspace.
            0x7f => self.query.clear(),
            0xd800..=0xdbff => {
                self.surrogate = Some(unit);
                return Ok(());
            }
            _ => {
                let units = self.surrogate.take().into_iter().chain([unit]);
                let Some(Ok(typed)) = char::decode_utf16(units).next() else {
                    return Ok(());
                };
                let leading_space = typed == ' ' && self.query.is_empty();
                let full = self.query.chars().count() >= QUERY_LIMIT;
                if typed.is_control() || leading_space || full {
                    return Ok(());
                }
                self.query.push(typed);
            }
        }
        self.arrange();
        self.render(renderer, theme)
    }

    pub fn key(&mut self, key: VIRTUAL_KEY, renderer: &Renderer, theme: &Theme) -> Result<Reply> {
        let direction = match key {
            VK_ESCAPE => return Ok(Reply::Dismiss),
            VK_RETURN => return Ok(self.open_item(self.selected)),
            VK_UP => Move::Up,
            VK_DOWN => Move::Down,
            VK_LEFT => Move::Left,
            VK_RIGHT => Move::Right,
            _ => return Ok(Reply::Stay),
        };
        let layout = self.layout();
        if !layout.items.is_empty() {
            let next = self.selected.map_or(0, |index| layout.step(index, direction));
            self.selected = Some(next);
            self.scroll = layout.reveal(next, self.scroll);
            self.render(renderer, theme)?;
        }
        Ok(Reply::Stay)
    }

    pub fn click(&self, x: f32, y: f32) -> Reply {
        self.open_item(self.layout().hit(x, y, self.scroll))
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
        if (x, y) == self.pointer {
            return Ok(());
        }
        self.pointer = (x, y);
        let under = self.layout().hit(x, y, self.scroll);
        if under.is_some() && under != self.selected {
            self.selected = under;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.tracking = false;
        // While searching, the selection is what Enter opens, so keep it.
        if self.open && !self.searching() && self.selected.is_some() {
            self.selected = None;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    /// `notches` of the mouse wheel, positive away from the user.
    pub fn wheel(&mut self, notches: f32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let layout = self.layout();
        let distance = notches * 108.0 * self.scale;
        let scroll = (self.scroll - distance).clamp(0.0, layout.max_scroll());
        if scroll != self.scroll {
            self.scroll = scroll;
            let (x, y) = self.pointer;
            if let Some(under) = layout.hit(x, y, scroll) {
                self.selected = Some(under);
            }
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        let layout = self.layout();
        let panel = self.panel();
        let radius = self.radius();
        let s = self.scale;
        let searching = self.searching();

        let Self { glass, apps, pinned, results, query, selected, scroll, icons, .. } = self;
        let grid: &[App] = if searching { &[] } else { pinned };
        let dwrite = &renderer.dwrite;

        glass.draw(|target| {
            draw_rim(target, panel, radius, theme.rim, s.max(1.0))?;

            let style = |size: f32, weight| {
                let style = font(dwrite, size * s, weight)?;
                single_line(dwrite, &style)?;
                Ok::<_, windows::core::Error>(style)
            };
            let leading = |size, weight| {
                let style = style(size, weight)?;
                unsafe { style.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)? };
                Ok::<_, windows::core::Error>(style)
            };
            let name = leading(13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let title = leading(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let field = leading(14.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let caption = style(11.5, DWRITE_FONT_WEIGHT_NORMAL)?;

            let search = layout.search;
            fill(target, search, 8.0 * s, theme.hover)?;
            let line = Bounds {
                x: search.x + 8.0 * s,
                y: search.y + search.h - 2.0 * s,
                w: search.w - 16.0 * s,
                h: 2.0 * s,
            };
            fill(target, line, s, theme.accent)?;
            let inside = Bounds { x: search.x + 14.0 * s, w: search.w - 28.0 * s, ..search };
            let typed = if query.is_empty() {
                // Set back from the caret, which would cross the first letter.
                let hint = Bounds { x: inside.x + 4.0 * s, w: inside.w - 4.0 * s, ..inside };
                text(target, "Type to search apps", &field, hint, theme.subtle)?;
                0.0
            } else {
                text(target, query, &field, inside, theme.text)?;
                text_width(dwrite, query, &field)?.min(inside.w)
            };
            let caret = Bounds {
                x: inside.x + typed,
                y: search.y + (search.h - 18.0 * s) / 2.0,
                w: s.max(1.0),
                h: 18.0 * s,
            };
            fill(target, caret, 0.0, theme.text)?;

            let view = layout.view;
            unsafe { target.PushAxisAlignedClip(&view.rect(), D2D1_ANTIALIAS_MODE_ALIASED) };
            let column = (|| {
                let heading = |label: &str, area: Bounds| {
                    let area = layout.on_screen(area, *scroll);
                    let area = Bounds { x: area.x + 10.0 * s, ..area };
                    text(target, label, &title, area, theme.subtle)
                };
                if let Some(area) = layout.pinned_title {
                    heading("Pinned", area)?;
                }
                let label = match (searching, results.is_empty()) {
                    (false, _) => "All apps",
                    (true, false) => "Results",
                    (true, true) => "No apps found",
                };
                heading(label, layout.list_title)?;

                let listed = results.iter().filter_map(|&i| apps.get(i));
                for (index, (app, area)) in
                    grid.iter().chain(listed).zip(&layout.items).enumerate()
                {
                    let area = layout.on_screen(*area, *scroll);
                    if area.y + area.h <= view.y || area.y >= view.y + view.h {
                        continue;
                    }
                    if *selected == Some(index) {
                        let inset = Bounds {
                            x: area.x + 2.0 * s,
                            y: area.y + s,
                            w: area.w - 4.0 * s,
                            h: area.h - 2.0 * s,
                        };
                        fill(target, inset, 8.0 * s, theme.hover)?;
                    }
                    let (edge, spot, words, font) = if layout.is_pinned(index) {
                        let edge = 32.0 * s;
                        let spot = Bounds {
                            x: area.x + (area.w - edge) / 2.0,
                            y: area.y + 12.0 * s,
                            w: edge,
                            h: edge,
                        };
                        let words = Bounds {
                            x: area.x + 6.0 * s,
                            y: area.y + 50.0 * s,
                            w: area.w - 12.0 * s,
                            h: 22.0 * s,
                        };
                        (edge, spot, words, &caption)
                    } else {
                        let edge = 24.0 * s;
                        let spot = Bounds {
                            x: area.x + 10.0 * s,
                            y: area.y + (area.h - edge) / 2.0,
                            w: edge,
                            h: edge,
                        };
                        let left = spot.x + edge + 12.0 * s;
                        let words =
                            Bounds { x: left, w: area.x + area.w - left - 8.0 * s, ..area };
                        (edge, spot, words, &name)
                    };
                    let texture = edge.ceil() as i32;
                    let icon = icons.entry((app.path.clone(), texture)).or_insert_with(|| {
                        icons::load(target, &renderer.wic, &app.path, texture).ok()
                    });
                    draw_icon(target, icon.as_ref(), spot, s, theme)?;
                    text(target, &app.name, font, words, theme.text)?;
                }
                Ok::<_, windows::core::Error>(())
            })();
            // Popped even after a failure, or the next paint fails too.
            unsafe { target.PopAxisAlignedClip() };
            column?;

            let max = layout.max_scroll();
            if max > 0.0 {
                let length = (view.h * view.h / (view.h + max)).max(24.0 * s);
                let thumb = Bounds {
                    x: view.x + view.w + 6.0 * s,
                    y: view.y + (view.h - length) * (*scroll / max),
                    w: 3.0 * s,
                    h: length,
                };
                fill(target, thumb, 1.5 * s, fade(theme.subtle, 0.6))?;
            }
            Ok(())
        })
    }
}

fn draw_icon(
    target: &ID2D1RenderTarget,
    icon: Option<&ID2D1Bitmap>,
    spot: Bounds,
    s: f32,
    theme: &Theme,
) -> Result<()> {
    match icon {
        Some(bitmap) => unsafe {
            target.DrawBitmap(
                bitmap,
                Some(&spot.rect()),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            Ok(())
        },
        None => draw_rim(target, spot, spot.w / 4.0, theme.accent, s * 2.0),
    }
}
