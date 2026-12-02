//! Steering a running run: when a host message lands, what hooks can do with it,
//! and what a stop keeps queued.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering::SeqCst},
};

use serde_json::json;

use crate::agent::agent::AgentBuilder;
use crate::agent::agent::hook::{AgentHook, HookContext, SteerAction, SteerEvent};
use crate::agent::agent::steer::SteerHandle;
use crate::agent::cancel::CancelHandle;
use crate::agent::run::response::PromptError;
use crate::agent::test_utils::{MockAddTool, MockCompletionModel, MockTurn};
use crate::completion::Message;
use crate::message::UserContent;

/// The text of every committed user message, in history order.
fn user_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::User { content } => Some(
                content
                    .iter()
                    .filter_map(|item| match item {
                        UserContent::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(""),
            ),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect()
}

/// A hook that queues `message` on the run it watches, the moment its model
/// turn is accepted.
#[derive(Clone)]
struct SteerAfterTurn {
    steer: SteerHandle,
    message: &'static str,
    fired: Arc<Mutex<usize>>,
}

impl SteerAfterTurn {
    fn new(steer: &SteerHandle, message: &'static str) -> Self {
        Self {
            steer: steer.clone(),
            message,
            fired: Arc::new(Mutex::new(0)),
        }
    }
}

impl AgentHook for SteerAfterTurn {
    async fn on_model_turn_finished(
        &self,
        _ctx: &HookContext,
        _event: crate::agent::agent::ModelTurnFinished<'_>,
    ) -> crate::agent::agent::ModelTurnAction {
        let mut fired = self.fired.lock().expect("fired");
        // Only the first turn steers, so the second one can finish the run.
        if *fired == 0 {
            self.steer.steer(self.message);
        }
        *fired += 1;
        crate::agent::agent::ModelTurnAction::Continue
    }
}

/// A host message queued before the run starts lands after the first model
/// call, so the run answers it in the same conversation.
#[tokio::test]
async fn a_steered_message_continues_the_run_with_it_in_view() {
    let response = AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::text("long answer"),
        MockTurn::text("short answer"),
    ]))
    .build()
    .prompt("explain ownership")
    .max_turns(3)
    .steer("shorter, please")
    .run()
    .await
    .expect("the steered run settles");

    assert_eq!(response.output(), "short answer");
    assert_eq!(
        user_texts(&response.messages),
        ["explain ownership", "shorter, please"],
        "the steer is committed after the prompt, in the run's own history"
    );
    assert_eq!(
        response.completion_calls.len(),
        2,
        "the steer produced a second model call rather than a second run"
    );
}

/// A message queued while a turn is running does not cut that turn: its tools
/// still run, and the message lands before the call that follows the batch.
#[tokio::test]
async fn a_steer_waits_for_the_tool_batch_of_the_turn_it_arrives_in() {
    let steer = SteerHandle::new();
    let response = AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::tool_call("call_1", "add", json!({"x": 2, "y": 3})),
        MockTurn::text("5"),
    ]))
    .tool(MockAddTool)
    .build()
    .prompt("add 2 and 3")
    .with_steer(steer.clone())
    .add_hook(SteerAfterTurn::new(&steer, "say it plainly"))
    .max_turns(4)
    .run()
    .await
    .expect("the steered run settles");

    // The tool result is committed before the steer, so the message never
    // interrupts the pairing of a call with its result.
    let history = &response.messages;
    let tool_result = history
        .iter()
        .position(|message| {
            matches!(
                message,
                Message::User { content }
                    if content.iter().any(|item| matches!(item, UserContent::ToolResult(_)))
            )
        })
        .expect("the tool batch is committed");
    let steered = history
        .iter()
        .position(|message| {
            matches!(
                message,
                Message::User { content }
                    if content.iter().any(|item| matches!(
                        item,
                        UserContent::Text(text) if text.text == "say it plainly"
                    ))
            )
        })
        .expect("the steer is committed");
    assert!(
        tool_result < steered,
        "the batch settled before the steer landed: {history:?}"
    );
    assert_eq!(
        response.output(),
        "5",
        "the answer to the steered call is still the answer"
    );
    assert_eq!(
        response.completion_calls.len(),
        2,
        "the steer added no call of its own: it rode the one after the batch"
    );
}

