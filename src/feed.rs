//! A background thread that reads the system figures and what is playing, and
//! tells a window when either changes. Reading them on the UI thread would make
//! the panels stutter.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::media::{Command, Media, NowPlaying};
use crate::stats::{Reading, Sampler};

pub const FEED_MESSAGE: u32 = WM_APP + 6;

const EVERY: Duration = Duration::from_secs(1);
/// How long a player takes to report what a button did.
const SETTLE: Duration = Duration::from_millis(200);

#[derive(Clone, Default, PartialEq)]
pub struct Snapshot {
    pub stats: Reading,
    pub playing: Option<NowPlaying>,
    /// Counts the sets of figures, for keeping a history of them.
    pub sample: u64,
}

enum Ask {
    Media(Command),
    /// What is shown anywhere; the rest is not read.
    Want { stats: bool, media: bool },
}

pub struct Feed {
    latest: Arc<Mutex<Snapshot>>,
    asks: Sender<Ask>,
}

impl Feed {
    /// Posts [`FEED_MESSAGE`] to `window` whenever there is something new.
    pub fn start(window: HWND) -> Self {
        let latest = Arc::new(Mutex::new(Snapshot::default()));
        let (asks, inbox) = channel();
        let shared = Arc::clone(&latest);
        let window = window.0 as isize;
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // Made when first wanted: opening the counters takes memory.
            let mut sampler: Option<Sampler> = None;
            let mut media = Media::default();
            let (mut want_stats, mut want_media) = (false, false);
            let mut due = Instant::now();
            let mut snapshot = Snapshot::default();
            loop {
                let wait = due.saturating_duration_since(Instant::now());
                match inbox.recv_timeout(wait) {
                    Ok(Ask::Media(command)) => {
                        media.send(command);
                        std::thread::sleep(SETTLE);
                    }
                    Ok(Ask::Want { stats, media }) => {
                        (want_stats, want_media) = (stats, media);
                        due = Instant::now();
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if want_stats {
                            snapshot.stats = sampler.get_or_insert_with(Sampler::new).sample();
                            snapshot.sample += 1;
                        }
                        due = Instant::now() + EVERY;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if !want_stats {
                    sampler = None;
                }
                snapshot.playing = if want_media { media.read() } else { None };
                let changed = match shared.lock() {
                    Ok(mut held) if *held != snapshot => {
                        *held = snapshot.clone();
                        true
                    }
                    _ => false,
                };
                if changed {
                    let window = HWND(window as *mut _);
                    let _ = unsafe {
                        PostMessageW(Some(window), FEED_MESSAGE, WPARAM(0), LPARAM(0))
                    };
                }
            }
        });
        Self { latest, asks }
    }

    pub fn latest(&self) -> Snapshot {
        self.latest.lock().map(|held| held.clone()).unwrap_or_default()
    }

    pub fn send(&self, command: Command) {
        let _ = self.asks.send(Ask::Media(command));
    }

    pub fn want(&self, stats: bool, media: bool) {
        let _ = self.asks.send(Ask::Want { stats, media });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_read_until_it_is_wanted() {
        let feed = Feed::start(HWND::default());
        std::thread::sleep(Duration::from_millis(100));
        assert!(feed.latest() == Snapshot::default());
    }

    #[test]
    fn wanted_figures_arrive() {
        let feed = Feed::start(HWND::default());
        feed.want(true, false);
        let started = Instant::now();
        while feed.latest().sample == 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "no figures");
            std::thread::sleep(Duration::from_millis(50));
        }
        let latest = feed.latest();
        assert!(latest.stats.memory_total > 0 && latest.playing.is_none());
    }
}
