//! Test-only scheduling and budget controls for RFC 0008 §5.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use velme_runtime_core::wave::{Wave, WaveExecutor, WaveOutcomes, WaveRunError};

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Probe {
    pub(super) timeout: bool,
    pub(super) unchanged: bool,
    pub(super) replay: bool,
    pub(super) report: Option<usize>,
    pub(super) trace: Option<u64>,
    live: Option<usize>,
    frames: Option<usize>,
    retained: Option<u64>,
    fuel: Option<u64>,
    counter: u64,
    siblings: usize,
    reverse: bool,
}

impl Probe {
    pub(super) fn tighten(&self, bytes: usize, depth: usize) -> (usize, usize) {
        (
            bytes.min(self.live.unwrap_or(bytes)),
            depth.min(self.frames.unwrap_or(depth)),
        )
    }

    pub(super) fn lower(&self, options: &mut Options) {
        let (fuel, output) = options.limits;
        options.limits = (
            fuel.min(self.fuel.unwrap_or(fuel)),
            output.min(self.retained.unwrap_or(output)),
        );
    }

    pub(super) fn schedule(&self, options: Options) -> (Arc<Observed>, Options) {
        (
            Arc::new(Observed {
                widest: AtomicUsize::new(0),
                siblings: self.siblings,
                reverse: self.reverse,
            }),
            options,
        )
    }

    // Seed a real u64 trace field at the serialization boundary, after verdict accounting.
    pub(super) fn before_report(&self, run: &mut GoalRun) {
        run.fuel = run.fuel.saturating_add(self.counter);
    }
}

pub(super) struct Observed {
    widest: AtomicUsize,
    siblings: usize,
    reverse: bool,
}

impl Observed {
    pub(super) fn check_admission(&self) -> Result<(), HostTag> {
        if self.widest.load(Ordering::Relaxed) < self.siblings {
            return Err(HostTag::MalformedProtocol);
        }
        Ok(())
    }
}

impl WaveExecutor for Observed {
    fn run<T: Send>(&self, jobs: usize, work: impl Future<Output = T> + Send) -> Result<T, WaveRunError> {
        SerialWaveExecutor.run(jobs, work)
    }

    async fn execute(&self, wave: Wave) -> WaveOutcomes {
        let wave = if self.reverse { wave.reverse_unordered() } else { wave };
        let outcomes = SerialWaveExecutor.execute(wave).await;
        self.widest.fetch_max(outcomes.completed.len(), Ordering::Relaxed);
        outcomes
    }

    async fn blocking<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        SerialWaveExecutor.blocking(work).await
    }
}
