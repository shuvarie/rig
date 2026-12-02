//! Streamed agent events, bounded event feeds, and terminal response shaping.
//!
//! ```no_run
//! # fn example(agent: &riglite::agent::agent::Agent) {
//! let stream = agent.prompt("Explain ownership.").stream();
//! # }
//! ```

use crate::error::ProviderError;
use crate::{
    message::AssistantContent,
    wasm_compat::{WasmBoxedStream, WasmCompatSend},
};

use crate::agent::{
    agent::engine::{DriveItem, StreamingTurnSource, Surfaced, drive_agent},
    agent::runner::AgentRunner,
};
use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream::FusedStream};
use std::io::Write;
use std::pin::Pin;
use tracing_futures::Instrument;

use crate::agent::completion::PromptError;
use crate::agent::run::{RunEvent, response::PromptResponse};

/// The stream a streamed run yields: its items, then its ending.
pub type StreamingResult = WasmBoxedStream<'static, Result<RunEvent, PromptError>>;

/// The mapping from what the engine surfaces directly; tool items are built
/// only from committed history.
impl From<Surfaced> for RunEvent {
    fn from(surfaced: Surfaced) -> Self {
        match surfaced {
            Surfaced::Provider(item) => RunEvent::from(item),
            Surfaced::CompletionCall(call) => Self::Usage(call),
            Surfaced::ModelTurnRetried { turn } => Self::ModelTurnRetried { turn },
            Surfaced::Final(response) => Self::Done(response),
        }
    }
}

impl RunEvent {
    /// Build a final response from structured content and aggregate usage.
    /// Concatenates text for output; completion details and history remain empty.
    pub fn final_response(
        content: Vec<AssistantContent>,
        aggregated_usage: crate::agent::completion::Usage,
    ) -> Self {
        Self::Done(PromptResponse::from_content(content, aggregated_usage))
    }
}

impl AgentRunner {
    /// Drive the agent loop as a stream of assistant content, tool activity
    /// and, last, the [`FinalResponse`](RunEvent::Done).
    /// Hooks fire at every observable point, including streamed text and
    /// tool-call deltas.
    ///
    /// Like [`run`](AgentRunner::run), this is lazy: agent span creation
    /// begins only when the stream is first polled, and a stream that is
    /// dropped unpolled has done nothing. The stream is `Send` on
    /// native targets, so it can be built in synchronous code and handed to
    /// whatever polls it; it runs under the span it was built in (a caller's
    /// enabled span is adopted, otherwise a root `invoke_agent` is created),
    /// not under whichever span first polls it.
    ///
    /// ```rust,no_run
    /// # use riglite::agent::{Agent, agent::StreamingResult};
    /// fn start(agent: &Agent, prompt: &str) -> StreamingResult {
    ///     // Nothing runs until whoever holds this polls it.
    ///     agent.prompt(prompt).stream()
    /// }
    /// ```
    ///
    /// Shares the drive loop, run construction, tool execution and fail-closed
    /// hook handling with the blocking [`run`](AgentRunner::run) via
    /// `drive_agent`, so the two behave identically apart from the streamed
    /// delta events.
    #[must_use = "a stream does nothing until polled"]
    pub fn stream(self) -> StreamingResult {
        // The span the stream is built under is the one it runs under, not
        // whichever span first polls it: a host may build the stream in a
        // request span and hand it to a task of its own.
        self.stream_under(tracing::Span::current())
    }

    /// Build a lazy stream under an explicitly captured ambient span.
    fn stream_under(self, ambient: tracing::Span) -> StreamingResult {
        let run_under = ambient.clone();
        let stream = async_stream::stream! {
            let mut inner = self.start_stream(run_under);
            while let Some(item) = inner.next().await {
                yield item;
            }
        };
        Box::pin(stream.instrument(ambient))
    }

    /// The eager half of [`stream`](Self::stream): build the run and return
    /// the driver as a stream. Called on the first poll, under `ambient`, the
    /// span the stream was built in.
    fn start_stream(self, ambient: tracing::Span) -> StreamingResult {
        let (agent_span, created_agent_span) = self.open_agent_span(ambient);

        let hook_ctx = self.hook_context(true);
        let run = self.build_run();
        let source = StreamingTurnSource::new(
            &self.config.hooks,
            self.agent_name_or_default().to_string(),
            created_agent_span,
            self.config.record_telemetry_content,
        );

        let driver = drive_agent(
            self,
            source,
            run,
            agent_span.clone(),
            created_agent_span,
            hook_ctx,
        )
        .flat_map(|item| {
            let (head, tools) = match item {
                Ok(DriveItem::Surfaced(item)) => (Some(Ok(item.into())), None),
                Ok(DriveItem::Projected(items)) => (None, Some(items)),
                Ok(DriveItem::Done(_)) => (None, None),
                Err(err) => (Some(Err(err)), None),
            };
            futures::stream::iter(head.into_iter().chain(tools.into_iter().flatten().map(Ok)))
        });
        Box::pin(driver.instrument(agent_span))
    }
}

/// Capacity of the event queue behind [`AgentRunner::run_channel`]: the number
/// of [`RunEvent`]s the run may buffer ahead of the consumer before
/// it parks on back-pressure.
pub const RUN_EVENTS_CAPACITY: usize = 32;

