use std::sync::Arc;

use crate::completion::message::{
    AssistantContent, AssistantMessage, Message, Text, ToolCall, ToolFunction, ToolName,
    ToolResultContent, UserContent,
};
use crate::context::{Budget, ContextHook, TrimPlan, estimate};
use crate::conversation::Conversation;

fn user(text: impl Into<String>) -> Arc<Message> {
    Arc::new(Message::user(text))
}

fn call(id: &str) -> ToolCall {
    ToolCall::from_wire(
        id,
        ToolFunction::new(
            ToolName::new("search").expect("a valid tool name"),
            serde_json::json!({}),
        ),
    )
}

/// An assistant turn asking for `search` under `id`.
fn tool_call(id: &str) -> Arc<Message> {
    Arc::new(Message::Assistant(AssistantMessage::new(vec![
        AssistantContent::ToolCall(call(id)),
    ])))
}

/// The user message answering that call, with `padding` characters of output.
fn tool_result(id: &str, padding: usize) -> Arc<Message> {
    Arc::new(Message::User {
        content: vec![UserContent::ToolResult(call(id).result(vec![
            ToolResultContent::Text(Text::new("x".repeat(padding))),
        ]))],
    })
}

#[test]
fn a_budget_reserves_the_answer_and_the_preamble() {
    let budget = Budget::new(10_000).reserved(2_000).preamble(1_000);
    assert_eq!(budget.allowed(), 7_000);
    assert!(budget.fits(7_000));
    assert!(budget.over(7_001));
}

#[test]
fn reserved_room_beyond_the_window_leaves_nothing_to_spend() {
    let budget = Budget::new(1_000).reserved(2_000);
    assert_eq!(budget.allowed(), 0);
    assert!(budget.over(1));
}

#[test]
fn a_history_that_fits_is_untouched() {
    let history: Vec<_> = (0..3).map(|n| user(format!("message {n}"))).collect();
    let budget = Budget::new(200_000);
    let plan = TrimPlan::of(&history, &budget);

    assert!(plan.is_unchanged());
    assert_eq!(plan.stubbed(), 0);
    assert_eq!(plan.dropped(), 0);
    assert_eq!(plan.history().len(), 3);
    assert_eq!(plan.tokens(), estimate(&history));
}

#[test]
fn an_old_long_tool_result_becomes_a_stub_that_names_the_call() {
    let history = vec![tool_call("a"), tool_result("a", 40_000), user("and now?")];
    // A one-token tail reaches only the last message, so the result is old
    // enough to trim.
    let budget = Budget::new(200_000).tail(1).per_result(100);
    let plan = TrimPlan::of(&history, &budget);

    assert_eq!(plan.stubbed(), 1);
    assert_eq!(plan.dropped(), 0);
    assert_eq!(plan.history().len(), 3, "a stub replaces, it does not drop");

    let Some(Message::User { content }) = plan.history().get(1).map(|m| m.as_ref()) else {
        panic!("the result is still a user message");
    };
    let Some(UserContent::ToolResult(result)) = content.first() else {
        panic!("the result is still a tool result");
    };
    let text = result
        .content
        .first()
        .and_then(ToolResultContent::as_text)
        .expect("a stub is text");
    assert!(text.contains("search"), "{text}");
    assert!(text.contains("elided"), "{text}");
    assert!(estimate(plan.history()) < estimate(&history));
}

#[test]
fn a_short_tool_result_is_left_alone() {
    let history = vec![tool_call("a"), tool_result("a", 40), user("next")];
    let budget = Budget::new(200_000).tail(1).per_result(1_000);
    let plan = TrimPlan::of(&history, &budget);
    assert_eq!(plan.stubbed(), 0);
    assert!(plan.is_unchanged());
}

#[test]
fn the_tail_is_never_trimmed() {
    // One large result at the very end, inside a tail that holds everything.
    let history = vec![tool_call("a"), tool_result("a", 40_000)];
    let budget = Budget::new(50).reserved(10).tail(200_000).per_result(10);
    let plan = TrimPlan::of(&history, &budget);

    assert_eq!(plan.stubbed(), 0, "the tail is not stubbed");
    assert_eq!(plan.dropped(), 0, "the tail is not dropped");
    assert_eq!(plan.history().len(), 2);
}

