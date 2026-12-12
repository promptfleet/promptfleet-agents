use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_core::{AgentMessage, ContentPart, Role};
use agent_sdk::Agent;
use agent_sdk::agent::llm_orchestrator::{
    IntoLlmInvoker, IntoLlmStreamInvoker, LlmInvoker, LlmStreamInvoker,
};
use agent_sdk::agent::tools::{ToolExecutor, ToolKind, ToolRegistry, ToolSpec};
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

pub fn agent(scenario: LlmScenario, tools: ToolRegistry) -> Agent {
    let mut agent = Agent::new_runtime("dispatch-test").unwrap();
    agent.configure_llm_runtime(Client(scenario), "scripted", tools, None, None, None).unwrap();
    agent
}

pub fn input() -> AgentMessage {
    AgentMessage::new(Role::User, vec![ContentPart::Text("run".into())])
}

pub async fn drain(stream: AgentTraceStream) -> Vec<AgentTraceEvent> {
    timeout(Duration::from_secs(2), stream.collect()).await.expect("run did not terminate")
}

pub fn tool(name: &str, executor: ToolExecutor) -> ToolSpec {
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

pub fn counter(name: &str, calls: &Arc<AtomicUsize>) -> ToolSpec {
    let calls = calls.clone();
    tool(name, ToolExecutor::Simple(Arc::new(move |args| {
        calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(args) })
    })))
}