/// Event feed of an agent run started with [`AgentRunner::run_channel`].
///
/// Every [`RunEvent`] the run would have streamed is delivered here
/// in order, ending with [`RunEvent::Done`]. The feed is a
/// bounded queue ([`RUN_EVENTS_CAPACITY`]): a slow consumer applies
/// back-pressure to the run instead of losing events. Poll it as a
/// [`Stream`] from async code, or drain it with the non-blocking
/// [`try_next`](RunEvents::try_next) from a synchronous tick, such as a game loop,
/// UI frame, an ECS system.
///
/// Dropping the feed does not cancel the run; it simply stops receiving events
/// and the run future still resolves with the final
/// [`PromptResponse`].
#[derive(Debug)]
pub struct RunEvents {
    receiver: mpsc::Receiver<RunEvent>,
}

impl RunEvents {
    /// Take the next buffered event without waiting.
    ///
    /// Returns `None` both when no event is queued yet and once the run has
    /// finished and the feed is drained; use [`is_done`](RunEvents::is_done)
    /// to tell the two apart.
    pub fn try_next(&mut self) -> Option<RunEvent> {
        self.receiver.try_recv().ok()
    }

    /// Whether the run has finished and every event has been taken.
    pub fn is_done(&self) -> bool {
        self.receiver.is_terminated()
    }
}

impl Stream for RunEvents {
    type Item = RunEvent;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        Pin::new(&mut self.receiver).poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.receiver.size_hint()
    }
}

impl FusedStream for RunEvents {
    fn is_terminated(&self) -> bool {
        self.receiver.is_terminated()
    }
}

impl AgentRunner {
    /// Split the run into a driving future and a [`RunEvents`] feed.
    ///
    /// The future performs the same agent loop as
    /// [`run`](AgentRunner::run) and [`stream`](AgentRunner::stream), and
    /// resolves with the final [`PromptResponse`]; the
    /// feed receives each intermediate [`RunEvent`] as it happens.
    /// Spawn the future on any executor and poll the feed from wherever the
    /// events are consumed; neither side assumes a runtime.
    ///
    /// The feed is bounded ([`RUN_EVENTS_CAPACITY`]); when it is full the run
    /// waits for the consumer rather than dropping events. Dropping the feed
    /// lets the run continue to completion unobserved. Like
    /// [`stream`](Self::stream), the run belongs to the span this method was
    /// called in, wherever the future is later polled.
    #[must_use = "the run does nothing until the future is driven"]
    pub fn run_channel(
        self,
    ) -> (
        impl Future<Output = Result<PromptResponse, PromptError>> + WasmCompatSend,
        RunEvents,
    ) {
        let (mut sender, receiver) = mpsc::channel(RUN_EVENTS_CAPACITY);
        // Captured here, not when the future is first polled: the doc above
        // says to spawn the future, and the run must still belong to the span
        // that split it.
        let ambient = tracing::Span::current();
        let future = async move {
            let mut stream = self.stream_under(ambient);
            let mut response = None;
            let mut forward = true;
            while let Some(item) = stream.next().await {
                let item = match item {
                    Ok(item) => item,
                    Err(err) => {
                        // Drain after the terminal error so span and lineage teardown
                        // completes instead of being dropped at the yield.
                        while stream.next().await.is_some() {}
                        return Err(err);
                    }
                };
                match item {
                    RunEvent::Done(done) => {
                        if forward {
                            let _ = sender.send(RunEvent::Done(done.clone())).await;
                        }
                        response = Some(done);
                    }
                    item => {
                        if forward && sender.send(item).await.is_err() {
                            forward = false;
                        }
                    }
                }
            }
            response.ok_or_else(|| {
                PromptError::Provider(ProviderError::Response(
                    "agent run ended without producing a final response".to_string(),
                ))
            })
        };
        (future, RunEvents { receiver })
    }
}

/// Why [`stream_to_stdout`] returned no response.
#[derive(Debug, thiserror::Error)]
pub enum StreamToStdoutError {
    /// The run failed.
    #[error(transparent)]
    Run(#[from] PromptError),
    /// Writing to stdout failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The stream ended without a final response.
    #[error("the stream ended without a final response")]
    Incomplete,
}

/// Print a streamed run's assistant text and reasoning to stdout and return
/// its final response.
///
/// Streaming metadata events, such as `RunEvent::CompletionCall`,
/// are not printed; metadata is returned on the [`PromptResponse`] via
/// accessors such as [`PromptResponse::completion_calls`]. A model-turn retry
/// prints a visible boundary because text already written to stdout cannot be
/// retracted. Fails with the run's error as soon as the stream yields it, a
/// stdout write failure, or [`StreamToStdoutError::Incomplete`] when the
/// stream ends without a final response.
pub async fn stream_to_stdout(
    stream: &mut StreamingResult,
) -> Result<PromptResponse, StreamToStdoutError> {
    let mut stdout = std::io::stdout();
    write!(stdout, "Response: ")?;
    while let Some(content) = stream.next().await {
        match content? {
            RunEvent::Text { text, .. } => {
                write!(stdout, "{text}")?;
                stdout.flush()?;
            }
            RunEvent::PartEnded {
                content: AssistantContent::Reasoning(reasoning),
                ..
            } => {
                write!(stdout, "{}", reasoning.text)?;
                stdout.flush()?;
            }
            RunEvent::Done(response) => return Ok(response),
            RunEvent::ModelTurnRetried { turn } => {
                write!(
                    stdout,
                    "\n[model turn {turn} rejected; retry requested]\nResponse: "
                )?;
                stdout.flush()?;
            }
            _ => {}
        }
    }
    Err(StreamToStdoutError::Incomplete)
}

#[cfg(test)]
mod malformed_tool_args_tests;
#[cfg(test)]
mod tests;
