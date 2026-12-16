//! Core tool-calling execution loop — the single source of truth.
//!
//! This module contains the protocol-agnostic inner loop that drives
//! LLM-to-tool-call iterations. It operates on [`llm_client::ChatMessage`]
//! and emits [`AgentTraceEvent`]s through a callback.
//!
//! No A2A types, no `MessageContext`, no `TaskContext`, no `checkpoint_task`.
//! Works on both WASM (via `RequestResponseTurnInvoker`) and native
//! (via `StreamingTurnInvoker`).

use crate::agent::llm_invoker::LlmRequestDefaults;
use crate::agent::tool_context::ToolContext;
use crate::agent::tools::{ToolExecutor, ToolKind, ToolRegistry};
use crate::agent::trace::AgentTraceEvent;
use llm_client::{ChatContentPart, ChatMessage, LlmRequest, ToolChoice, ToolSchema};
use log::debug;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::control::RunControl;
use super::{InvocationLog, InvocationOutcome, InvocationProbe};
use super::types::{EngineConfig, EngineError, EngineResult, LlmTurnInvoker};

// =========================================================================
// Public entry point
// =========================================================================

/// Run the tool-calling loop on pre-built messages.
///
/// Emits [`AgentTraceEvent`]s through `on_event` as the loop progresses.
/// Returns an [`EngineResult`] on success, or a typed [`EngineError`].
///
/// The `messages` vec is mutated in-place (tool results appended) so that
/// the caller can inspect the final conversation state on error — useful
/// for adapters that need to run a forced finalization turn.
///
/// This function is the canonical implementation — all SDK entry points
/// (streaming, text, compatibility adapters) eventually call this.
pub(crate) async fn execute<F: Fn(AgentTraceEvent)>(
    invoker: &dyn LlmTurnInvoker,
    model: &str,
    tools: &ToolRegistry,
    config: &EngineConfig,
    messages: &mut Vec<ChatMessage>,
    on_event: &F,
    event_sink: Option<Arc<dyn Fn(AgentTraceEvent) + Send + Sync>>,
    cancel_flag: Option<Arc<AtomicBool>>,
    request_headers: Option<Arc<HashMap<String, String>>>,
) -> Result<EngineResult, EngineError> {
    let mut execution = Execution::new(config, cancel_flag);
    run(invoker, model, tools, config, messages, on_event, event_sink, &mut execution, request_headers)
        .await
        .inspect_err(|err| on_event(AgentTraceEvent::Failed { message: err.to_string() }))
}

/// Own the limits and evidence for a complete execution, including a forced
/// checkpoint request made by a protocol adapter.
pub(crate) struct Execution {
    pub(crate) control: RunControl,
    budget: Option<super::ModelBudget>,
    invocations: InvocationLog,
    turns: u32,
    max_turns: Option<usize>,
    pub(crate) tool_calls: usize,
    max_tool_calls: Option<usize>,
}

impl Execution {
    pub(crate) fn new(config: &EngineConfig, cancel_flag: Option<Arc<AtomicBool>>) -> Self {
        Self {
            control: RunControl::new(cancel_flag, config.wall_clock_timeout_ms),
            budget: config.model_budget.clone(),
            invocations: InvocationLog::default(),
            turns: 0,
            max_turns: config.max_turns,
            tool_calls: 0,
            max_tool_calls: config.max_tool_calls,
        }
    }

    pub(crate) fn tool_limit_reached(&self) -> bool {
        self.max_tool_calls.is_some_and(|max| self.tool_calls >= max)
    }

