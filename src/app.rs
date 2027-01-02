//! Owns the state and routes window messages to the panels.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE};
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetForegroundWindow, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterWindowMessageW, ShowWindow, ASFW_ANY, MB_ICONINFORMATION, MB_OK, SW_HIDE,
    SW_SHOWNOACTIVATE, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DISPLAYCHANGE,
    WM_CAPTURECHANGED, WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED, WM_ENDSESSION, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER,
};

use crate::apps::Action;
use crate::config::{self, Config, Setting};
use crate::dialog::{self, Pick};
use crate::dock::{self, Dock};
use crate::feed::{Feed, FEED_MESSAGE};
use crate::flyout;
use crate::folder::{self, Folder};
use crate::glass::Renderer;
use crate::island::{Island, CLOCK_TIMER};
use crate::media;
use crate::menu::{self, MenuItem};
use crate::overflow::Overflow;
use crate::quick::{self, Quick};
use crate::settings::{self, Request, Settings};
use crate::update;
use crate::start::{self, Change, Naming, Reply, StartMenu, Subject};
use crate::taskbar::{Moved, Taskbar, APPBAR_MESSAGE, POLL_TIMER};
use crate::theme::{self, Theme};
use crate::tools;
use crate::tray;
use crate::widgets::{self, Click};
use crate::memory::Trim;
use crate::win;
use crate::{apps, native, search, wallpaper, windows_list, winkey};

struct App {
    /// Shared so that a menu can draw while nothing is borrowed.
    renderer: Rc<Renderer>,
    config: Config,
    theme: Theme,
    dock: Dock,
    island: Island,
    taskbar: Taskbar,
    start: StartMenu,
    settings: Settings,
    /// The panels behind the taskbar's caret and its network and sound symbols.
    overflow: Overflow,
    quick: Quick,
    /// The one a pinned group opens.
    folder: Folder,
    /// The figures and what is playing, read in the background.
    feed: Feed,
    /// Everything is hidden while something is full-screen. Two sources report
    /// it and they do not always agree, so each keeps its own answer.
    fullscreen_polled: bool,
    fullscreen_announced: bool,
    /// Why the taskbar could not be turned on at the last refresh.
    taskbar_error: Option<String>,
    /// Hands idle memory back.
    trim: Trim,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Message numbers Windows assigns at run time.
    static SHELL_HOOK: Cell<u32> = const { Cell::new(0) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// Known without borrowing the app, which may be busy when focus changes.
    static START_WINDOW: Cell<isize> = const { Cell::new(0) };
    static SETTINGS_WINDOW: Cell<isize> = const { Cell::new(0) };
    static ISLAND_WINDOW: Cell<isize> = const { Cell::new(0) };
    static OVERFLOW_WINDOW: Cell<isize> = const { Cell::new(0) };
    static QUICK_WINDOW: Cell<isize> = const { Cell::new(0) };
    static FOLDER_WINDOW: Cell<isize> = const { Cell::new(0) };
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("Vitrine")
}

pub fn log(message: &str) {
    // A test must not write into the real log.
    if cfg!(test) {
        eprintln!("{message}");
        return;
    }
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("vitrine.log"));
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{message}");
    }
}

fn settings_path() -> PathBuf {
    data_dir().join("config.txt")
}

/// Reads the settings, writing the commented default file on first run.
fn load_config() -> Config {
    let path = settings_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => config::parse(&text),
        Err(error) => {
            if error.kind() == std::io::ErrorKind::NotFound {
                let _ = std::fs::create_dir_all(data_dir());
                let _ = std::fs::write(&path, config::DEFAULT_TEXT);
            } else {
                log(&format!("cannot read settings: {error}"));
            }
            config::parse(config::DEFAULT_TEXT)
        }
    }
}

/// Rewrites the settings file, leaving alone what `edit` does not touch.
fn edit_settings(edit: impl FnOnce(&str) -> String) {
    let path = settings_path();
    let saved = std::fs::read_to_string(&path)
        .and_then(|text| std::fs::write(&path, edit(&text)));
    if let Err(error) = saved {
        log(&format!("cannot save settings: {error}"));
    }
}

/// A settings path as it is used, with variables filled in.
fn expanded(raw: &str) -> String {
    config::expand_env(raw, |name| std::env::var(name).ok())
}

fn add_pin(path: &str) {
    edit_settings(|text| config::add_line(text, "pin", path));
}

fn remove_pins(paths: &[String]) {
    edit_settings(|text| without_pins(text, paths));
}

fn without_pins(text: &str, paths: &[String]) -> String {
    config::edit_lines(text, "pin", |raw| {
        let pin = expanded(raw);
        (!paths.iter().any(|path| search::same_path(path, &pin))).then(|| raw.to_string())
    })
}

/// Puts the pins' lines in the order of `order`, which holds them as used.
fn reorder_pins(order: &[String]) {
    edit_settings(|text| pins_in_order(text, order));
}

fn pins_in_order(text: &str, order: &[String]) -> String {
    config::reorder_lines(text, "pin", |raw| {
        let pin = expanded(raw);
        order.iter().position(|path| search::same_path(path, &pin))
    })
}

/// Puts the groups in the order their names are given.
fn reorder_groups(order: &[String]) {
    edit_settings(|text| groups_in_order(text, order));
}

fn groups_in_order(text: &str, order: &[String]) -> String {
    config::reorder_lines(text, "group", |value| {
        let (name, _) = config::split_group(value)?;
        order.iter().position(|known| known == name)
    })
}

/// Puts the apps of one group in the order of `order`.
fn reorder_members(group: &str, order: &[String]) {
    edit_settings(|text| members_in_order(text, group, order));
}

fn members_in_order(text: &str, group: &str, order: &[String]) -> String {
    config::reorder_lines(text, "group", |value| {
        let (name, path) = config::split_group(value)?;
        let path = expanded(path);
        (name == group).then(|| order.iter().position(|p| search::same_path(p, &path)))?
    })
}

fn add_to_group(name: &str, path: &str) {
    edit_settings(|text| config::add_line(text, "group", &format!("{name} | {path}")));
}

/// Takes `app` out of one group.
fn remove_from_group(name: &str, app: &search::App) {
    edit_settings(|text| {
        let text = group_without(text, name, app);
        // With nothing left in it, the group is gone and so is its pin.
        if config::gather(&config::parse(&text).groups).iter().any(|(known, _)| known == name) {
            text
        } else {
            pin_renamed(&text, name, None)
        }
    });
}

fn group_without(text: &str, name: &str, app: &search::App) -> String {
    config::edit_lines(text, "group", |value| {
        let leaving = config::split_group(value).is_some_and(|(group, path)| {
            group == name && search::is_entry(app, &expanded(path))
        });
        (!leaving).then(|| value.to_string())
    })
}

/// Renames a group, or with no new name deletes it. Its pin goes with it.
fn rename_group(name: &str, to: Option<&str>) {
    edit_settings(|text| pin_renamed(&group_renamed(text, name, to), name, to));
}

/// Moves the taskbar's pin of the group `name` to its new name, or takes it
/// away. Joining a group that is pinned already leaves one pin.
fn pin_renamed(text: &str, name: &str, to: Option<&str>) -> String {
    let old = config::pin_of_group(name);
    let new = to.map(config::pin_of_group);
    let taken = |new: &str| {
        config::parse(text).pins.iter().any(|pin| pin == new && new != old.as_str())
    };
    let new = new.filter(|new| !taken(new));
    config::edit_lines(text, "pin", |value| {
        if value == old {
            new.clone()
        } else {
            Some(value.to_string())
        }
    })
}

