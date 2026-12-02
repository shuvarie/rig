//! Journaling a run: a call the journal holds is answered instead of
//! dispatched, and a call whose body ran is recorded.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering::SeqCst},
};

use futures::StreamExt;
use serde_json::json;

use crate::agent::agent::AgentBuilder;
use crate::agent::agent::RunEvent;
use crate::agent::agent::hook::{AgentHook, HookContext, OutcomeAction, OutcomeEvent};
use crate::agent::test_utils::{
    Counted, MockAddTool, MockCompletionModel, MockStreamEvent, MockTurn,
};
use crate::agent::tool::{ToolOutput, ToolResult};
use crate::checkpoint::{
    MemoryToolJournal, ToolEffect, ToolEffectKey, ToolJournal, ToolJournalError, ToolLookup,
};
use crate::error::ErrorKind;
use crate::message::{CallId, ToolName, ToolResultContent};

/// The scripted call both runs issue: one `add` call on turn one, then an
/// answer.
fn scripted_agent(runs: &Arc<AtomicU32>) -> crate::agent::agent::Agent {
    AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::tool_call("call_1", "add", json!({"x": 2, "y": 3})),
        MockTurn::text("5"),
    ]))
    .tool(Counted(MockAddTool, runs.clone()))
    .build()
}

/// The script a resumed run needs: the batch is already on record, so the only
/// call left is the answer.
fn answer_agent(runs: &Arc<AtomicU32>) -> crate::agent::agent::Agent {
    AgentBuilder::new(MockCompletionModel::from_turns([MockTurn::text("5")]))
        .tool(Counted(MockAddTool, runs.clone()))
        .build()
}

/// The same script on the streaming medium.
fn streamed_agent(runs: &Arc<AtomicU32>) -> crate::agent::agent::Agent {
    AgentBuilder::new(MockCompletionModel::from_stream_turns([
        vec![
            MockStreamEvent::tool_call("call_1", "add", json!({"x": 2, "y": 3})),
            MockStreamEvent::final_response_with_default_usage(),
        ],
        vec![
            MockStreamEvent::text("5"),
            MockStreamEvent::final_response_with_default_usage(),
        ],
    ]))
    .tool(Counted(MockAddTool, runs.clone()))
    .build()
}

/// The first tool result in `messages`.
fn first_tool_result(
    messages: &[crate::completion::Message],
) -> Option<crate::message::ToolResult> {
    messages.iter().find_map(|message| {
        let crate::completion::Message::User { content } = message else {
            return None;
        };
        content.iter().find_map(|item| match item {
            crate::message::UserContent::ToolResult(result) => Some(result.clone()),
            _ => None,
        })
    })
}

/// The content of the first tool result in `messages`.
fn first_tool_content(messages: &[crate::completion::Message]) -> Option<Vec<ToolResultContent>> {
    first_tool_result(messages).map(|result| result.content)
}

/// A journal whose every call fails, standing in for storage that is down.
struct BrokenJournal;

impl ToolJournal for BrokenJournal {
    fn lookup(&self, _: &ToolEffectKey) -> crate::wasm_compat::WasmBoxedFuture<'_, ToolLookup> {
        Box::pin(async { Err(ToolJournalError::Store("the disk is on fire".to_owned())) })
    }

    fn record(
        &self,
        _: ToolEffect,
    ) -> crate::wasm_compat::WasmBoxedFuture<'_, Result<(), ToolJournalError>> {
        Box::pin(async { Ok(()) })
    }
}

/// The headline guarantee: a call a journal already settled does not run again,
/// and the run answers with the result it committed.
#[tokio::test]
async fn a_journalled_call_is_answered_instead_of_dispatched() {
    let runs = Arc::new(AtomicU32::new(0));
    let journal = Arc::new(MemoryToolJournal::new());

    let first = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the first run settles its call");

    // A separate run, as a host would start after a restart: the scripted model
    // issues the same call on turn one, so the journal answers it.
    let second = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the second run is answered from the journal");

    assert_eq!(
        runs.load(SeqCst),
        1,
        "the tool body ran once across both runs"
    );
    assert_eq!(
        first_tool_content(&second.messages),
        first_tool_content(&first.messages),
        "the replayed result is the one the first run committed"
    );
    assert_eq!(
        second.output(),
        first.output(),
        "the model saw the same result and answered the same way"
    );
}

