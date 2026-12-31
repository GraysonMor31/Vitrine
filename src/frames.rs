//! Ticks an animation once for every frame the screen shows. A window timer
//! fires when it pleases, out of step with the screen, which shows as stutter.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_TIMER};

/// Far longer than any paint takes.
const LOST: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Flags {
    stopped: AtomicBool,
    /// A tick is on its way and has not been dealt with.
    waiting: AtomicBool,
}

/// Sends `WM_TIMER` with an id to a window until dropped. Nothing runs while
/// nothing moves.
pub struct Frames(Arc<Flags>);

impl Frames {
    pub fn start(window: HWND, id: usize) -> Self {
        let flags = Arc::new(Flags::default());
        let shared = Arc::clone(&flags);
        let window = window.0 as isize;
        std::thread::spawn(move || {
            let mut sent_at = Instant::now();
            while !shared.stopped.load(Ordering::Relaxed) {
                // Waits for the next frame. Where it cannot, about 120 a second.
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(Duration::from_millis(8));
                }
                // One at a time, so a slow paint cannot fill the queue. A tick
                // that has gone unanswered this long was lost: send another.
                if !shared.waiting.swap(true, Ordering::Relaxed) || sent_at.elapsed() > LOST {
                    sent_at = Instant::now();
                    let window = HWND(window as *mut _);
                    let sent = unsafe {
                        PostMessageW(Some(window), WM_TIMER, WPARAM(id), LPARAM(0))
                    };
                    if sent.is_err() {
                        break;
                    }
                }
            }
        });
        Self(flags)
    }

    /// The tick has arrived, so another may be sent.
    pub fn taken(&self) {
        self.0.waiting.store(false, Ordering::Relaxed);
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE};

    use super::*;
    use crate::testing;

    #[test]
    fn ticks_arrive_one_at_a_time_until_dropped() {
        testing::renderer();
        let window = crate::win::create_overlay(w!("Vitrine test")).unwrap();
        let ticks = || {
            std::thread::sleep(Duration::from_millis(100));
            let mut message = MSG::default();
            let mut count = 0;
            while unsafe { PeekMessageW(&mut message, Some(window), WM_TIMER, WM_TIMER, PM_REMOVE) }
                .as_bool()
            {
                assert_eq!(message.wParam.0, 7);
                count += 1;
            }
            count
        };
        let frames = Frames::start(window, 7);
        assert_eq!(ticks(), 1);
        frames.taken();
        assert_eq!(ticks(), 1);
        // Never answered, so sent again.
        std::thread::sleep(LOST);
        assert!(ticks() >= 1);
        drop(frames);
        assert_eq!(ticks(), 0);
    }
}
