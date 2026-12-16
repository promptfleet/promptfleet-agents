use std::collections::BTreeMap;
use std::sync::Arc;

#[cfg(feature = "llm-engine")]
use crate::agent::tool_context::ToolContext;
#[cfg(feature = "agent-observability")]
use std::sync::OnceLock;

#[cfg(target_arch = "wasm32")]
type ToolFuture = dyn core::future::Future<Output = Result<serde_json::Value, String>>;
#[cfg(not(target_arch = "wasm32"))]
type ToolFuture = dyn core::future::Future<Output = Result<serde_json::Value, String>> + Send;
#[cfg(all(feature = "llm-engine", target_arch = "wasm32"))]
type ToolGateFuture = dyn core::future::Future<Output = Result<ToolGateOutcome, String>>;
#[cfg(all(feature = "llm-engine", not(target_arch = "wasm32")))]
type ToolGateFuture = dyn core::future::Future<Output = Result<ToolGateOutcome, String>> + Send;

#[cfg(feature = "agent-observability")]
use observability::{ObsHandle, SpanStatus, attr, span, value};

#[derive(Clone)]
pub enum ToolExecutor {
    Simple(Arc<dyn Fn(serde_json::Value) -> std::pin::Pin<Box<ToolFuture>> + Send + Sync>),
    #[cfg(feature = "llm-engine")]
    WithContext(
        Arc<dyn Fn(serde_json::Value, ToolContext) -> std::pin::Pin<Box<ToolFuture>> + Send + Sync>,
    ),
    /// Declared by an AG-UI client and executed outside the agent runtime.
    Frontend,
}

impl std::fmt::Debug for ToolExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Simple(_) => write!(f, "Simple(..)"),
            #[cfg(feature = "llm-engine")]
            Self::WithContext(_) => write!(f, "WithContext(..)"),
            Self::Frontend => write!(f, "Frontend"),
        }
    }
}

/// Minimal tool execution result for MVP
#[derive(Debug, Clone)]
pub struct ToolExecutionResult {
    pub name: String,
    pub output: serde_json::Value,
}

#[cfg(feature = "llm-engine")]
#[derive(Clone, Debug)]
pub struct ToolGateRequest {
    pub name: String,
    pub kind: ToolKind,
    pub arguments: serde_json::Value,
    pub context: ToolContext,
}

#[cfg(feature = "llm-engine")]
#[derive(Clone, Debug)]
pub enum ToolGateDecision {
    Allow,
    Deny { reason: String },
}

#[cfg(feature = "llm-engine")]
#[derive(Clone, Debug)]
pub struct ToolGateOutcome {
    pub decision: ToolGateDecision,
    pub arguments: serde_json::Value,
}

#[cfg(feature = "llm-engine")]
pub trait ToolExecutionGate: Send + Sync {
    fn evaluate(&self, request: ToolGateRequest) -> std::pin::Pin<Box<ToolGateFuture>>;
}

/// Stable, low-cardinality tool execution surface classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ToolKind {
    /// Generic in-process function tool.
    #[default]
    Function,
    /// Tool backed by an MCP server.
    Mcp,
    /// Tool backed by an HTTP/API call.
    Http,
    /// Generic A2A agent tool exposed as a callable tool.
    A2a,
    /// Delegation tool that hands off work to a sub-agent.
    A2aDelegate,
    /// Built-in interaction tool that pauses for user input/approval.
    Interaction,
    /// App action tool whose execution is mediated by an external app/control plane.
    AppAction,
    /// Tool that activates or reads a registered skill.
    Skill,
    /// Tool declared and executed by the AG-UI frontend.
    Frontend,
}

impl ToolKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Mcp => "mcp",
            Self::Http => "http",
            Self::A2a => "a2a",
            Self::A2aDelegate => "a2a_delegate",
            Self::Interaction => "interaction",
            Self::AppAction => "app_action",
            Self::Skill => "skill",
            Self::Frontend => "frontend",
        }
    }
}

/// Tool specification exposed to the LLM (separate from skills)
#[derive(Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: Option<String>,
    pub parameters: serde_json::Value,
    pub kind: ToolKind,
    /// Ask the provider to enforce a closed schema with all fields required.
    pub strict: bool,
    pub parallel_ok: bool,
    pub executor: ToolExecutor,
}

#[cfg(feature = "llm-engine")]
impl ToolSpec {
    pub(crate) fn llm_schema(&self) -> llm_client::ToolSchema {
        llm_client::ToolSchema {
            name: self.name.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone(),
            // Some providers normalize an omitted setting to strict mode.
            strict: Some(self.strict),
        }
    }
}