/// The hook decides what the run commits, so a rewrite is what the model sees
/// and the history holds.
#[tokio::test]
async fn a_hook_rewrites_what_the_steer_commits() {
    struct Prefix;
    impl AgentHook for Prefix {
        async fn on_steer(&self, _ctx: &HookContext, event: SteerEvent<'_>) -> SteerAction {
            let text = match event.message {
                Message::User { content } => content
                    .iter()
                    .filter_map(|item| match item {
                        UserContent::Text(text) => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
                _ => String::new(),
            };
            SteerAction::rewrite(format!("[host] {text}"))
        }
    }

    let response = AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::text("first"),
        MockTurn::text("second"),
    ]))
    .add_hook(Prefix)
    .build()
    .prompt("go")
    .max_turns(3)
    .steer("keep it short")
    .run()
    .await
    .expect("the steered run settles");

    assert_eq!(
        user_texts(&response.messages),
        ["go", "[host] keep it short"],
        "the rewritten message is what the run committed"
    );
}

/// A hook that drops a message keeps it out of the run: the turn it would have
/// superseded finishes normally.
#[tokio::test]
async fn a_dropped_steer_never_reaches_the_run() {
    struct Refuse;
    impl AgentHook for Refuse {
        async fn on_steer(&self, _ctx: &HookContext, _event: SteerEvent<'_>) -> SteerAction {
            SteerAction::drop_message()
        }
    }

    struct CountSteers(Arc<Mutex<usize>>);
    impl AgentHook for CountSteers {
        async fn on_steer(&self, _ctx: &HookContext, _event: SteerEvent<'_>) -> SteerAction {
            *self.0.lock().expect("count") += 1;
            SteerAction::Accept
        }
    }

    let later = Arc::new(Mutex::new(0));
    let response = AgentBuilder::new(MockCompletionModel::from_turns([MockTurn::text("first")]))
        .add_hook(Refuse)
        .add_hook(CountSteers(later.clone()))
        .build()
        .prompt("go")
        .max_turns(3)
        .steer("unwanted")
        .run()
        .await
        .expect("the run settles on its first answer");

    assert_eq!(response.output(), "first");
    assert_eq!(
        response.completion_calls.len(),
        1,
        "a dropped steer adds no model call"
    );
    assert_eq!(
        user_texts(&response.messages),
        ["go"],
        "the dropped message never entered history"
    );
    assert_eq!(
        *later.lock().expect("count"),
        0,
        "the first drop is terminal: later hooks in the stack are not consulted"
    );
}

/// A run that a stop ends keeps a queued steer, and resuming lands it.
#[tokio::test]
async fn a_queued_steer_survives_a_checkpoint() {
    #[derive(Clone)]
    struct StopAndQueue {
        cancel: CancelHandle,
        steer: SteerHandle,
    }

    impl AgentHook for StopAndQueue {
        async fn on_model_turn_finished(
            &self,
            _ctx: &HookContext,
            _event: crate::agent::agent::ModelTurnFinished<'_>,
        ) -> crate::agent::agent::ModelTurnAction {
            self.steer.steer("after the stop");
            self.cancel.cancel("the host stopped");
            crate::agent::agent::ModelTurnAction::Continue
        }
    }

    let cancel = CancelHandle::new();
    let steer = SteerHandle::new();
    let error = AgentBuilder::new(MockCompletionModel::from_turns([MockTurn::text("half")]))
        .build()
        .prompt("go")
        .with_cancel(cancel.clone())
        .with_steer(steer.clone())
        .add_hook(StopAndQueue {
            cancel: cancel.clone(),
            steer: steer.clone(),
        })
        .max_turns(3)
        .run()
        .await
        .expect_err("the stop ends the run");

    let PromptError::Interrupted { checkpoint, .. } = error else {
        panic!("expected an interrupted run");
    };
    assert_eq!(
        checkpoint.run().steers().len(),
        1,
        "the queued message is part of the saved state"
    );

    let resumed = AgentBuilder::new(MockCompletionModel::from_turns([MockTurn::text(
        "finished",
    )]))
    .build()
    .resume_checkpoint(*checkpoint)
    .run()
    .await
    .expect("the resumed run settles");

    assert_eq!(resumed.output(), "finished");
    assert_eq!(
        user_texts(&resumed.messages),
        ["go", "after the stop"],
        "the message queued before the stop landed on resume"
    );
}

/// A turn that asked for nothing is still a boundary: the steer supersedes its
/// answer instead of following it, so the run continues rather than ending.
#[tokio::test]
async fn a_steer_supersedes_an_answer_that_asked_for_nothing() {
    let steer = SteerHandle::new();
    let response = AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::text("preliminary"),
        MockTurn::text("final"),
    ]))
    .build()
    .prompt("go")
    .with_steer(steer.clone())
    .add_hook(SteerAfterTurn::new(&steer, "not yet"))
    .max_turns(3)
    .run()
    .await
    .expect("the steered run settles");

    assert_eq!(response.output(), "final");
    assert_eq!(
        user_texts(&response.messages),
        ["go", "not yet"],
        "the superseded answer stays in history, followed by the steer"
    );
    assert_eq!(response.completion_calls.len(), 2);
}

