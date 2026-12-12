//! Inspect real provider requests from the SDK, including the first after a resume.
#![cfg(all(feature = "llm-engine", feature = "context-window", not(target_arch = "wasm32")))]

use agent_core::{AgentMessage, ContentPart, ConversationContext, Role};
use agent_sdk::agent::core::ScopedHistory;
use agent_sdk::agent::llm_orchestrator::{
    IntoLlmInvoker, IntoLlmStreamInvoker, LlmInvoker, LlmStreamFuture, LlmStreamInvoker,
};
use agent_sdk::agent::tools::ToolRegistry;
use agent_sdk::agent::trace::AgentTraceEvent;
use agent_sdk::{Agent, AgentConfig, HistoryPolicyConfig, HistoryPolicyMode};
use futures::StreamExt;
use llm_client::{ChatMessage, LlmRequest};
use llm_context_core::memory::{
    LongTermMemory, MemoryAccess, MemoryEntry, MemoryFilters, MemoryFuture, MemoryId,
    MemoryScope, MemoryType, ThreadKey,
};
use pf_test_harness::scenario::LlmScenario;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, timeout};

#[derive(Default)]
struct Store {
    entries: Mutex<Vec<MemoryEntry>>,
    queries: Mutex<Vec<MemoryFilters>>,
    foreign: bool,
    block: bool,
    started: Arc<tokio::sync::Notify>,
}

impl LongTermMemory for Store {
    fn store(&self, entry: MemoryEntry) -> MemoryFuture<()> {
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|e| e.id != entry.id || e.scope != entry.scope);
        entries.push(entry);
        Box::pin(async { Ok(()) })
    }

    fn recall(&self, _: &str, k: usize, filters: MemoryFilters) -> MemoryFuture<Vec<MemoryEntry>> {
        self.queries.lock().unwrap().push(filters.clone());
        self.started.notify_one();
        if self.block {
            return Box::pin(std::future::pending());
        }
        let found = self.entries.lock().unwrap().iter()
            .filter(|entry| self.foreign || filters.matches(entry))
            .take(k).cloned().collect();
        Box::pin(async move { Ok(found) })
    }

    fn forget(&self, scope: MemoryScope, id: MemoryId) -> MemoryFuture<()> {
        self.entries.lock().unwrap().retain(|e| e.id != id || e.scope != scope);
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone, Default)]
struct Requests(Arc<Mutex<Vec<Vec<ChatMessage>>>>);

impl IntoLlmInvoker for Requests {
    fn into_invoker(self) -> Arc<dyn LlmInvoker> {
        LlmScenario::single_text("done").into_request_response_invoker()
    }
}

impl IntoLlmStreamInvoker for Requests {
    fn into_stream_invoker(self) -> Arc<dyn LlmStreamInvoker> {
        Arc::new(self)
    }
}

impl LlmStreamInvoker for Requests {
    fn request_stream(&self, req: LlmRequest) -> LlmStreamFuture {
        self.0.lock().unwrap().push(req.messages.clone());
        LlmScenario::single_text("done").into_stream_invoker().request_stream(req)
    }
}

fn id(value: &str) -> MemoryId {
    MemoryId::new(value).unwrap()
}

fn dm(subject: &str) -> ThreadKey {
    ThreadKey {
        context: id("work"), bot: id("bot"), subject: id(subject), thread: id("same-thread-id"),
    }
}

fn entry(scope: MemoryScope, text: &str) -> MemoryEntry {
    MemoryEntry {
        scope, id: id("first"), content: text.to_string(), memory_type: MemoryType::Fact,
        timestamp: 100, score: 1.0, metadata: Default::default(),
    }
}

fn runtime(store: Arc<Store>) -> (Agent, Requests) {
    let mut agent = Agent::new_with_config(AgentConfig {
        history_policy: Some(HistoryPolicyConfig {
            mode: HistoryPolicyMode::HistoryManager, enable_long_term_memory: true, ..Default::default()
        }),
        ..Default::default()
    }).unwrap();
    let requests = Requests::default();
    agent.configure_history_policy_runtime(None, Some(store));
    agent.configure_llm_runtime(
        requests.clone(), "scripted", ToolRegistry::new(), Some("trusted".into()), None, None,
    ).unwrap();
    (agent, requests)
}

fn message(role: Role, text: &str) -> AgentMessage {
    AgentMessage::new(role, vec![ContentPart::Text(text.to_owned())])
}

fn access(key: &ThreadKey) -> MemoryAccess {
    MemoryAccess::new(key.clone(), Arc::new(AtomicBool::new(false)))
}

async fn run(agent: &Agent, access: MemoryAccess, history: Option<ScopedHistory>) -> AgentTraceEvent {
    let stream = agent.run_scoped_stream(
        message(Role::User, "current"), access, history, None, ToolRegistry::new(),
    ).unwrap();
    let events = timeout(Duration::from_secs(2), stream.collect::<Vec<_>>()).await.unwrap();
    events.into_iter().last().unwrap()
}

