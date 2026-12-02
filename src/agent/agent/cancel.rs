//! Cooperative cancellation of a running agent.
//!
//! A [`CancelHandle`] is a cheap clone a host keeps beside a run. Calling
//! [`cancel`](CancelHandle::cancel) asks the run to stop; the run honors it at
//! the next step boundary, never in the middle of committing a turn or a tool
//! batch, so the history it reports is always one a provider accepts.
//!
//! [`RunPhase`] is what the host can observe about when a cancel takes effect:
//! a cancel during [`Running`](RunPhase::Running) stops the run at the next
//! boundary, and a cancel during [`Finishing`](RunPhase::Finishing) waits for
//! that commit, which is already in progress, to land.
//!
//! ```
//! use riglite::agent::cancel::{CancelHandle, RunPhase};
//!
//! let cancel = CancelHandle::new();
//! assert_eq!(cancel.phase(), RunPhase::Running);
//! assert!(!cancel.is_cancelled());
//! cancel.cancel("the user pressed stop");
//! assert!(cancel.is_cancelled());
//! ```

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Where a run is in its own lifecycle, as a host observing it can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    /// Driving the loop: a step is in flight, or one is about to start.
    Running,
    /// Committing a turn, a tool batch, or the final response. A cancel
    /// requested now takes effect at the next step boundary, so the commit
    /// lands.
    Finishing,
    /// The run stopped, however it ended. Nothing further will be driven.
    Settled,
}

impl RunPhase {
    fn code(self) -> u8 {
        match self {
            Self::Running => 0,
            Self::Finishing => 1,
            Self::Settled => 2,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Running,
            1 => Self::Finishing,
            _ => Self::Settled,
        }
    }
}

/// The shared state behind every [`CancelHandle`] of one run.
#[derive(Debug, Default)]
pub(crate) struct CancelState {
    cancelled: AtomicU8,
    phase: AtomicU8,
    reason: Mutex<Option<String>>,
}

/// A cheap handle a host keeps to stop a run.
///
/// Clones share one request, so a host keeps one and hands another to whatever
/// answers a stop button. The run is unaffected until it reaches a step
/// boundary, so a cancel never truncates a commit.
#[derive(Debug, Clone, Default)]
pub struct CancelHandle {
    state: Arc<CancelState>,
}

impl CancelHandle {
    /// A handle for a run that has not been asked to stop.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the run to stop for `reason`.
    ///
    /// The first reason is the one reported; later cancels keep it.
    pub fn cancel(&self, reason: impl Into<String>) {
        let mut slot = self
            .state
            .reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        slot.get_or_insert_with(|| reason.into());
        self.state.cancelled.store(1, Ordering::SeqCst);
    }

    /// Whether a stop has been asked for.
    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst) != 0
    }

    /// Why, once one was given.
    pub fn reason(&self) -> Option<String> {
        self.state
            .reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Where the run has reached.
    pub fn phase(&self) -> RunPhase {
        RunPhase::from_code(self.state.phase.load(Ordering::SeqCst))
    }

    pub(crate) fn set_phase(&self, phase: RunPhase) {
        self.state.phase.store(phase.code(), Ordering::SeqCst);
    }

    /// The stop to report, if one was asked for.
    pub(crate) fn requested(&self) -> Option<String> {
        self.is_cancelled()
            .then(|| self.reason().unwrap_or_else(|| "cancelled".to_string()))
    }
}

#[cfg(test)]
mod tests;
