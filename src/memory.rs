//! Keeps what Vitrine holds in memory near what it is using. Much of it is
//! Windows libraries read once, for an icon or a panel, and not touched since.

use std::time::{Duration, Instant};

use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::Threading::GetCurrentProcess;

/// Holding more than this, the idle part is handed back.
const LIMIT: usize = 80 << 20;
/// The least time between two looks, the first being this long after starting.
const PAUSE: Duration = Duration::from_secs(60);

pub struct Trim {
    looked: Instant,
}

impl Trim {
    pub fn new() -> Self {
        Self { looked: Instant::now() }
    }

    /// Hands pages back to Windows if it is time to look and too much is held.
    /// What is still wanted comes back by itself. Returns whether it looked.
    pub fn tick(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.looked) < PAUSE {
            return false;
        }
        self.looked = now;
        if held() > LIMIT {
            // Only a saving: nothing is lost where it is refused.
            let _ = unsafe { K32EmptyWorkingSet(GetCurrentProcess()) };
        }
        true
    }
}

/// The working set: what of the program is in memory, shared libraries too.
fn held() -> usize {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let read = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    if read.as_bool() {
        counters.WorkingSetSize
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_no_more_than_once_a_pause() {
        assert!(held() > 0);
        let mut trim = Trim::new();
        let start = trim.looked;
        assert!(!trim.tick(start + PAUSE / 2));
        assert!(trim.tick(start + PAUSE));
        assert!(!trim.tick(start + PAUSE + Duration::from_secs(1)));
        assert!(trim.tick(start + PAUSE * 2));
    }
}