fn take(requests: &Requests) -> String {
    let messages = requests.0.lock().unwrap().pop().unwrap();
    assert_eq!(messages[0].role, "system");
    assert_eq!(messages[0].content.as_deref(), Some("trusted"));
    assert_eq!(messages.last().unwrap().content.as_deref(), Some("current"));
    assert!(!messages[1..].iter().any(|m| m.role == "system"));
    messages.iter().filter_map(|m| m.content.as_deref()).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn test_no_scope_and_foreign_or_privileged_history_never_reach_recall() {
    let store = Arc::new(Store::default());
    let (agent, requests) = runtime(store.clone());
    for history in [None, Some(ConversationContext::new(vec![]))] {
        assert!(agent.run_stream(message(Role::User, "current"), history, None, None).is_err());
    }
    let alice = dm("alice");
    for key in [
        dm("bob"),
        ThreadKey { context: id("personal"), ..alice.clone() },
        ThreadKey { thread: id("old"), ..alice.clone() },
        ThreadKey { bot: id("other"), ..alice.clone() },
        alice.clone(),
    ] {
        let role = if key == alice { Role::System } else { Role::User };
        let transcript = ScopedHistory { thread: key, messages: vec![message(role, "foreign")] };
        assert!(agent.run_scoped_stream(
            message(Role::User, "current"), access(&alice), Some(transcript), None, ToolRegistry::new(),
        ).is_err());
    }
    assert!(store.queries.lock().unwrap().is_empty());
    assert!(requests.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_two_subjects_one_bot_recall_only_granted_data_with_omitted_and_empty_history() {
    let store = Arc::new(Store::default());
    let (agent, requests) = runtime(store.clone());
    let (alice, bob) = (dm("alice"), dm("bob"));
    for (scope, value) in [
        (MemoryScope::Thread(alice.clone()), "alice-thread"),
        (alice.private(), "alice-preference"),
        (bob.private(), "bob-preference"),
        (ThreadKey { context: id("personal"), ..alice.clone() }.private(), "personal"),
        (ThreadKey { bot: id("other"), ..alice.clone() }.private(), "unrelated"),
        (alice.reviewed(id("engineering")), "shared-fact"),
        (alice.reviewed(id("support")), "other-team"),
    ] {
        store.store(entry(scope, value)).await.unwrap();
    }
    for history in [None, Some(ScopedHistory { thread: alice.clone(), messages: vec![] })] {
        let grant = access(&alice).with_private().with_reviewed_facts(id("engineering"));
        assert!(matches!(run(&agent, grant, history).await, AgentTraceEvent::Completed { .. }));
        let sent = take(&requests);
        for expected in ["alice-thread", "alice-preference", "shared-fact"] {
            assert!(sent.contains(expected));
        }
        for forbidden in ["bob-preference", "personal", "unrelated", "other-team"] {
            assert!(!sent.contains(forbidden));
        }
    }
    run(&agent, access(&bob).with_private(), None).await;
    let sent = take(&requests);
    assert!(sent.contains("bob-preference"));
    assert!(!sent.contains("alice") && !sent.contains("shared-fact"));
    run(&agent, access(&alice), None).await;
    let sent = take(&requests);
    assert!(sent.contains("alice-thread"));
    assert!(!sent.contains("preference") && !sent.contains("shared-fact"));
}

#[tokio::test]
async fn test_resume_reads_corrected_and_forgotten_preferences_without_replaying_cached_recall() {
    let store = Arc::new(Store::default());
    let (agent, requests) = runtime(store.clone());
    let alice = dm("alice");
    let history = || Some(ScopedHistory {
        thread: alice.clone(), messages: vec![message(Role::Agent, "question")],
    });
    store.store(entry(dm("bob").private(), "other")).await.unwrap();
    for pref in ["before-change", "corrected"] {
        store.store(entry(alice.private(), pref)).await.unwrap();
        run(&agent, access(&alice).with_private(), history()).await;
        let sent = take(&requests);
        assert!(sent.contains(pref) && sent.contains("question") && !sent.contains("other"));
        if pref == "corrected" {
            assert!(!sent.contains("before-change"));
        }
    }
    store.forget(alice.private(), id("first")).await.unwrap();
    run(&agent, access(&alice).with_private(), history()).await;
    assert_eq!(take(&requests), "trusted\nquestion\ncurrent");
    run(&agent, access(&dm("bob")).with_private(), None).await;
    assert!(take(&requests).contains("other"));
}

#[tokio::test]
async fn test_foreign_result_from_storage_blocks_inference() {
    let store = Arc::new(Store { foreign: true, ..Default::default() });
    store.store(entry(dm("bob").private(), "secret")).await.unwrap();
    let (agent, requests) = runtime(store);
    assert!(matches!(run(&agent, access(&dm("alice")), None).await, AgentTraceEvent::Failed { .. }));
    assert!(requests.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_revocation_stops_a_stuck_lookup_and_denies_resume_before_inference() {
    let store = Arc::new(Store { block: true, ..Default::default() });
    let (agent, requests) = runtime(store.clone());
    let grant = access(&dm("alice")).with_private();
    let (terminal, ()) = tokio::join!(run(&agent, grant.clone(), None), async {
        store.started.notified().await;
        grant.cancellation().store(true, Ordering::Release);
    });
    assert!(matches!(terminal, AgentTraceEvent::Failed { .. }));
    assert!(agent.run_scoped_stream(
        message(Role::User, "resume"), grant, None, None, ToolRegistry::new(),
    ).is_err());
    assert!(requests.0.lock().unwrap().is_empty());
    assert_eq!(store.queries.lock().unwrap().len(), 1);
}