impl std::fmt::Debug for ToolSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolSpec")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("strict", &self.strict)
            .field("parallel_ok", &self.parallel_ok)
            .finish()
    }
}

/// Minimal registry for LLM tools
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, ToolSpec>,
    #[cfg(feature = "llm-engine")]
    pub(super) bindings: Vec<Arc<super::capability::Binding>>,
    #[cfg(feature = "llm-engine")]
    gates: Vec<Arc<dyn ToolExecutionGate>>,
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("ToolRegistry");
        debug.field("tools", &self.tools);
        #[cfg(feature = "llm-engine")]
        debug.field("gate_count", &self.gates.len());
        debug.finish()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(feature = "llm-engine")]
    pub fn with_execution_gate(mut self, gate: Arc<dyn ToolExecutionGate>) -> Self {
        self.set_execution_gate(gate);
        self
    }

    #[cfg(feature = "llm-engine")]
    pub fn set_execution_gate(&mut self, gate: Arc<dyn ToolExecutionGate>) {
        self.gates = vec![gate];
    }

    /// Explicit host replacement invalidates the entire previous release.
    /// Use try_register at runtime boundaries that must reject collisions.
    pub fn register(&mut self, tool: ToolSpec) {
        #[cfg(feature = "llm-engine")]
        if !self.bindings.is_empty() && self.tools.contains_key(&tool.name) {
            self.retain(|name| name != tool.name);
        }
        self.tools.insert(tool.name.clone(), tool);
    }

    /// Register a tool only when its name is not already present.
    pub fn try_register(&mut self, tool: ToolSpec) -> Result<(), String> {
        if self.tools.contains_key(&tool.name) {
            return Err(format!("Tool name collision: {}", tool.name));
        }
        self.tools.insert(tool.name.clone(), tool);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.get(name)
    }

    /// Stable operation order for schemas, grants and retries.
    pub fn names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.tools.keys().map(String::as_str)
    }

    /// A release is indivisible. Removing any operation also withdraws
    /// its guide and the rest of that release. Host gates stay in force.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.tools.retain(|name, _| keep(name));
        #[cfg(feature = "llm-engine")]
        self.bindings.retain(|binding| {
            if binding.operations.iter().all(|op| self.tools.contains_key(op)) {
                return true;
            }
            for op in &binding.operations {
                self.tools.remove(op);
            }
            false
        });
    }

    /// Guides in activation order. A guide-only release has no schemas.
    #[cfg(feature = "llm-engine")]
    pub fn guides(&self) -> impl Iterator<Item = &str> {
        self.bindings.iter().map(|b| b.instructions.as_str())
    }

    pub fn list(&self) -> Vec<&ToolSpec> {
        self.tools.values().collect()
    }

    /// Atomically combine tool sets and apply both registries' policies to every call.
    /// No request may replace an existing executor or silently discard a restriction.
    pub fn merge(&mut self, other: ToolRegistry) -> Result<(), String> {
        if let Some(name) = other.tools.keys().find(|name| self.tools.contains_key(*name)) {
            return Err(format!("Tool name collision: {name}"));
        }
        #[cfg(feature = "llm-engine")]
        {
            if other.bindings.iter().any(|b| self.bindings.iter().any(|a| a.pin.id == b.pin.id)) {
                return Err("Duplicate capability release".into());
            }
            self.bindings.extend(other.bindings);
        }
        self.tools.extend(other.tools);
        #[cfg(feature = "llm-engine")]
        for gate in other.gates {
            if !self.gates.iter().any(|existing| Arc::ptr_eq(existing, &gate)) {
                self.gates.push(gate);
            }
        }
        Ok(())
    }

    /// Number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Execute a tool without a supplied context.
    pub async fn execute(
        &self,
        name: &str,
        args: serde_json::Value,
    ) -> Result<ToolExecutionResult, String> {
        #[cfg(feature = "llm-engine")]
        {
            self.execute_with_context(name, args, None).await
        }
        #[cfg(not(feature = "llm-engine"))]
        {
            let tool = self.get(name).ok_or_else(|| format!("Unknown tool: {name}"))?;
            PreparedTool { tool, args }.execute().await
        }
    }

    #[cfg(feature = "llm-engine")]
    pub async fn execute_with_context(
        &self,
        name: &str,
        args: serde_json::Value,
        ctx: Option<ToolContext>,
    ) -> Result<ToolExecutionResult, String> {
        let tool = self.get(name).ok_or_else(|| format!("Unknown tool: {name}"))?;
        self.prepare(tool, args, ctx.unwrap_or_default()).await?.execute().await
    }

    /// Publishing an AG-UI call can execute it on the client. Hold its arguments
    /// and any governed tool's arguments until the dispatch check has passed.
    #[cfg(feature = "llm-engine")]
    pub(super) fn deferred_calls(&self) -> std::collections::HashSet<String> {
        let can_suspend = self.tools.values().any(|tool| tool.kind == ToolKind::Interaction);
        self.tools.values()
            .filter(|tool| can_suspend || !self.gates.is_empty() || tool.kind == ToolKind::Frontend)
            .map(|tool| tool.name.clone())
            .collect()
    }

    #[cfg(feature = "llm-engine")]
    pub(super) async fn prepare<'a>(
        &self,
        tool: &'a ToolSpec,
        mut args: serde_json::Value,
        context: ToolContext,
    ) -> Result<PreparedTool<'a>, String> {
        let deny = |reason: &str| serde_json::json!({
            "error": "governance_denied", "reason": reason, "tool": tool.name,
        }).to_string();
        if (tool.kind == ToolKind::Frontend) != matches!(tool.executor, ToolExecutor::Frontend) {
            return Err(deny("Inconsistent frontend tool declaration"));
        }
        for (index, gate) in self.gates.iter().enumerate() {
            if context.is_cancelled() {
                return Err("Execution cancelled".into());
            }
            // The first policy may normalize the requested payload. A later
            // policy cannot substitute a payload the first one never approved.
            let prior = (index > 0).then(|| args.clone());
            let outcome = gate.evaluate(ToolGateRequest {
                name: tool.name.clone(),
                kind: tool.kind,
                arguments: args,
                context: context.clone(),
            }).await.map_err(|_| deny("Tool policy unavailable"))?;
            if let ToolGateDecision::Deny { reason } = outcome.decision {
                return Err(deny(&reason));
            }
            if prior.is_some_and(|approved| approved != outcome.arguments) {
                return Err(deny("Conflicting tool policies"));
            }
            args = outcome.arguments;
        }
        if context.is_cancelled() {
            return Err("Execution cancelled".into());
        }
        Ok(PreparedTool { tool, args, context })
    }
}

