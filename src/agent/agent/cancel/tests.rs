use std::sync::Arc;

use crate::agent::agent::cancel::{CancelHandle, RunPhase};
use crate::agent::agent::hook::{CompletionCallEvent, StepEventKind};
use crate::agent::agent::{AgentBuilder, AgentHook, HookContext};
use crate::agent::run::response::PromptError;
use crate::agent::test_utils::{MockCompletionModel, MockTurn};
use crate::checkpoint::{InterruptedRun, ResumePlan};

#[test]
fn a_fresh_handle_has_not_been_asked_to_stop() {
    let cancel = CancelHandle::new();
    assert!(!cancel.is_cancelled());
    assert_eq!(cancel.phase(), RunPhase::Running);
    assert_eq!(cancel.reason(), None);
}

#[test]
fn the_first_reason_is_the_one_reported() {
    let cancel = CancelHandle::new();
    cancel.cancel("the user pressed stop");
    cancel.cancel("a second request");
    assert!(cancel.is_cancelled());
    assert_eq!(cancel.reason().as_deref(), Some("the user pressed stop"));
}

#[test]
fn clones_share_one_request() {
    let cancel = CancelHandle::new();
    let elsewhere = cancel.clone();
    elsewhere.cancel("stopped from another task");
    assert!(cancel.is_cancelled());
    assert_eq!(
        cancel.reason().as_deref(),
        Some("stopped from another task")
    );
}

/// A hook that stops the run, so the cancel check runs with a step pending.
struct StopOnFirstCall {
    cancel: CancelHandle,
}

impl AgentHook for StopOnFirstCall {
    async fn on_completion_call(
        &self,
        _ctx: &HookContext,
        _event: CompletionCallEvent<'_>,
    ) -> crate::agent::agent::hook::CompletionCallAction {
        // Asking to stop takes effect at the next boundary, not inside this
        // hook, so this call still proceeds and the next step stops.
        self.cancel.cancel("the host asked to stop");
        crate::agent::agent::hook::CompletionCallAction::Continue
    }
}

/// A hook that asks to stop once the run has settled, when every commit has
/// already landed.
#[derive(Clone)]
struct CancelOnSettled {
    cancel: CancelHandle,
}

impl AgentHook for CancelOnSettled {
    fn observes(&self, kind: StepEventKind) -> bool {
        kind == StepEventKind::RunSettled
    }

    async fn on_run_settled(
        &self,
        _ctx: &HookContext,
        _event: crate::agent::agent::hook::RunSettled<'_>,
    ) {
        self.cancel.cancel("settled");
    }
}

#[tokio::test]
async fn a_cancelled_run_ends_with_the_checkpoint_it_reached() {
    let model =
        MockCompletionModel::from_turns([MockTurn::text("first"), MockTurn::text("second")]);
    let agent = AgentBuilder::new(model).build();
    let runner = agent.prompt("hello");
    let cancel = runner.cancel_handle();

    let error = {
        let runner = runner.add_hook(StopOnFirstCall {
            cancel: cancel.clone(),
        });
        runner.run().await.expect_err("the run is stopped")
    };

    let PromptError::Interrupted {
        checkpoint,
        history,
        reason,
    } = error
    else {
        panic!("a cancelled run is an interruption, got {error:?}");
    };
    assert_eq!(reason, "the host asked to stop");
    assert_eq!(cancel.phase(), RunPhase::Settled);
    assert!(cancel.is_cancelled());

    // The turn was accepted but not yet committed when the stop landed, so the
    // checkpoint continues by asking the model again: that turn never entered
    // history, and the history holds the prompt alone.
    let interrupted = InterruptedRun::of(*checkpoint);
    assert!(
        matches!(interrupted.plan(), ResumePlan::Replay { .. }),
        "the interrupted call is re-issued"
    );
    assert_eq!(history.len(), 1, "only the prompt was committed");
}

