//! The wall-clock watchdog's clock (`runtime/30` §7 `max_wall_clock`, R-RUN-24, D-10, D-51): injected, so tests drive it
//! with a fake one instead of real time (R-QA-02). It lives here and not in the interpreter, which reaches no clock
//! (R-RUN-05); the interpreter only asks whether the run has been stopped.

use std::fmt::Debug;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use velme_interp::Interrupt;

use crate::sched::Options;

/// A source of time. Only differences between two readings mean anything.
pub trait Clock: Debug + Send + Sync {
    /// The time since some fixed start.
    fn now(&self) -> Duration;

    /// Translate a reading to a host monotonic instant when this clock uses one (R-RUN-24).
    fn instant_at(&self, _reading: Duration) -> Option<Instant> {
        None
    }
}

/// The host's monotonic clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock that starts now.
    pub fn new() -> SystemClock {
        SystemClock { origin: Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        SystemClock::new()
    }
}

impl velme_synth::MonotonicClock for SystemClock {
    fn monotonic(&self) -> Duration {
        self.now()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn instant_at(&self, reading: Duration) -> Option<Instant> {
        self.origin.checked_add(reading)
    }
}

/// The wall-clock watchdog of one run (`runtime/30` §7, D-10): the clock, when the run started by it, how long it may
/// take, and whether it has run out. Once out of time it stays out, so everything that shares it stops. Its clock stops
/// while at least one effect operation is waiting (R-RUN-32): `max_wall_clock` excludes that time.
#[derive(Debug)]
pub(crate) struct Watchdog {
    clock: Arc<dyn Clock>,
    started: Duration,
    max_wall_clock: Duration,
    expired: AtomicBool,
    paused: Mutex<Paused>,
    command: Option<Arc<Self>>,
}

/// The time effects have kept the watchdog's clock stopped.
#[derive(Debug, Default)]
struct Paused {
    /// Effect operations waiting now.
    waiting: usize,
    /// When the current pause began, by the clock, while `waiting` > 0.
    since: Duration,
    /// The length of every pause that has ended.
    total: Duration,
}

/// An effect operation waiting: the watchdog's clock is stopped until every one is dropped.
pub(crate) struct Waiting<'a>(&'a Watchdog);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let now = self.0.clock.now();
        let mut paused = self.0.paused.lock().unwrap_or_else(|e| e.into_inner());
        paused.waiting = paused.waiting.saturating_sub(1);
        if paused.waiting == 0 {
            let length = now.saturating_sub(paused.since);
            paused.total = paused.total.saturating_add(length);
        }
    }
}

impl Watchdog {
    /// A watchdog for a run that starts now by the clock of `options`.
    pub(crate) fn start(options: &Options) -> Watchdog {
        Self::with_limit(options, options.max_wall_clock)
    }

    pub(crate) fn with_limit(options: &Options, max_wall_clock: Duration) -> Self {
        Watchdog {
            started: options.clock.now(),
            clock: Arc::clone(&options.clock),
            max_wall_clock,
            expired: AtomicBool::new(false),
            paused: Mutex::new(Paused::default()),
            command: None,
        }
    }

    /// One replay's allowance, also interrupted by the command's continuous watchdog.
    pub(crate) fn within(options: &Options, command: &Arc<Self>) -> Arc<Self> {
        let mut case = Self::start(options);
        case.command = Some(Arc::clone(command));
        Arc::new(case)
    }

