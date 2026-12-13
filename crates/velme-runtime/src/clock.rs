//! Native clocks for the runtime (R-RUN-24).

use std::time::{Duration, Instant};
pub use velme_runtime_core::clock::Clock;
pub(crate) use velme_runtime_core::clock::{RebuildBudget, Watchdog};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sched::Options;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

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
        let fuel = 1_000_000;
        let first = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        let second = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        assert!(first.charge_fuel(fuel - 1));
        assert!(!second.stopped());
        assert!(!second.charge_fuel(2));
        assert!(first.stopped());
        assert!(second.stopped());
    }
}
