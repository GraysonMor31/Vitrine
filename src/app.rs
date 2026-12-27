//! Owns the state and routes window messages to the panels.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;

use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostQuitMessage, RegisterWindowMessageW, ShowWindow, MB_ICONINFORMATION, MB_OK,
    SW_HIDE, SW_SHOWNOACTIVATE,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED, WM_ENDSESSION, WM_LBUTTONUP,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER,
};

use crate::config::{self, Config};
use crate::dock::{self, Dock};
use crate::glass::Renderer;
use crate::island::{Island, CLOCK_TIMER};
use crate::taskbar::{Taskbar, APPBAR_MESSAGE, POLL_TIMER};
use crate::theme::{self, Theme};
use crate::win::{self, MenuItem};
use crate::{native, windows_list};

struct App {
    renderer: Renderer,
    config: Config,
    theme: Theme,
    dock: Dock,
    island: Island,
    taskbar: Taskbar,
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

fn save_setting(key: &str, value: &str) {
    let path = settings_path();
    let saved = std::fs::read_to_string(&path)
        .and_then(|text| std::fs::write(&path, config::set_value(&text, key, value)));
    if let Err(error) = saved {
        log(&format!("cannot save settings: {error}"));
    }
}

impl App {
    /// Re-reads theme and screen metrics, then repaints the panels.
    fn refresh(&mut self) -> Result<()> {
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

    fn show_panels(&self) {
        let visible = [
            (self.dock.glass.hwnd, !self.taskbar.active),
            (self.island.glass.hwnd, true),
            (self.taskbar.glass.hwnd, self.taskbar.active),
        ];
        let hidden = self.fullscreen_polled || self.fullscreen_announced;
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
        let Self { renderer, theme, dock, island, taskbar, .. } = self;
        match message {
            WM_MOUSEMOVE if on_dock => dock.pointer_moved(x, renderer, theme)?,
            WM_MOUSEMOVE if on_bar => taskbar.pointer_moved(x, y, renderer, theme)?,
            WM_MOUSEMOVE => island.pointer_moved(),
            WM_MOUSELEAVE if on_dock => dock.pointer_left(),
            WM_MOUSELEAVE if on_bar => taskbar.pointer_left(renderer, theme)?,
            WM_MOUSELEAVE => island.pointer_left(),
            WM_LBUTTONUP if on_dock => dock.click(x, y),
            WM_LBUTTONUP if on_bar => taskbar.click(x, y),
            WM_MBUTTONUP if on_bar => {
                if let Some(button) = taskbar.button_at(x, y) {
                    dock::open(&button.launch);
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
    let mut app = App {
        renderer,
        config,
        theme,
        dock,
        island,
        taskbar,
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

    let entry = |id, label| MenuItem::Entry { id, label, checked: false };
    let mut items = Vec::new();
    if let Some(button) = &button {
        items.push(entry(win::MENU_NEW_WINDOW, w!("New window")));
        if !button.windows.is_empty() {
            items.push(entry(win::MENU_CLOSE_WINDOWS, w!("Close all windows")));
        }
        items.push(MenuItem::Separator);
    }
    items.extend([
        MenuItem::Entry { id: win::MENU_TASKBAR, label: w!("Use Vitrine taskbar"), checked: taskbar },
        entry(win::MENU_SETTINGS, w!("Open settings file")),
        entry(win::MENU_RELOAD, w!("Reload settings")),
        MenuItem::Separator,
        entry(win::MENU_QUIT, w!("Quit Vitrine")),
    ]);

    match win::context_menu(owner, &items) {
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

/// Returns `true` if the message is fully handled.
pub fn handle(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> bool {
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
