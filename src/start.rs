//! The Start menu: a glass panel with a search box, the pinned apps, the groups
//! and every installed app. Unlike the other panels it takes the keyboard while
//! open.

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
    ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, PostMessageW, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW, WM_APP,
};

use crate::config::{self, Config};
use crate::drag::{self, Drag};
use crate::draw::{fade, fill, font, single_line, symbols, text, text_width};
use crate::glass::{draw_glass, draw_rim, Bounds, Glass, Renderer};
use crate::layout::{Align, Move, StartLayout};
use crate::search::{self, App};
use crate::theme::Theme;
use crate::{apps, icons, win};

/// Posted to the menu's own window, to act once the app state is free.
pub const DISMISS_MESSAGE: u32 = WM_APP + 2;
pub const REFRESH_MESSAGE: u32 = WM_APP + 3;

const WIDTH: f32 = 600.0;
const HEIGHT: f32 = 660.0;
/// Longest search or group name, in characters. Far past any app name anyone
/// types.
const TEXT_LIMIT: usize = 48;

/// What the app should do after the menu has had some input.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Stay,
    /// Close and give the keyboard back to whoever had it.
    Dismiss,
    Open(String),
    /// Save a change made in the menu.
    Change(Change),
}

#[derive(Debug, PartialEq)]
pub enum Change {
    NewGroup { name: String, path: String },
    RenameGroup { from: String, to: String },
    /// What was dragged, all of its kind in their new order.
    ReorderPins(Vec<String>),
    ReorderGroups(Vec<String>),
    ReorderMembers { group: String, paths: Vec<String> },
}

/// What can be dragged about: the tiles of one grid.
#[derive(Clone, Copy)]
enum Grid {
    Pins,
    Groups,
    /// The apps in the group being looked into.
    Members,
}

/// What the search box is being used to name.
pub enum Naming {
    /// A new group, starting with the app at this path.
    New(String),
    Rename(String),
}

/// What a right click landed on.
pub enum Subject {
    App(App),
    Group(String),
}

struct Group {
    name: String,
    apps: Vec<App>,
}