/// A steer that cannot land at a boundary stays queued rather than being
/// committed early: while a batch is open the run reports no boundary.
#[tokio::test]
async fn a_steer_is_not_a_boundary_while_a_batch_is_open() {
    let steer = SteerHandle::new();
    // The model's script runs out after the first answer, so a run that made a
    // second call because of an early steer would fail rather than answer.
    let response = AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::tool_call("call_1", "add", json!({"x": 2, "y": 3})),
        MockTurn::text("5"),
    ]))
    .tool(MockAddTool)
    .build()
    .prompt("add 2 and 3")
    .with_steer(steer.clone())
    .add_hook(SteerAfterTurn::new(&steer, "too late"))
    .max_turns(2)
    .run()
    .await
    .expect("the run settles without a second call for the steer");

    assert_eq!(response.output(), "5");
    assert_eq!(
        response.completion_calls.len(),
        2,
        "one call for the tool turn and one for the answer"
    );
}

/// The hook sees the turn the message will precede, so a host can log or
/// annotate where it landed.
#[tokio::test]
async fn the_hook_sees_the_turn_the_steer_precedes() {
    struct RecordTurns(Arc<Mutex<Vec<(usize, String)>>>);
    impl AgentHook for RecordTurns {
        async fn on_steer(&self, _ctx: &HookContext, event: SteerEvent<'_>) -> SteerAction {
            let text = match event.message {
                Message::User { content } => content
                    .iter()
                    .filter_map(|item| match item {
                        UserContent::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                    .collect::<String>(),
                _ => String::new(),
            };
            self.0.lock().expect("turns").push((event.turn, text));
            SteerAction::Accept
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    AgentBuilder::new(MockCompletionModel::from_turns([
        MockTurn::text("first"),
        MockTurn::text("second"),
    ]))
    .add_hook(RecordTurns(seen.clone()))
    .build()
    .prompt("go")
    .max_turns(3)
    .steer("next")
    .run()
    .await
    .expect("the steered run settles");

    assert_eq!(
        *seen.lock().expect("turns"),
        [(2, "next".to_owned())],
        "the steer precedes model call two"
    );
}

/// The recipe a host needs to cut a turn and redirect it: stop the run at the
/// boundary the cut should happen at, then resume the checkpoint with the
/// message. The tool batch the turn had committed still runs, and the message
/// lands after it.
#[tokio::test]
async fn a_cut_run_resumes_with_the_steer_after_its_tool_batch() {
    #[derive(Clone)]
    struct CutAfterTheTurn(CancelHandle);

    impl AgentHook for CutAfterTheTurn {
        async fn on_model_turn_finished(
            &self,
            _ctx: &HookContext,
            _event: crate::agent::agent::ModelTurnFinished<'_>,
        ) -> crate::agent::agent::ModelTurnAction {
            self.0.cancel("the host is redirecting");
            crate::agent::agent::ModelTurnAction::Continue
        }
    }

    let cancel = CancelHandle::new();
    let runs = Arc::new(AtomicU32::new(0));
    let error = AgentBuilder::new(MockCompletionModel::from_turns([MockTurn::tool_call(
        "call_1",
        "add",
        json!({"x": 2, "y": 3}),
    )]))
    .tool(crate::agent::test_utils::Counted(MockAddTool, runs.clone()))
    .build()
    .prompt("add 2 and 3")
    .with_cancel(cancel.clone())
    .add_hook(CutAfterTheTurn(cancel))
    .max_turns(3)
    .run()
    .await
    .expect_err("the cut ends the run");
    let PromptError::Interrupted { checkpoint, .. } = error else {
        panic!("expected an interrupted run");
    };
    assert_eq!(
        checkpoint.run().pending_tool_calls().len(),
        1,
        "the cut happened with the batch still to run"
    );
    assert_eq!(runs.load(SeqCst), 0, "no tool ran before the cut");

    let resumed = AgentBuilder::new(MockCompletionModel::from_turns([MockTurn::text(
        "5, checked",
    )]))
    .tool(crate::agent::test_utils::Counted(MockAddTool, runs.clone()))
    .build()
    .resume_checkpoint(*checkpoint)
    .steer("and check your work")
    .max_turns(3)
    .run()
    .await
    .expect("the resumed run settles");

    assert_eq!(runs.load(SeqCst), 1, "the batch ran once");
    assert_eq!(resumed.output(), "5, checked");
    let texts = user_texts(&resumed.messages);
    assert_eq!(
        texts.last().map(String::as_str),
        Some("and check your work"),
        "the steer landed after the batch: {texts:?}"
    );
}