    pub(crate) async fn invoke(
        &mut self,
        invoker: &dyn LlmTurnInvoker,
        mut request: LlmRequest,
        deferred: &std::collections::HashSet<String>,
        on_event: &impl Fn(AgentTraceEvent),
    ) -> Result<super::TurnResult, EngineError> {
        self.control.check()?;
        let turns = self.turns.checked_add(1).ok_or(EngineError::TurnLimit { turns: self.turns })?;
        if self.max_turns.is_some_and(|max| turns as usize > max) {
            return Err(EngineError::TurnLimit { turns });
        }
        self.turns = turns;
        let invocation_id = uuid::Uuid::new_v4().to_string();
        request.invocation_id = Some(invocation_id.clone());
        if let Some(budget) = &mut self.budget {
            budget.reserve(&request)?;
        }

        // ── Emit TurnStarted ────────────────────────────────────────
        on_event(AgentTraceEvent::TurnStarted {
            turn: turns,
            response_id: None,
            model: Some(request.model.clone()),
        });

        // ── Invoke LLM turn ─────────────────────────────────────────
        self.control.check()?;
        let requested_model = request.model.clone();
        let evidence = InvocationProbe::default();
        let invocation = invoker.invoke_turn(request, deferred, evidence.clone());
        let result = self.control.wait(invocation, false).await.and_then(|turn| turn);
        let outcome = match &result {
            Ok(turn) => {
                if let Some(usage) = &turn.usage {
                    evidence.report(usage);
                }
                InvocationOutcome::Returned
            }
            Err(EngineError::Cancelled) => InvocationOutcome::Cancelled,
            Err(EngineError::Timeout { .. }) => InvocationOutcome::TimedOut,
            Err(_) => InvocationOutcome::Failed,
        };
        let receipt = evidence.receipt(invocation_id, turns, requested_model, outcome);
        if let Some(budget) = &self.budget {
            budget.record(&receipt);
        }
        self.invocations.accept(receipt).map_err(|e| EngineError::StreamError(e.into()))?;
        let turn_result = result?;
        self.control.check()?;

        Ok(turn_result)
    }
}

