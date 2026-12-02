//! A host's steering queue: prompts a run picks up at its next turn boundary.
//!
//! A host that types while a run is working cannot start a second run without
//! throwing the first away. A [`SteerHandle`] is the cheap clone it keeps
//! beside the run: a message put in it is committed to the run's history at the
//! next turn boundary, so the next model call answers with it in view, in the
//! same run and the same conversation.
//!
//! ```
//! use riglite::agent::Agent;
//!
//! # fn example(agent: &Agent) {
//! let runner = agent.prompt("Explain ownership.");
//! let steer = runner.steer_handle();
//! let response = runner.run();          // move it to a task
//! steer.steer("Keep it under a paragraph.");
//! # let _ = response;
//! # }
//! ```
//!
//! A message that has not reached a boundary is part of the run's state, so a
//! checkpoint carries it: a run interrupted with a message still queued resumes
//! with that message queued.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use crate::completion::Message;

/// Shared state behind every [`SteerHandle`] of one run.
#[derive(Debug, Default)]
struct Queue(Mutex<VecDeque<Message>>);

/// A host's steering queue, shared with the run it steers.
///
/// Clones share one queue. A message put in it is sent on the run's next turn
/// boundary, never in the middle of one: the run finishes the turn it is on,
/// including the tools that turn called, before the message can land. A run
/// that has ended ignores a late message, and the run's state holds anything
/// still queued (see [`AgentRun::steers`](crate::agent::AgentRun::steers)).
#[derive(Clone, Debug, Default)]
pub struct SteerHandle(Arc<Queue>);

impl SteerHandle {
    /// An empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue `message` for the run's next turn boundary.
    ///
    /// Messages are sent in the order they were queued. A run already past its
    /// last boundary does not consume one, so the message stays queued.
    pub fn steer(&self, message: impl Into<Message>) {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(message.into());
    }

    /// How many messages are waiting to land.
    pub fn queued(&self) -> usize {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether nothing is waiting to land.
    pub fn is_empty(&self) -> bool {
        self.queued() == 0
    }

    /// The queued messages, in queue order, leaving this handle empty.
    pub(crate) fn take(&self) -> Vec<Message> {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }
}

#[cfg(test)]
mod tests;