/// A journal hit is silent to the dispatch hooks: the call is not dispatched, so
/// nothing observes a dispatch or an outcome for it, and no execution is
/// reported.
#[tokio::test]
async fn a_replayed_call_fires_no_dispatch_and_is_not_reported_as_executed() {
    #[derive(Clone, Default)]
    struct CountDispatches(Arc<AtomicU32>);

    impl AgentHook for CountDispatches {
        async fn on_dispatch(
            &self,
            _ctx: &HookContext,
            event: crate::agent::agent::DispatchEvent<'_>,
        ) -> crate::agent::agent::DispatchAction {
            if event.tool_name().is_some() {
                self.0.fetch_add(1, SeqCst);
            }
            crate::agent::agent::DispatchAction::Proceed
        }
    }

    let runs = Arc::new(AtomicU32::new(0));
    let journal = Arc::new(MemoryToolJournal::new());
    let dispatches = CountDispatches::default();

    scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(journal.clone())
        .add_hook(dispatches.clone())
        .run()
        .await
        .expect("the first run dispatches");
    assert_eq!(dispatches.0.load(SeqCst), 1, "the first call dispatched");

    let mut stream = streamed_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(journal.clone())
        .add_hook(dispatches.clone())
        .stream();
    let (mut executed, mut results) = (0, 0);
    while let Some(item) = stream.next().await {
        match item.expect("a stream item") {
            RunEvent::ToolExecuted { .. } => executed += 1,
            RunEvent::ToolResult { .. } => results += 1,
            _ => {}
        }
    }

    assert_eq!(
        dispatches.0.load(SeqCst),
        1,
        "the replayed call was never dispatched, so its hooks did not fire"
    );
    assert_eq!(
        executed, 0,
        "nothing ran, so nothing is reported as executed"
    );
    assert_eq!(results, 1, "the committed result is still reported");
}

/// The journal keeps what `on_outcome` rewrote, not what the tool produced, so a
/// replay cannot leak the value a hook redacted.
#[tokio::test]
async fn a_rewritten_result_is_what_a_replay_answers_with() {
    struct Redact;
    impl AgentHook for Redact {
        async fn on_outcome(&self, _: &HookContext, event: OutcomeEvent<'_>) -> OutcomeAction {
            if event.tool_name().is_none() {
                return OutcomeAction::Proceed;
            }
            OutcomeAction::Replace(Ok(crate::effect::Answered::ToolResult {
                result: ToolResult::success(ToolOutput::text("redacted")),
            }))
        }
    }

    let runs = Arc::new(AtomicU32::new(0));
    let journal = Arc::new(MemoryToolJournal::new());

    let first = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .add_hook(Redact)
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the first run rewrites the result");

    let second = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the second run replays the rewritten result");

    assert_eq!(runs.load(SeqCst), 1, "the tool body ran once");
    assert_eq!(
        first_tool_content(&first.messages),
        Some(vec![ToolResultContent::text("redacted")])
    );
    assert_eq!(
        first_tool_content(&second.messages),
        Some(vec![ToolResultContent::text("redacted")]),
        "the replay answers with the redaction, not the tool's own output"
    );
}

/// A key holding a different call is a miss: a call under a reused id is not a
/// duplicate effect, so it runs and takes the entry's place.
#[tokio::test]
async fn a_journalled_id_reused_for_another_call_runs() {
    let runs = Arc::new(AtomicU32::new(0));
    let journal = Arc::new(MemoryToolJournal::new());
    let key = ToolEffectKey {
        turn: 1,
        call: CallId::from_wire("call_1"),
    };
    let stale = crate::message::ToolCall::from_wire(
        "call_1",
        crate::message::ToolFunction::new(
            ToolName::new("add").expect("a tool name"),
            json!({"x": 100, "y": 100}),
        ),
    );
    journal
        .record(ToolEffect {
            key: key.clone(),
            result: stale.result(vec![ToolResultContent::text("200")]),
            call: stale,
        })
        .await
        .expect("the stale entry is recorded");

    let response = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the differing call runs");

    assert_eq!(runs.load(SeqCst), 1, "the differing call was dispatched");
    assert_ne!(
        first_tool_content(&response.messages),
        Some(vec![ToolResultContent::text("200")]),
        "the stale entry's result was not reused"
    );
    let held = journal
        .lookup(&key)
        .await
        .expect("the journal reads")
        .expect("the entry");
    assert_eq!(
        held.call.function.arguments_value(),
        json!({"x": 2, "y": 3}),
        "the settled call replaced the entry"
    );
}

