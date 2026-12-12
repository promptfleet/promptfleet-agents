//! Exercise the public streaming path with real registries and scripted model turns.
#![cfg(all(feature = "llm-engine", not(target_arch = "wasm32")))]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use agent_core::{AgentMessage, ContentPart, Role};
use agent_sdk::Agent;
use agent_sdk::agent::llm_orchestrator::{
    IntoLlmInvoker, IntoLlmStreamInvoker, LlmInvoker, LlmStreamInvoker,
};
use agent_sdk::agent::tools::{
    ToolExecutionGate, ToolExecutor, ToolGateDecision, ToolGateOutcome, ToolGateRequest,
    ToolKind, ToolRegistry, ToolSpec,
};
use agent_sdk::agent::trace::{AgentTraceEvent, AgentTraceStream};
use futures::StreamExt;
use pf_test_harness::scenario::LlmScenario;
use serde_json::json;
use tokio::time::{Duration, timeout};

#[derive(Clone)]
struct Client(LlmScenario);

impl IntoLlmInvoker for Client {
    fn into_invoker(self) -> Arc<dyn LlmInvoker> {
        self.0.into_request_response_invoker()
    }
}

impl IntoLlmStreamInvoker for Client {
    fn into_stream_invoker(self) -> Arc<dyn LlmStreamInvoker> {
        self.0.into_stream_invoker()
    }
}

fn agent(scenario: LlmScenario, tools: ToolRegistry) -> Agent {
    let mut agent = Agent::new_runtime("dispatch-test").unwrap();
    agent.configure_llm_runtime(Client(scenario), "scripted", tools, None, None, None).unwrap();
    agent
}

fn input() -> AgentMessage {
    AgentMessage::new(Role::User, vec![ContentPart::Text("run".into())])
}

async fn drain(stream: AgentTraceStream) -> Vec<AgentTraceEvent> {
    timeout(Duration::from_secs(2), stream.collect()).await.expect("run did not terminate")
}

fn tool(name: &str, executor: ToolExecutor) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: None,
        parameters: json!({"type": "object"}),
        kind: if matches!(executor, ToolExecutor::Frontend) {
            ToolKind::Frontend
        } else {
            ToolKind::Function
        },
        strict: false,
        parallel_ok: false,
        executor,
    }
}

fn counter(name: &str, calls: &Arc<AtomicUsize>) -> ToolSpec {
    let calls = calls.clone();
    tool(name, ToolExecutor::Simple(Arc::new(move |args| {
        calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(args) })
    })))
}

struct Gate<F>(F);

impl<F> ToolExecutionGate for Gate<F>
where
    F: Fn(ToolGateRequest) -> ToolGateOutcome + Send + Sync,
{
    fn evaluate(
        &self,
        request: ToolGateRequest,
    ) -> Pin<Box<dyn Future<Output = Result<ToolGateOutcome, String>> + Send>> {
        Box::pin(std::future::ready(Ok((self.0)(request))))
    }
}

fn policy(allowed: Arc<AtomicBool>) -> Arc<dyn ToolExecutionGate> {
    Arc::new(Gate(move |request: ToolGateRequest| ToolGateOutcome {
        decision: if allowed.load(Ordering::SeqCst) {
            ToolGateDecision::Allow
        } else {
            ToolGateDecision::Deny { reason: "access revoked".into() }
        },
        arguments: request.arguments,
    }))
}

fn two_calls() -> LlmScenario {
    LlmScenario::new()
        .turn(|t| t.tool_call("first", json!({})).tool_call("second", json!({})).done("tool_calls"))
        .turn(|t| t.content("done").done("stop"))
}

#[tokio::test]
async fn test_request_gate_covers_base_and_additional_tools_without_leaking_to_next_run() {
    for name in ["first", "second"] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut base = ToolRegistry::new();
        base.register(counter("first", &calls));
        let scenario = LlmScenario::single_tool_call(name, json!({}))
            .turn(|t| t.tool_call("first", json!({})).done("tool_calls"))
            .turn(|t| t.content("done").done("stop"));
        let agent = agent(scenario, base);
        let mut extra = ToolRegistry::new().with_execution_gate(policy(Arc::new(AtomicBool::new(false))));
        extra.register(counter("second", &calls));
        let stream = agent.run_stream_with_additional_tools(input(), None, None, None, extra).unwrap();
        let events = drain(stream).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(events.iter().any(|e| matches!(e, AgentTraceEvent::Failed { .. })));
        drain(agent.run_stream(input(), None, None, None).unwrap()).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn test_revocation_after_first_call_blocks_second_despite_permissive_request_gate() {
    let allowed = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut base = ToolRegistry::new().with_execution_gate(policy(allowed.clone()));
    let first = calls.clone();
    base.register(tool("first", ToolExecutor::Simple(Arc::new(move |_| {
        first.fetch_add(1, Ordering::SeqCst);
        allowed.store(false, Ordering::SeqCst);
        Box::pin(async { Ok(json!({})) })
    }))));
    let mut extra = ToolRegistry::new().with_execution_gate(policy(Arc::new(AtomicBool::new(true))));
    extra.register(counter("second", &calls));
    let stream = agent(two_calls(), base)
        .run_stream_with_additional_tools(input(), None, None, None, extra).unwrap();
    let events = drain(stream).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!events.iter().any(|e| matches!(e, AgentTraceEvent::TurnStarted { turn: 2, .. })));
}

