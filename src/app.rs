//! Owns the state and routes window messages to the panels.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;

use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetForegroundWindow, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterWindowMessageW, ShowWindow, ASFW_ANY, MB_ICONINFORMATION, MB_OK, SW_HIDE,
    SW_SHOWNOACTIVATE, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED, WM_ENDSESSION, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER,
};

use crate::config::{self, Config};
use crate::dock::{self, Dock};
use crate::glass::Renderer;
use crate::island::{Island, CLOCK_TIMER};
use crate::start::{self, Change, Naming, Reply, StartMenu, Subject};
use crate::taskbar::{Taskbar, APPBAR_MESSAGE, POLL_TIMER};
use crate::theme::{self, Theme};
use crate::win::{self, MenuItem};
use crate::{apps, native, search, windows_list};

struct App {
    renderer: Renderer,
    config: Config,
    theme: Theme,
    dock: Dock,
    island: Island,
    taskbar: Taskbar,
    start: StartMenu,
    /// Everything is hidden while something is full-screen. Two sources report
    /// it and they do not always agree, so each keeps its own answer.
    fullscreen_polled: bool,
    fullscreen_announced: bool,
    /// Why the taskbar could not be turned on at the last refresh.
    taskbar_error: Option<String>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Message numbers Windows assigns at run time.
    static SHELL_HOOK: Cell<u32> = const { Cell::new(0) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// Known without borrowing the app, which may be busy when focus changes.
    static START_WINDOW: Cell<isize> = const { Cell::new(0) };
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("Vitrine")
}

pub fn log(message: &str) {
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

fn save_setting(key: &str, value: &str) {
    edit_settings(|text| config::set_value(text, key, value));
}

/// A settings path as it is used, with variables filled in.
fn expanded(raw: &str) -> String {
    config::expand_env(raw, |name| std::env::var(name).ok())
}

fn add_pin(path: &str) {
    edit_settings(|text| config::add_line(text, "pin", path));
}

fn remove_pins(paths: &[String]) {
    edit_settings(|text| {
        config::edit_lines(text, "pin", |raw| {
            let pin = expanded(raw);
            (!paths.iter().any(|path| search::same_path(path, &pin))).then(|| raw.to_string())
        })
    });
}

fn add_to_group(name: &str, path: &str) {
    edit_settings(|text| config::add_line(text, "group", &format!("{name} | {path}")));
}

/// Takes `app` out of one group.
fn remove_from_group(name: &str, app: &search::App) {
    edit_settings(|text| {
        config::edit_lines(text, "group", |value| {
            let leaving = config::split_group(value).is_some_and(|(group, path)| {
                group == name && search::is_entry(app, &expanded(path))
            });
            (!leaving).then(|| value.to_string())
        })
    });
}

/// Renames a group, or with no new name deletes it.
fn rename_group(name: &str, to: Option<&str>) {
    edit_settings(|text| {
        config::edit_lines(text, "group", |value| match config::split_group(value) {
            Some((group, path)) if group == name => to.map(|to| format!("{to} | {path}")),
            _ => Some(value.to_string()),
        })
    });
}

impl App {
    /// Re-reads theme and screen metrics, then repaints the panels.
    fn refresh(&mut self) -> Result<()> {
        // It is placed and coloured when it opens.
        self.start.close()?;
        self.theme = theme::current(&self.config);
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
        self.start.update(&self.config, &self.renderer, &self.theme)
    }

    fn show_panels(&mut self) {
        let visible = [
            (self.dock.glass.hwnd, !self.taskbar.active),
            (self.island.glass.hwnd, true),
            (self.taskbar.glass.hwnd, self.taskbar.active),
        ];
        let hidden = self.fullscreen_polled || self.fullscreen_announced;
        if hidden {
            if let Err(error) = self.start.close() {
                log(&format!("start menu: {error}"));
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
        let Self { renderer, config, theme, dock, island, taskbar, start, .. } = self;
        match message {
            WM_MOUSEMOVE if on_dock => dock.pointer_moved(x, renderer, theme)?,
            WM_MOUSEMOVE if on_bar => taskbar.pointer_moved(x, y, renderer, theme)?,
            WM_MOUSEMOVE => island.pointer_moved(),
            WM_MOUSELEAVE if on_dock => dock.pointer_left(),
            WM_MOUSELEAVE if on_bar => taskbar.pointer_left(renderer, theme)?,
            WM_MOUSELEAVE => island.pointer_left(),
            // A click on any other panel also closes the Start menu, after
            // acting, while the menu may still hold the foreground.
            WM_LBUTTONUP if on_dock => {
                dock.click(x, y);
                start.close()?;
            }
            WM_LBUTTONUP if on_bar => {
                if !taskbar.click(x, y) {
                    start.close()?;
                } else if start.open {
                    start.dismiss()?;
                } else {
                    start.open(config, theme, renderer)?;
                }
            }
            WM_LBUTTONUP => start.close()?,
            WM_MBUTTONUP if on_bar => {
                if let Some(button) = taskbar.button_at(x, y) {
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
            WM_LBUTTONUP => return start.click(x, y, renderer, theme),
            WM_CHAR => start.character(wparam as u16, renderer, theme)?,
            WM_MOUSEWHEEL => {
                // The high word is signed, in units of 120 to a notch.
                let notches = f32::from((wparam >> 16) as u16 as i16) / 120.0;
                start.wheel(notches, renderer, theme)?;
            }
            WM_MOUSEMOVE => start.pointer_moved(x, y, renderer, theme)?,
            WM_MOUSELEAVE => start.pointer_left(renderer, theme)?,
            _ => {}
        }
        Ok(Reply::Stay)
    }

    fn timer(&mut self, hwnd: HWND, id: usize) -> Result<()> {
        if hwnd == self.island.glass.hwnd {
            if id == CLOCK_TIMER {
                let fullscreen = win::fullscreen_app_running();
                if fullscreen != self.fullscreen_polled {
                    self.fullscreen_polled = fullscreen;
                    self.show_panels();
                }
            }
            self.island.timer(id, &self.renderer, &self.theme)
        } else if hwnd == self.taskbar.glass.hwnd && id == POLL_TIMER {
            self.taskbar.update(&self.renderer, &self.theme)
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

    let renderer = Renderer::new()?;
    let config = load_config();
    let theme = theme::current(&config);
    let dock = Dock::new(&renderer)?;
    let island = Island::new(&renderer)?;
    let taskbar = Taskbar::new(&renderer)?;
    let start = StartMenu::new(&renderer)?;
    START_WINDOW.set(start.glass.hwnd.0 as isize);
    let mut app = App {
        renderer,
        config,
        theme,
        dock,
        island,
        taskbar,
        start,
        fullscreen_polled: false,
        fullscreen_announced: false,
        taskbar_error: None,
    };
    app.refresh()?;
    APP.with(|slot| *slot.borrow_mut() = Some(app));
    Ok(())
}

pub fn stop() {
    if let Some(mut app) = APP.with(|slot| slot.borrow_mut().take()) {
        app.taskbar.disable();
    }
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

/// The right-click menu. It pumps messages, so no borrow is held while it shows.
fn menu(owner: HWND, lparam: LPARAM) {
    let (x, y) = win::pointer(lparam);
    let Some((taskbar, button)) = with(|app| {
        let on_bar = owner == app.taskbar.glass.hwnd;
        let button = on_bar.then(|| app.taskbar.button_at(x, y)).flatten();
        Ok((app.taskbar.active, button))
    }) else {
        return;
    };

    let mut items = Vec::new();
    // What to pin for a running app: its Start menu entry, which survives
    // updates, else the program.
    let mut pinnable = None;
    if let Some(button) = &button {
        items.push(MenuItem::entry(win::MENU_NEW_WINDOW, "New window"));
        if !button.windows.is_empty() {
            items.push(MenuItem::entry(win::MENU_CLOSE_WINDOWS, "Close all windows"));
        }
        if button.pin.is_some() {
            items.push(MenuItem::entry(win::MENU_UNPIN, "Unpin from taskbar"));
        } else {
            let entry = button.app_id.as_ref().map(|id| format!("shell:AppsFolder\\{id}"));
            pinnable = entry.into_iter().chain([button.launch.clone()]).find(|p| apps::exists(p));
            if pinnable.is_some() {
                items.push(MenuItem::entry(win::MENU_PIN, "Pin to taskbar"));
            }
        }
        items.push(MenuItem::Separator);
    }
    items.extend([
        MenuItem::checked(win::MENU_TASKBAR, "Use Vitrine taskbar", taskbar),
        MenuItem::entry(win::MENU_SETTINGS, "Open settings file"),
        MenuItem::entry(win::MENU_RELOAD, "Reload settings"),
        MenuItem::Separator,
        MenuItem::entry(win::MENU_QUIT, "Quit Vitrine"),
    ]);

    match win::context_menu(owner, &items) {
        Ok(win::MENU_PIN) => {
            if let Some(path) = pinnable {
                add_pin(&path);
                with(|app| app.apply_lists());
            }
        }
        Ok(win::MENU_UNPIN) => {
            if let Some(path) = button.and_then(|button| button.pin) {
                remove_pins(&[path]);
                with(|app| app.apply_lists());
            }
        }
        Ok(win::MENU_NEW_WINDOW) => {
            if let Some(button) = button {
                dock::open(&button.launch);
            }
        }
        Ok(win::MENU_CLOSE_WINDOWS) => {
            if let Some(button) = button {
                button.windows.into_iter().for_each(windows_list::close);
            }
        }
        Ok(win::MENU_TASKBAR) => {
            let error = with(|app| {
                app.config.taskbar = !taskbar;
                save_setting("taskbar", if app.config.taskbar { "true" } else { "false" });
                app.refresh()?;
                Ok(app.taskbar_error.clone())
            });
            // Shown after the borrow ends: a message box pumps messages.
            if let Some(Some(error)) = error {
                let text = HSTRING::from(format!("The taskbar was not turned on: {error}."));
                unsafe { MessageBoxW(None, &text, w!("Vitrine"), MB_OK | MB_ICONINFORMATION) };
            }
        }
        Ok(win::MENU_SETTINGS) => dock::open(&settings_path().to_string_lossy()),
        Ok(win::MENU_RELOAD) => {
            with(|app| {
                app.config = load_config();
                app.refresh()
            });
        }
        Ok(win::MENU_QUIT) => unsafe { PostQuitMessage(0) },
        Ok(_) => {}
        Err(error) => log(&format!("menu: {error}")),
    }
}

/// The Start menu's right-click menu, for an app or a group. Like [`menu`], no
/// borrow is held while it shows.
fn start_menu(owner: HWND, lparam: LPARAM) {
    let (x, y) = win::pointer(lparam);
    let Some(Some((subject, pins, groups, folder))) = with(|app| {
        let subject = app.start.open.then(|| app.start.subject_at(x, y)).flatten();
        Ok(subject.map(|subject| {
            let pins: Vec<String> = app.config.pins.iter().map(|raw| expanded(raw)).collect();
            let folder = app.start.folder().map(str::to_string);
            (subject, pins, config::gather(&app.config.groups), folder)
        }))
    }) else {
        return;
    };

    match subject {
        Subject::Group(name) => {
            let items = [
                MenuItem::entry(win::MENU_RENAME_GROUP, "Rename group"),
                MenuItem::entry(win::MENU_DELETE_GROUP, "Delete group"),
            ];
            match win::context_menu(owner, &items) {
                Ok(win::MENU_RENAME_GROUP) => {
                    with(|app| {
                        let naming = Naming::Rename(name);
                        app.start.start_naming(naming, &app.renderer, &app.theme)
                    });
                }
                Ok(win::MENU_DELETE_GROUP) => {
                    rename_group(&name, None);
                    with(|app| app.apply_lists());
                }
                Ok(_) => {}
                Err(error) => log(&format!("menu: {error}")),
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
                    MenuItem::checked(win::MENU_GROUP + at, name, held)
                })
                .collect();
            if !choices.is_empty() {
                choices.push(MenuItem::Separator);
            }
            choices.push(MenuItem::entry(win::MENU_NEW_GROUP, "New group"));

            let pin = if pinned.is_empty() {
                MenuItem::entry(win::MENU_PIN, "Pin to taskbar")
            } else {
                MenuItem::entry(win::MENU_UNPIN, "Unpin from taskbar")
            };
            let mut items = vec![pin, MenuItem::Submenu { label: "Groups".into(), items: choices }];
            if let Some(folder) = &folder {
                let label = format!("Remove from {folder}");
                items.push(MenuItem::entry(win::MENU_REMOVE_FROM_GROUP, &label));
            }

            match win::context_menu(owner, &items) {
                Ok(win::MENU_PIN) => add_pin(&subject.path),
                Ok(win::MENU_UNPIN) => remove_pins(&pinned),
                Ok(win::MENU_NEW_GROUP) => {
                    with(|app| {
                        let naming = Naming::New(subject.path);
                        app.start.start_naming(naming, &app.renderer, &app.theme)
                    });
                    return;
                }
                Ok(win::MENU_REMOVE_FROM_GROUP) => {
                    if let Some(folder) = &folder {
                        remove_from_group(folder, &subject);
                    }
                }
                Ok(chosen) => {
                    let Some(at) = chosen.checked_sub(win::MENU_GROUP) else { return };
                    let Some((name, _)) = groups.get(at) else { return };
                    if holds[at] {
                        remove_from_group(name, &subject);
                    } else {
                        add_to_group(name, &subject.path);
                    }
                }
                Err(error) => {
                    log(&format!("menu: {error}"));
                    return;
                }
            }
            with(|app| app.apply_lists());
        }
    }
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
        WM_KEYDOWN | WM_CHAR | WM_MOUSEWHEEL | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONUP => {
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

/// Returns `true` if the message is fully handled.
pub fn handle(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> bool {
    if hwnd.0 as isize == START_WINDOW.get() {
        if let Some(handled) = start_message(hwnd, message, wparam, lparam) {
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
        WM_RBUTTONUP => {
            menu(hwnd, lparam);
            true
        }
        WM_TIMER => with(|app| app.timer(hwnd, wparam)).is_some(),
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONUP | WM_MBUTTONUP | APPBAR_MESSAGE => {
            with(|app| app.message(hwnd, message, wparam, lparam)).is_some()
        }
        // Signing out or shutting down: the setting would outlive us.
        WM_ENDSESSION => {
            if wparam != 0 {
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