/// A checked dispatch is single-use and cannot outlive its registered tool.
pub(super) struct PreparedTool<'a> {
    tool: &'a ToolSpec,
    args: serde_json::Value,
    #[cfg(feature = "llm-engine")]
    context: ToolContext,
}

impl PreparedTool<'_> {
    #[cfg(feature = "llm-engine")]
    pub(super) fn arguments(&self) -> &serde_json::Value {
        &self.args
    }

    pub(super) async fn execute(self) -> Result<ToolExecutionResult, String> {
        let tool = self.tool;
        let name = tool.name.as_str();
        let args = self.args;
        #[cfg(feature = "llm-engine")]
        if self.context.is_cancelled() {
            return Err("Execution cancelled".into());
        }
        #[cfg(feature = "agent-observability")]
        let obs = obs_from_env_cached();
        #[cfg(feature = "agent-observability")]
        let span_guard = obs.as_ref().map(|obs| {
            obs.span(
                span::TOOL_CALL,
                &[
                    (attr::COMPONENT, "sdk"),
                    (attr::TOOL_NAME, name),
                    (attr::TOOL_KIND, tool.kind.as_str()),
                    (attr::STATUS, value::STATUS_OK),
                ],
            )
        });
        let fut = match &tool.executor {
            ToolExecutor::Simple(exec) => (exec)(args),
            #[cfg(feature = "llm-engine")]
            ToolExecutor::WithContext(exec) => (exec)(args, self.context),
            ToolExecutor::Frontend => {
                return Err(format!(
                    "Frontend tool '{}' must be executed by the AG-UI client",
                    name
                ));
            }
        };
        let out = match fut.await {
            Ok(out) => out,
            Err(err) => {
                #[cfg(feature = "agent-observability")]
                if let Some(span_guard) = &span_guard {
                    span_guard.add_attribute(attr::STATUS, value::STATUS_ERROR);
                    span_guard.add_attribute(attr::PF_OUTCOME, value::OUTCOME_ERROR);
                    span_guard.add_attribute(attr::ERROR_TYPE, "tool_error");
                    span_guard.set_status(SpanStatus::Error);
                }
                return Err(err);
            }
        };
        #[cfg(feature = "agent-observability")]
        if let Some(span_guard) = &span_guard {
            span_guard.add_attribute(attr::PF_OUTCOME, value::OUTCOME_OK);
            span_guard.set_status(SpanStatus::Ok);
        }
        Ok(ToolExecutionResult {
            name: name.to_string(),
            output: out,
        })
    }
}