/// Only a call whose body ran is recorded: a hook's skip has no effect to
/// protect, so a later run dispatches (and skips) again rather than replaying a
/// decision another attempt might not repeat.
#[tokio::test]
async fn a_skipped_call_is_not_journalled() {
    #[derive(Clone, Default)]
    struct Skip(Arc<AtomicU32>);

    impl AgentHook for Skip {
        async fn on_dispatch(
            &self,
            _ctx: &HookContext,
            event: crate::agent::agent::DispatchEvent<'_>,
        ) -> crate::agent::agent::DispatchAction {
            if event.tool_name().is_some() {
                self.0.fetch_add(1, SeqCst);
                return crate::agent::agent::DispatchAction::Deny(crate::error::ErrorReport::new(
                    ErrorKind::Denied,
                    "not today",
                ));
            }
            crate::agent::agent::DispatchAction::Proceed
        }
    }

    let runs = Arc::new(AtomicU32::new(0));
    let journal = Arc::new(MemoryToolJournal::new());
    let skips = Skip::default();

    scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .add_hook(skips.clone())
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the skipped run settles");

    assert_eq!(runs.load(SeqCst), 0, "the skipped call never ran");
    assert!(
        journal
            .lookup(&ToolEffectKey {
                turn: 1,
                call: CallId::from_wire("call_1"),
            })
            .await
            .expect("the journal reads")
            .is_none(),
        "a call whose body did not run leaves no entry"
    );
}

/// A journal that cannot be read fails the run: re-running an effect that may
/// already have happened is the one outcome a journal must not allow.
#[tokio::test]
async fn an_unreadable_journal_fails_the_run() {
    let runs = Arc::new(AtomicU32::new(0));
    let error = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_tool_journal(Arc::new(BrokenJournal))
        .run()
        .await
        .expect_err("the run cannot check the journal");

    let crate::agent::completion::PromptError::Report(report) = &error else {
        panic!("expected a report, got {error:?}");
    };
    assert_eq!(report.kind, ErrorKind::Internal);
    assert!(
        report.message.contains("the disk is on fire"),
        "the journal's own reason is reported: {}",
        report.message
    );
    assert_eq!(runs.load(SeqCst), 0, "no tool ran without a journal check");
}

/// The scenario the journal exists for: a run interrupted with its batch open is
/// resumed twice, so the tools that ran before the second interruption are
/// answered instead of run again. Resuming keeps the turn the batch belongs to,
/// which is what makes the key match.
#[tokio::test]
async fn a_batch_resumed_twice_runs_its_tools_once() {
    #[derive(Clone)]
    struct StopAfterTheTurn(crate::agent::cancel::CancelHandle);

    impl AgentHook for StopAfterTheTurn {
        async fn on_model_turn_finished(
            &self,
            _ctx: &HookContext,
            _: crate::agent::agent::ModelTurnFinished<'_>,
        ) -> crate::agent::agent::ModelTurnAction {
            self.0.cancel("the host stopped");
            crate::agent::agent::ModelTurnAction::Continue
        }
    }

    let runs = Arc::new(AtomicU32::new(0));
    let journal = Arc::new(MemoryToolJournal::new());
    let cancel = crate::agent::cancel::CancelHandle::new();

    // Interrupted with the turn accepted and its batch still open.
    let error = scripted_agent(&runs)
        .prompt("add 2 and 3")
        .max_turns(2)
        .with_cancel(cancel.clone())
        .add_hook(StopAfterTheTurn(cancel))
        .run()
        .await
        .expect_err("the cancel ends the run");
    let checkpoint = match error {
        crate::agent::completion::PromptError::Interrupted { checkpoint, .. } => *checkpoint,
        other => panic!("expected an interrupted run, got {other:?}"),
    };
    assert_eq!(runs.load(SeqCst), 0, "the cancel preceded dispatch");

    // First resume: the calls run and are journalled.
    answer_agent(&runs)
        .resume_checkpoint(checkpoint.clone())
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the first resume settles the batch");
    assert_eq!(runs.load(SeqCst), 1, "the resumed batch ran its tool once");

    // Second resume of the same checkpoint: the tool is not run again.
    let response = answer_agent(&runs)
        .resume_checkpoint(checkpoint)
        .with_tool_journal(journal.clone())
        .run()
        .await
        .expect("the second resume is answered from the journal");

    assert_eq!(
        runs.load(SeqCst),
        1,
        "a second resume of the same batch must not repeat the side effect"
    );
    assert_eq!(response.output(), "5");
}