fn group_renamed(text: &str, name: &str, to: Option<&str>) -> String {
    config::edit_lines(text, "group", |value| match config::split_group(value) {
        Some((group, path)) if group == name => to.map(|to| format!("{to} | {path}")),
        _ => Some(value.to_string()),
    })
}

impl App {
    /// Re-reads theme and screen metrics, then repaints the panels.
    fn refresh(&mut self) -> Result<()> {
        // It is placed and coloured when it opens, as are the taskbar's panels.
        self.start.close()?;
        self.close_flyouts()?;
        self.theme = theme::current(&self.config);
        self.feed.want(self.config.stats, self.config.media);
        self.taskbar_error = None;
        if self.config.taskbar {
            if let Err(error) = self.taskbar.enable(&self.config, &self.theme) {
                // Keep the dock, so there is still something to use.
                log(&format!("taskbar: {error}"));
                self.taskbar.disable();
                self.taskbar_error = Some(error);
            }
        } else {
            self.taskbar.disable();
        }
        if !self.taskbar.active {
            // Only a registered app bar hears when full-screen ends.
            self.fullscreen_announced = false;
        }
        if !self.taskbar.active {
            self.dock.configure(&self.config, &self.theme)?;
            self.dock.render(&self.renderer, &self.theme)?;
        }
        self.island.configure(&self.config, &self.theme)?;
        self.island.render(&self.renderer, &self.theme)?;
        self.taskbar.render(&self.renderer, &self.theme)?;
        self.show_panels();
        self.settings.render(&self.config, &self.theme, &self.renderer)
    }

    fn close_flyouts(&mut self) -> Result<()> {
        self.overflow.close()?;
        self.folder.close()?;
        self.quick.close()
    }

    /// The caret, the symbols or a group was clicked: opens its panel, or
    /// closes it.
    fn toggle_flyout(&mut self, click: Click) -> Result<()> {
        let centre = self.taskbar.above(click);
        let group = match click {
            Click::Group(at) => self.taskbar.group(at),
            _ => None,
        };
        let Self { renderer, theme, start, overflow, quick, folder, .. } = self;
        let open = match click {
            Click::Tray => overflow.fly.open,
            // Another group's button moves the panel to it.
            Click::Group(_) => {
                folder.fly.open && group.as_ref().is_some_and(|(name, _)| *name == folder.name)
            }
            _ => quick.fly.open,
        };
        if open {
            overflow.dismiss()?;
            folder.dismiss()?;
            return quick.dismiss();
        }
        start.close()?;
        overflow.close()?;
        folder.close()?;
        quick.close()?;
        match (click, group) {
            (Click::Tray, _) => overflow.open(centre, renderer, theme),
            (_, Some((name, entries))) => folder.open(centre, name, entries, renderer, theme),
            (Click::Group(_), None) => Ok(()),
            _ => quick.open(centre, renderer, theme),
        }
    }

    /// The Start button was pressed, or the Windows key tapped.
    fn toggle_start(&mut self) -> Result<()> {
        self.close_flyouts()?;
        if self.start.open {
            return self.start.dismiss();
        }
        let over = self.taskbar.start_piece();
        self.start.open(over, &self.config, &self.theme, &self.renderer)
    }

    /// Takes on the colours as they are now set, without moving anything.
    fn recolor(&mut self) -> Result<()> {
        self.theme = theme::current(&self.config);
        for panel in [&self.dock.glass, &self.taskbar.glass] {
            panel.set_tint(self.theme.tint)?;
        }
        if !self.taskbar.active {
            self.dock.render(&self.renderer, &self.theme)?;
        }
        // Its glass depends on whether a tab is open, which it settles itself.
        self.island.configure(&self.config, &self.theme)?;
        self.island.render(&self.renderer, &self.theme)?;
        self.taskbar.render(&self.renderer, &self.theme)
    }

    /// Writes changed settings to the file and shows them.
    fn save(&mut self, changes: &[Setting]) -> Result<()> {
        edit_settings(|text| {
            changes.iter().fold(text.to_string(), |text, change| {
                let (key, value) = change.line();
                config::set_value(&text, key, &value)
            })
        });
        changes.iter().for_each(|change| change.apply(&mut self.config));
        if changes.iter().all(only_colors) {
            self.recolor()
        } else if changes.iter().all(|c| matches!(c, Setting::WallpaperFolder(_))) {
            Ok(())
        } else if changes.iter().all(only_island) {
            // A full refresh would disturb the tab being typed in.
            self.island.configure(&self.config, &self.theme)?;
            self.island.render(&self.renderer, &self.theme)
        } else {
            self.refresh()
        }
    }

    /// Shows a setting a slider is being dragged to, without saving it. Sizes
    /// wait for the release, since they reload every icon.
    fn preview(&mut self, change: &Setting) -> Result<()> {
        change.apply(&mut self.config);
        if only_colors(change) {
            self.recolor()?;
        }
        Ok(())
    }

    /// Reads the settings again after changing the pins or groups, without the
    /// full refresh that would close the Start menu.
    fn apply_lists(&mut self) -> Result<()> {
        self.config = load_config();
        if self.taskbar.active {
            if let Err(error) = self.taskbar.enable(&self.config, &self.theme) {
                log(&format!("taskbar: {error}"));
            }
            self.taskbar.render(&self.renderer, &self.theme)?;
        } else {
            self.dock.configure(&self.config, &self.theme)?;
            self.dock.render(&self.renderer, &self.theme)?;
        }
        // What it lists may have changed.
        self.folder.close()?;
        self.start.update(&self.config, &self.renderer, &self.theme)?;
        self.settings.set_pins(&self.config);
        self.settings.render(&self.config, &self.theme, &self.renderer)
    }

    fn open_settings(&mut self) -> Result<()> {
        self.start.close()?;
        self.settings.open(&self.config, &self.theme, &self.renderer)
    }

    /// Typing, pointing and clicking in the settings window.
    fn settings_input(&mut self, message: u32, wparam: usize, lparam: LPARAM) -> Result<Request> {
        let Self { config, theme, settings, .. } = self;
        if !settings.open {
            return Ok(Request::Stay);
        }
        let (x, y) = win::pointer(lparam);
        Ok(match message {
            WM_KEYDOWN => settings.key(VIRTUAL_KEY(wparam as u16)),
            WM_LBUTTONDOWN => settings.pointer_down(x, y, config),
            WM_LBUTTONUP => settings.pointer_up(x, y, config, theme),
            WM_MOUSEMOVE => settings.pointer_moved(x, y, config),
            WM_MOUSELEAVE => settings.pointer_left(),
            WM_CAPTURECHANGED => settings.drag_lost(),
            WM_MOUSEWHEEL => {
                let notches = win::wheel_notches(wparam);
                settings.wheel(notches, config)
            }
            _ => Request::Stay,
        })
    }