pub(crate) async fn run<F: Fn(AgentTraceEvent)>(
    invoker: &dyn LlmTurnInvoker,
    model: &str,
    tools: &ToolRegistry,
    config: &EngineConfig,
    messages: &mut Vec<ChatMessage>,
    on_event: &F,
    event_sink: Option<Arc<dyn Fn(AgentTraceEvent) + Send + Sync>>,
    execution: &mut Execution,
    request_headers: Option<Arc<HashMap<String, String>>>,
) -> Result<EngineResult, EngineError> {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut accumulated_text = String::new();
    let mut consecutive_errors = 0usize;
    let mut stalled = 0usize;
    let mut previous = None;

    let context = ToolContext::with_headers(
        event_sink.unwrap_or_else(|| Arc::new(|_| {})),
        execution.control.flag(),
        request_headers.unwrap_or_default(),
    );
    let deferred = tools.deferred_calls();
    let mut guides = String::new();
    for guide in tools.guides() {
        guides.push('\n');
        guides.push_str(guide);
    }

    loop {
        execution.control.check()?;
        // ── Build LLM request ───────────────────────────────────────
        let tool_schemas = build_tool_schemas(tools);
        let before = messages.len();
        let request_messages = project_messages(messages, &guides, config.max_context_tokens, &tool_schemas);
        if messages.len() < before {
            on_event(AgentTraceEvent::ContextTrimmed {
                evicted_count: (before - messages.len()) as u32,
                remaining_count: messages.len() as u32,
            });
        }

        let mut parallel_ext = serde_json::Map::new();
        parallel_ext.insert(
            "parallel_tool_calls".to_string(),
            serde_json::Value::Bool(false),
        );

        let mut request = LlmRequest {
            model: model.to_string(),
            messages: request_messages,
            tools: Some(tool_schemas),
            tool_choice: Some(ToolChoice::Auto),
            extensions: Some(parallel_ext),
            ..Default::default()
        };

        if let Some(ref defaults) = config.request_defaults {
            apply_request_defaults(&mut request, defaults);
        }

        let turn_result = execution.invoke(invoker, request, &deferred, on_event).await?;
        let turns = execution.turns;
        let invocations = &execution.invocations;
        let control = &execution.control;

        // ── Execute pending tool calls ──────────────────────────────
        if !turn_result.tool_calls.is_empty() {
            let tool_call_requests: Vec<llm_client::ToolCallRequest> = turn_result
                .tool_calls
                .iter()
                .map(|tc| llm_client::ToolCallRequest {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    arguments: serde_json::from_str(&tc.arguments_raw)
                        .unwrap_or_else(|_| serde_json::json!({"_raw": tc.arguments_raw})),
                })
                .collect();
            let assistant_msg = ChatMessage {
                role: "assistant".to_string(),
                content: None,
                tool_calls: Some(tool_call_requests),
                ..Default::default()
            };
            let mut observed = config.max_no_progress_turns.map(|_| DefaultHasher::new());
            let mut progressed = false;
            let request_index = messages.len();
            messages.push(assistant_msg);

            for (position, tc) in turn_result.tool_calls.iter().enumerate() {
                control.check()?;
                if execution.tool_limit_reached() {
                    return Err(EngineError::ToolCallLimit {
                        count: execution.tool_calls,
                    });
                }

                let tool_start = std::time::Instant::now();
                let mut prepared = None;
                let mut interaction = None;
                if let Some(tool) = tools.get(&tc.name) {
                    let request = &mut messages[request_index].tool_calls.as_mut()
                        .expect("assistant tool requests")[position];
                    let ctx = if tool.kind == ToolKind::Interaction {
                        let pending = Arc::new(std::sync::OnceLock::new());
                        let captured = context.for_interaction(pending.clone());
                        interaction = Some(pending);
                        captured
                    } else {
                        context.clone()
                    };
                    let check = tools.prepare(tool, request.arguments.clone(), ctx);
                    let call = match control.wait(check, false).await? {
                        Ok(call) => call,
                        Err(reason) => {
                            let err = EngineError::ToolDenied { name: tc.name.clone(), reason };
                            return Err(err);
                        }
                    };
                    if deferred.contains(&tc.name) {
                        request.arguments = call.arguments().clone();
                        control.check()?;
                        on_event(AgentTraceEvent::ToolCallStarted {
                            index: tc.index,
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            arguments: serde_json::Value::Null,
                        });
                        control.check()?;
                        on_event(AgentTraceEvent::ToolCallArgsDelta {
                            index: tc.index,
                            id: tc.id.clone(),
                            delta: request.arguments.to_string(),
                        });
                        control.check()?;
                        on_event(AgentTraceEvent::ToolCallArgsCompleted {
                            index: tc.index,
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            arguments: request.arguments.clone(),
                        });
                    }
                    prepared = Some((tool, call));
                }

                control.check()?;
                if let Some((_, call)) = prepared.as_ref()
                    .filter(|(tool, _)| tool.kind == ToolKind::Frontend)
                {
                    // A frontend tool ends this server-side turn even though its
                    // result will be supplied by the AG-UI client. Close the turn
                    // before closing the run so protocol consumers never observe
                    // RUN_FINISHED with an active STEP_STARTED lifecycle.
                    on_event(AgentTraceEvent::TurnCompleted {
                        turn: turns,
                        finish_reason: turn_result.finish_reason.clone(),
                    });
                    on_event(AgentTraceEvent::Completed {
                        text: if accumulated_text.is_empty() {
                            None
                        } else {
                            Some(accumulated_text.clone())
                        },
                        usage: invocations.usage(),
                    });
                    return Ok(EngineResult {
                        text: if accumulated_text.is_empty() {
                            None
                        } else {
                            Some(accumulated_text)
                        },
                        usage: invocations.usage(),
                        invocations: invocations.clone(),
                        turns_used: turns,
                        tool_calls_made: execution.tool_calls + 1,
                        suspension: None,
                        stop_signal: Some(serde_json::json!({
                            "__client_tool_pending": true,
                            "toolCallId": tc.id,
                            "toolName": tc.name,
                            "arguments": call.arguments(),
                        })),
                    });
                }

                let tool_result = match prepared {
                    Some((tool, call)) => {
                        let cooperative = matches!(tool.executor, ToolExecutor::WithContext(_));
                        control.wait(call.execute(), cooperative).await?
                    }
                    None => Err(format!("Unknown tool: {}", tc.name)),
                };
                let duration_ms = tool_start.elapsed().as_millis() as u64;

                if let Some(pending) = interaction {
                    let request = pending.get().filter(|request| {
                        tool_result.is_ok()
                            && !request.interaction_id.trim().is_empty()
                            && !request.question.trim().is_empty()
                            && request.continuation_id.as_deref().is_some_and(|id| !id.is_empty())
                    });
                    let Some(request) = request else {
                        return Err(EngineError::InvalidInteraction);
                    };
                    // Discard all other proposals in this response. A resume
                    // starts a fresh, authorized turn with the human answer.
                    messages[request_index].tool_calls.as_mut()
                        .expect("assistant tool requests").truncate(position + 1);
                    let wait = crate::interaction::InteractionWait {
                        request: request.clone(),
                        tool_call_id: tc.id.clone(),
                    };
                    let pending_result = serde_json::json!({
                        "interaction_id": request.interaction_id,
                        "status": "interaction_pending",
                    });
                    messages.push(ChatMessage {
                        role: "tool".into(),
                        tool_call_id: Some(tc.id.clone()),
                        content: Some(pending_result.to_string()),
                        ..Default::default()
                    });
                    on_event(AgentTraceEvent::InteractionRequested { request: request.clone() });
                    on_event(AgentTraceEvent::ToolCallCompleted {
                        index: tc.index,
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        result: pending_result,
                        duration_ms,
                        success: true,
                    });
                    on_event(AgentTraceEvent::TurnCompleted {
                        turn: turns,
                        finish_reason: Some("input_required".into()),
                    });
                    control.check()?;
                    on_event(AgentTraceEvent::Suspended {
                        wait: wait.clone(),
                        usage: invocations.usage(),
                    });
                    return Ok(EngineResult {
                        text: None,
                        usage: invocations.usage(),
                        invocations: invocations.clone(),
                        turns_used: turns,
                        tool_calls_made: execution.tool_calls + 1,
                        stop_signal: None,
                        suspension: Some(wait),
                    });
                }

                if let Some(digest) = &mut observed {
                    // Ignore provider IDs and timing. Hash the post-gate arguments
                    // and complete observation without retaining another copy.
                    let call = &messages[request_index].tool_calls.as_ref().expect("tool calls")[position];
                    call.name.hash(digest);
                    call.arguments.hash(digest);
                    tool_result.as_ref().map(|value| &value.output).hash(digest);
                }
                match tool_result {
                    Ok(out) => {
                        consecutive_errors = 0;
                        progressed = true;
                        // Stop signal: sentinel tool (e.g. checkpoint_task) requested loop exit
                        if out.output.get("__engine_stop").and_then(|v| v.as_bool()) == Some(true) {
                            on_event(AgentTraceEvent::ToolCallCompleted {
                                index: tc.index,
                                id: tc.id.clone(),
                                name: tc.name.clone(),
                                result: out.output.clone(),
                                duration_ms,
                                success: true,
                            });
                            return Ok(EngineResult {
                                text: if accumulated_text.is_empty() {
                                    None
                                } else {
                                    Some(accumulated_text)
                                },
                                usage: invocations.usage(),
                                invocations: invocations.clone(),
                                turns_used: turns,
                                tool_calls_made: execution.tool_calls + 1,
                                suspension: None,
                                stop_signal: Some(out.output),
                            });
                        }

                        let injected_parts = multimodal_parts_from_tool_output(&out.output);
                        let out_for_tool_result = strip_llm_content_markers(out.output.clone());
                        let out_str = serde_json::to_string(&out_for_tool_result)
                            .unwrap_or_else(|_| out.output.to_string());

                        on_event(AgentTraceEvent::ToolCallCompleted {
                            index: tc.index,
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            result: out_for_tool_result,
                            duration_ms,
                            success: true,
                        });

                        let tool_result_msg = ChatMessage {
                            role: "tool".to_string(),
                            content: Some(out_str),
                            tool_call_id: Some(tc.id.clone()),
                            ..Default::default()
                        };
                        messages.push(tool_result_msg);

                        if let Some((content, content_parts)) = injected_parts {
                            messages.push(ChatMessage {
                                role: "user".to_string(),
                                content,
                                content_parts: Some(content_parts),
                                ..Default::default()
                            });
                        }

                        execution.tool_calls += 1;
                    }
                    Err(err) => {
                        let parsed_error = serde_json::from_str::<serde_json::Value>(&err)
                            .unwrap_or_else(|_| serde_json::json!({ "message": err }));
                        on_event(AgentTraceEvent::ToolCallCompleted {
                            index: tc.index,
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            result: serde_json::json!({"error": parsed_error}),
                            duration_ms,
                            success: false,
                        });

                        consecutive_errors += 1;
                        if config.max_failed_tool_calls.is_some_and(|n| consecutive_errors >= n) {
                            // A rejected proposal is not context for the next invocation.
                            messages.truncate(request_index);
                            return Err(EngineError::ToolFailureLimit { count: consecutive_errors });
                        }
                        let error_result_msg = ChatMessage {
                            role: "tool".to_string(),
                            content: Some(serde_json::json!({"error": parsed_error}).to_string()),
                            tool_call_id: Some(tc.id.clone()),
                            ..Default::default()
                        };
                        messages.push(error_result_msg);

                        execution.tool_calls += 1;
                    }
                }
            }
            on_event(AgentTraceEvent::TurnCompleted {
                turn: turns,
                finish_reason: turn_result.finish_reason.clone(),
            });
            if let (Some(digest), Some(limit)) = (observed, config.max_no_progress_turns) {
                let key = digest.finish();
                if !progressed || previous == Some(key) {
                    stalled += 1;
                    if stalled >= limit { return Err(EngineError::NoProgress { turns: stalled }); }
                } else {
                    stalled = 0;
                }
                previous = Some(key);
            }
            continue;
        }

        // ── No tool calls → text response, we're done ───────────────
        if !turn_result.content.is_empty() {
            accumulated_text.push_str(&turn_result.content);
        }

        on_event(AgentTraceEvent::TurnCompleted {
            turn: turns,
            finish_reason: turn_result.finish_reason.clone(),
        });

        on_event(AgentTraceEvent::Completed {
            text: if accumulated_text.is_empty() {
                None
            } else {
                Some(accumulated_text.clone())
            },
            usage: invocations.usage(),
        });

        return Ok(EngineResult {
            text: if accumulated_text.is_empty() {
                None
            } else {
                Some(accumulated_text)
            },
            usage: invocations.usage(),
            invocations: invocations.clone(),
            turns_used: turns,
            tool_calls_made: execution.tool_calls,
            suspension: None,
            stop_signal: None,
        });
    }
}