#[cfg(feature = "agent-observability")]
fn obs_from_env_cached() -> Option<observability::Obs> {
    static OBS: OnceLock<Option<observability::Obs>> = OnceLock::new();
    OBS.get_or_init(|| {
        crate::shared_observability().or_else(|| observability::Obs::init_from_env().ok())
    })
    .clone()
}

/// IntoTools: ergonomic adapter for passing tools in different forms
pub trait IntoTools {
    fn into_tools(self) -> ToolRegistry;
}

impl IntoTools for ToolRegistry {
    fn into_tools(self) -> ToolRegistry {
        self
    }
}

impl IntoTools for Vec<ToolSpec> {
    fn into_tools(self) -> ToolRegistry {
        let mut reg = ToolRegistry::new();
        for t in self {
            reg.register(t);
        }
        reg
    }
}

#[cfg(feature = "llm-engine")]
impl IntoTools for llm_tools::ToolRegistry {
    fn into_tools(self) -> ToolRegistry {
        let mut reg = ToolRegistry::new();
        for name in self.names() {
            let schemas = self.schemas();
            if let Some(schema) = schemas.iter().find(|s| s.name == name) {
                let registered = self.by_name.get(&name);
                let needs_ctx = registered.map(|r| r.needs_context).unwrap_or(false);
                let ctx_exec = registered.and_then(|r| r.context_exec.clone());

                let executor = if needs_ctx {
                    if let Some(ctx_fn) = ctx_exec {
                        ToolExecutor::WithContext(Arc::new(move |args, tool_ctx| {
                            let ctx_fn = ctx_fn.clone();
                            Box::pin(async move {
                                let out = ctx_fn(args, Box::new(tool_ctx));
                                Ok(out)
                            })
                        }))
                    } else {
                        let name_clone = schema.name.clone();
                        let exec_reg = self.clone();
                        ToolExecutor::Simple(Arc::new(move |args| {
                            let reg = exec_reg.clone();
                            let tool_name = name_clone.clone();
                            Box::pin(async move { Ok(reg.exec(&tool_name, args)) })
                        }))
                    }
                } else {
                    let name_clone = schema.name.clone();
                    let exec_reg = self.clone();
                    ToolExecutor::Simple(Arc::new(move |args| {
                        let reg = exec_reg.clone();
                        let tool_name = name_clone.clone();
                        Box::pin(async move { Ok(reg.exec(&tool_name, args)) })
                    }))
                };

                let spec = ToolSpec {
                    name: schema.name.clone(),
                    description: schema.description.clone(),
                    parameters: schema.parameters.clone(),
                    kind: ToolKind::Function,
                    strict: schema.strict.unwrap_or(true),
                    parallel_ok: false,
                    executor,
                };
                reg.register(spec);
            }
        }
        reg
    }
}

#[cfg(all(test, feature = "llm-engine"))]
mod tests {
    use super::*;
    use crate::agent::trace::AgentTraceEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn execute_with_context_invokes_context_executor() {
        let mut registry = ToolRegistry::new();
        let seen = Arc::new(AtomicUsize::new(0));
        let seen2 = seen.clone();
        registry.register(ToolSpec {
            name: "ctx_tool".to_string(),
            description: None,
            parameters: serde_json::json!({"type":"object"}),
            kind: ToolKind::Function,
            strict: false,
            parallel_ok: false,
            executor: ToolExecutor::WithContext(Arc::new(move |_args, ctx| {
                let seen3 = seen2.clone();
                Box::pin(async move {
                    ctx.emit(AgentTraceEvent::ProgressUpdate {
                        message: "hello".to_string(),
                        progress_pct: None,
                        metadata: None,
                    });
                    seen3.fetch_add(1, Ordering::Relaxed);
                    Ok(serde_json::json!({"ok": true}))
                })
            })),
        });

        let out = registry
            .execute_with_context(
                "ctx_tool",
                serde_json::json!({}),
                Some(ToolContext::default()),
            )
            .await
            .expect("context tool should execute");
        assert_eq!(out.output["ok"], true);
        assert_eq!(seen.load(Ordering::Relaxed), 1);
    }
}
