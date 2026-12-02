//! A record of the tool effects a run committed, so a resumed batch runs each once.
//!
//! A [`ToolJournal`] answers a tool call the run has already carried out with
//! the result it committed, so a batch a checkpoint resumes does not run its
//! side effects a second time. Only a call whose tool body actually ran is
//! recorded, and it is recorded after any hook's [`OutcomeAction::Replace`]
//! rewrite, so a redacted result is what a replay answers with.
//!
//! The journal instance is the scope. A host that wants journaling per session
//! attaches one journal per session to the run, and the key inside it is
//! `(turn, call id)`.
//!
//! ```
//! use riglite::checkpoint::{MemoryToolJournal, ToolEffect, ToolEffectKey, ToolJournal};
//! use riglite::message::{CallId, ToolCall, ToolFunction, ToolName};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let journal = MemoryToolJournal::new();
//! let key = ToolEffectKey { turn: 1, call: CallId::from_wire("call_1") };
//! let call = ToolCall::from_wire("call_1", ToolFunction::new(
//!     ToolName::new("write_file").expect("a tool name"),
//!     serde_json::json!({"path": "a.txt"}),
//! ));
//! let result = call.result(vec![]);
//! journal.record(ToolEffect { key: key.clone(), call, result }).await?;
//! assert!(journal.lookup(&key).await?.is_some());
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::message::{CallId, ToolCall, ToolResult};
use crate::wasm_compat::{WasmBoxedFuture, WasmCompatSend, WasmCompatSync};

/// What identifies one tool effect within a journal.
///
/// The turn is part of the key because call ids may repeat across turns, and a
/// resumed batch re-presents its calls under the turn it was issued from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ToolEffectKey {
    /// The model turn whose batch issued the call.
    pub turn: usize,
    /// The call's id.
    pub call: CallId,
}

/// One tool effect a journal holds: the call and the result the run committed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolEffect {
    /// What the effect is keyed by.
    pub key: ToolEffectKey,
    /// The call as the **model** emitted it, which is what a resumed batch
    /// presents again. Its name and arguments are compared against the
    /// presented call, so a reused id is never answered with another call's
    /// result.
    pub call: ToolCall,
    /// The result the run committed, after any hook's rewrite.
    pub result: ToolResult,
}

/// Why a journal refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum ToolJournalError {
    /// The journal's storage failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A recorded effect is not one this crate can read.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The journal's own failure, opaque to the caller.
    #[error("{0}")]
    Store(String),
}

/// Where a host keeps the tool effects its runs committed.
///
/// A run attached one with
/// [`AgentRunner::with_tool_journal`](crate::agent::AgentRunner::with_tool_journal)
/// answers a call the journal holds instead of dispatching it, so its
/// `on_dispatch` and `on_outcome` hooks do not fire and its tool body does not
/// run. The call's result is still committed to history, so the model sees it,
/// but it is not reported as
/// [`ToolExecuted`](crate::agent::run::RunEvent::ToolExecuted), since nothing
/// ran.
///
/// A key holding an effect whose call differs in name or arguments is a miss:
/// the call runs and replaces the entry. The trait's futures are boxed because
/// a run holds the journal behind a [`std::sync::Arc`]. Implementations are
/// shared and `Send` and `Sync` as [`WasmCompatSend`] and [`WasmCompatSync`]
/// require.
pub trait ToolJournal: WasmCompatSend + WasmCompatSync {
    /// The effect under `key`, or `None` when the journal holds none.
    fn lookup(&self, key: &ToolEffectKey) -> WasmBoxedFuture<'_, ToolLookup>;

    /// Records `effect`, replacing what its key held.
    fn record(&self, effect: ToolEffect) -> WasmBoxedFuture<'_, Result<(), ToolJournalError>>;
}

/// The result of [`ToolJournal::lookup`].
pub type ToolLookup = Result<Option<ToolEffect>, ToolJournalError>;

/// Tool effects held in memory, by key.
///
/// What a host uses before it has picked durable storage, and what tests need.
/// It does not survive the process, so it protects a resumed batch within one
/// process only.
#[derive(Debug, Default)]
pub struct MemoryToolJournal(Mutex<HashMap<ToolEffectKey, ToolEffect>>);

impl MemoryToolJournal {
    /// An empty journal.
    pub fn new() -> Self {
        Self::default()
    }

    fn effects(&self) -> std::sync::MutexGuard<'_, HashMap<ToolEffectKey, ToolEffect>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ToolJournal for MemoryToolJournal {
    fn lookup(&self, key: &ToolEffectKey) -> WasmBoxedFuture<'_, ToolLookup> {
        let effect = self.effects().get(key).cloned();
        Box::pin(async move { Ok(effect) })
    }

    fn record(&self, effect: ToolEffect) -> WasmBoxedFuture<'_, Result<(), ToolJournalError>> {
        self.effects().insert(effect.key.clone(), effect);
        Box::pin(async { Ok(()) })
    }
}

impl<T: ToolJournal + ?Sized> ToolJournal for std::sync::Arc<T> {
    fn lookup(&self, key: &ToolEffectKey) -> WasmBoxedFuture<'_, ToolLookup> {
        (**self).lookup(key)
    }

    fn record(&self, effect: ToolEffect) -> WasmBoxedFuture<'_, Result<(), ToolJournalError>> {
        (**self).record(effect)
    }
}

#[cfg(test)]
mod tests;