/// One numbered thing in the menu.
#[derive(Clone, Copy)]
enum Item<'a> {
    App(&'a App),
    Group(&'a Group),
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
    /// Group names and member paths, as the settings have them.
    members: Vec<(String, Vec<String>)>,
    groups: Vec<Group>,
    /// The group being looked into.
    folder: Option<String>,
    naming: Option<Naming>,
    /// The name typed so far.
    name: String,
    /// Indices into `apps` that match the query.
    results: Vec<usize>,
    query: String,
    /// The first half of a character typed as two UTF-16 units.
    surrogate: Option<u16>,
    selected: Option<usize>,
    /// The tile being pressed or dragged: its grid and where in it. `None`
    /// inside once the list has changed under the drag.
    drag: Option<Drag<Option<(Grid, usize)>>>,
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
            members: Vec::new(),
            groups: Vec::new(),
            folder: None,
            naming: None,
            name: String::new(),
            results: Vec::new(),
            query: String::new(),
            surrogate: None,
            selected: None,
            drag: None,
            scroll: 0.0,
            pointer: (-1.0, -1.0),
            tracking: false,
            icons: HashMap::new(),
            previous: HWND::default(),
        })
    }

    /// Takes the pins and groups from the settings.
    fn configure(&mut self, config: &Config) {
        self.pins = apps::present(&config.pins);
        self.members = config::gather(&config.groups)
            .into_iter()
            .map(|(name, paths)| (name, apps::present(&paths)))
            .collect();
    }

    /// Shows the menu above the taskbar and takes the keyboard. `over` is
    /// where on the screen the Start button's piece of the bar is, from its left
    /// edge to its right.
    pub fn open(
        &mut self,
        over: (i32, i32),
        config: &Config,
        theme: &Theme,
        renderer: &Renderer,
    ) -> Result<()> {
        if self.apps.is_empty() {
            self.apps = apps::installed()?;
        }
        self.configure(config);
        self.query.clear();
        self.surrogate = None;
        self.folder = None;
        self.naming = None;
        self.pointer = (-1.0, -1.0);
        self.arrange();

        let hwnd = self.glass.hwnd;
        self.scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
        let s = self.scale;
        let work = win::work_area()?;
        let width = ((WIDTH * s) as i32).min(work.right - work.left);
        // Leaves the top of the screen to the island.
        let height = ((HEIGHT * s) as i32).min(work.bottom - work.top - (64.0 * s) as i32);
        // Above the Start button, wherever its piece has been put.
        let x = match config.taskbar_align {
            Align::Left => over.0,
            Align::Center => (over.0 + over.1 - width) / 2,
        };
        let edge = work.left + (6.0 * s) as i32;
        let x = x.min(work.right - (6.0 * s) as i32 - width).max(edge);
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
            // Allowed because the click that got us here was ours, or the
            // Windows key, whose release we sent on ourselves.
            if !SetForegroundWindow(hwnd).as_bool() {
                crate::app::log("start menu: Windows did not give it the keyboard");
            }
            let _ = SetFocus(Some(hwnd));
            self.glass.enter(24.0 * s, 200);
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
        if self.drag.take().is_some() {
            let _ = unsafe { ReleaseCapture() };
        }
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

    /// Shows changed pins and groups, staying where the user was.
    pub fn update(&mut self, config: &Config, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.configure(config);
        self.restore();
        self.render(renderer, theme)
    }

    /// Lists things as the settings have them again, without moving the view.
    fn restore(&mut self) {
        let scroll = self.scroll;
        self.arrange();
        self.scroll = scroll.min(self.layout().max_scroll());
    }

    /// Rebuilds what is listed after the query, the apps or the settings change.
    fn arrange(&mut self) {
        self.pinned = search::pinned(&self.pins, &self.apps, apps::label);
        self.groups = self
            .members
            .iter()
            .map(|(name, paths)| Group {
                name: name.clone(),
                apps: search::members(paths, &self.apps, apps::label),
            })
            .filter(|group| !group.apps.is_empty())
            .collect();
        if self.current_folder().is_none() {
            self.folder = None;
        }
        self.results = search::filter(&self.apps, &self.query);
        let found = self.searching() && !self.results.is_empty();
        self.selected = found.then_some(0);
        self.scroll = 0.0;
        if let Some(held) = &mut self.drag {
            held.item = None;
        }
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn current_folder(&self) -> Option<&Group> {
        self.folder.as_ref().and_then(|name| self.groups.iter().find(|group| group.name == *name))
    }

    /// The group on show, which a search covers over.
    pub fn folder(&self) -> Option<&str> {
        self.current_folder().filter(|_| !self.searching()).map(|group| group.name.as_str())
    }

    /// The size of each grid, and of the list if there is one.
    fn shape(&self) -> ([usize; 2], Option<usize>) {
        if self.searching() {
            ([0, 0], Some(self.results.len()))
        } else if let Some(group) = self.current_folder() {
            ([group.apps.len(), 0], None)
        } else {
            ([self.pinned.len(), self.groups.len()], Some(self.results.len()))
        }
    }

    /// Everything on show, numbered as the layout numbers it.
    fn items(&self) -> Vec<Item<'_>> {
        let listed = self.results.iter().filter_map(|&i| self.apps.get(i)).map(Item::App);
        if self.searching() {
            listed.collect()
        } else if let Some(group) = self.current_folder() {
            group.apps.iter().map(Item::App).collect()
        } else {
            let pinned = self.pinned.iter().map(Item::App);
            pinned.chain(self.groups.iter().map(Item::Group)).chain(listed).collect()
        }
    }

    fn headings(&self) -> Vec<String> {
        if self.searching() {
            let found = if self.results.is_empty() { "No apps found" } else { "Results" };
            return vec![found.to_string()];
        }
        if let Some(group) = self.current_folder() {
            return vec![format!("‹   {}", group.name)];
        }
        let mut headings = Vec::new();
        if !self.pinned.is_empty() {
            headings.push("Pinned".to_string());
        }
        if !self.groups.is_empty() {
            headings.push("Groups".to_string());
        }
        headings.push("All apps".to_string());
        headings
    }

    fn layout(&self) -> StartLayout {
        let (width, height) = self.size;
        let (grids, list) = self.shape();
        StartLayout::new(width, height, &grids, list, self.scale)
    }

    fn panel(&self) -> Bounds {
        Bounds { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 }
    }

    fn radius(&self) -> f32 {
        16.0 * self.scale
    }

    /// Looks into a group.
    fn enter(&mut self, name: String) {
        self.folder = Some(name);
        self.selected = Some(0);
        self.scroll = 0.0;
    }

    /// Leaves a group for the front page, on that group's tile.
    fn back(&mut self) {
        let Some(name) = self.folder.take() else { return };
        self.scroll = 0.0;
        let position = self.groups.iter().position(|group| group.name == name);
        self.selected = position.map(|at| self.pinned.len() + at);
        if let Some(index) = self.selected {
            self.scroll = self.layout().reveal(index, 0.0);
        }
    }

    fn activate(
        &mut self,
        index: Option<usize>,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<Reply> {
        let items = self.items();
        match index.and_then(|index| items.get(index).copied()) {
            Some(Item::App(app)) => return Ok(Reply::Open(app.path.clone())),
            Some(Item::Group(group)) => {
                let name = group.name.clone();
                drop(items);
                self.enter(name);
                self.render(renderer, theme)?;
            }
            None => {}
        }
        Ok(Reply::Stay)
    }

    /// Turns the search box into a name field.
    pub fn start_naming(
        &mut self,
        naming: Naming,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        self.name = match &naming {
            Naming::New(_) => String::new(),
            Naming::Rename(from) => from.clone(),
        };
        self.naming = Some(naming);
        self.surrogate = None;
        self.render(renderer, theme)
    }

    fn finish_naming(&mut self) -> Reply {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Reply::Stay;
        }
        match self.naming.take() {
            Some(Naming::New(path)) => Reply::Change(Change::NewGroup { name, path }),
            Some(Naming::Rename(from)) => {
                if self.folder.as_ref() == Some(&from) {
                    self.folder = Some(name.clone());
                }
                Reply::Change(Change::RenameGroup { from, to: name })
            }
            None => Reply::Stay,
        }
    }

    /// A typed UTF-16 unit, including backspace.
    pub fn character(&mut self, unit: u16, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let naming = self.naming.is_some();
        let field = if naming { &mut self.name } else { &mut self.query };
        match unit {
            // With nothing left to erase, backspace leaves a group.
            0x08 if !naming && field.is_empty() => {
                self.back();
                return self.render(renderer, theme);
            }
            0x08 => {
                field.pop();
            }
            // Ctrl+Backspace.
            0x7f => field.clear(),
            0xd800..=0xdbff => {
                self.surrogate = Some(unit);
                return Ok(());
            }
            _ => {
                let units = self.surrogate.take().into_iter().chain([unit]);
                let Some(Ok(typed)) = char::decode_utf16(units).next() else {
                    return Ok(());
                };
                let leading_space = typed == ' ' && field.is_empty();
                let full = field.chars().count() >= TEXT_LIMIT;
                // `|` divides a group's name from its path in the settings.
                let divider = naming && typed == '|';
                if typed.is_control() || leading_space || full || divider {
                    return Ok(());
                }
                field.push(typed);
            }
        }
        if !naming {
            self.arrange();
        }
        self.render(renderer, theme)
    }

    pub fn key(&mut self, key: VIRTUAL_KEY, renderer: &Renderer, theme: &Theme) -> Result<Reply> {
        // While something is being dragged, Escape puts it back.
        if self.dragging() {
            if key == VK_ESCAPE {
                self.restore();
                self.render(renderer, theme)?;
            }
            return Ok(Reply::Stay);
        }
        if self.naming.is_some() {
            match key {
                VK_ESCAPE => self.naming = None,
                VK_RETURN => {
                    let reply = self.finish_naming();
                    self.render(renderer, theme)?;
                    return Ok(reply);
                }
                _ => return Ok(Reply::Stay),
            }
            self.render(renderer, theme)?;
            return Ok(Reply::Stay);
        }
        let direction = match key {
            VK_ESCAPE if self.folder().is_some() => {
                self.back();
                self.render(renderer, theme)?;
                return Ok(Reply::Stay);
            }
            VK_ESCAPE => return Ok(Reply::Dismiss),
            VK_RETURN => return self.activate(self.selected, renderer, theme),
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

    fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|held| held.moving && held.item.is_some())
    }

    /// The button went down: on a tile, perhaps the start of a drag.
    pub fn press(&mut self, x: f32, y: f32) {
        if self.naming.is_some() || self.searching() {
            return;
        }
        let Some(index) = self.layout().hit(x, y, self.scroll) else { return };
        let (pins, groups) = (self.pinned.len(), self.groups.len());
        let held = match self.current_folder() {
            Some(_) => (Grid::Members, index),
            None if index < pins => (Grid::Pins, index),
            None if index < pins + groups => (Grid::Groups, index - pins),
            // The list of all apps is always by name.
            None => return,
        };
        self.drag = Some(Drag::new(Some(held), x, y));
        unsafe { SetCapture(self.glass.hwnd) };
    }

    /// Moves the dragged tile to the place in its grid nearest the pointer.
    /// Returns whether anything moved.
    fn carry(&mut self, x: f32, y: f32) -> bool {
        let Some((grid, from)) = self.drag.as_ref().and_then(|held| held.item) else {
            return false;
        };
        let (first, count) = match grid {
            Grid::Pins => (0, self.pinned.len()),
            Grid::Groups => (self.pinned.len(), self.groups.len()),
            Grid::Members => (0, self.current_folder().map_or(0, |group| group.apps.len())),
        };
        let layout = self.layout();
        let Some(tiles) = layout.items.get(first..first + count) else { return false };
        let slots: Vec<Bounds> =
            tiles.iter().map(|tile| layout.on_screen(*tile, self.scroll)).collect();
        let Some(to) = drag::nearest(&slots, x, y) else { return false };
        if to == from {
            return false;
        }
        match grid {
            Grid::Pins => drag::shift(&mut self.pinned, from, to),
            Grid::Groups => drag::shift(&mut self.groups, from, to),
            Grid::Members => {
                let folder = self.folder.as_ref();
                let group = self.groups.iter_mut().find(|group| Some(&group.name) == folder);
                if let Some(group) = group {
                    drag::shift(&mut group.apps, from, to);
                }
            }
        }
        if let Some(held) = &mut self.drag {
            held.item = Some((grid, to));
        }
        self.selected = Some(first + to);
        true
    }

    /// The order a grid is now in, to be saved.
    fn order(&self, grid: Grid) -> Change {
        let paths = |apps: &[App]| apps.iter().map(|app| app.path.clone()).collect();
        match grid {
            Grid::Pins => Change::ReorderPins(paths(&self.pinned)),
            Grid::Groups => Change::ReorderGroups(
                self.groups.iter().map(|group| group.name.clone()).collect(),
            ),
            Grid::Members => {
                let group = self.current_folder();
                Change::ReorderMembers {
                    group: group.map_or_else(String::new, |group| group.name.clone()),
                    paths: group.map_or_else(Vec::new, |group| paths(&group.apps)),
                }
            }
        }
    }

    /// The button came up: the end of a drag, or an ordinary click.
    pub fn release(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<Reply> {
        if let Some(held) = self.drag.take() {
            let _ = unsafe { ReleaseCapture() };
            if held.moving {
                let change = held.item.map(|(grid, _)| Reply::Change(self.order(grid)));
                return Ok(change.unwrap_or(Reply::Stay));
            }
        }
        self.click(x, y, renderer, theme)
    }

    /// Something else took the mouse: a drag is undone.
    pub fn cancel_drag(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.drag.take().is_some_and(|held| held.moving) {
            self.restore();
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    fn click(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<Reply> {
        // Clicking away from the name field gives up on the name.
        if self.naming.take().is_some() {
            self.render(renderer, theme)?;
            return Ok(Reply::Stay);
        }
        let layout = self.layout();
        if self.folder().is_some() && layout.heading_at(x, y, self.scroll).is_some() {
            self.back();
            self.render(renderer, theme)?;
            return Ok(Reply::Stay);
        }
        self.activate(layout.hit(x, y, self.scroll), renderer, theme)
    }

    /// The path of the installed app that a pin or group entry stands for, so
    /// that it is offered what that app is. An entry that could stand for
    /// several is left as it is: uninstalling the wrong one would be worse.
    pub fn installed_path(&self, entry: &App) -> String {
        let listed = self.apps.iter().find(|app| search::same_path(&app.path, &entry.path));
        let mut started = self.apps.iter().filter(|app| search::is_entry(app, &entry.path));
        let only = match (started.next(), started.next()) {
            (Some(app), None) => Some(app),
            _ => None,
        };
        listed.or(only).map_or(&entry.path, |app| &app.path).clone()
    }

    /// What a right click at this point is about.
    pub fn subject_at(&self, x: f32, y: f32) -> Option<Subject> {
        if self.naming.is_some() {
            return None;
        }
        let index = self.layout().hit(x, y, self.scroll)?;
        Some(match self.items().get(index).copied()? {
            Item::App(app) => Subject::App(app.clone()),
            Item::Group(group) => Subject::Group(group.name.clone()),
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
        if (x, y) == self.pointer {
            return Ok(());
        }
        self.pointer = (x, y);
        self.glass.glow(Some((x, y)), self.scale, theme);
        let slack = drag::SLACK * self.scale;
        if self.drag.as_mut().is_some_and(|held| held.follow(x, y, slack)) {
            if self.carry(x, y) {
                self.render(renderer, theme)?;
            }
            return Ok(());
        }
        let under = self.layout().hit(x, y, self.scroll);
        if under.is_some() && under != self.selected {
            self.selected = under;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.tracking = false;
        self.glass.glow(None, self.scale, theme);
        // While searching, the selection is what Enter opens, so keep it.
        if self.open && !self.searching() && !self.dragging() && self.selected.is_some() {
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
            // The highlight jumps with what it is behind rather than trailing it.
            self.glass.lens(None, 0.0, theme.hover);
            let (x, y) = self.pointer;
            if self.dragging() {
                self.carry(x, y);
            } else if let Some(under) = layout.hit(x, y, scroll) {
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
        let headings = self.headings();
        let (typing, hint) = match self.naming {
            Some(_) => (self.name.clone(), "Name the group, then press Enter"),
            None => (self.query.clone(), "Type to search apps"),
        };
        let selected = self.selected;
        let scroll = self.scroll;

        // Taken out so that drawing can fill it while the items are borrowed.
        let mut cache = std::mem::take(&mut self.icons);
        let items = self.items();
        let dwrite = &renderer.dwrite;

        // Behind what is selected, where it shows in the scrolling column.
        let lit = selected.and_then(|at| layout.items.get(at)).and_then(|area| {
            let area = layout.on_screen(*area, scroll);
            let view = layout.view;
            let y = (area.y + s).max(view.y);
            let h = (area.y + area.h - s).min(view.y + view.h) - y;
            (h > 0.0).then_some(Bounds { x: area.x + 2.0 * s, y, w: area.w - 4.0 * s, h })
        });
        self.glass.lens(lit, 8.0 * s, theme.hover);

        let drawn = self.glass.draw(|target| {
            draw_glass(target, panel, radius, theme, s.max(1.0))?;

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
            let round = search.h / 2.0;
            fill(target, search, round, theme.hover)?;
            draw_rim(target, search, round, fade(theme.accent, 0.55), s.max(1.0))?;
            let glass = Bounds { x: search.x + 10.0 * s, w: 24.0 * s, ..search };
            text(target, "\u{E721}", &symbols(dwrite, 14.0 * s)?, glass, theme.subtle)?;
            let inside = Bounds { x: search.x + 42.0 * s, w: search.w - 58.0 * s, ..search };
            let typed = if typing.is_empty() {
                // Set back from the caret, which would cross the first letter.
                let after = Bounds { x: inside.x + 4.0 * s, w: inside.w - 4.0 * s, ..inside };
                text(target, hint, &field, after, theme.subtle)?;
                0.0
            } else {
                text(target, &typing, &field, inside, theme.text)?;
                text_width(dwrite, &typing, &field)?.min(inside.w)
            };
            let caret = Bounds {
                x: inside.x + typed,
                y: search.y + (search.h - 18.0 * s) / 2.0,
                w: s.max(1.0),
                h: 18.0 * s,
            };
            fill(target, caret, 0.0, theme.text)?;

            let view = layout.view;
            let painter = Painter { target, renderer, theme, s };
            unsafe { target.PushAxisAlignedClip(&view.rect(), D2D1_ANTIALIAS_MODE_ALIASED) };
            let column = (|| {
                for (label, area) in headings.iter().zip(&layout.headings) {
                    let area = layout.on_screen(*area, scroll);
                    let area = Bounds { x: area.x + 10.0 * s, ..area };
                    text(target, label, &title, area, theme.subtle)?;
                }

                for (index, (item, area)) in items.iter().zip(&layout.items).enumerate() {
                    let area = layout.on_screen(*area, scroll);
                    if area.y + area.h <= view.y || area.y >= view.y + view.h {
                        continue;
                    }
                    let (spot, words, font) = if layout.is_tile(index) {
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
                        (spot, words, &caption)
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
                        (spot, words, &name)
                    };
                    let label = match *item {
                        Item::App(app) => {
                            painter.icon(&mut cache, &app.path, spot)?;
                            &app.name
                        }
                        Item::Group(group) => {
                            painter.folder(&mut cache, &group.apps, spot)?;
                            &group.name
                        }
                    };
                    text(target, label, font, words, theme.text)?;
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
                    y: view.y + (view.h - length) * (scroll / max),
                    w: 3.0 * s,
                    h: length,
                };
                fill(target, thumb, 1.5 * s, fade(theme.subtle, 0.6))?;
            }
            Ok(())
        });
        drop(items);
        self.icons = cache;
        drawn
    }
}

type Icons = HashMap<(String, i32), Option<ID2D1Bitmap>>;

/// What every icon is drawn with.
struct Painter<'a> {
    target: &'a ID2D1RenderTarget,
    renderer: &'a Renderer,
    theme: &'a Theme,
    s: f32,
}

impl Painter<'_> {
    /// The shell's icon for `path`, or an outline where it has none.
    fn icon(&self, cache: &mut Icons, path: &str, spot: Bounds) -> Result<()> {
        let texture = spot.w.ceil() as i32;
        let icon = cache.entry((path.to_string(), texture)).or_insert_with(|| {
            icons::load(self.target, &self.renderer.wic, path, texture).ok()
        });
        match icon {
            Some(bitmap) => unsafe {
                self.target.DrawBitmap(
                    &*bitmap,
                    Some(&spot.rect()),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
                Ok(())
            },
            None => {
                let line = self.s * 2.0;
                draw_rim(self.target, spot, spot.w / 4.0, self.theme.accent, line)
            }
        }
    }

    /// A tile holding the first four icons of a group.
    fn folder(&self, cache: &mut Icons, apps: &[App], spot: Bounds) -> Result<()> {
        let s = self.s;
        let frame = Bounds {
            x: spot.x - 3.0 * s,
            y: spot.y - 3.0 * s,
            w: spot.w + 6.0 * s,
            h: spot.h + 6.0 * s,
        };
        fill(self.target, frame, 9.0 * s, self.theme.hover)?;
        let edge = 14.0 * s;
        let step = spot.w - edge;
        for (at, app) in apps.iter().take(4).enumerate() {
            let small = Bounds {
                x: spot.x + (at % 2) as f32 * step,
                y: spot.y + (at / 2) as f32 * step,
                w: edge,
                h: edge,
            };
            self.icon(cache, &app.path, small)?;
        }
        Ok(())
    }
}

/// The menu is never opened, so it takes no keyboard and paints nothing unless a
/// test asks, and nothing is ever launched.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn path(name: &str) -> String {
        format!("shell:AppsFolder\\{name}")
    }

    fn app(name: &str) -> App {
        App { name: name.into(), path: path(name), target: None }
    }

    /// Three apps: Chrome pinned, and Doom and Quake in a group of games.
    fn menu() -> (StartMenu, &'static Renderer, Theme) {
        let renderer = testing::renderer();
        let mut menu = StartMenu::new(renderer).unwrap();
        menu.size = (WIDTH, HEIGHT);
        menu.apps = vec![app("Chrome"), app("Doom"), app("Quake")];
        menu.pins = vec![path("Chrome")];
        menu.members = vec![("Games".into(), vec![path("Doom"), path("Quake")])];
        menu.arrange();
        (menu, renderer, crate::theme::current(&Config::default()))
    }

    fn middle(menu: &StartMenu, index: usize) -> (f32, f32) {
        let layout = menu.layout();
        let area = layout.on_screen(layout.items[index], menu.scroll);
        (area.x + area.w / 2.0, area.y + area.h / 2.0)
    }

    fn names(menu: &StartMenu) -> Vec<String> {
        menu.items()
            .into_iter()
            .map(|item| match item {
                Item::App(app) => app.name.clone(),
                Item::Group(group) => format!("[{}]", group.name),
            })
            .collect()
    }

    fn type_in(menu: &mut StartMenu, words: &str, renderer: &Renderer, theme: &Theme) {
        for unit in words.encode_utf16() {
            menu.character(unit, renderer, theme).unwrap();
        }
    }

    #[test]
    fn the_front_page_has_pins_then_groups_then_everything() {
        let (menu, ..) = menu();
        assert_eq!(menu.headings(), ["Pinned", "Groups", "All apps"]);
        assert_eq!(names(&menu), ["Chrome", "[Games]", "Chrome", "Doom", "Quake"]);
        assert_eq!(menu.shape(), ([1, 1], Some(3)));
        assert_eq!(menu.selected, None);
    }

    #[test]
    fn a_group_with_nothing_installed_is_left_out() {
        let (mut menu, ..) = menu();
        menu.members = vec![("Gone".into(), vec![path("Uninstalled")])];
        menu.pins.clear();
        menu.arrange();
        assert_eq!(menu.headings(), ["All apps"]);
    }

    #[test]
    fn typing_searches_and_enter_opens_the_first_found() {
        let (mut menu, renderer, theme) = menu();
        type_in(&mut menu, "do", renderer, &theme);
        assert_eq!(menu.headings(), ["Results"]);
        assert_eq!(names(&menu), ["Doom"]);
        assert_eq!(menu.selected, Some(0));
        let reply = menu.key(VK_RETURN, renderer, &theme).unwrap();
        assert_eq!(reply, Reply::Open(path("Doom")));

        type_in(&mut menu, "zz", renderer, &theme);
        assert_eq!(menu.headings(), ["No apps found"]);
        assert_eq!(menu.key(VK_RETURN, renderer, &theme).unwrap(), Reply::Stay);
        assert_eq!(menu.key(VK_ESCAPE, renderer, &theme).unwrap(), Reply::Dismiss);
    }

    #[test]
    fn what_is_typed_is_kept_sensible() {
        let (mut menu, renderer, theme) = menu();
        type_in(&mut menu, " a😀\tb", renderer, &theme);
        assert_eq!(menu.query, "a😀b");
        type_in(&mut menu, "\u{8}", renderer, &theme);
        assert_eq!(menu.query, "a😀");
        type_in(&mut menu, "\u{7f}", renderer, &theme);
        assert_eq!(menu.query, "");
        type_in(&mut menu, &"x".repeat(TEXT_LIMIT + 10), renderer, &theme);
        assert_eq!(menu.query.len(), TEXT_LIMIT);
    }

    #[test]
    fn a_group_is_entered_and_left() {
        let (mut menu, renderer, theme) = menu();
        let (x, y) = middle(&menu, 1);
        assert!(matches!(menu.subject_at(x, y), Some(Subject::Group(name)) if name == "Games"));
        assert_eq!(menu.release(x, y, renderer, &theme).unwrap(), Reply::Stay);
        assert_eq!(menu.folder(), Some("Games"));
        assert_eq!(names(&menu), ["Doom", "Quake"]);
        assert_eq!(menu.headings(), ["‹   Games"]);

        // Escape goes back to the group's own tile.
        assert_eq!(menu.key(VK_ESCAPE, renderer, &theme).unwrap(), Reply::Stay);
        assert_eq!((menu.folder(), menu.selected), (None, Some(1)));

        // So does backspace with nothing typed, and a click on the heading.
        menu.enter("Games".into());
        type_in(&mut menu, "\u{8}", renderer, &theme);
        assert_eq!(menu.folder(), None);
        menu.enter("Games".into());
        let layout = menu.layout();
        let heading = layout.on_screen(layout.headings[0], 0.0);
        menu.release(heading.x + 4.0, heading.y + 4.0, renderer, &theme).unwrap();
        assert_eq!(menu.folder(), None);
    }

    #[test]
    fn a_click_on_an_app_opens_it() {
        let (mut menu, renderer, theme) = menu();
        let (x, y) = middle(&menu, 0);
        assert!(matches!(menu.subject_at(x, y), Some(Subject::App(app)) if app.name == "Chrome"));
        menu.press(x, y);
        let reply = menu.release(x, y, renderer, &theme).unwrap();
        assert_eq!(reply, Reply::Open(path("Chrome")));
        assert!(menu.subject_at(1.0, 1.0).is_none());
    }

    #[test]
    fn a_pinned_program_is_treated_as_the_app_it_belongs_to() {
        let (mut menu, ..) = menu();
        let target = |name: &str, target: &str| App { target: Some(target.into()), ..app(name) };
        menu.apps = vec![
            target("Editor", "C:\\Editor\\edit.exe"),
            target("Web app", "C:\\Browser\\proxy.exe"),
            target("Other web app", "C:\\Browser\\proxy.exe"),
        ];
        let entry = |path: &str| App { name: "Pin".into(), path: path.into(), target: None };
        let found = |path: &str| menu.installed_path(&entry(path));
        assert_eq!(found("c:\\editor\\EDIT.exe"), path("Editor"));
        assert_eq!(found(&path("Web app")), path("Web app"));
        // Shared by two apps, or belonging to none.
        assert_eq!(found("C:\\Browser\\proxy.exe"), "C:\\Browser\\proxy.exe");
        assert_eq!(found("C:\\tool.exe"), "C:\\tool.exe");
    }

    #[test]
    fn arrows_move_the_selection() {
        let (mut menu, renderer, theme) = menu();
        menu.key(VK_DOWN, renderer, &theme).unwrap();
        assert_eq!(menu.selected, Some(0));
        menu.key(VK_DOWN, renderer, &theme).unwrap();
        assert_eq!(menu.selected, Some(1));
        menu.key(VK_UP, renderer, &theme).unwrap();
        assert_eq!(menu.selected, Some(0));
        menu.pointer_left(renderer, &theme).unwrap();
        // Only an open menu forgets what was pointed at.
        assert_eq!(menu.selected, Some(0));
    }

    #[test]
    fn a_new_group_is_named_in_the_search_box() {
        let (mut menu, renderer, theme) = menu();
        menu.start_naming(Naming::New(path("Chrome")), renderer, &theme).unwrap();
        assert_eq!(menu.key(VK_RETURN, renderer, &theme).unwrap(), Reply::Stay);
        assert!(menu.naming.is_some() && menu.subject_at(100.0, 120.0).is_none());

        // The bar divides a name from a path in the settings, so it is refused.
        type_in(&mut menu, " Web | stuff ", renderer, &theme);
        let reply = menu.key(VK_RETURN, renderer, &theme).unwrap();
        let change = Change::NewGroup { name: "Web  stuff".into(), path: path("Chrome") };
        assert_eq!(reply, Reply::Change(change));
        assert!(menu.naming.is_none() && menu.query.is_empty());
    }

    #[test]
    fn renaming_starts_from_the_old_name_and_can_be_given_up() {
        let (mut menu, renderer, theme) = menu();
        menu.enter("Games".into());
        menu.start_naming(Naming::Rename("Games".into()), renderer, &theme).unwrap();
        type_in(&mut menu, "!", renderer, &theme);
        let reply = menu.key(VK_RETURN, renderer, &theme).unwrap();
        let change = Change::RenameGroup { from: "Games".into(), to: "Games!".into() };
        assert_eq!(reply, Reply::Change(change));
        // The group on show is followed to its new name.
        assert_eq!(menu.folder.as_deref(), Some("Games!"));

        menu.start_naming(Naming::Rename("Games".into()), renderer, &theme).unwrap();
        menu.key(VK_ESCAPE, renderer, &theme).unwrap();
        assert!(menu.naming.is_none());
        menu.start_naming(Naming::Rename("Games".into()), renderer, &theme).unwrap();
        menu.release(1.0, 1.0, renderer, &theme).unwrap();
        assert!(menu.naming.is_none());
    }

    fn drag(menu: &mut StartMenu, from: usize, to: usize, renderer: &Renderer, theme: &Theme) {
        let ((x, y), (to_x, to_y)) = (middle(menu, from), middle(menu, to));
        menu.press(x, y);
        menu.pointer_moved(to_x, to_y, renderer, theme).unwrap();
    }

    #[test]
    fn dragging_saves_the_new_order_of_pins_groups_and_members() {
        let (mut menu, renderer, theme) = menu();
        menu.pins = vec![path("Chrome"), path("Doom")];
        menu.members.push(("Work".into(), vec![path("Chrome")]));
        menu.arrange();

        drag(&mut menu, 0, 1, renderer, &theme);
        let reply = menu.release(0.0, 0.0, renderer, &theme).unwrap();
        let pins = Change::ReorderPins(vec![path("Doom"), path("Chrome")]);
        assert_eq!(reply, Reply::Change(pins));

        drag(&mut menu, 2, 3, renderer, &theme);
        let reply = menu.release(0.0, 0.0, renderer, &theme).unwrap();
        let groups = Change::ReorderGroups(vec!["Work".into(), "Games".into()]);
        assert_eq!(reply, Reply::Change(groups));

        menu.enter("Games".into());
        drag(&mut menu, 1, 0, renderer, &theme);
        let reply = menu.release(0.0, 0.0, renderer, &theme).unwrap();
        let members = Change::ReorderMembers {
            group: "Games".into(),
            paths: vec![path("Quake"), path("Doom")],
        };
        assert_eq!(reply, Reply::Change(members));
    }

    #[test]
    fn a_drag_is_undone_by_escape_or_losing_the_mouse() {
        let (mut menu, renderer, theme) = menu();
        menu.pins = vec![path("Chrome"), path("Doom")];
        menu.arrange();
        let first = |menu: &StartMenu| names(menu)[0].clone();

        drag(&mut menu, 0, 1, renderer, &theme);
        assert_eq!(first(&menu), "Doom");
        assert_eq!(menu.key(VK_ESCAPE, renderer, &theme).unwrap(), Reply::Stay);
        assert_eq!(first(&menu), "Chrome");
        // Nothing left to save.
        assert_eq!(menu.release(0.0, 0.0, renderer, &theme).unwrap(), Reply::Stay);

        drag(&mut menu, 0, 1, renderer, &theme);
        menu.cancel_drag(renderer, &theme).unwrap();
        assert_eq!(first(&menu), "Chrome");
    }

    #[test]
    fn the_list_of_all_apps_and_search_results_are_not_dragged() {
        let (mut menu, renderer, theme) = menu();
        let (x, y) = middle(&menu, 3);
        menu.press(x, y);
        assert!(menu.drag.is_none());
        type_in(&mut menu, "c", renderer, &theme);
        let (x, y) = middle(&menu, 0);
        menu.press(x, y);
        assert!(menu.drag.is_none());
    }

    #[test]
    fn the_wheel_stops_at_both_ends() {
        let (mut menu, renderer, theme) = menu();
        menu.apps = (0..60).map(|at| app(&format!("App {at}"))).collect();
        menu.arrange();
        menu.wheel(-1.0, renderer, &theme).unwrap();
        assert_eq!(menu.scroll, 108.0);
        menu.wheel(-1000.0, renderer, &theme).unwrap();
        assert_eq!(menu.scroll, menu.layout().max_scroll());
        menu.wheel(1000.0, renderer, &theme).unwrap();
        assert_eq!(menu.scroll, 0.0);
    }

    #[test]
    fn a_closed_menu_stays_closed() {
        let (mut menu, renderer, theme) = menu();
        menu.close().unwrap();
        menu.dismiss().unwrap();
        menu.refresh_apps(renderer, &theme).unwrap();
        menu.update(&Config::default(), renderer, &theme).unwrap();
        assert!(!menu.open);
        assert_eq!(menu.apps.len(), 3);
    }

    #[test]
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let (mut menu, renderer, theme) = menu();
        let system = |name: &str, file: &str| App {
            name: name.into(),
            path: format!("C:\\Windows\\{file}"),
            target: None,
        };
        menu.apps = vec![
            system("Calculator", "System32\\calc.exe"),
            system("Character Map", "System32\\charmap.exe"),
            system("Command Prompt", "System32\\cmd.exe"),
            system("Explorer", "explorer.exe"),
            system("Magnifier", "System32\\magnify.exe"),
            system("Notepad", "System32\\notepad.exe"),
            system("Registry Editor", "regedit.exe"),
            system("Task Manager", "System32\\Taskmgr.exe"),
        ];
        menu.pins = menu.apps.iter().take(4).map(|app| app.path.clone()).collect();
        let games = menu.apps.iter().skip(4).map(|app| app.path.clone()).collect();
        menu.members = vec![("Tools".into(), games)];
        menu.arrange();
        menu.selected = Some(1);
        testing::look("start", (WIDTH, HEIGHT), theme.tint, 16.0, || {
            menu.open = true;
            menu.render(renderer, &theme).unwrap();
        });
        menu.open = false;
    }

    #[test]
    fn the_menu_paints_pins_groups_and_results() {
        let (mut menu, renderer, theme) = menu();
        menu.glass.place(0, 0, WIDTH as i32, HEIGHT as i32).unwrap();
        // Painted, but the window is never shown.
        menu.open = true;
        menu.render(renderer, &theme).unwrap();
        menu.enter("Games".into());
        menu.render(renderer, &theme).unwrap();
        type_in(&mut menu, "nothing like it", renderer, &theme);
        menu.close().unwrap();
        assert!(!menu.open && menu.icons.is_empty());
    }
}