// =========================================================================
// Internal helpers
// =========================================================================

fn build_tool_schemas(tools: &ToolRegistry) -> Vec<ToolSchema> {
    tools.list().into_iter().map(|t| t.llm_schema()).collect()
}

// ── Context-window management ───────────────────────────────────────────

/// Include guides in this request's context budget without writing them
/// into history. Count the retained suffix once and clone only what fits.
fn project_messages(
    messages: &mut Vec<ChatMessage>,
    guides: &str,
    max_tokens: Option<u32>,
    tool_schemas: &[ToolSchema],
) -> Vec<ChatMessage> {
    let mut request = Vec::new();
    if let Some(base) = messages.first().filter(|m| m.role == "system") {
        request.push(base.clone());
    }
    let history_start = request.len();
    if !guides.is_empty() {
        crate::agent::skill::inject_system_supplement(&mut request, guides);
    }

    if let Some(limit) = max_tokens {
        let mut remaining = limit
            .saturating_sub(estimate_tools_tokens_schemas(tool_schemas))
            .saturating_sub(request.first().map_or(0, chat_message_as_value_tokens))
            .saturating_sub(3);
        let mut keep_from = messages.len();
        for message in messages[history_start..].iter().rev() {
            let Some(left) = remaining.checked_sub(chat_message_as_value_tokens(message)) else {
                break;
            };
            remaining = left;
            keep_from -= 1;
        }
        // This estimate may evict older turns, never the active request or
        // its tool exchanges. The request owner enforces the real input
        // window and can report an oversized goal before spending anything.
        if let Some(goal) = messages.iter().rposition(|message| message.role == "user") {
            keep_from = keep_from.min(goal);
        }
        if keep_from > history_start {
            debug!("context_trim: evicted {} messages", keep_from - history_start);
            messages.drain(history_start..keep_from);
        }
    }
    request.extend_from_slice(&messages[history_start..]);
    request
}

