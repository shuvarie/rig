use serde::{Deserialize, Serialize};

use crate::agent::run::response::{CompletionCall, PromptResponse};
use crate::message::AssistantContent;
use crate::message::{ToolCall, ToolResult};
use crate::streaming::{Item, Part, PartKind, StreamEvent, UnknownPayload};

/// One item of a run, as the streaming and blocking surfaces report it.
///
/// Provider stream events arrive flattened: a text fragment is
/// [`Text`](Self::Text), not an item wrapping an event wrapping a fragment, so
/// a consumer matches the shape it handles instead of the wrapping. Everything
/// after the streamed turn comes from what the run **committed**: a tool call
/// here is in history and will be answered by a [`ToolResult`](Self::ToolResult).
///
/// ```
/// use riglite::agent::run::RunEvent;
///
/// fn fragment(event: &RunEvent) -> Option<&str> {
///     match event {
///         RunEvent::Text { text, .. } => Some(text),
///         _ => None,
///     }
/// }
/// # let _ = fragment;
/// ```
///
/// An item reads back from its serialized form on its own, without checking its
/// order against the items around it;
/// [`StreamRecord::parse`](crate::streaming::StreamRecord::parse) checks a run's
/// provider stream items.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
#[non_exhaustive]
pub enum RunEvent {
    /// A text part grew.
    Text {
        /// The part.
        part: Part,
        /// The fragment.
        text: String,
    },
    /// A reasoning part grew.
    Reasoning {
        /// The part.
        part: Part,
        /// The fragment.
        text: String,
    },
    /// A tool call's arguments grew. The fragments of one call, joined, are the
    /// argument JSON the provider sent; read an incomplete prefix with
    /// [`parse_partial_arguments`](crate::streaming::parse_partial_arguments).
    ToolCallDelta {
        /// The part.
        part: Part,
        /// The fragment of raw argument JSON.
        json: String,
    },
    /// A part opened. A tool call opens once its tool is named, so a call
    /// streams its arguments under a known tool.
    PartStarted {
        /// The part.
        part: Part,
        /// What it holds.
        kind: PartKind,
        /// The tool a [`PartKind::ToolCall`] names as it opens; `None` for every
        /// other kind. The call's end states the name it settled on.
        name: Option<crate::message::ToolName>,
    },
    /// A part ended with the content it finalized.
    PartEnded {
        /// The part.
        part: Part,
        /// The finalized content.
        content: AssistantContent,
    },
    /// A provider payload the decoder does not model, passed through as sent.
    Unknown(UnknownPayload),
    /// A tool call **committed to the run's history**, in commit order.
    ///
    /// The stream's tool items are a projection of committed history
    /// ([`project`](crate::agent::run::project)): every call history holds is
    /// reported, and later answered by a [`ToolResult`](Self::ToolResult),
    /// whether it ran, a hook skipped it, or invalid-call recovery or an output
    /// reprompt answered it; a run resumed mid-batch reports the batch's calls
    /// again. It is **not** an execution-lifecycle event (see
    /// [`ToolExecuted`](Self::ToolExecuted)). A structured-output Tool-mode
    /// output-tool call that finalizes the run is committed as text, so it is
    /// reported in [`Done`](Self::Done) instead.
    ToolCall {
        /// The call as the model emitted it. Its id is equal on its execution
        /// commit and its result.
        tool_call: ToolCall,
    },
    /// Rig **executed and committed** a tool call.
    ///
    /// Not a real-time start notification: it is surfaced with its
    /// [`ToolResult`](Self::ToolResult) once the whole batch settles. Emitted
    /// only for a tool whose body actually ran, never for a call dropped by a
    /// sibling's termination, skipped by a hook, or resolved by invalid-call
    /// recovery. Correlate it through the call's id.
    ToolExecuted {
        /// The call as **executed**: the model's call with any
        /// [`DispatchAction::Patch`](crate::agent::agent::DispatchAction::Patch)
        /// rewrite applied, so a redaction rewrite is reflected here rather than
        /// leaked. The model's original call is reported as
        /// [`ToolCall`](Self::ToolCall).
        tool_call: ToolCall,
    },
    /// A tool result **committed to the run's history**, answering a reported
    /// [`ToolCall`](Self::ToolCall).
    ///
    /// A batch commits and surfaces atomically at every concurrency: results
    /// appear in call order only after the whole batch settles, and a run that
    /// terminates mid-batch surfaces no successful tool result.
    ToolResult {
        /// The result; `tool_result.call` is the id of the call it answers.
        tool_result: ToolResult,
    },
    /// One successfully completed completion request.
    ///
    /// Emitted when a provider call finishes, with the provider's final usage
    /// for that request, not an incremental per-token figure.
    Usage(CompletionCall),
    /// The completed model turn was rejected by a hook for retry.
    ///
    /// Text and reasoning reported for this turn were provisional: discard or
    /// reset the output associated with `turn`. Another attempt follows only if
    /// the run's model-call budget permits it.
    ModelTurnRetried {
        /// One-based model-call index of the rejected turn.
        turn: usize,
    },
    /// The run finished. Terminal: no retry, further turn, or tool execution
    /// follows.
    ///
    /// The stream-side counterpart of the `on_run_settled` hook's success
    /// outcome. An error termination is the stream's `Err` item instead, which
    /// is equally terminal.
    Done(PromptResponse),
}

impl From<StreamEvent> for RunEvent {
    fn from(event: StreamEvent) -> Self {
        match event {
            StreamEvent::Text { part, text } => Self::Text { part, text },
            StreamEvent::Reasoning { part, text } => Self::Reasoning { part, text },
            StreamEvent::Arguments { part, json } => Self::ToolCallDelta { part, json },
            StreamEvent::Start { part, kind, name } => Self::PartStarted { part, kind, name },
            StreamEvent::End { part, content } => Self::PartEnded { part, content },
        }
    }
}

impl From<Item<StreamEvent>> for RunEvent {
    fn from(item: Item<StreamEvent>) -> Self {
        match item {
            Item::Event(event) => Self::from(event),
            Item::Unknown(payload) => Self::Unknown(payload),
        }
    }
}