#[test]
fn a_history_over_budget_drops_its_oldest_messages_only() {
    let history: Vec<_> = (0..40).map(|n| user(format!("message {n}"))).collect();
    let budget = Budget::new(120).reserved(40).tail(0);
    let plan = TrimPlan::of(&history, &budget);

    assert!(plan.dropped() > 0);
    assert!(plan.tokens() <= budget.allowed(), "{}", plan.tokens());
    assert!(plan.history().len() < history.len());
    // What survives is the end of the conversation, in order.
    let last = plan.history().last().expect("something remains");
    assert_eq!(
        last.as_ref(),
        history.last().expect("the input ends").as_ref()
    );
}

#[test]
fn dropping_a_call_takes_the_result_that_answers_it() {
    let history = vec![
        user("first question"),
        tool_call("a"),
        tool_result("a", 40_000),
        user("second question"),
        tool_call("b"),
        tool_result("b", 40),
        user("third question"),
    ];
    // Room for the stubs and the newest turns only.
    let budget = Budget::new(110).reserved(50).tail(0).per_result(50);
    let plan = TrimPlan::of(&history, &budget);

    assert!(plan.dropped() > 0, "dropped {}", plan.dropped());
    let conversation = Conversation::from_messages(plan.history().to_vec());
    conversation
        .validate()
        .expect("a trimmed history is a canonical conversation");
    assert!(
        plan.dropped() > 1,
        "dropping the oldest turn took its result with it, in one step"
    );
    let newest = plan.history().last().expect("the newest turn remains");
    assert_eq!(
        newest.as_ref(),
        history.last().expect("the input ends").as_ref()
    );
}

#[test]
fn a_turn_that_fits_continues_without_a_patch() {
    let hook = ContextHook::new(Budget::new(200_000));
    let history = vec![user("hello")];
    let plan = hook.plan(&history);
    assert!(plan.is_unchanged());
    assert_eq!(hook.budget().window(), 200_000);
}

#[test]
fn a_turn_over_budget_plans_a_shorter_history() {
    let history: Vec<_> = (0..40).map(|n| user(format!("message {n}"))).collect();
    let hook = ContextHook::new(Budget::new(120).reserved(40).tail(0));
    let plan = hook.plan(&history);
    assert!(plan.dropped() > 0);
    assert!(plan.tokens() <= hook.budget().allowed());
}

// Anchoring: the forecast starts from what the provider actually read, not
// from a character count of the whole request.

use crate::agent::agent::{AgentHook, CompletionCallAction, CompletionCallEvent, HookContext};
use crate::completion::Usage;

fn hook_context() -> HookContext {
    HookContext::new(false, None, Default::default())
}

fn completion_call<'a>(
    prompt: &'a Message,
    history: &'a [Arc<Message>],
) -> CompletionCallEvent<'a> {
    CompletionCallEvent {
        prompt,
        history,
        turn: 1,
    }
}

fn finished(usage: Usage) -> crate::agent::agent::ModelTurnFinished<'static> {
    static CONTENT: Vec<AssistantContent> = Vec::new();
    static IDENTITY: std::sync::OnceLock<crate::completion::ResponseIdentity> =
        std::sync::OnceLock::new();
    static RAW: serde_json::Value = serde_json::Value::Null;
    crate::agent::agent::ModelTurnFinished {
        turn: 1,
        content: &CONTENT,
        usage,
        identity: IDENTITY.get_or_init(Default::default),
        finish_reason: None,
        max_tokens: None,
        raw: &RAW,
    }
}

fn reported(input: u64) -> Usage {
    Usage::new().input_tokens(input)
}

