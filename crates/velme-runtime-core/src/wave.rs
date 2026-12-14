//! Execution ports for admitted goal waves (R-RUN-07, R-RUN-29).

use crate::sched::GoalRun;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

/// Source-order identity of an admitted call, including its index for a `for` binding.
pub type CallPosition = (usize, Option<usize>);

/// One invocation already admitted to the wave (R-RUN-07).
pub type AdmittedCall = (CallPosition, Pin<Box<dyn Future<Output = GoalRun> + Send>>);

/// Results returned by an executor for a single admitted wave (R-RUN-07).
#[derive(Default)]
pub struct WaveOutcomes {
    /// Completed calls, each with the position issued by the scheduler.
    pub completed: Vec<(CallPosition, GoalRun)>,
    /// The executor lost at least one admitted invocation.
    pub lost: bool,
}

type StopAfter = dyn Fn(CallPosition, &GoalRun) -> bool + Send + Sync;

/// A batch planned and admitted by the scheduler (R-RUN-07, R-RUN-29).
pub struct Wave {
    pub(crate) calls: Vec<AdmittedCall>,
    pub(crate) stop_after: Option<Box<StopAfter>>,
}

impl Wave {
    /// Whether the effect policy requires each invocation to finish before the next starts.
    pub fn is_ordered(&self) -> bool {
        self.stop_after.is_some()
    }

    /// The admitted calls with their ordered accounting positions (R-RUN-29).
    pub fn into_calls(self) -> Vec<AdmittedCall> {
        self.calls
    }

    /// Change execution order without changing accounting positions or live effect order.
    pub fn reverse_unordered(mut self) -> Self {
        if !self.is_ordered() {
            self.calls.reverse();
        }
        self
    }

    /// Executes in batch order. Only the scheduler's live effect policy can omit later calls.
    pub async fn run_serial(self) -> WaveOutcomes {
        let mut outcomes = WaveOutcomes {
            completed: Vec::with_capacity(self.calls.len()),
            lost: false,
        };
        for (position, invocation) in self.calls {
            let run = invocation.await;
            let stop = self.stop_after.as_ref().is_some_and(|stop| stop(position, &run));
            outcomes.completed.push((position, run));
            if stop {
                break;
            }
        }
        outcomes
    }
}

/// Failure to drive a scheduler run from a synchronous caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveRunError {
    /// The host could not start or join its executor.
    Unavailable,
    /// The serial executor received `Pending` without a wake and cannot wait for an external event.
    PendingWithoutWake,
}

/// Host execution of an admitted wave and synchronous evaluation work (R-RUN-07).
pub trait WaveExecutor: Send + Sync + 'static {
    /// Drives a run from a synchronous caller.
    fn run<T: Send>(&self, jobs: usize, work: impl Future<Output = T> + Send) -> Result<T, WaveRunError>;

    /// A host hook before starting an admitted invocation.
    fn before_invocation(&self, _goal: &str, _inputs: &[velme_builtins::Value]) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }

    /// Runs admitted invocations, returning completed outcomes to the core for accounting.
    fn execute(&self, wave: Wave) -> impl Future<Output = WaveOutcomes> + Send;
    /// Runs synchronous evaluation, optionally on a host worker with a larger stack (R-RUN-16).
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> impl Future<Output = Option<T>> + Send;
}

/// Portable executor for hosts whose invocations share one thread (R-CMP-21).
/// A top-level future may yield by waking itself before returning `Pending`.
#[derive(Debug, Clone, Copy)]
pub struct SerialWaveExecutor;

struct SerialWake(AtomicBool);

impl Wake for SerialWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl WaveExecutor for SerialWaveExecutor {
    fn run<T: Send>(&self, _jobs: usize, work: impl Future<Output = T> + Send) -> Result<T, WaveRunError> {
        let wake = Arc::new(SerialWake(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&wake));
        let mut context = Context::from_waker(&waker);
        let mut work = std::pin::pin!(work);
        loop {
            match work.as_mut().poll(&mut context) {
                Poll::Ready(value) => return Ok(value),
                Poll::Pending if wake.0.swap(false, Ordering::Relaxed) => {}
                Poll::Pending => return Err(WaveRunError::PendingWithoutWake),
            }
        }
    }

    async fn execute(&self, wave: Wave) -> WaveOutcomes {
        wave.run_serial().await
    }

    async fn blocking<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        Some(work())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_wave_repolls_after_a_self_wake() {
        let mut yielded = false;
        let work = std::future::poll_fn(|context| {
            if yielded {
                return Poll::Ready(42);
            }
            yielded = true;
            context.waker().wake_by_ref();
            Poll::Pending
        });
        assert_eq!(SerialWaveExecutor.run(1, work), Ok(42));
    }

    #[test]
    fn serial_wave_reports_pending_without_a_wake() {
        assert_eq!(
            SerialWaveExecutor.run(1, std::future::pending::<()>()),
            Err(WaveRunError::PendingWithoutWake)
        );
    }
}