fn chat_message_as_value_tokens(msg: &ChatMessage) -> u32 {
    serde_json::to_value(msg)
        .ok()
        .as_ref()
        .map(estimate_msg_tokens)
        .unwrap_or(4)
}

fn estimate_msg_tokens(msg: &serde_json::Value) -> u32 {
    let overhead: u32 = 4;
    let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let content_tokens = (content.len() as f64 / 4.0).ceil() as u32;
    let mut tokens = overhead + content_tokens;
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        for tc in tcs {
            tokens += 3;
            if let Some(f) = tc.get("function") {
                let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = f.get("arguments").and_then(|v| v.as_str()).unwrap_or("");
                tokens += (name.len() as f64 / 4.0).ceil() as u32;
                tokens += (args.len() as f64 / 4.0).ceil() as u32;
            }
        }
    }
    tokens
}

fn estimate_tools_tokens_schemas(tools: &[ToolSchema]) -> u32 {
    if tools.is_empty() {
        return 0;
    }
    let mut tokens: u32 = 10;
    for tool in tools {
        let s = serde_json::to_string(tool).unwrap_or_default();
        tokens += (s.len() as f64 / 4.0).ceil() as u32;
    }
    tokens
}

fn multimodal_parts_from_tool_output(
    output: &serde_json::Value,
) -> Option<(Option<String>, Vec<ChatContentPart>)> {
    let object = output.as_object()?;
    let parts_value = object.get("__llm_content_parts")?;
    let parts = serde_json::from_value::<Vec<ChatContentPart>>(parts_value.clone()).ok()?;
    if parts.is_empty() {
        return None;
    }
    let content = object
        .get("__llm_content_text")
        .and_then(|value| value.as_str())
        .map(ToOwned::to_owned);
    Some((content, parts))
}

