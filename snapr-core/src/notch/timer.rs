//! Countdown and Pomodoro. `now` is any monotonic time, passed in by the caller.

use std::time::Duration;

pub const FOCUS: Duration = Duration::from_secs(25 * 60);
pub const BREAK: Duration = Duration::from_secs(5 * 60);
const MAX: Duration = Duration::from_secs(24 * 3600 - 1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Countdown,
    Focus,
    Break,
}

/// What just ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    CountdownDone,
    FocusDone,
    BreakDone,
}

#[derive(Debug, Clone, Copy)]
enum Clock {
    Running { ends_at: Duration },
    Paused { left: Duration },
}

#[derive(Debug, Clone, Copy)]
struct Run {
    phase: Phase,
    total: Duration,
    clock: Clock,
}

#[derive(Debug, Default)]
pub struct Timer {
    run: Option<Run>,
}

impl Timer {
    fn begin(&mut self, phase: Phase, total: Duration, now: Duration) {
        self.run = Some(Run { phase, total, clock: Clock::Running { ends_at: now + total } });
    }

    pub fn start(&mut self, total: Duration, now: Duration) {
        self.begin(Phase::Countdown, total.min(MAX), now);
    }

    pub fn start_pomodoro(&mut self, now: Duration) {
        self.begin(Phase::Focus, FOCUS, now);
    }

    pub fn stop(&mut self) {
        self.run = None;
    }

    pub fn is_active(&self) -> bool {
        self.run.is_some()
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.run, Some(Run { clock: Clock::Paused { .. }, .. }))
    }

    pub fn phase(&self) -> Option<Phase> {
        self.run.map(|r| r.phase)
    }

    pub fn toggle_pause(&mut self, now: Duration) {
        if let Some(r) = self.run.as_mut() {
            r.clock = match r.clock {
                Clock::Running { ends_at } => Clock::Paused { left: ends_at.saturating_sub(now) },
                Clock::Paused { left } => Clock::Running { ends_at: now + left },
            };
        }
    }

    pub fn add(&mut self, extra: Duration, now: Duration) {
        let Some(left) = self.remaining(now) else { return };
        let extra = extra.min(MAX.saturating_sub(left));
        if let Some(r) = self.run.as_mut() {
            r.total += extra;
            match &mut r.clock {
                Clock::Running { ends_at } => *ends_at += extra,
                Clock::Paused { left } => *left += extra,
            }
        }
    }

    pub fn remaining(&self, now: Duration) -> Option<Duration> {
        self.run.map(|r| match r.clock {
            Clock::Running { ends_at } => ends_at.saturating_sub(now),
            Clock::Paused { left } => left,
        })
    }

    /// Elapsed fraction, 0 to 1.
    pub fn progress(&self, now: Duration) -> f32 {
        match (self.run, self.remaining(now)) {
            (Some(r), Some(left)) if !r.total.is_zero() => {
                (1.0 - left.as_secs_f32() / r.total.as_secs_f32()).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    /// Advances the timer. The next Pomodoro phase starts at `now`, so waking from a long
    /// sleep reports one event instead of replaying every missed phase.
    pub fn tick(&mut self, now: Duration) -> Option<Event> {
        let r = self.run?;
        match r.clock {
            Clock::Running { ends_at } if ends_at <= now => {}
            _ => return None,
        }
        Some(match r.phase {
            Phase::Countdown => {
                self.run = None;
                Event::CountdownDone
            }
            Phase::Focus => {
                self.begin(Phase::Break, BREAK, now);
                Event::FocusDone
            }
            Phase::Break => {
                self.begin(Phase::Focus, FOCUS, now);
                Event::BreakDone
            }
        })
    }
}

/// `m:ss`, or `h:mm:ss` from one hour. Rounds up, so a running timer shows 0:00 only at the end.
pub fn format(left: Duration) -> String {
    let s = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn countdown_runs_and_ends_once() {
        let mut t = Timer::default();
        t.start(s(60), s(100));
        assert_eq!(t.remaining(s(130)), Some(s(30)));
        assert_eq!(t.progress(s(130)), 0.5);
        assert_eq!(t.tick(s(159)), None);
        assert_eq!(t.tick(s(160)), Some(Event::CountdownDone));
        assert!(!t.is_active());
        assert_eq!(t.tick(s(161)), None);
    }

    #[test]
    fn paused_time_does_not_count() {
        let mut t = Timer::default();
        t.start(s(60), s(0));
        t.toggle_pause(s(20));
        assert!(t.is_paused());
        assert_eq!(t.remaining(s(500)), Some(s(40)));
        assert_eq!(t.tick(s(500)), None);
        t.toggle_pause(s(500));
        assert_eq!(t.remaining(s(510)), Some(s(30)));
    }

    #[test]
    fn add_extends_running_and_paused_and_is_capped() {
        let mut t = Timer::default();
        t.add(s(60), s(0));
        assert!(!t.is_active());
        t.start(s(60), s(0));
        t.add(s(300), s(10));
        assert_eq!(t.remaining(s(10)), Some(s(350)));
        t.toggle_pause(s(10));
        t.add(s(10), s(10));
        assert_eq!(t.remaining(s(99)), Some(s(360)));
        t.add(s(1_000_000), s(10));
        assert_eq!(t.remaining(s(10)), Some(MAX));
    }

    #[test]
    fn pomodoro_alternates_and_does_not_replay_after_sleep() {
        let mut t = Timer::default();
        t.start_pomodoro(s(0));
        assert_eq!(t.phase(), Some(Phase::Focus));
        let woke = s(10 * 3600);
        assert_eq!(t.tick(woke), Some(Event::FocusDone));
        assert_eq!(t.phase(), Some(Phase::Break));
        assert_eq!(t.tick(woke), None);
        assert_eq!(t.tick(woke + BREAK), Some(Event::BreakDone));
        assert_eq!(t.phase(), Some(Phase::Focus));
        t.stop();
        assert_eq!(t.phase(), None);
    }

    #[test]
    fn format_rounds_up() {
        assert_eq!(format(s(0)), "0:00");
        assert_eq!(format(Duration::from_millis(59_100)), "1:00");
        assert_eq!(format(s(25 * 60)), "25:00");
        assert_eq!(format(s(3661)), "1:01:01");
    }
}