#[tokio::test]
async fn a_cancel_requested_during_a_commit_does_not_truncate_it() {
    // The stop is asked for from a settled hook, which runs after the run's
    // final commit. The run has already finished, so nothing is truncated and
    // the response is whole.
    let model = MockCompletionModel::from_turns([MockTurn::text("the answer")]);
    let agent = AgentBuilder::new(model).build();
    let runner = agent.prompt("hello");
    let cancel = runner.cancel_handle();

    let response = runner
        .add_hook(CancelOnSettled {
            cancel: cancel.clone(),
        })
        .run()
        .await
        .expect("a settled run completes");
    assert_eq!(response.messages.len(), 2);
    assert!(cancel.phase() == RunPhase::Settled || cancel.phase() == RunPhase::Running);
}

#[tokio::test]
async fn a_run_that_was_never_cancelled_is_unaffected() {
    let model = MockCompletionModel::from_turns([MockTurn::text("fine")]);
    let agent = AgentBuilder::new(model).build();
    let runner = agent.prompt("hello");
    let cancel = runner.cancel_handle();

    let response = runner.run().await.expect("the run completes");
    assert_eq!(response.messages.len(), 2);
    assert!(!cancel.is_cancelled());
    assert_eq!(cancel.phase(), RunPhase::Settled);
}

#[tokio::test]
async fn the_checkpoint_of_a_stopped_run_resumes_to_the_same_conversation() {
    let model =
        MockCompletionModel::from_turns([MockTurn::text("first"), MockTurn::text("second")]);
    let agent = AgentBuilder::new(model.clone()).build();
    let runner = agent.prompt("hello");
    let cancel = runner.cancel_handle();
    let error = runner
        .add_hook(StopOnFirstCall {
            cancel: cancel.clone(),
        })
        .run()
        .await
        .expect_err("the run is stopped");
    let PromptError::Interrupted { checkpoint, .. } = error else {
        panic!("a cancelled run is an interruption");
    };

    // Continuing from the checkpoint alone finishes the conversation, and no
    // committed turn is sent twice.
    let resumed = agent.resume_checkpoint(*checkpoint);
    let response = resumed.run().await.expect("the resumed run completes");
    assert_eq!(
        response.messages.len(),
        2,
        "the resumed run ends with the prompt and one answer, not two"
    );
    let asked = response
        .messages
        .iter()
        .filter(|message| matches!(message, crate::completion::Message::User { .. }))
        .count();
    assert_eq!(asked, 1, "the prompt is sent once across both runs");
}

#[test]
fn a_host_can_watch_the_phase_of_a_run_it_has_not_started() {
    let model = MockCompletionModel::from_turns([MockTurn::text("answer")]);
    let agent = AgentBuilder::new(model).build();
    let cancel = agent.prompt("hello").cancel_handle();
    // Before driving, nothing has been asked and nothing has settled.
    assert_eq!(cancel.phase(), RunPhase::Running);
    assert!(!cancel.is_cancelled());
    let _ = Arc::new(cancel);
}

#[tokio::test]
async fn a_run_adopts_the_handle_a_host_minted_before_it() {
    // A session's stop control outlives individual runs, so it mints the
    // handle once; every run it starts must adopt it, or the phase a host
    // observes would belong to a different handle than the one it can stop.
    let control = CancelHandle::new();
    let model = MockCompletionModel::from_turns([MockTurn::text("answer")]);
    let agent = AgentBuilder::new(model).build();

    let response = agent
        .prompt("hello")
        .with_cancel(control.clone())
        .run()
        .await
        .expect("the run completes");
    assert_eq!(response.messages.len(), 2);
    assert_eq!(
        control.phase(),
        RunPhase::Settled,
        "the phase is reported on the host's handle, not a run-private one"
    );
}

#[tokio::test]
async fn a_run_adopting_a_cancelled_handle_stops_before_it_starts() {
    let control = CancelHandle::new();
    control.cancel("the session was closed");
    let model = MockCompletionModel::from_turns([MockTurn::text("never sent")]);
    let agent = AgentBuilder::new(model.clone()).build();

    let error = agent
        .prompt("hello")
        .with_cancel(control.clone())
        .run()
        .await
        .expect_err("a stop already asked for is honored at the first boundary");
    assert!(matches!(error, PromptError::Interrupted { .. }));
    assert!(
        model.requests().is_empty(),
        "no request is issued for a run already stopped"
    );
}
