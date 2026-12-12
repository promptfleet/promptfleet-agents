//! Model dispatch identity, missing receipts, replay, time and spend boundaries.
#![cfg(all(feature = "llm-engine", not(target_arch = "wasm32")))]

use agent_sdk::agent::engine::{
    EngineError, InvocationLog, InvocationOutcome, InvocationReceipt, ModelBudget, ToolEngine,
};
use agent_sdk::agent::llm_orchestrator::{LlmStreamFuture, LlmStreamInvoker};
use agent_sdk::agent::tools::{ToolExecutor, ToolKind, ToolRegistry, ToolSpec};
use agent_sdk::agent::trace::AgentTraceEvent;
use futures::StreamExt;
use llm_client::LlmRequest;
use pf_test_harness::scenario::LlmScenario;
use serde_json::json;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, timeout};

type Receipts = Arc<Mutex<Vec<InvocationReceipt>>>;

fn budget(units: u64, receipts: Receipts) -> ModelBudget {
    ModelBudget::new(units, |request| {
        assert!(request.invocation_id.is_some());
        // Upper bounds in abstract host units. The second request has tool context.
        NonZeroU64::new(if request.messages.len() > 2 { 6 } else { 4 })
    }).with_receipts(move |receipt| receipts.lock().unwrap().push(receipt))
}

fn engine(scenario: LlmScenario, allowance: ModelBudget) -> ToolEngine {
    let mut tools = ToolRegistry::new();
    tools.register(ToolSpec {
        name: "check".into(), description: None, parameters: json!({"type":"object"}),
        kind: ToolKind::Function, strict: false, parallel_ok: false,
        executor: ToolExecutor::Simple(Arc::new(|_| Box::pin(async { Ok(json!("read")) }))),
    });
    ToolEngine::builder().model("test").llm(scenario.into_stream_invoker())
        .tools(tools).model_budget(allowance).build().unwrap()
}

fn first_read() -> LlmScenario {
    LlmScenario::new().turn(|t| t.stream_start("response-1", "deployment")
        .tool_call("check", json!({})).done_with_usage(20, 5))
}

#[tokio::test]
async fn test_25_plus_50_and_receipt_replay_count_once_and_reject_conflicts() {
    let reports = Receipts::default();
    let scenario = first_read().turn(|t| t.stream_start("response-2", "deployment")
        .content("answer").done_with_usage(40, 10));
    let events = engine(scenario, budget(10, reports.clone()))
        .run_stream("system", "question").collect::<Vec<_>>().await;
    let Some(AgentTraceEvent::Completed { usage: Some(usage), .. }) = events.last() else {
        panic!("no final usage")
    };
    assert_eq!((usage.prompt_tokens, usage.completion_tokens, usage.total_tokens),
        (Some(60), Some(15), Some(75)));
    let reports = reports.lock().unwrap();
    assert_eq!(reports.len(), 2);
    assert_ne!(reports[0].invocation_id, reports[1].invocation_id);
    assert_eq!(reports[0].total_tokens(), Some(25));
    assert_eq!(reports[1].total_tokens(), Some(50));
    assert_eq!(reports[1].response_id.as_deref(), Some("response-2"));
    assert_eq!(reports[1].response_model.as_deref(), Some("deployment"));
    let mut replay = InvocationLog::default();
    for report in reports.iter().rev() {
        assert!(replay.accept(report.clone()).unwrap());
        assert!(!replay.accept(report.clone()).unwrap());
        assert!(!serde_json::to_string(&events).unwrap().contains(&report.invocation_id));
    }
    let mut conflict = reports[0].clone();
    conflict.usage = None;
    assert!(replay.accept(conflict).is_err());
    assert_eq!(&replay.usage().unwrap(), usage);
}

#[tokio::test]
async fn test_missing_receipt_preserves_observations_and_leaves_total_unknown() {
    for missing_first in [false, true] {
        let scenario = if missing_first {
            LlmScenario::single_tool_call("check", json!({}))
                .turn(|t| t.content("answer").done_with_usage(40, 10))
        } else {
            first_read().turn(|t| t.content("answer").done("stop"))
        };
        let result = engine(scenario, budget(10, Receipts::default()))
            .run_text("system", "question").await.unwrap();
        assert_eq!(result.usage, None);
        assert_eq!(result.invocations.receipts().count(), 2);
        let gaps = result.invocations.unresolved().map(|r| r.turn).collect::<Vec<_>>();
        assert_eq!(gaps, if missing_first { vec![1] } else { vec![2] });
    }
}

#[tokio::test]
async fn test_spend_limit_reserves_before_dispatch_and_denies_an_unknown_ceiling() {
    let reports = Receipts::default();
    let scenario = first_read().turn(|t| t.content("forbidden").done("stop"));
    let result = engine(scenario, budget(9, reports.clone())).run_text("system", "question").await;
    assert!(matches!(result, Err(EngineError::BudgetLimit)));
    assert_eq!(reports.lock().unwrap().len(), 1);
    let unknown = ModelBudget::new(1000, |_| None);
    let events = engine(first_read(), unknown).run_stream("system", "q").collect::<Vec<_>>().await;
    assert!(matches!(events.as_slice(), [AgentTraceEvent::Failed { .. }]));
}

#[tokio::test]
async fn test_stream_error_retains_reported_usage_and_retry_has_distinct_identity() {
    let reports = Receipts::default();
    let scenario = LlmScenario::new().turn(|t| t.stream_start("same", "run")
        .done_with_usage(7, 3).error("late failure"))
        .turn(|t| t.stream_start("same", "run").content("ok").done_with_usage(6, 2));
    let engine = engine(scenario, budget(4, reports.clone()));
    assert!(engine.run_text("system", "question").await.is_err());
    assert!(engine.run_text("system", "question").await.is_ok());
    let reports = reports.lock().unwrap();
    assert_eq!(reports[0].outcome, InvocationOutcome::Failed);
    assert_eq!(reports[0].total_tokens(), Some(10));
    assert_eq!(reports[1].outcome, InvocationOutcome::Returned);
    assert_ne!(reports[0].invocation_id, reports[1].invocation_id);
}

struct Stalled(Arc<Mutex<Option<String>>>);

impl LlmStreamInvoker for Stalled {
    fn request_stream(&self, req: LlmRequest) -> LlmStreamFuture {
        *self.0.lock().unwrap() = req.invocation_id.clone();
        let body = serde_json::to_value(req).unwrap();
        assert!(body.get("invocation_id").is_none());
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn test_timeout_interrupts_pending_model_and_preserves_unresolved_identity() {
    let reports = Receipts::default();
    let id = Arc::default();
    let engine = ToolEngine::builder().model("stalled").llm(Arc::new(Stalled(Arc::clone(&id))))
        .model_budget(budget(4, reports.clone())).timeout_ms(30).build().unwrap();
    let result = timeout(Duration::from_secs(2), engine.run_text("system", "q")).await.unwrap();
    assert!(matches!(result, Err(EngineError::Timeout { .. })));
    let reports = reports.lock().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(Some(&reports[0].invocation_id), id.lock().unwrap().as_ref());
    assert_eq!(reports[0].outcome, InvocationOutcome::TimedOut);
    assert!(reports[0].usage.is_none());
}
