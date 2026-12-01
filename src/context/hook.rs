use std::sync::{Arc, Mutex, PoisonError};

use crate::agent::agent::{
    AgentHook, CompletionCallAction, CompletionCallEvent, HookContext, ModelTurnAction,
    ModelTurnFinished,
};
use crate::agent::run::patch::RequestPatch;
use crate::completion::Message;

use super::{Budget, TrimPlan, estimate};

/// What an attempt that reported usage read, and what it was forecast at.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    /// Input tokens the provider reported for that attempt: exact.
    input_tokens: u64,
    /// The request size that attempt was forecast at, in estimated tokens.
    forecast: u64,
}

/// Keeps every request inside a [`Budget`] before it is sent.
///
/// The hook forecasts the next request from the last attempt's reported usage
/// plus the change since: a provider's own count of what it read is exact,
/// while the messages added after it are only an [`estimate`]. Before any
/// attempt has reported usage it falls back to the estimate of the whole
/// request, so a run's first turn is still bounded.
///
/// When the forecast does not fit, the hook patches the history with a
/// [`TrimPlan`]. A turn whose tail and preamble alone exceed the window is
/// stopped rather than sent: no trim can make it fit.
///
/// ```
/// use rig::context::{Budget, ContextHook};
///
/// let hook = ContextHook::new(Budget::new(200_000));
/// assert_eq!(hook.budget().window(), 200_000);
/// ```
#[derive(Debug)]
pub struct ContextHook {
    budget: Budget,
    /// The last attempt that reported usage. `None` until one does.
    anchor: Mutex<Option<Anchor>>,
    /// Estimated size of the request currently in flight, set when it is
    /// decided and consumed when the attempt reports its usage.
    in_flight: Mutex<Option<u64>>,
}

impl Clone for ContextHook {
    /// A clone carries the anchor over, so a hook cloned into a run keeps the
    /// usage already measured for it.
    fn clone(&self) -> Self {
        Self {
            budget: self.budget,
            anchor: Mutex::new(self.anchored()),
            in_flight: Mutex::new(None),
        }
    }
}

impl ContextHook {
    /// A hook enforcing `budget`.
    pub fn new(budget: Budget) -> Self {
        Self {
            budget,
            anchor: Mutex::new(None),
            in_flight: Mutex::new(None),
        }
    }

    /// The budget it enforces.
    pub fn budget(&self) -> &Budget {
        &self.budget
    }

    /// The plan this hook would apply to `history`.
    pub fn plan(&self, history: &[Arc<Message>]) -> TrimPlan {
        TrimPlan::of(history, &self.budget)
    }

    /// Input tokens the last attempt reported, once one has.
    pub fn anchored_input_tokens(&self) -> Option<u64> {
        self.anchored().map(|anchor| anchor.input_tokens)
    }

    fn anchored(&self) -> Option<Anchor> {
        *self.anchor.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The size estimate of `prompt` and `history` together.
    fn size(prompt: &Message, history: &[Arc<Message>]) -> u64 {
        estimate(history).saturating_add(estimate(std::slice::from_ref(&Arc::new(prompt.clone()))))
    }

    /// The tokens a request of `size` is forecast to take.
    fn forecast(&self, size: u64) -> u64 {
        match self.anchored() {
            // The anchor is exact for what that attempt read. What was added
            // since is only estimated, so the delta is the estimated growth,
            // and a history that shrank never credits tokens back: a stale
            // high forecast trims a turn early, a low one overflows.
            Some(anchor) => anchor
                .input_tokens
                .saturating_add(size.saturating_sub(anchor.forecast)),
            None => size,
        }
    }
}

impl AgentHook for ContextHook {
    fn name(&self) -> Option<String> {
        Some(format!("context-budget/{}", self.budget.window()))
    }

    async fn on_completion_call(
        &self,
        _ctx: &HookContext,
        event: CompletionCallEvent<'_>,
    ) -> CompletionCallAction {
        let size = Self::size(event.prompt, event.history);
        let sent = self.forecast(size);

        if self.budget.fits(sent) {
            // The attempt reports its own usage next; the size it is being
            // sent at is what the next forecast measures the change against.
            *self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(size);
            return CompletionCallAction::Continue;
        }

        let plan = TrimPlan::of(event.history, &self.budget);
        if plan.is_unchanged() {
            return CompletionCallAction::stop_with(
                crate::error::ErrorKind::ContextOverflow,
                format!(
                    "the request takes about {sent} tokens, which this {} token budget cannot \
                     hold: the tail and preamble alone leave no room to trim",
                    self.budget.window()
                ),
            );
        }
        tracing::debug!(
            target: "rig",
            stubbed = plan.stubbed(),
            dropped = plan.dropped(),
            tokens = plan.tokens(),
            "trimmed the request to its context budget"
        );
        // What is sent is the trimmed history, not the one measured above, so
        // that is the size the next forecast measures growth against.
        *self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(plan.tokens());
        CompletionCallAction::patch(RequestPatch::new().history(plan.into_history()))
    }

    fn on_model_turn_finished(
        &self,
        _ctx: &HookContext,
        event: ModelTurnFinished<'_>,
    ) -> impl std::future::Future<Output = ModelTurnAction> + Send {
        let reported = event.usage.input_tokens;
        async move {
            // A provider that reports no input count leaves the anchor alone:
            // replacing it with zero would make the next forecast a pure
            // estimate again, discarding what an earlier attempt measured.
            let Some(input_tokens) = reported else {
                return ModelTurnAction::Continue;
            };
            let in_flight = *self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(forecast) = in_flight else {
                return ModelTurnAction::Continue;
            };
            *self.anchor.lock().unwrap_or_else(PoisonError::into_inner) = Some(Anchor {
                input_tokens,
                forecast,
            });
            ModelTurnAction::Continue
        }
    }
}