    fn show_panels(&mut self) {
        let visible = [
            (self.dock.glass.hwnd, !self.taskbar.active),
            (self.island.glass.hwnd, true),
            (self.taskbar.glass.hwnd, self.taskbar.active),
        ];
        let hidden = self.fullscreen_polled || self.fullscreen_announced;
        // Over a full-screen program the key is Windows', whose menu can show.
        winkey::take(self.taskbar.active && !hidden);
        if hidden {
            if let Err(error) = self.start.close() {
                log(&format!("start menu: {error}"));
            }
            if let Err(error) = self.close_flyouts() {
                log(&format!("taskbar panel: {error}"));
            }
        }
        for (hwnd, wanted) in visible {
            let show = if wanted && !hidden { SW_SHOWNOACTIVATE } else { SW_HIDE };
            let _ = unsafe { ShowWindow(hwnd, show) };
        }
    }

    fn message(&mut self, hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Result<()> {
        let on_dock = hwnd == self.dock.glass.hwnd;
        let on_bar = hwnd == self.taskbar.glass.hwnd;
        let on_island = hwnd == self.island.glass.hwnd;
        if !on_dock && !on_island && !on_bar {
            return Ok(());
        }
        let (x, y) = win::pointer(lparam);
        // A release or lost capture that ends a drag is dealt with here.
        let dragged = match message {
            WM_LBUTTONUP if on_dock => self.dock.release().map(|order| Some(Moved::Pins(order))),
            WM_LBUTTONUP if on_bar => self.taskbar.release().map(Some),
            WM_CAPTURECHANGED if on_dock => self.dock.cancel_drag().then_some(None),
            WM_CAPTURECHANGED if on_bar => self.taskbar.cancel_drag().then_some(None),
            _ => None,
        };
        if let Some(moved) = dragged {
            match moved {
                Some(Moved::Pins(order)) => reorder_pins(&order),
                // The bar shows it already: nothing else is to be read again,
                // which would hold up the glide.
                Some(Moved::Pieces(order)) => {
                    let (key, value) = Setting::TaskbarOrder(Some(order)).line();
                    edit_settings(|text| config::set_value(text, key, &value));
                    self.config.taskbar_order = Some(order);
                    return Ok(());
                }
                None => {}
            }
            // Reads the settings back, which undoes an abandoned drag.
            return self.apply_lists();
        }
        if on_bar && message == WM_LBUTTONUP {
            return match self.taskbar.click(x, y) {
                click @ (Click::Tray | Click::Quick | Click::Group(_)) => {
                    self.toggle_flyout(click)
                }
                Click::Start => self.toggle_start(),
                click => {
                    widget_clicked(click, &self.feed);
                    self.close_flyouts()?;
                    self.start.close()
                }
            };
        }
        let Self { renderer, theme, dock, taskbar, start, feed, .. } = self;
        match message {
            WM_LBUTTONDOWN if on_dock => dock.press(x, y),
            WM_LBUTTONDOWN if on_bar => taskbar.press(x, y),
            WM_MOUSEMOVE if on_dock => dock.pointer_moved(x, y, renderer, theme)?,
            WM_MOUSEMOVE if on_bar => taskbar.pointer_moved(x, y, renderer, theme)?,
            WM_MOUSELEAVE if on_dock => dock.pointer_left(),
            WM_MOUSELEAVE if on_bar => taskbar.pointer_left(renderer, theme)?,
            // A click on any other panel also closes the Start menu, after
            // acting, while the menu may still hold the foreground.
            WM_LBUTTONUP if on_dock => {
                widget_clicked(dock.click(x, y), feed);
                start.close()?;
            }
            WM_MBUTTONUP if on_bar => {
                let button = taskbar.button_at(x, y).filter(|b| b.members.is_empty());
                if let Some(button) = button {
                    dock::open(&button.launch);
                    start.close()?;
                }
            }
            APPBAR_MESSAGE if on_bar => match wparam as u32 {
                ABN_POSCHANGED if taskbar.active => {
                    taskbar.place()?;
                    taskbar.render(renderer, theme)?;
                }
                ABN_FULLSCREENAPP => {
                    self.fullscreen_announced = lparam.0 != 0 && win::foreground_fills_screen();
                    self.show_panels();
                }
                _ => {}
            },
            // One panel is enough to notice a change that affects them all.
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE
            | WM_DWMCOLORIZATIONCOLORCHANGED
                if on_island =>
            {
                self.refresh()?
            }
            _ => {}
        }
        Ok(())
    }

    /// Typing, pointing and clicking in the island.
    fn island_input(&mut self, message: u32, wparam: usize, lparam: LPARAM) -> Result<()> {
        let Self { renderer, theme, island, start, feed, overflow, quick, folder, .. } = self;
        let (x, y) = win::pointer(lparam);
        let save = match message {
            WM_KEYDOWN => {
                island.key(VIRTUAL_KEY(wparam as u16), renderer, theme)?;
                None
            }
            WM_CHAR => island.character(wparam as u16, renderer, theme)?,
            WM_LBUTTONDOWN => {
                island.press(x, y, renderer, theme)?;
                None
            }
            WM_LBUTTONUP => {
                let save = match island.player_at(x, y) {
                    Some(button) => {
                        widget_clicked(Click::Media(button), feed);
                        None
                    }
                    None => island.release(x, y, renderer, theme)?,
                };
                // As for a click on any other panel.
                start.close()?;
                overflow.close()?;
                folder.close()?;
                quick.close()?;
                save
            }
            WM_MOUSEMOVE => {
                island.pointer_moved(x, y, renderer, theme)?;
                None
            }
            WM_MOUSELEAVE => {
                island.pointer_left(renderer, theme)?;
                None
            }
            WM_CAPTURECHANGED => {
                island.capture_lost();
                None
            }
            WM_MOUSEWHEEL => {
                let notches = win::wheel_notches(wparam);
                island.wheel(notches, renderer, theme)?;
                None
            }
            _ => None,
        };
        match save {
            Some(setting) => self.save(&[setting]),
            None => Ok(()),
        }
    }

    /// Typing, pointing and clicking in the Start menu.
    fn start_input(&mut self, message: u32, wparam: usize, lparam: LPARAM) -> Result<Reply> {
        let Self { renderer, theme, start, .. } = self;
        if !start.open {
            // Messages still queued from before it closed.
            return Ok(Reply::Stay);
        }
        let (x, y) = win::pointer(lparam);
        match message {
            WM_KEYDOWN => return start.key(VIRTUAL_KEY(wparam as u16), renderer, theme),
            WM_LBUTTONDOWN => start.press(x, y),
            WM_LBUTTONUP => return start.release(x, y, renderer, theme),
            WM_CAPTURECHANGED => start.cancel_drag(renderer, theme)?,
            WM_CHAR => start.character(wparam as u16, renderer, theme)?,
            WM_MOUSEWHEEL => {
                let notches = win::wheel_notches(wparam);
                start.wheel(notches, renderer, theme)?;
            }
            WM_MOUSEMOVE => start.pointer_moved(x, y, renderer, theme)?,
            WM_MOUSELEAVE => start.pointer_left(renderer, theme)?,
            _ => {}
        }
        Ok(Reply::Stay)
    }

    /// Passes the latest figures and news of what is playing to the bars.
    fn feed_changed(&mut self) -> Result<()> {
        let latest = self.feed.latest();
        let docked = !self.taskbar.active;
        self.taskbar.take(latest.clone(), &self.renderer, &self.theme)?;
        self.island.take(latest.clone(), &self.renderer, &self.theme)?;
        self.dock.take(latest, docked, &self.renderer, &self.theme)
    }

    fn timer(&mut self, hwnd: HWND, id: usize) -> Result<()> {
        if hwnd == self.island.glass.hwnd {
            if id == CLOCK_TIMER {
                let fullscreen = win::fullscreen_app_running();
                if fullscreen != self.fullscreen_polled {
                    self.fullscreen_polled = fullscreen;
                    self.show_panels();
                }
                // Not under a panel being used, which would fetch it all back.
                if !self.start.open && !self.settings.open {
                    self.trim.tick(Instant::now());
                }
            }
            self.island.timer(id, &self.renderer, &self.theme)
        } else if hwnd == self.taskbar.glass.hwnd && id == POLL_TIMER {
            self.taskbar.update(&self.renderer, &self.theme)
        } else if hwnd == self.taskbar.glass.hwnd {
            self.taskbar.timer(id, &self.renderer, &self.theme)
        } else {
            self.dock.timer(id, &self.renderer, &self.theme)
        }
    }
}

pub fn start() -> Result<()> {
    win::register_class()?;
    unsafe {
        SHELL_HOOK.set(RegisterWindowMessageW(w!("SHELLHOOK")));
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
    }
    // Left behind by a run whose guard never got to restore the taskbar.
    native::restore();

    let renderer = Rc::new(Renderer::new()?);
    let config = load_config();
    let theme = theme::current(&config);
    let dock = Dock::new(&renderer)?;
    let island = Island::new(&renderer, data_dir())?;
    ISLAND_WINDOW.set(island.glass.hwnd.0 as isize);
    let taskbar = Taskbar::new(&renderer)?;
    let start = StartMenu::new(&renderer)?;
    START_WINDOW.set(start.glass.hwnd.0 as isize);
    let settings = Settings::new(&renderer)?;
    SETTINGS_WINDOW.set(settings.glass.hwnd.0 as isize);
    let overflow = Overflow::new(&renderer)?;
    OVERFLOW_WINDOW.set(overflow.fly.glass.hwnd.0 as isize);
    let folder = Folder::new(&renderer)?;
    FOLDER_WINDOW.set(folder.fly.glass.hwnd.0 as isize);
    let quick = Quick::new(&renderer)?;
    QUICK_WINDOW.set(quick.fly.glass.hwnd.0 as isize);
    let feed = Feed::start(island.glass.hwnd);
    let mut app = App {
        renderer,
        config,
        theme,
        dock,
        island,
        taskbar,
        start,
        settings,
        overflow,
        folder,
        quick,
        feed,
        fullscreen_polled: false,
        fullscreen_announced: false,
        taskbar_error: None,
        trim: Trim::new(),
    };
    app.refresh()?;
    APP.with(|slot| *slot.borrow_mut() = Some(app));
    Ok(())
}

pub fn stop() {
    if let Some(mut app) = APP.with(|slot| slot.borrow_mut().take()) {
        app.island.flush();
        app.taskbar.disable();
    }
}

/// Carries out a click on the player or the figures.
fn widget_clicked(click: Click, feed: &Feed) {
    use widgets::Button;
    match click {
        Click::Media(Button::Previous) => feed.send(media::Command::Previous),
        Click::Media(Button::PlayPause) => feed.send(media::Command::PlayPause),
        Click::Media(Button::Next) => feed.send(media::Command::Next),
        Click::Media(Button::Open) => {
            if let Some(playing) = feed.latest().playing {
                open_player(&playing.app);
            }
        }
        Click::Stats => dock::open("taskmgr.exe"),
        Click::Done | Click::Start | Click::Tray | Click::Quick | Click::Group(_) => {}
    }
}

/// Brings the player's window forward, or opens the player if it has none.
fn open_player(app: &str) {
    if let Some(window) = windows_list::player(app) {
        windows_list::activate(window);
        return;
    }
    let entry = format!("shell:AppsFolder\\{app}");
    if apps::exists(&entry) {
        dock::open(&entry);
    }
}

/// Changes that only the island shows.
fn only_island(change: &Setting) -> bool {
    matches!(
        change,
        Setting::IslandTabs(_)
            | Setting::WeatherCity(_)
            | Setting::WeatherUnits(_)
            | Setting::FocusMinutes(_)
            | Setting::BreakMinutes(_)
    )
}

/// Changes that only repaint.
fn only_colors(change: &Setting) -> bool {
    matches!(
        change,
        Setting::Theme(_) | Setting::GlassColor(_) | Setting::Accent(_) | Setting::Tint(_)
    )
}

/// Runs `action` on the app unless it is already busy. Win32 calls can send
/// messages back into the window procedure, and those nested ones are skipped.
fn with<T>(action: impl FnOnce(&mut App) -> Result<T>) -> Option<T> {
    APP.with(|slot| {
        let mut app = slot.try_borrow_mut().ok()?;
        match action(app.as_mut()?) {
            Ok(value) => Some(value),
            Err(error) => {
                log(&format!("{error}"));
                None
            }
        }
    })
}

/// Shows a menu and returns the chosen id, or 0. It pumps messages, so nothing
/// is borrowed while it shows.
fn popup(owner: HWND, items: &[MenuItem]) -> usize {
    let Some((renderer, theme)) = with(|app| Ok((Rc::clone(&app.renderer), app.theme))) else {
        return 0;
    };
    menu::show(owner, items, &renderer, &theme).unwrap_or_else(|error| {
        log(&format!("menu: {error}"));
        0
    })
}

fn report_taskbar(error: Option<Option<String>>) {
    if let Some(Some(error)) = error {
        let text = HSTRING::from(format!("The taskbar was not turned on: {error}."));
        unsafe { MessageBoxW(None, &text, w!("Vitrine"), MB_OK | MB_ICONINFORMATION) };
    }
}

fn end_task(processes: Vec<u32>) {
    let mut refused = false;
    for process in processes {
        if let Err(error) = windows_list::end(process) {
            log(&format!("end task {process}: {error}"));
            refused = true;
        }
    }
    if refused {
        let text = w!("Windows did not let Vitrine end it. It may be running as administrator.");
        unsafe { MessageBoxW(None, text, w!("Vitrine"), MB_OK | MB_ICONINFORMATION) };
    }
}

/// The panels' right-click menu. No borrow is held while it shows.
fn panel_menu(owner: HWND, lparam: LPARAM) {
    let (x, y) = win::pointer(lparam);
    let Some((taskbar, button, moved)) = with(|app| {
        let on_bar = owner == app.taskbar.glass.hwnd;
        let button = on_bar.then(|| app.taskbar.button_at(x, y)).flatten();
        let moved = on_bar && app.config.taskbar_order.is_some();
        Ok((app.taskbar.active, button, moved))
    }) else {
        return;
    };
    // A group's button stands for several apps, so only its pin is offered.
    let group = button.as_ref().is_some_and(|button| !button.members.is_empty());

    let mut items = Vec::new();
    // What to pin for a running app: its Start menu entry, which survives
    // updates, else the program.
    let mut pinnable = None;
    let processes = button.as_ref().filter(|_| !group).map_or_else(Vec::new, |button| {
        windows_list::processes(&button.windows, button.app_id.as_deref())
    });
    // An app's menu is about that app; Vitrine's own is on the rest of the bar.
    if let Some(button) = &button {
        if !group {
            items.push(MenuItem::entry(menu::NEW_WINDOW, "New window"));
        }
        if button.pin.is_some() {
            items.push(MenuItem::entry(menu::UNPIN, "Unpin from taskbar"));
        } else {
            let entry = button.app_id.as_ref().map(|id| format!("shell:AppsFolder\\{id}"));
            pinnable = entry.into_iter().chain([button.launch.clone()]).find(|p| apps::exists(p));
            if pinnable.is_some() {
                items.push(MenuItem::entry(menu::PIN, "Pin to taskbar"));
            }
        }
        let closable = !group && !button.windows.is_empty();
        if closable || !processes.is_empty() {
            items.push(MenuItem::Separator);
        }
        if closable {
            items.push(MenuItem::entry(menu::CLOSE_WINDOWS, "Close all windows"));
        }
        if !processes.is_empty() {
            items.push(MenuItem::entry(menu::END_TASK, "End task"));
        }
    } else {
        items.extend([
            MenuItem::checked(menu::TASKBAR, "Use Vitrine taskbar", taskbar),
            MenuItem::entry(menu::SETTINGS, "Settings"),
        ]);
        if moved {
            items.push(MenuItem::entry(menu::RESET_ORDER, "Reset section order"));
        }
        items.extend([MenuItem::Separator, MenuItem::entry(menu::QUIT, "Quit Vitrine")]);
    }

    match popup(owner, &items) {
        menu::PIN => {
            if let Some(path) = pinnable {
                add_pin(&path);
                with(|app| app.apply_lists());
            }
        }
        menu::UNPIN => {
            if let Some(path) = button.and_then(|button| button.pin) {
                remove_pins(&[path]);
                with(|app| app.apply_lists());
            }
        }
        menu::NEW_WINDOW => {
            if let Some(button) = button {
                dock::open(&button.launch);
            }
        }
        menu::CLOSE_WINDOWS => {
            if let Some(button) = button {
                button.windows.into_iter().for_each(windows_list::close);
            }
        }
        menu::END_TASK => end_task(processes),
        menu::TASKBAR => {
            // Reported after the borrow ends: a message box pumps messages.
            report_taskbar(with(|app| {
                app.save(&[Setting::Taskbar(!taskbar)])?;
                Ok(app.taskbar_error.clone())
            }));
        }
        menu::SETTINGS => {
            with(|app| app.open_settings());
        }
        menu::RESET_ORDER => {
            with(|app| app.save(&[Setting::TaskbarOrder(None)]));
        }
        menu::QUIT => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

/// Hands an action to Windows, which shows its own prompt or page. The Start
/// menu is closed afterwards, so that what opens may still take the foreground.
/// Nothing is borrowed, since Windows pumps messages while it works.
fn run_action(owner: HWND, offer: Option<&apps::Offer>, action: Action) {
    let Some(offer) = offer else { return };
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    // Turning down the administrator prompt ends up here too.
    if let Err(error) = offer.invoke(action, owner) {
        log(&format!("{action:?}: {error}"));
    }
    with(|app| app.start.close());
}

/// The Start menu's right-click menu, for an app or a group. Like [`panel_menu`], no
/// borrow is held while it shows.
fn start_menu(owner: HWND, lparam: LPARAM) {
    let (x, y) = win::pointer(lparam);
    let Some(Some((subject, installed, pins, groups, folder))) = with(|app| {
        let subject = app.start.open.then(|| app.start.subject_at(x, y)).flatten();
        Ok(subject.map(|subject| {
            let installed = match &subject {
                Subject::App(app_entry) => app.start.installed_path(app_entry),
                Subject::Group(_) => String::new(),
            };
            let pins: Vec<String> = app.config.pins.iter().map(|raw| expanded(raw)).collect();
            let folder = app.start.folder().map(str::to_string);
            (subject, installed, pins, config::gather(&app.config.groups), folder)
        }))
    }) else {
        return;
    };

    match subject {
        Subject::Group(name) => {
            let pin = config::pin_of_group(&name);
            let items = [
                if pins.contains(&pin) {
                    MenuItem::entry(menu::UNPIN, "Unpin from taskbar")
                } else {
                    MenuItem::entry(menu::PIN, "Pin to taskbar")
                },
                MenuItem::Separator,
                MenuItem::entry(menu::RENAME_GROUP, "Rename group"),
                MenuItem::entry(menu::DELETE_GROUP, "Delete group"),
            ];
            match popup(owner, &items) {
                menu::PIN => {
                    add_pin(&pin);
                    with(|app| app.apply_lists());
                }
                menu::UNPIN => {
                    remove_pins(&[pin]);
                    with(|app| app.apply_lists());
                }
                menu::RENAME_GROUP => {
                    with(|app| {
                        let naming = Naming::Rename(name);
                        app.start.start_naming(naming, &app.renderer, &app.theme)
                    });
                }
                menu::DELETE_GROUP => {
                    rename_group(&name, None);
                    with(|app| app.apply_lists());
                }
                _ => {}
            }
        }
        Subject::App(subject) => {
            let pinned: Vec<String> =
                pins.into_iter().filter(|pin| search::is_entry(&subject, pin)).collect();
            let holds: Vec<bool> = groups
                .iter()
                .map(|(_, paths)| {
                    paths.iter().any(|path| search::is_entry(&subject, &expanded(path)))
                })
                .collect();

            let mut choices: Vec<MenuItem> = groups
                .iter()
                .zip(&holds)
                .enumerate()
                .map(|(at, ((name, _), &held))| {
                    MenuItem::checked(menu::GROUP + at, name, held)
                })
                .collect();
            if !choices.is_empty() {
                choices.push(MenuItem::Separator);
            }
            choices.push(MenuItem::entry(menu::NEW_GROUP, "New group"));

            let pin = if pinned.is_empty() {
                MenuItem::entry(menu::PIN, "Pin to taskbar")
            } else {
                MenuItem::entry(menu::UNPIN, "Unpin from taskbar")
            };
            // Asked with nothing borrowed, as other programs answer too.
            let offer = apps::offer(&installed);
            let offers = |action| offer.as_ref().is_some_and(|offer| offer.has(action));

            let mut items = Vec::new();
            if offers(Action::RunAsAdmin) {
                items.push(MenuItem::entry(menu::RUN_AS_ADMIN, "Run as administrator"));
            }
            items.push(pin);
            items.push(MenuItem::Submenu { label: "Groups".into(), items: choices });
            if let Some(folder) = &folder {
                let label = format!("Remove from {folder}");
                items.push(MenuItem::entry(menu::REMOVE_FROM_GROUP, &label));
            }
            if offers(Action::Uninstall) {
                items.push(MenuItem::Separator);
                items.push(MenuItem::entry(menu::UNINSTALL, "Uninstall"));
            }

            match popup(owner, &items) {
                0 => return,
                menu::RUN_AS_ADMIN => {
                    run_action(owner, offer.as_ref(), Action::RunAsAdmin);
                    return;
                }
                menu::UNINSTALL => {
                    run_action(owner, offer.as_ref(), Action::Uninstall);
                    return;
                }
                menu::PIN => add_pin(&subject.path),
                menu::UNPIN => remove_pins(&pinned),
                menu::NEW_GROUP => {
                    with(|app| {
                        let naming = Naming::New(subject.path);
                        app.start.start_naming(naming, &app.renderer, &app.theme)
                    });
                    return;
                }
                menu::REMOVE_FROM_GROUP => {
                    if let Some(folder) = &folder {
                        remove_from_group(folder, &subject);
                    }
                }
                chosen => {
                    let Some(at) = chosen.checked_sub(menu::GROUP) else { return };
                    let Some((name, _)) = groups.get(at) else { return };
                    if holds[at] {
                        remove_from_group(name, &subject);
                    } else {
                        add_to_group(name, &subject.path);
                    }
                }
            }
            with(|app| app.apply_lists());
        }
    }
}

fn report_wallpaper(result: Result<()>) {
    if let Err(error) = result {
        log(&format!("wallpaper: {error}"));
    }
}

/// Reads what the wallpaper page shows. Explorer is asked, so nothing is
/// borrowed while it answers.
fn load_wallpaper() {
    let chosen = with(|app| Ok(app.config.wallpaper_folder.as_deref().map(expanded))).flatten();
    let folder = chosen.unwrap_or_else(wallpaper::pictures_folder);
    let pictures = wallpaper::pictures(&folder);
    let state = wallpaper::state().unwrap_or_else(|error| {
        log(&format!("wallpaper: {error}"));
        Default::default()
    });
    with(|app| {
        app.settings.set_wallpaper(folder, pictures, state);
        Ok(())
    });
}

/// Ends a slideshow by putting each display's picture back on it.
fn stop_slideshow(folder: &str) -> Result<()> {
    let state = wallpaper::state()?;
    if state.slideshow.is_some() {
        // Nothing is reported between one picture and the next.
        let other = wallpaper::pictures(folder).into_iter().next().unwrap_or_default();
        for (monitor, picture) in state.monitors.iter().zip(&state.current) {
            let picture = if picture.is_empty() { &other } else { picture };
            wallpaper::set(Some(monitor), picture)?;
        }
    }
    Ok(())
}

/// Carries out what was asked for in the settings window. Nothing is borrowed
/// across pickers and Explorer, which pump messages.
fn settings_request(owner: HWND, request: Request) {
    let pick = |kind, title| dialog::pick(owner, kind, title);
    let pin = |path: Option<String>| {
        if let Some(path) = path {
            add_pin(&path);
            with(|app| app.apply_lists());
        }
    };
    let chosen_monitor = || with(|app| Ok(app.settings.chosen_monitor())).flatten();
    match request {
        Request::Stay => return,
        Request::Redraw => {}
        Request::Close => {
            with(|app| app.settings.close());
            return;
        }
        Request::Preview(change) => {
            with(|app| app.preview(&change));
        }
        Request::Save(changes) => {
            let toggled = changes.iter().any(|c| matches!(c, Setting::Taskbar(_)));
            let error = with(|app| {
                app.save(&changes)?;
                Ok(app.taskbar_error.clone())
            });
            if toggled {
                report_taskbar(error);
            }
        }
        Request::MovePin(from, to) => {
            edit_settings(|text| config::swap_lines(text, "pin", from, to));
            with(|app| app.apply_lists());
        }
        Request::RemovePin(at) => {
            edit_settings(|text| config::remove_line(text, "pin", at));
            with(|app| app.apply_lists());
        }
        Request::OpenFile => dock::open(&settings_path().to_string_lossy()),
        Request::Reload => {
            with(|app| {
                app.config = load_config();
                app.settings.set_pins(&app.config);
                app.refresh()
            });
        }
        Request::AddPin => pin(pick(Pick::File, w!("Pin an app or file"))),
        Request::AddFolderPin => pin(pick(Pick::Folder, w!("Pin a folder"))),
        Request::LoadWallpaper => load_wallpaper(),
        Request::ChooseFolder => {
            if let Some(folder) = pick(Pick::Folder, w!("Pictures to choose from")) {
                with(|app| app.save(&[Setting::WallpaperFolder(folder)]));
                load_wallpaper();
            }
        }
        Request::AnotherPicture => {
            if let Some(picture) = pick(Pick::Picture, w!("Set as wallpaper")) {
                report_wallpaper(wallpaper::set(chosen_monitor().as_deref(), &picture));
                load_wallpaper();
            }
        }
        Request::SetWallpaper { monitor, path } => {
            report_wallpaper(wallpaper::set(monitor.as_deref(), &path));
            load_wallpaper();
        }
        Request::SetFit(fit) => {
            report_wallpaper(wallpaper::set_fit(fit));
            load_wallpaper();
        }
        Request::Slideshow(every) => {
            let folder = with(|app| Ok(app.settings.folder().to_string())).unwrap_or_default();
            report_wallpaper(match every {
                Some(every) => wallpaper::slideshow(&folder, every),
                None => stop_slideshow(&folder),
            });
            load_wallpaper();
        }
        Request::CheckForUpdate => update::check(owner),
        Request::InstallUpdate(release) => update::install(owner, release),
        Request::ReleaseNotes(page) => dock::open(&page),
    }
    with(|app| app.settings.render(&app.config, &app.theme, &app.renderer));
}

/// Messages for the settings window. `None` leaves them to be handled like any
/// other window's.
fn settings_message(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Option<bool> {
    match message {
        WM_KEYDOWN | WM_MOUSEWHEEL | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN
        | WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if let Some(request) = with(|app| app.settings_input(message, wparam, lparam)) {
                settings_request(hwnd, request);
            }
        }
        settings::REPAINT_MESSAGE => {
            with(|app| app.settings.render(&app.config, &app.theme, &app.renderer));
        }
        update::UPDATE_MESSAGE => {
            if let Some(status) = update::take() {
                with(|app| {
                    app.settings.update = status;
                    app.settings.render(&app.config, &app.theme, &app.renderer)
                });
            }
        }
        WM_CLOSE => {
            with(|app| app.settings.close());
        }
        WM_DPICHANGED => {
            with(|app| {
                app.settings.rescale()?;
                app.settings.render(&app.config, &app.theme, &app.renderer)
            });
        }
        // No right-click menu here.
        WM_RBUTTONUP => {}
        _ => return None,
    }
    Some(true)
}

/// Input and focus changes for the Start menu's window. `None` leaves the
/// message to be handled like any other panel's.
fn start_message(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Option<bool> {
    match message {
        // This can arrive while one of our own calls is still running, so the
        // menu is closed from a posted message instead.
        WM_ACTIVATE => {
            if wparam as u32 & 0xffff == WA_INACTIVE {
                let _ = unsafe {
                    PostMessageW(Some(hwnd), start::DISMISS_MESSAGE, WPARAM(0), LPARAM(0))
                };
            }
            // Windows gives the window the keyboard in the default handling.
            return Some(false);
        }
        start::DISMISS_MESSAGE => {
            with(|app| {
                // It may have taken the keyboard back since.
                if unsafe { GetForegroundWindow() } == hwnd {
                    return Ok(());
                }
                app.start.close()
            });
        }
        start::REFRESH_MESSAGE => {
            with(|app| app.start.refresh_apps(&app.renderer, &app.theme));
        }
        // Alt+F4 must not destroy the window.
        WM_CLOSE => {
            with(|app| app.start.dismiss());
        }
        WM_KEYDOWN | WM_CHAR | WM_MOUSEWHEEL | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN
        | WM_LBUTTONUP | WM_CAPTURECHANGED => {
            match with(|app| app.start_input(message, wparam, lparam)) {
                Some(Reply::Open(path)) => {
                    // Launched while the menu still has the foreground, so that
                    // the new window may take it. The app is not borrowed:
                    // launching can pump messages.
                    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
                    dock::open(&path);
                    with(|app| app.start.close());
                }
                Some(Reply::Dismiss) => {
                    with(|app| app.start.dismiss());
                }
                Some(Reply::Change(change)) => {
                    match change {
                        Change::NewGroup { name, path } => add_to_group(&name, &path),
                        Change::RenameGroup { from, to } => rename_group(&from, Some(&to)),
                        Change::ReorderPins(order) => reorder_pins(&order),
                        Change::ReorderGroups(order) => reorder_groups(&order),
                        Change::ReorderMembers { group, paths } => {
                            reorder_members(&group, &paths);
                        }
                    }
                    with(|app| app.apply_lists());
                }
                Some(Reply::Stay) | None => {}
            }
        }
        WM_RBUTTONUP => start_menu(hwnd, lparam),
        _ => return None,
    }
    Some(true)
}

/// Input and focus changes for the island's window. `None` leaves the message
/// to be handled like any other panel's.
fn island_message(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Option<bool> {
    match message {
        // As for the Start menu: acted on from a posted message.
        WM_ACTIVATE => {
            if wparam as u32 & 0xffff == WA_INACTIVE {
                let _ = unsafe {
                    PostMessageW(Some(hwnd), tools::DISMISS_MESSAGE, WPARAM(0), LPARAM(0))
                };
            }
            return Some(false);
        }
        tools::DISMISS_MESSAGE => {
            with(|app| app.island.dismiss(&app.renderer, &app.theme));
        }
        tools::WEATHER_MESSAGE => {
            with(|app| app.island.weather_arrived(&app.renderer, &app.theme));
        }
        WM_KEYDOWN | WM_CHAR | WM_MOUSEWHEEL | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN
        | WM_LBUTTONUP | WM_CAPTURECHANGED => {
            with(|app| app.island_input(message, wparam, lparam));
        }
        // Alt+F4 must not destroy the window.
        WM_CLOSE => {}
        // The menu would take the keyboard and so close the open tab.
        WM_RBUTTONUP if with(|app| Ok(app.island.open())) == Some(true) => {}
        _ => return None,
    }
    Some(true)
}

/// What the taskbar's two panels share. They close as the Start menu does.
fn flyout_focus(hwnd: HWND, message: u32, wparam: usize) -> Option<bool> {
    match message {
        WM_ACTIVATE => {
            if wparam as u32 & 0xffff == WA_INACTIVE {
                let _ = unsafe {
                    PostMessageW(Some(hwnd), flyout::DISMISS_MESSAGE, WPARAM(0), LPARAM(0))
                };
            }
            Some(false)
        }
        flyout::DISMISS_MESSAGE => {
            with(|app| {
                // It may have taken the keyboard back since.
                if unsafe { GetForegroundWindow() } != hwnd {
                    if hwnd == app.overflow.fly.glass.hwnd {
                        app.overflow.close()?;
                    } else if hwnd == app.folder.fly.glass.hwnd {
                        app.folder.close()?;
                    } else {
                        app.quick.close()?;
                    }
                }
                Ok(())
            });
            Some(true)
        }
        // No right-click menu of the panels' here.
        WM_RBUTTONUP if hwnd.0 as isize == QUICK_WINDOW.get() => Some(true),
        _ => None,
    }
}

/// Messages for the panel of background apps.
fn overflow_message(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Option<bool> {
    let (x, y) = win::pointer(lparam);
    match message {
        WM_MOUSEMOVE => {
            with(|app| app.overflow.pointer_moved(x, y, &app.renderer, &app.theme));
        }
        WM_MOUSELEAVE => {
            with(|app| app.overflow.pointer_left(&app.renderer, &app.theme));
        }
        WM_LBUTTONDOWN => {}
        WM_LBUTTONUP | WM_RBUTTONUP => {
            with(|app| {
                app.overflow.click(x, y, message == WM_RBUTTONUP);
                Ok(())
            });
        }
        WM_KEYDOWN if wparam == usize::from(VK_ESCAPE.0) => {
            with(|app| app.overflow.dismiss());
        }
        // Alt+F4 must not destroy the window.
        WM_CLOSE => {
            with(|app| app.overflow.dismiss());
        }
        _ => return flyout_focus(hwnd, message, wparam),
    }
    Some(true)
}

/// Messages for the panel of a pinned group.
fn folder_message(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Option<bool> {
    let (x, y) = win::pointer(lparam);
    match message {
        WM_MOUSEMOVE => {
            with(|app| app.folder.pointer_moved(x, y, &app.renderer, &app.theme));
        }
        WM_MOUSELEAVE => {
            with(|app| app.folder.pointer_left(&app.renderer, &app.theme));
        }
        // No right-click menu of the panels' here.
        WM_LBUTTONDOWN | WM_RBUTTONUP => {}
        WM_LBUTTONUP => {
            // Acted on with nothing borrowed, as both can pump messages, and
            // while the panel still has the foreground to pass on.
            let pick = with(|app| Ok(app.folder.pick(x, y))).flatten();
            if let Some(pick) = pick {
                let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
                match pick {
                    folder::Pick::Open(path) => dock::open(&path),
                    folder::Pick::Show(window) => windows_list::activate(window),
                }
                with(|app| app.folder.close());
            }
        }
        WM_KEYDOWN if wparam == usize::from(VK_ESCAPE.0) => {
            with(|app| app.folder.dismiss());
        }
        // Alt+F4 must not destroy the window.
        WM_CLOSE => {
            with(|app| app.folder.dismiss());
        }
        _ => return flyout_focus(hwnd, message, wparam),
    }
    Some(true)
}

/// Messages for the network and sound panel.
fn quick_message(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> Option<bool> {
    let (x, y) = win::pointer(lparam);
    let reply = match message {
        WM_KEYDOWN => {
            let key = VIRTUAL_KEY(wparam as u16);
            with(|app| app.quick.key(key, &app.renderer, &app.theme))
        }
        WM_LBUTTONUP => with(|app| app.quick.release(x, y, &app.renderer, &app.theme)),
        WM_LBUTTONDOWN => {
            with(|app| app.quick.press(x, y, &app.renderer, &app.theme));
            None
        }
        WM_MOUSEMOVE => {
            with(|app| app.quick.pointer_moved(x, y, &app.renderer, &app.theme));
            None
        }
        WM_MOUSELEAVE => {
            with(|app| app.quick.pointer_left(&app.renderer, &app.theme));
            None
        }
        WM_MOUSEWHEEL => {
            let notches = win::wheel_notches(wparam);
            with(|app| app.quick.wheel(notches, &app.renderer, &app.theme));
            None
        }
        WM_CAPTURECHANGED => {
            with(|app| {
                app.quick.capture_lost();
                Ok(())
            });
            None
        }
        // The panel's one timer, or news from the radios.
        WM_TIMER | quick::UPDATE_MESSAGE => {
            with(|app| app.quick.refresh(&app.renderer, &app.theme));
            None
        }
        WM_CLOSE => Some(quick::Reply::Dismiss),
        _ => return flyout_focus(hwnd, message, wparam),
    };
    match reply {
        Some(quick::Reply::Open(page)) => {
            // Opened while the panel still has the foreground, so that the new
            // window may take it.
            let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            dock::open(page);
            with(|app| app.quick.close());
        }
        Some(quick::Reply::QuickSettings) => {
            with(|app| app.quick.dismiss());
            windows_list::windows_key('a');
        }
        Some(quick::Reply::Dismiss) => {
            with(|app| app.quick.dismiss());
        }
        Some(quick::Reply::Stay) | None => {}
    }
    Some(true)
}

/// Returns `true` if the message is fully handled.
pub fn handle(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> bool {
    if hwnd.0 as isize == START_WINDOW.get() {
        if let Some(handled) = start_message(hwnd, message, wparam, lparam) {
            return handled;
        }
    }
    if hwnd.0 as isize == SETTINGS_WINDOW.get() {
        if let Some(handled) = settings_message(hwnd, message, wparam, lparam) {
            return handled;
        }
    }
    if hwnd.0 as isize == ISLAND_WINDOW.get() {
        if let Some(handled) = island_message(hwnd, message, wparam, lparam) {
            return handled;
        }
    }
    if hwnd.0 as isize == OVERFLOW_WINDOW.get() {
        if let Some(handled) = overflow_message(hwnd, message, wparam, lparam) {
            return handled;
        }
    }
    if hwnd.0 as isize == FOLDER_WINDOW.get() {
        if let Some(handled) = folder_message(hwnd, message, wparam, lparam) {
            return handled;
        }
    }
    if hwnd.0 as isize == QUICK_WINDOW.get() {
        if let Some(handled) = quick_message(hwnd, message, wparam, lparam) {
            return handled;
        }
    }
    if message == SHELL_HOOK.get() {
        with(|app| app.taskbar.update(&app.renderer, &app.theme));
        return true;
    }
    if message == TASKBAR_CREATED.get() {
        with(|app| {
            if hwnd == app.taskbar.glass.hwnd {
                app.taskbar.reattach()?;
            }
            Ok(())
        });
        return false;
    }
    match message {
        FEED_MESSAGE => with(|app| app.feed_changed()).is_some(),
        winkey::TAPPED_MESSAGE => with(|app| app.toggle_start()).is_some(),
        tray::CHANGED_MESSAGE => {
            with(|app| app.overflow.refresh(&app.renderer, &app.theme));
            true
        }
        WM_RBUTTONUP => {
            panel_menu(hwnd, lparam);
            true
        }
        WM_TIMER => with(|app| app.timer(hwnd, wparam)).is_some(),
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP
        | WM_CAPTURECHANGED | APPBAR_MESSAGE => {
            with(|app| app.message(hwnd, message, wparam, lparam)).is_some()
        }
        // Signing out or shutting down: the setting would outlive us.
        WM_ENDSESSION => {
            if wparam != 0 {
                with(|app| {
                    app.island.flush();
                    Ok(())
                });
                native::restore();
            }
            true
        }
        // Let Windows see these too.
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            with(|app| app.message(hwnd, message, wparam, lparam));
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn unpinning_matches_paths_as_windows_does() {
        std::env::set_var("VITRINE_TEST_ROOT", "C:\\Tools");
        let text = "pin = %VITRINE_TEST_ROOT%\\a.exe\npin = C:\\b.exe\n";
        assert_eq!(without_pins(text, &strings(&["c:\\tools\\A.exe"])), "pin = C:\\b.exe\n");
        assert_eq!(without_pins(text, &strings(&["C:\\other.exe"])), text);
    }

    #[test]
    fn a_new_order_keeps_the_lines_as_written() {
        std::env::set_var("VITRINE_TEST_HOME", "C:\\Me");
        let text = "pin = %VITRINE_TEST_HOME%\\a\ntheme = dark\npin = C:\\b\n";
        assert_eq!(
            pins_in_order(text, &strings(&["C:\\b", "C:\\Me\\a"])),
            "pin = C:\\b\ntheme = dark\npin = %VITRINE_TEST_HOME%\\a\n"
        );
    }

    #[test]
    fn groups_and_their_apps_can_be_reordered() {
        let text = "group = A | 1\ngroup = B | 2\ngroup = A | 3\n";
        assert_eq!(
            groups_in_order(text, &strings(&["B", "A"])),
            "group = B | 2\ngroup = A | 1\ngroup = A | 3\n"
        );
        assert_eq!(
            members_in_order(text, "A", &strings(&["3", "1"])),
            "group = A | 3\ngroup = B | 2\ngroup = A | 1\n"
        );
    }

    #[test]
    fn a_group_is_renamed_or_deleted_whole() {
        let text = "pin = a\ngroup = A | 1\ngroup = B | 2\ngroup = A | 3\n";
        assert_eq!(
            group_renamed(text, "A", Some("Tools")),
            "pin = a\ngroup = Tools | 1\ngroup = B | 2\ngroup = Tools | 3\n"
        );
        assert_eq!(group_renamed(text, "A", None), "pin = a\ngroup = B | 2\n");
    }

    #[test]
    fn a_groups_pin_follows_its_name() {
        let text = "pin = a\npin = group:A\ngroup = A | 1\n";
        assert_eq!(
            pin_renamed(text, "A", Some("Tools")),
            "pin = a\npin = group:Tools\ngroup = A | 1\n"
        );
        assert_eq!(pin_renamed(text, "A", None), "pin = a\ngroup = A | 1\n");
        // Keeping its own name keeps it, and joining a pinned group leaves one.
        assert_eq!(pin_renamed(text, "A", Some("A")), text);
        let both = "pin = group:A\npin = group:B\n";
        assert_eq!(pin_renamed(both, "A", Some("B")), "pin = group:B\n");
    }

    #[test]
    fn an_app_leaves_one_group_only() {
        let app = search::App { name: "App".into(), path: "C:\\app.exe".into(), target: None };
        let text = "group = A | c:\\APP.exe\ngroup = B | C:\\app.exe\ngroup = A | C:\\other.exe\n";
        assert_eq!(
            group_without(text, "A", &app),
            "group = B | C:\\app.exe\ngroup = A | C:\\other.exe\n"
        );
    }

    #[test]
    fn a_change_is_shown_no_more_widely_than_it_needs() {
        let colours = [
            Setting::Theme(config::ThemeChoice::Dark),
            Setting::GlassColor(None),
            Setting::Accent(None),
            Setting::Tint(0.5),
        ];
        assert!(colours.iter().all(only_colors));
        assert!(!colours.iter().any(only_island));

        let island = [
            Setting::IslandTabs(false),
            Setting::WeatherCity("Lima".into()),
            Setting::WeatherUnits(config::Units::Celsius),
            Setting::FocusMinutes(50),
            Setting::BreakMinutes(10),
        ];
        assert!(island.iter().all(only_island));
        assert!(!island.iter().any(only_colors));

        let neither = Setting::Taskbar(true);
        assert!(!only_colors(&neither) && !only_island(&neither));
    }

    #[test]
    fn everything_is_kept_in_one_folder() {
        assert!(data_dir().ends_with("Vitrine"));
        assert_eq!(settings_path(), data_dir().join("config.txt"));
    }
}
