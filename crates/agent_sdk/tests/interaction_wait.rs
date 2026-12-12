//! A typed interruption ends a single assignment, including parallel tool proposals.
#![cfg(all(feature = "llm-engine", not(target_arch = "wasm32")))]

#[path = "support/scripted.rs"]
mod scripted;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_sdk::agent::interaction_tools::make_interaction_tools;
use agent_sdk::agent::tools::ToolRegistry;
use agent_sdk::agent::trace::AgentTraceEvent;
use agent_sdk::interaction::{
    InteractionKind, InteractionResponse, InteractionWait, PendingInteraction, ReplyError, Resolution,
};
use pf_test_harness::scenario::LlmScenario;
use serde_json::json;

use scripted::{agent, counter, drain, input};

async fn request(name: &str, same_turn: bool) -> Vec<AgentTraceEvent> {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    for spec in make_interaction_tools() {
        tools.register(spec);
    }
    tools.register(counter("send", &calls));
    let scenario = LlmScenario::new()
        .turn(|t| {
            let t = t.tool_call(name, json!({"question":"Proceed?", "confirmed":true}));
            if same_turn {
                t.tool_call("send", json!({})).done("tool_calls")
            } else {
                t.done("tool_calls")
            }
        })
        .turn(|t| t.tool_call("send", json!({})).done("tool_calls"))
        .turn(|t| t.content("approved").done("stop"));
    let stream = agent(scenario, tools).run_stream(input(), None, None, None).unwrap();
    let events = drain(stream).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!events.iter().any(|e| matches!(e, AgentTraceEvent::TurnStarted { turn: 2, .. })));
    assert!(!events.iter().any(|e| matches!(e, AgentTraceEvent::ToolCallStarted { name, .. }
        if name == "send")));
    assert!(!events.iter().any(|e| matches!(e, AgentTraceEvent::Completed { .. })));
    assert!(matches!(events.last(), Some(AgentTraceEvent::Suspended { .. })));
    events
}

#[tokio::test]
async fn test_approval_request_blocks_a_second_call_in_the_same_response() {
    request("ask_confirmation", true).await;
}

#[tokio::test]
async fn test_question_stops_before_next_model_turn() {
    request("ask_question", false).await;
}

async fn confirmation() -> (InteractionWait, InteractionResponse) {
    let events = request("ask_confirmation", true).await;
    let Some(AgentTraceEvent::Suspended { wait, .. }) = events.last() else { unreachable!() };
    assert_eq!(wait.request.kind, InteractionKind::Confirmation);
    let response = InteractionResponse {
        interaction_id: wait.request.interaction_id.clone(),
        selected_option_id: Some("yes".into()),
        free_text: None,
        confirmed: Some(true),
        cancelled: false,
        metadata: None,
    };
    (wait.clone(), response)
}

#[tokio::test]
async fn test_only_matching_explicit_decision_can_resume_once() {
    let (wait, answer) = confirmation().await;
    let continuation = wait.request.continuation_id.clone().unwrap();
    let mut pending = PendingInteraction::new(wait, 100).unwrap();
    assert!(matches!(pending.resolve("stale", answer.clone(), 42), Err(ReplyError::Mismatch)));
    for invalid in [
        InteractionResponse {
            confirmed: None, selected_option_id: None, free_text: Some("yes".into()),
            ..answer.clone()
        },
        InteractionResponse { confirmed: Some(false), ..answer.clone() },
        InteractionResponse { metadata: Some(json!({"grant": "all"})), ..answer.clone() },
    ] {
        assert!(matches!(pending.resolve(&continuation, invalid, 42), Err(ReplyError::Invalid)));
    }
    let Resolution::Continue(input) = pending.resolve(&continuation, answer.clone(), 42).unwrap()
        else { panic!("expected resume") };
    assert!(matches!(pending.resolve(&continuation, answer, 43), Err(ReplyError::Closed)));

    let agent = agent(LlmScenario::single_text("Reviewed"), ToolRegistry::new());
    let events = drain(agent.run_stream(input.into_message(), None, None, None).unwrap()).await;
    assert!(matches!(events.last(), Some(AgentTraceEvent::Completed { text: Some(text), .. })
        if text == "Reviewed"));
}

#[tokio::test]
async fn test_denial_expiry_and_stop_close_pending_decision() {
    for case in ["denied", "expired", "cancelled"] {
        let (wait, answer) = confirmation().await;
        let key = wait.request.continuation_id.clone().unwrap();
        let mut pending = PendingInteraction::new(wait, 100).unwrap();
        match case {
            "denied" => {
                let no = InteractionResponse {
                    confirmed: Some(false), selected_option_id: Some("no".into()), ..answer.clone()
                };
                assert!(matches!(pending.resolve(&key, no, 99), Ok(Resolution::Denied)));
            }
            "expired" => {
                assert!(matches!(pending.resolve(&key, answer.clone(), 100), Ok(Resolution::Expired)));
            }
            _ => assert!(matches!(pending.cancel(), Ok(Resolution::Cancelled))),
        }
        assert!(matches!(pending.resolve(&key, answer, 101), Err(ReplyError::Closed)));
    }
}

#[tokio::test]
async fn test_plain_answer_can_resume_question_without_claiming_approval() {
    let events = request("ask_question", false).await;
    let Some(AgentTraceEvent::Suspended { wait, .. }) = events.last() else { unreachable!() };
    let key = wait.request.continuation_id.as_deref().unwrap();
    let mut pending = PendingInteraction::new(wait.clone(), 50).unwrap();
    let mut response = InteractionResponse {
        interaction_id: wait.request.interaction_id.clone(),
        free_text: Some("Tomorrow".into()),
        selected_option_id: None,
        confirmed: Some(true),
        cancelled: false,
        metadata: None,
    };
    assert!(matches!(pending.resolve(key, response.clone(), 1), Err(ReplyError::Invalid)));
    response.confirmed = None;
    assert!(matches!(pending.resolve(key, response, 1), Ok(Resolution::Continue(_))));
}

#[cfg(feature = "event-stream")]
#[tokio::test]
async fn test_real_suspend_yields_one_ag_ui_interrupt_with_only_the_requested_tool() {
    use agent_sdk::streaming::{
        AgUiDriverConfig, AgUiStreamDriver, AgentIoEvent, IoEventContext, RunFinishedOutcome,
    };
    use futures::StreamExt;
    let events = request("ask_confirmation", true).await;
    let stream = AgUiStreamDriver::new(AgUiDriverConfig {
        ctx: IoEventContext { thread_id: "t".into(), run_id: "r".into(), message_id: "m".into() },
        cancel_flag: None,
        enrichers: Vec::new(),
        initial_state: json!({}),
        initial_messages: Vec::new(),
    }).drive(futures::stream::iter(events));
    let wire = stream.collect::<Vec<_>>().await;
    assert_eq!(wire.iter().filter(|e| e.wire_type() == "RUN_FINISHED").count(), 1);
    assert!(matches!(wire.last(), Some(AgentIoEvent::RunFinished {
        outcome: Some(RunFinishedOutcome::Interrupt { interrupts }), ..
    }) if interrupts.len() == 1));
    let snapshot = wire.iter().find_map(|e| match e {
        AgentIoEvent::MessagesSnapshot { messages } => Some(messages),
        _ => None,
    }).unwrap();
    assert_eq!(snapshot[0]["toolCalls"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot[0]["toolCalls"][0]["function"]["name"], "ask_confirmation");
    assert_eq!(snapshot[1]["content"]["status"], "interaction_pending");
}
