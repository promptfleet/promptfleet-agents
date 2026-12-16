//! Per-invocation evidence. Commercial policy and settlement belong to the host.
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};

use llm_client::{LlmRequest, Usage};
use serde::{Deserialize, Serialize};

use super::EngineError;

type Observer = dyn Fn(InvocationReceipt) + Send + Sync;
type Quote = dyn Fn(&LlmRequest) -> Option<NonZeroU64> + Send + Sync;

/// Conservative model allowance for one execution. The host chooses the
/// integer unit, quotes a hard upper bound for the final request and enforces
/// that bound at its provider boundary. Never refund from a diagnostic trace.
#[derive(Clone)]
pub struct ModelBudget {
    allowance: Option<(u64, Arc<Quote>)>,
    observer: Option<Arc<Observer>>,
}

impl std::fmt::Debug for ModelBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelBudget").field("remaining", &self.allowance.as_ref().map(|(remaining, _)| remaining)).finish_non_exhaustive()
    }
}

impl ModelBudget {
    pub fn new(
        limit: u64,
        ceiling: impl Fn(&LlmRequest) -> Option<NonZeroU64> + Send + Sync + 'static,
    ) -> Self {
        Self { allowance: Some((limit, Arc::new(ceiling))), observer: None }
    }

    /// Keep the receipt stream when the host reserves each finalized call at
    /// its own dispatch boundary. No synthetic call count or local balance.
    pub fn externally_funded() -> Self {
        Self { allowance: None, observer: None }
    }

    /// Send receipts to the owning worker separately from user-facing trace
    /// events. The callback must return promptly, including on failure or Stop.
    pub fn with_receipts(mut self, sink: impl Fn(InvocationReceipt) + Send + Sync + 'static) -> Self {
        self.observer = Some(Arc::new(sink));
        self
    }

    pub(super) fn record(&self, receipt: &InvocationReceipt) {
        if let Some(observer) = &self.observer {
            observer(receipt.clone());
        }
    }

    pub(super) fn reserve(&mut self, request: &LlmRequest) -> Result<(), EngineError> {
        let Some((remaining, ceiling)) = &mut self.allowance else { return Ok(()); };
        let amount = ceiling(request).ok_or(EngineError::BudgetLimit)?;
        *remaining = remaining.checked_sub(amount.get()).ok_or(EngineError::BudgetLimit)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InvocationOutcome {
    Returned,
    Failed,
    Cancelled,
    TimedOut,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InvocationReceipt {
    /// Unique for each SDK dispatch, independent of provider response IDs.
    pub invocation_id: String,
    pub turn: u32,
    pub requested_model: String,
    pub response_id: Option<String>,
    pub response_model: Option<String>,
    pub outcome: InvocationOutcome,
    /// Absent means unresolved, never zero.
    pub usage: Option<Usage>,
}

impl InvocationReceipt {
    pub fn total_tokens(&self) -> Option<u32> {
        let usage = self.usage.as_ref()?;
        usage.total_tokens.or_else(|| usage.prompt_tokens?.checked_add(usage.completion_tokens?))
    }
}

/// Internal reconciliation of reported quantities. A repeated event is
/// idempotent. Conflicting evidence must go back to the authoritative owner.
#[derive(Clone, Debug, Default)]
pub struct InvocationLog {
    receipts: BTreeMap<String, InvocationReceipt>,
}

impl InvocationLog {
    pub fn accept(&mut self, receipt: InvocationReceipt) -> Result<bool, &'static str> {
        if receipt.invocation_id.trim().is_empty() {
            return Err("missing invocation identity");
        }
        if let Some(previous) = self.receipts.get(&receipt.invocation_id) {
            return if previous == &receipt {
                Ok(false)
            } else {
                Err("conflicting invocation evidence")
            };
        }
        self.receipts.insert(receipt.invocation_id.clone(), receipt);
        Ok(true)
    }

    pub fn receipts(&self) -> impl Iterator<Item = &InvocationReceipt> {
        self.receipts.values()
    }

    pub fn unresolved(&self) -> impl Iterator<Item = &InvocationReceipt> {
        self.receipts().filter(|r| r.total_tokens().is_none())
    }

    /// A field is reported only when known across the entire execution.
    /// Never present a known subtotal as the total for a run with gaps.
    pub fn usage(&self) -> Option<Usage> {
        if self.receipts.is_empty() || self.unresolved().next().is_some() {
            return None;
        }
        let sum = |read: fn(&InvocationReceipt) -> Option<u32>| {
            self.receipts().try_fold(0_u32, |total, r| total.checked_add(read(r)?))
        };
        Some(Usage {
            prompt_tokens: sum(|r| r.usage.as_ref()?.prompt_tokens),
            completion_tokens: sum(|r| r.usage.as_ref()?.completion_tokens),
            total_tokens: Some(sum(InvocationReceipt::total_tokens)?),
        })
    }
}

/// A provider can report usage before a stream error or cancellation. Keep
/// evidence independently of the return value of the future being polled.
#[derive(Clone, Default)]
pub struct InvocationProbe(Arc<Mutex<ProviderEvidence>>);

#[derive(Default)]
struct ProviderEvidence {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Usage>,
    conflicting: bool,
}

impl InvocationProbe {
    pub fn response(&self, id: Option<String>, model: Option<String>) {
        let mut state = self.0.lock().expect("provider evidence");
        if id.is_some() {
            state.id = id;
        }
        if model.is_some() {
            state.model = model;
        }
    }

    pub fn report(&self, usage: &Usage) {
        let mut state = self.0.lock().expect("provider evidence");
        if state.usage.as_ref().is_some_and(|previous| previous != usage) {
            state.conflicting = true;
        }
        state.usage = Some(usage.clone());
    }

    pub(super) fn receipt(
        &self,
        invocation_id: String,
        turn: u32,
        requested_model: String,
        outcome: InvocationOutcome,
    ) -> InvocationReceipt {
        let state = self.0.lock().expect("provider evidence");
        InvocationReceipt {
            invocation_id,
            turn,
            requested_model,
            response_id: state.id.clone(),
            response_model: state.model.clone(),
            outcome,
            usage: if state.conflicting { None } else { state.usage.clone() },
        }
    }
}