fn strip_llm_content_markers(mut output: serde_json::Value) -> serde_json::Value {
    if let Some(object) = output.as_object_mut() {
        object.remove("__llm_content_parts");
        object.remove("__llm_content_text");
    }
    output
}

// ── Request defaults ────────────────────────────────────────────────────

fn merge_ext_maps(
    a: Option<serde_json::Map<String, serde_json::Value>>,
    b: Option<serde_json::Map<String, serde_json::Value>>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    match (a, b) {
        (None, None) => None,
        (Some(m), None) | (None, Some(m)) => Some(m),
        (Some(mut m1), Some(m2)) => {
            for (k, v) in m2 {
                m1.insert(k, v);
            }
            Some(m1)
        }
    }
}

pub(crate) fn apply_request_defaults(request: &mut LlmRequest, defaults: &LlmRequestDefaults) {
    if let Some(ref model_cfg) = defaults.model_config {
        let prep_input = LlmRequest {
            invocation_id: None,
            model: request.model.clone(),
            messages: vec![],
            tools: None,
            tool_choice: None,
            temperature: defaults.temperature.or(request.temperature),
            max_tokens: defaults.max_tokens.or(request.max_tokens),
            extensions: merge_ext_maps(request.extensions.clone(), defaults.extensions.clone()),
        };

        let mutators: Vec<Box<dyn llm_client::prepare::RequestMutator>> = vec![
            Box::new(llm_client::prepare::Gpt5Mutator),
            Box::new(llm_client::prepare::QwenVllmExtras),
        ];
        let validators: Vec<Box<dyn llm_client::prepare::RequestValidator>> =
            vec![Box::new(llm_client::prepare::ProfileCapabilityValidator)];

        match llm_client::prepare::prepare_request(
            model_cfg,
            prep_input,
            &mutators,
            &validators,
            llm_client::prepare::Policy::Permissive,
        ) {
            Ok(prepared) => {
                if prepared.temperature.is_some() {
                    request.temperature = prepared.temperature;
                }
                if prepared.max_tokens.is_some() {
                    request.max_tokens = prepared.max_tokens;
                }
                if let Some(ext) = prepared.extensions {
                    let mut m = request.extensions.clone().unwrap_or_default();
                    for (k, v) in ext {
                        m.insert(k, v);
                    }
                    request.extensions = Some(m);
                }
            }
            Err(e) => {
                log::warn!("prepare_request failed, applying raw defaults: {}", e);
                merge_raw_defaults(request, defaults);
            }
        }
    } else {
        merge_raw_defaults(request, defaults);
    }
}

