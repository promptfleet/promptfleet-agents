//! Typed interaction payloads for human-in-the-loop flows (questions, confirmations).
//!
//! See [`InteractionRequest`] and [`InteractionResponse`] for the wire shape consumed by adapters.

use serde::{Deserialize, Serialize};

/// Interaction kinds supported by the typed interaction contract.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    Question,
    Confirmation,
}

/// A selectable option for interaction prompts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InteractionOption {
    /// Stable id for this option (used in `selected_option_id` on the response).
    pub id: String,
    /// Short label shown in the UI.
    pub label: String,
    /// Optional longer description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Request payload emitted by agents to ask for user input.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InteractionRequest {
    /// Correlates the request with [`InteractionResponse::interaction_id`].
    pub interaction_id: String,
    /// Question vs confirmation flow.
    pub kind: InteractionKind,
    /// Prompt text shown to the user.
    pub question: String,
    /// For choice-style prompts; empty if free-text only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<InteractionOption>,
    /// Whether the user may type an answer instead of picking an option.
    #[serde(default)]
    pub allow_free_text: bool,
    /// Whether the user may dismiss without resolving (cancel).
    #[serde(default)]
    pub allow_cancel: bool,
    /// Pre-selected option id when `options` is non-empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_option_id: Option<String>,
    /// Optional auto-expiry for the interaction (milliseconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Optional id for multi-step / resumed flows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation_id: Option<String>,
    /// Optional coordination graph node id (if applicable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_node: Option<String>,
    /// Arbitrary extension payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
}

/// Response payload for resolving a pending interaction.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InteractionResponse {
    /// Must match the pending [`InteractionRequest::interaction_id`].
    pub interaction_id: String,
    /// Chosen option when the user picked from `options`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_option_id: Option<String>,
    /// Free-text answer when `allow_free_text` was true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_text: Option<String>,
    /// For confirmations: explicit true/false when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<bool>,
    /// True when the user cancelled instead of resolving.
    #[serde(default)]
    pub cancelled: bool,
    /// Arbitrary extension payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
}

/// Terminal outcome of a turn that needs a person. The owner persists this
/// with the assignment and its audience. Identifiers correlate replies only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InteractionWait {
    pub request: InteractionRequest,
    pub tool_call_id: String,
}

/// A single owner's decision state. Store one per pending assignment. A
/// persistent owner must compare and consume that record in one transaction
/// after authenticating the responder and rechecking the current revision.
#[derive(Debug)]
pub struct PendingInteraction {
    wait: InteractionWait,
    expires_at_ms: u64,
    consumed: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("reply does not match the current interaction")]
    Mismatch,
    #[error("interaction already closed")]
    Closed,
    #[error("invalid answer for this interaction")]
    Invalid,
}

#[derive(Debug)]
pub enum Resolution {
    Continue(Box<ResumeInput>),
    Denied,
    Cancelled,
    Expired,
}

/// This value can supply context for one new turn. It never grants a tool,
/// approves an external action or executes queued calls from the earlier turn.
#[derive(Debug)]
pub struct ResumeInput {
    wait: InteractionWait,
    response: InteractionResponse,
}

impl ResumeInput {
    pub fn into_message(self) -> agent_core::AgentMessage {
        let data = serde_json::json!({
            "interaction_request": self.wait.request,
            "tool_call_id": self.wait.tool_call_id,
            "interaction_response": self.response,
        });
        agent_core::AgentMessage::new(agent_core::Role::User, vec![agent_core::ContentPart::Data(data)])
    }
}

impl PendingInteraction {
    /// Use an owner-supplied absolute deadline, preserved across reconnects.
    pub fn new(wait: InteractionWait, expires_at_ms: u64) -> Result<Self, ReplyError> {
        if wait.request.interaction_id.trim().is_empty()
            || wait.tool_call_id.trim().is_empty()
            || wait.request.continuation_id.as_deref().is_none_or(|id| id.trim().is_empty())
        {
            return Err(ReplyError::Invalid);
        }
        Ok(Self { wait, expires_at_ms, consumed: false })
    }

    pub fn cancel(&mut self) -> Result<Resolution, ReplyError> {
        if self.consumed {
            return Err(ReplyError::Closed);
        }
        self.consumed = true;
        Ok(Resolution::Cancelled)
    }

    pub fn resolve(
        &mut self,
        continuation_id: &str,
        response: InteractionResponse,
        now_ms: u64,
    ) -> Result<Resolution, ReplyError> {
        if self.consumed {
            return Err(ReplyError::Closed);
        }
        let request = &self.wait.request;
        if request.continuation_id.as_deref() != Some(continuation_id)
            || response.interaction_id != request.interaction_id
        {
            return Err(ReplyError::Mismatch);
        }
        if now_ms >= self.expires_at_ms {
            self.consumed = true;
            return Ok(Resolution::Expired);
        }
        if response.cancelled {
            if !request.allow_cancel {
                return Err(ReplyError::Invalid);
            }
            return self.cancel();
        }
        let choice = response.selected_option_id.as_deref();
        let text = response.free_text.as_deref();
        if choice.is_some_and(|id| !request.options.iter().any(|option| option.id == id))
            || text.is_some_and(|s| !request.allow_free_text || s.trim().is_empty())
            || response.metadata.is_some()
        {
            return Err(ReplyError::Invalid);
        }
        match request.kind {
            InteractionKind::Confirmation => {
                // A word in free text or an arbitrary model payload never counts.
                match (response.confirmed, choice) {
                    (Some(true), None | Some("yes")) if text.is_none() => {}
                    (Some(false), None | Some("no" | "no_with_feedback")) => {
                        self.consumed = true;
                        return Ok(Resolution::Denied);
                    }
                    _ => return Err(ReplyError::Invalid),
                }
            }
            InteractionKind::Question => {
                if response.confirmed.is_some() || (choice.is_none() && text.is_none()) {
                    return Err(ReplyError::Invalid);
                }
            }
        }
        self.consumed = true;
        Ok(Resolution::Continue(Box::new(ResumeInput {
            wait: self.wait.clone(),
            response,
        })))
    }
}
