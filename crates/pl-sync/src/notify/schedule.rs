// SPDX-License-Identifier: AGPL-3.0-or-later
//! When to poll (spec §6.6). Pure: the engine passes the time in.

use std::time::{Duration, Instant};

use super::PollSchedule;

/// Window focus polls at most this often.
pub(crate) const FOCUS_MIN: Duration = Duration::from_secs(30);

/// The interval and focus triggers of one engine run (startup, reconnect, `RemoteChanged` and Sync now
/// need no state). Holds no timer itself: the engine sleeps until [`PollTimer::next_due`], and not at all
/// when that is `None`.
pub(crate) struct PollTimer {
    schedule: PollSchedule,
    started: Instant,
    last_poll: Option<Instant>,
    last_focus: Option<Instant>,
}

#[allow(dead_code)] // B6 (engine) owns one and wires every trigger through it
impl PollTimer {
    /// A timer for `schedule`, counting the first interval from `now`.
    pub(crate) fn new(schedule: PollSchedule, now: Instant) -> PollTimer {
        PollTimer {
            schedule,
            started: now,
            last_poll: None,
            last_focus: None,
        }
    }

    /// Whether to poll at startup ("At startup").
    pub(crate) fn startup_poll(&self) -> bool {
        self.schedule.at_startup
    }

    /// Applies a changed schedule; the next interval counts from the last poll as before.
    pub(crate) fn set(&mut self, schedule: PollSchedule) {
        self.schedule = schedule;
    }

    /// Next interval poll: one interval after the last poll (or the start). `None` when manual (then no
    /// timer exists at all), and when that instant lies past what `Instant` can hold (no poll would ever
    /// be due), never a panic.
    pub(crate) fn next_due(&self) -> Option<Instant> {
        let interval = self.schedule.interval?;
        self.last_poll.unwrap_or(self.started).checked_add(interval)
    }

    /// Whether this focus event should poll (at most once per 30 s).
    pub(crate) fn focus(&mut self, now: Instant) -> bool {
        if self
            .last_focus
            .is_some_and(|at| now.saturating_duration_since(at) < FOCUS_MIN)
        {
            return false;
        }
        self.last_focus = Some(now);
        true
    }

    /// Records a poll (whatever started it) at `now`: the interval restarts from here.
    pub(crate) fn polled(&mut self, now: Instant) {
        self.last_poll = Some(now);
    }
}
