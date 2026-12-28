//! The focus timer: stretches of work with breaks between. No Windows calls.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Work,
    Break,
}

pub struct Focus {
    pub phase: Phase,
    pub work_minutes: u32,
    pub break_minutes: u32,
    /// Stretches of work finished since Vitrine started.
    pub finished: u32,
    /// When it was last set going, and what had passed before that.
    since: Option<Instant>,
    passed: Duration,
}

impl Default for Focus {
    fn default() -> Self {
        Self {
            phase: Phase::Work,
            work_minutes: 25,
            break_minutes: 5,
            finished: 0,
            since: None,
            passed: Duration::ZERO,
        }
    }
}

impl Focus {
    fn length(&self) -> Duration {
        let minutes = match self.phase {
            Phase::Work => self.work_minutes,
            Phase::Break => self.break_minutes,
        };
        Duration::from_secs(u64::from(minutes) * 60)
    }

    fn elapsed(&self, now: Instant) -> Duration {
        let running = self.since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        self.passed + running
    }

    pub fn running(&self) -> bool {
        self.since.is_some()
    }

    /// Whether this stretch has been started and not finished.
    pub fn under_way(&self) -> bool {
        self.running() || !self.passed.is_zero()
    }

    pub fn remaining(&self, now: Instant) -> Duration {
        self.length().saturating_sub(self.elapsed(now))
    }

    /// The share of the stretch gone, 0 to 1.
    pub fn progress(&self, now: Instant) -> f32 {
        (self.elapsed(now).as_secs_f32() / self.length().as_secs_f32()).min(1.0)
    }

    /// Starts or carries on, or pauses.
    pub fn toggle(&mut self, now: Instant) {
        match self.since.take() {
            Some(since) => self.passed += now.saturating_duration_since(since),
            None => self.since = Some(now),
        }
    }

    pub fn reset(&mut self) {
        self.since = None;
        self.passed = Duration::ZERO;
    }

    /// Moves on to the other phase, stopped.
    pub fn skip(&mut self) {
        self.phase = match self.phase {
            Phase::Work => Phase::Break,
            Phase::Break => Phase::Work,
        };
        self.reset();
    }

    /// Returns the phase that has just run out, if one has.
    pub fn tick(&mut self, now: Instant) -> Option<Phase> {
        if !self.running() || !self.remaining(now).is_zero() {
            return None;
        }
        let done = self.phase;
        if done == Phase::Work {
            self.finished += 1;
        }
        self.skip();
        Some(done)
    }

    /// Minutes and seconds left, as `24:59`. A second shows until it is over.
    pub fn clock(&self, now: Instant) -> String {
        let seconds = self.remaining(now).as_millis().div_ceil(1000);
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pausing_holds_the_clock_and_running_out_moves_on() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut focus = Focus::default();
        assert_eq!(focus.clock(start), "25:00");
        focus.toggle(start);
        assert_eq!(focus.clock(at(1)), "24:59");
        focus.toggle(at(60));
        assert_eq!(focus.clock(at(600)), "24:00");
        assert!(!focus.running() && focus.under_way());
        focus.toggle(at(600));
        assert_eq!(focus.tick(at(2039)), None);
        assert_eq!(focus.tick(at(2040)), Some(Phase::Work));
        assert_eq!((focus.phase, focus.finished), (Phase::Break, 1));
        assert!(!focus.running());
        assert_eq!(focus.clock(at(2040)), "5:00");
        focus.skip();
        assert_eq!(focus.phase, Phase::Work);
    }

    #[test]
    fn a_part_second_still_counts() {
        let start = Instant::now();
        let mut focus = Focus::default();
        focus.toggle(start);
        assert_eq!(focus.clock(start + Duration::from_millis(200)), "25:00");
        assert_eq!(focus.progress(start + Duration::from_secs(750)), 0.5);
    }
}