fn merge_raw_defaults(req: &mut LlmRequest, defaults: &LlmRequestDefaults) {
    if let Some(t) = defaults.temperature {
        req.temperature = Some(t);
    }
    if let Some(mt) = defaults.max_tokens {
        req.max_tokens = Some(mt);
    }
    if let Some(ref ext) = defaults.extensions {
        let mut m = req.extensions.take().unwrap_or_default();
        for (k, v) in ext {
            m.insert(k.clone(), v.clone());
        }
        req.extensions = Some(m);
    }
}

#[test]
fn test_project_messages_counts_guide_without_persisting_it_after_trimming() {
    let message = |role: &str, content: &str| ChatMessage {
        role: role.into(), content: Some(content.into()), ..Default::default()
    };
    for base in [None, Some("base")] {
        let mut messages: Vec<_> = base.map(|s| message("system", s)).into_iter().collect();
        messages.extend([message("assistant", "older"), message("user", "new")]);

        // Both history entries fit without the guide. Only the newest fits with it.
        let projected = project_messages(&mut messages, "\nread before edit", Some(19), &[]);
        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0].role, "system");
        assert_eq!(projected[1].content.as_deref(), Some("new"));
        let checkpoint = project_messages(&mut messages, "", None, &[]);
        assert_eq!(checkpoint.len(), 1 + usize::from(base.is_some()));
        assert_eq!(checkpoint.last().unwrap().content.as_deref(), Some("new"));
        if let Some(base) = base {
            assert_eq!(checkpoint[0].content.as_deref(), Some(base));
        }
    }
}

#[test]
fn test_estimated_window_too_small_keeps_goal_and_following_tool_exchange() {
    let mut messages: Vec<_> = ["system", "user", "assistant", "user", "assistant", "tool"]
        .into_iter().enumerate()
        .map(|(i, role)| ChatMessage {
            role: role.into(), content: Some(i.to_string()), ..Default::default()
        }).collect();
    let projected = project_messages(&mut messages, "", Some(1), &[]);
    for rows in [&messages, &projected] {
        assert_eq!(rows.iter().filter_map(|m| m.content.as_deref()).collect::<Vec<_>>(),
                   ["0", "3", "4", "5"]);
    }
}
