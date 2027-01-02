// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod apps;
mod buttons;
mod clipboard;
mod clock;
mod color;
mod config;
mod dialog;
mod dock;
mod drag;
mod draw;
mod edit;
mod effect;
mod feed;
mod flyout;
mod folder;
mod focus;
mod frames;
mod glass;
mod http;
mod icons;
mod island;
mod layout;
mod media;
mod memory;
mod menu;
mod native;
mod network;
mod overflow;
mod quick;
mod radios;
mod search;
mod settings;
mod sound;
mod spring;
mod start;
mod stats;
mod taskbar;
#[cfg(test)]
mod testing;
mod textbox;
mod theme;
mod todo;
mod tools;
mod tray;
mod update;
mod wallpaper;
mod weather;
mod widgets;
mod win;
mod windows_list;
mod winkey;

use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MessageBoxW, TranslateMessage, MB_ICONERROR, MB_OK, MSG,
};

fn main() {
    // `--restore`, `--quit` and the guard run alongside the main instance, so
    // they are dealt with before the single-instance check.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if native::run_helper(&args) {
        return;
    }
    if let Err(error) = run() {
        app::log(&format!("startup failed: {error}"));
        let text = HSTRING::from(format!("Vitrine could not start.\n\n{error}"));
        unsafe {
            MessageBoxW(None, &text, w!("Vitrine"), MB_OK | MB_ICONERROR);
        }
    }
}

fn run() -> Result<()> {
    unsafe {
        // Held until the process exits; a second copy sees it and leaves.
        let _instance = CreateMutexW(None, true, w!("Local\\Vitrine.SingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }

        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;

        // The compositor needs a dispatcher queue on the thread that owns it.
        let _queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        })?;

        app::start()?;

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        app::stop();
    }
    Ok(())
}