    /// Stops the clock while the returned guard lives: an effect operation is waiting (R-RUN-32).
    pub(crate) fn waiting(&self) -> Waiting<'_> {
        let now = self.clock.now();
        let mut paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        if paused.waiting == 0 {
            paused.since = now;
        }
        paused.waiting += 1;
        Waiting(self)
    }

    /// The time the run has been going by the clock, less the time effects kept it stopped.
    fn elapsed(&self) -> Duration {
        let now = self.clock.now();
        let paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        let current = if paused.waiting > 0 {
            now.saturating_sub(paused.since)
        } else {
            Duration::ZERO
        };
        now.saturating_sub(self.started)
            .saturating_sub(paused.total)
            .saturating_sub(current)
    }

    /// Whether the run has been going longer than `max_wall_clock`.
    pub(crate) fn timed_out(&self) -> bool {
        if self.expired.load(Ordering::SeqCst) {
            return true;
        }
        if self.command.as_ref().is_some_and(|command| command.timed_out()) || self.elapsed() > self.max_wall_clock {
            self.expired.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    /// The active run's absolute deadline, including any enclosing command's watchdog.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        let own = (paused.waiting == 0)
            .then(|| {
                self.started
                    .saturating_add(self.max_wall_clock)
                    .saturating_add(paused.total)
            })
            .and_then(|reading| self.clock.instant_at(reading));
        drop(paused);
        match (own, self.command.as_ref().and_then(|command| command.deadline())) {
            (Some(own), Some(command)) => Some(own.min(command)),
            (own, command) => own.or(command),
        }
    }

    /// The watchdog as the interpreter asks it, every so often, whether to stop.
    pub(crate) fn interrupt(self: &Arc<Self>) -> Interrupt {
        let watchdog = Arc::clone(self);
        Interrupt::new(move || watchdog.timed_out())
    }
}

/// One allowance for offline answer comparisons across all rebuilt entries (R-CLI-35).
pub(crate) struct RebuildBudget {
    clock: Arc<dyn Clock>,
    deadline: Duration,
    fuel: AtomicU64,
}

impl RebuildBudget {
    pub(crate) fn start(options: &Options) -> Self {
        const WALL_LIMIT: Duration = Duration::from_millis(500);
        const FUEL_LIMIT: u64 = 1_000_000;
        Self {
            clock: Arc::clone(&options.clock),
            deadline: options
                .clock
                .now()
                .saturating_add(WALL_LIMIT.min(options.max_wall_clock)),
            fuel: AtomicU64::new(FUEL_LIMIT),
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.fuel.load(Ordering::Relaxed) == 0 || self.deadline_elapsed()
    }

    pub(crate) fn deadline_elapsed(&self) -> bool {
        self.clock.now() >= self.deadline
    }

    pub(crate) fn interrupt(self: &Arc<Self>, watchdog: &Arc<Watchdog>) -> Interrupt {
        let replay = Arc::clone(self);
        let remaining = Arc::clone(self);
        let charge = Arc::clone(self);
        let watchdog = Arc::clone(watchdog);
        Interrupt::new(move || replay.stopped() || watchdog.timed_out()).with_fuel_meter(
            move || remaining.fuel.load(Ordering::Relaxed),
            move |fuel| {
                let previous = charge.fuel.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    Some(left.saturating_sub(fuel))
                });
                previous.is_ok_and(|left| fuel <= left)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct Millis(AtomicU64);

    impl Clock for Millis {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Relaxed))
        }
    }

    #[test]
    fn rebuild_notice_replay_shares_deadline_across_invocations() {
        let clock = Arc::new(Millis::default());
        let options = Options {
            clock: clock.clone(),
            ..Options::default()
        };
        let budget = Arc::new(RebuildBudget::start(&options));
        let first = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        clock.0.store(499, Ordering::Relaxed);
        let second = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        assert!(!first.stopped());
        assert!(!second.stopped());
        clock.0.store(500, Ordering::Relaxed);
        assert!(first.stopped());
        assert!(second.stopped());
    }

    #[test]
    fn rebuild_notice_replay_shares_fuel_across_invocations() {
        let options = Options {
            clock: Arc::new(Millis::default()),
            ..Options::default()
        };
        let budget = Arc::new(RebuildBudget::start(&options));
        let fuel = budget.fuel.load(Ordering::Relaxed);
        let first = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        let second = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        assert!(first.charge_fuel(fuel - 1));
        assert!(!second.stopped());
        assert!(!second.charge_fuel(2));
        assert!(first.stopped());
        assert!(second.stopped());
    }
}