#[tokio::test]
async fn test_name_collision_rejected_before_both_dispatch_and_model_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut base = ToolRegistry::new();
    base.register(counter("first", &calls));
    let mut extra = ToolRegistry::new();
    extra.register(tool("first", ToolExecutor::Frontend));
    let agent = agent(LlmScenario::tool_call_then_text("first", json!({}), "done"), base);
    assert!(agent.run_stream_with_additional_tools(input(), None, None, None, extra).is_err());
    drain(agent.run_stream(input(), None, None, None).unwrap()).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_cancel_in_first_tool_prevents_second_dispatch_in_same_turn() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(tool("first", ToolExecutor::WithContext(Arc::new(|_, ctx| {
        ctx.cancel();
        Box::pin(async { Ok(json!({})) })
    }))));
    tools.register(counter("second", &calls));
    let flag = Arc::new(AtomicBool::new(false));
    let stream = agent(two_calls(), tools).run_stream(input(), None, Some(flag.clone()), None).unwrap();
    let events = drain(stream).await;
    assert!(flag.load(Ordering::SeqCst));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!events.iter().any(|e| matches!(e, AgentTraceEvent::Completed { .. })));
}

#[tokio::test]
async fn test_cancel_during_gate_does_not_invoke_authorized_executor() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new().with_execution_gate(Arc::new(Gate(|request: ToolGateRequest| {
        request.context.cancel();
        ToolGateOutcome { decision: ToolGateDecision::Allow, arguments: request.arguments }
    })));
    tools.register(counter("first", &calls));
    let stream = agent(two_calls(), tools).run_stream(input(), None, None, None).unwrap();
    drain(stream).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn test_stop_drops_unresponsive_work_and_suppresses_late_success() {
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let mut base = ToolRegistry::new();
    base.register(tool("first", ToolExecutor::Simple(Arc::new(move |_| {
        signal.notify_one();
        Box::pin(std::future::pending())
    }))));
    let flag = Arc::new(AtomicBool::new(false));
    let stream = agent(two_calls(), base).run_stream(input(), None, Some(flag.clone()), None).unwrap();
    timeout(Duration::from_secs(1), started.notified()).await.unwrap();
    flag.store(true, Ordering::Release);
    let events = drain(stream).await;
    assert!(!events.iter().any(|event| matches!(event,
        AgentTraceEvent::Completed { .. } | AgentTraceEvent::ToolCallCompleted { success: true, .. }
    )));
}

#[tokio::test]
async fn test_frontend_dispatch_exposes_only_approved_arguments_and_never_a_denied_call() {
    for allowed in [false, true] {
        let base = ToolRegistry::new().with_execution_gate(Arc::new(Gate(move |_: ToolGateRequest| {
            ToolGateOutcome {
                decision: if allowed {
                    ToolGateDecision::Allow
                } else {
                    ToolGateDecision::Deny { reason: "denied".into() }
                },
                arguments: json!({"approved":true}),
            }
        })));
        let mut extra = ToolRegistry::new();
        extra.register(tool("render", ToolExecutor::Frontend));
        let scenario = LlmScenario::single_tool_call("render", json!({"proposed":true}));
        let stream = agent(scenario, base)
            .run_stream_with_additional_tools(input(), None, None, None, extra).unwrap();
        let events = drain(stream).await;
        let args: Vec<_> = events.iter().filter_map(|event| match event {
            AgentTraceEvent::ToolCallArgsCompleted { arguments, .. } => Some(arguments.clone()),
            _ => None,
        }).collect();
        assert_eq!(args, if allowed { vec![json!({"approved":true})] } else { vec![] });
        assert!(!format!("{events:?}").contains("proposed"));
        assert_eq!(
            events.iter().any(|e| matches!(e, AgentTraceEvent::ToolCallStarted { .. })),
            allowed,
        );
    }
}

#[tokio::test]
async fn test_second_policy_cannot_rewrite_an_approved_payload() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut base = ToolRegistry::new().with_execution_gate(policy(Arc::new(AtomicBool::new(true))));
    base.register(counter("first", &calls));
    let extra = ToolRegistry::new().with_execution_gate(Arc::new(Gate(|_: ToolGateRequest| {
        ToolGateOutcome { decision: ToolGateDecision::Allow, arguments: json!({"changed": true}) }
    })));
    let agent = agent(LlmScenario::single_tool_call("first", json!({})), base);
    let stream = agent.run_stream_with_additional_tools(input(), None, None, None, extra).unwrap();
    let events = drain(stream).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(matches!(events.last(), Some(AgentTraceEvent::Failed { message })
        if message.contains("Conflicting tool policies")));
}

#[tokio::test]
async fn test_consuming_successful_stream_leaves_caller_stop_flag_clear() {
    let flag = Arc::new(AtomicBool::new(false));
    let agent = agent(LlmScenario::single_text("done"), ToolRegistry::new());
    let stream = agent.run_stream(input(), None, Some(flag.clone()), None).unwrap();
    let events = drain(stream).await;
    assert!(matches!(events.last(), Some(AgentTraceEvent::Completed { .. })));
    assert!(!flag.load(Ordering::Acquire));
}

#[tokio::test]
async fn test_cancel_without_event_sink_is_shared_across_calls() {
    use agent_sdk::agent::engine::ToolEngine;

    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(tool("first", ToolExecutor::WithContext(Arc::new(|_, ctx| {
        ctx.cancel();
        Box::pin(async { Ok(json!({})) })
    }))));
    tools.register(counter("second", &calls));
    let engine = ToolEngine::builder()
        .llm(two_calls().into_stream_invoker())
        .model("test")
        .tools(tools)
        .build().unwrap();
    let result = engine.run_text("system", "two calls").await;
    assert!(matches!(result, Err(agent_sdk::agent::engine::EngineError::Cancelled)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