#[test]
fn before_any_usage_is_reported_the_forecast_is_the_whole_estimate() {
    let hook = ContextHook::new(Budget::new(200_000));
    assert_eq!(hook.anchored_request_tokens(), None);
    // The hook continues on a request the estimate fits.
    let prompt = Message::user("hello");
    let history = vec![user("earlier")];
    let action = futures::executor::block_on(
        hook.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    assert!(matches!(action, CompletionCallAction::Continue));
}

#[test]
fn a_reported_usage_becomes_the_anchor_for_the_next_forecast() {
    // A differential proof: the same request, judged by a hook that measured
    // the last attempt and one that did not. The provider read 50 tokens where
    // the estimate said far fewer, so only the anchored hook knows the request
    // is really too long.
    let prompt = Message::user("hello");
    let history = vec![user("earlier")];
    let base = estimate(&history)
        .saturating_add(estimate(std::slice::from_ref(&Arc::new(prompt.clone()))));

    // A grown history whose estimate alone still fits the budget, but whose
    // anchored forecast does not: it must land above `window - anchor + base`.
    // Searched rather than hand-sized, so a change to the counter moves the
    // fixture instead of silently making the assertion vacuous.
    let window = 60;
    let grown: Vec<_> = (0..60)
        .find_map(|padding| {
            let candidate: Vec<_> = (0..3)
                .map(|n| user(format!("addition {n} {}", "y".repeat(padding))))
                .collect();
            let size = estimate(&candidate)
                .saturating_add(estimate(std::slice::from_ref(&Arc::new(prompt.clone()))));
            (size <= window && size > window - 50 + base).then_some(candidate)
        })
        .expect("a history exists between the two forecasts");

    let anchored = ContextHook::new(Budget::new(window).reserved(0).tail(0).per_result(0));
    futures::executor::block_on(
        anchored.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    futures::executor::block_on(
        anchored.on_model_turn_finished(&hook_context(), finished(reported(50))),
    );
    assert_eq!(anchored.anchored_request_tokens(), Some(50));

    let action = futures::executor::block_on(
        anchored.on_completion_call(&hook_context(), completion_call(&prompt, &grown)),
    );
    assert!(
        !matches!(action, CompletionCallAction::Continue),
        "the anchored forecast counts what the provider actually read, so the request is not sent as it is"
    );

    // The same request judged without the anchor looks small enough to send.
    let unanchored = ContextHook::new(Budget::new(window).reserved(0).tail(0).per_result(0));
    let action = futures::executor::block_on(
        unanchored.on_completion_call(&hook_context(), completion_call(&prompt, &grown)),
    );
    assert!(
        matches!(action, CompletionCallAction::Continue),
        "without a measured attempt the estimate alone fits, which is the error anchoring removes"
    );
}

#[test]
fn a_provider_that_reports_no_input_tokens_keeps_the_last_anchor() {
    let hook = ContextHook::new(Budget::new(200_000));
    let prompt = Message::user("hello");
    let history = vec![user("earlier")];
    futures::executor::block_on(
        hook.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    futures::executor::block_on(
        hook.on_model_turn_finished(&hook_context(), finished(reported(50))),
    );
    // A later attempt reports nothing; zero would be worse than the 50 known.
    futures::executor::block_on(
        hook.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    futures::executor::block_on(
        hook.on_model_turn_finished(&hook_context(), finished(Usage::default())),
    );
    assert_eq!(
        hook.anchored_request_tokens(),
        Some(50),
        "an unreported count must not reset the anchor to zero"
    );
}

#[test]
fn a_trimmed_request_is_measured_at_the_size_it_was_sent() {
    // The history is trimmed, so the attempt the provider sees is the trimmed
    // one. If the anchor kept the pre-trim size, the next forecast would read
    // the drop as growth and trim again on every turn.
    let long: Vec<_> = (0..40).map(|n| user(format!("message {n}"))).collect();
    let hook = ContextHook::new(Budget::new(120).reserved(40).tail(0));
    let prompt = Message::user("now");

    let action = futures::executor::block_on(
        hook.on_completion_call(&hook_context(), completion_call(&prompt, &long)),
    );
    let CompletionCallAction::Patch(patch) = action else {
        panic!("a history that does not fit is trimmed");
    };
    futures::executor::block_on(
        hook.on_model_turn_finished(&hook_context(), finished(reported(30))),
    );

    // The provider reports exactly what the trimmed request was forecast at,
    // so the next identical request shows no growth and is not trimmed again.
    let trimmed: Vec<Arc<Message>> = patch.history.clone().unwrap_or_default();
    let Some(anchor) = hook.anchored_request_tokens() else {
        panic!("the attempt reported usage, so the anchor is set");
    };
    let again = futures::executor::block_on(
        hook.on_completion_call(&hook_context(), completion_call(&prompt, &trimmed)),
    );
    assert!(
        matches!(again, CompletionCallAction::Continue),
        "a request that fits the anchor is not trimmed again (anchor {anchor})"
    );
}

#[test]
fn a_clone_keeps_the_anchor_it_was_cloned_with() {
    let hook = ContextHook::new(Budget::new(200_000));
    let prompt = Message::user("hello");
    let history = vec![user("earlier")];
    futures::executor::block_on(
        hook.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    futures::executor::block_on(
        hook.on_model_turn_finished(&hook_context(), finished(reported(42))),
    );
    assert_eq!(hook.clone().anchored_request_tokens(), Some(42));
}

// A stop is typed: a host compacts and continues on an overflow, and obeys a
// cancellation, without matching the reason's prose.

#[test]
fn an_overflow_stop_reports_its_own_kind() {
    use crate::agent::agent::HookStack;
    use crate::error::ErrorKind;

    // A budget with no room to trim, so the hook stops rather than patches.
    let hook = ContextHook::new(Budget::new(10).reserved(10));
    let prompt = Message::user("hello");
    let history = vec![user("earlier")];
    let mut stack = HookStack::new();
    stack.push(hook);
    let action = futures::executor::block_on(
        stack.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    let CompletionCallAction::Stop(stop) = action else {
        panic!("a request with no room to trim is stopped, not sent");
    };
    assert_eq!(
        stop.kind(),
        ErrorKind::ContextOverflow,
        "the stop says why it stopped, so the host need not read the message"
    );
}

#[test]
fn a_plain_stop_still_reports_a_cancellation() {
    use crate::agent::agent::CompletionCallAction;
    use crate::error::ErrorKind;

    let action = CompletionCallAction::stop("the user pressed stop");
    let CompletionCallAction::Stop(stop) = action else {
        panic!("stop builds a stop");
    };
    assert_eq!(stop.kind(), ErrorKind::Cancelled);
    assert_eq!(stop.reason(), "the user pressed stop");
}

#[tokio::test]
async fn a_host_distinguishes_overflow_from_cancellation_by_kind() {
    use crate::agent::AgentBuilder;
    use crate::agent::run::response::PromptError;
    use crate::error::ErrorKind;
    use crate::test_utils::{MockCompletionModel, MockTurn};

    let model = MockCompletionModel::from_turns([MockTurn::text("never sent")]);
    let agent = AgentBuilder::new(model)
        // No room at all: the pre-call check stops before the request.
        .add_hook(ContextHook::new(Budget::new(10).reserved(10)))
        .build();
    let error = agent.prompt("hello").run().await.expect_err("stopped");

    let PromptError::Cancelled { kind, .. } = &error else {
        panic!("a hook stop is a cancellation carrying its kind, got {error:?}");
    };
    assert_eq!(*kind, ErrorKind::ContextOverflow);
}

#[test]
fn a_seeded_anchor_is_used_before_any_attempt_reports_usage() {
    // A session restored from disk knows what its last request read. Without
    // the seed its first request is forecast from the character heuristic,
    // which under-counts a conversation the provider already measured.
    let prompt = Message::user("hello");
    let history = vec![user("earlier")];

    // 80 of the 100-token window, which the 50-token allowance cannot hold.
    let budget = || Budget::new(100).reserved(50).tail(0).per_result(0);
    let seeded = ContextHook::new(budget()).anchored_at(80);
    assert_eq!(seeded.anchored_request_tokens(), Some(80));
    let action = futures::executor::block_on(
        seeded.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    assert!(
        !matches!(action, CompletionCallAction::Continue),
        "80 of the 50 tokens to spend are already read, so the request is not sent as it is"
    );

    let unseeded = ContextHook::new(budget());
    let action = futures::executor::block_on(
        unseeded.on_completion_call(&hook_context(), completion_call(&prompt, &history)),
    );
    assert!(
        matches!(action, CompletionCallAction::Continue),
        "the heuristic alone fits, which is the under-count the seed removes"
    );
}

#[test]
fn a_seed_larger_than_the_window_is_dropped() {
    // No single request reads more than the window, so a larger figure is an
    // aggregate from an older layout. Arming it would stop every resumed run.
    let hook = ContextHook::new(Budget::new(1_000)).anchored_at(50_000);
    assert_eq!(hook.anchored_request_tokens(), None);
    // A count the window could hold is kept.
    assert_eq!(
        ContextHook::new(Budget::new(1_000))
            .anchored_at(900)
            .anchored_request_tokens(),
        Some(900)
    );
}

#[test]
fn a_seed_comes_from_a_stored_usage() {
    let hook = ContextHook::new(Budget::new(200_000))
        .anchored_from(Usage::new().total_tokens(150).output_tokens(30));
    assert_eq!(
        hook.anchored_request_tokens(),
        Some(120),
        "the seeded count is the request side, not the call's total"
    );
    // A usage with nothing reported leaves the hook unanchored.
    assert_eq!(
        ContextHook::new(Budget::new(200_000))
            .anchored_from(Usage::default())
            .anchored_request_tokens(),
        None
    );
}
