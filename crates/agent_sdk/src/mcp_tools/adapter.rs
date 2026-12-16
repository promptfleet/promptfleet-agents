//! Outbound adapter: MCP tools → `agent_sdk::ToolSpec`.
//!
//! Converts MCP tool definitions from external servers into [`ToolSpec`] entries
//! that can be registered in a [`ToolRegistry`] and used by the LLM orchestrator.
//!
//! Models see scoped aliases. Policies and server calls always use the names
//! advertised by MCP, including the permission keys of the capability gateway.

use agent_core::naming::{ToolScope, model_alias};
use std::sync::Arc;

use crate::agent::tools::{ToolExecutor, ToolKind, ToolRegistry, ToolSpec};
use crate::mcp_tools::config::ToolPolicy;
use crate::mcp_tools::error::McpToolError;
use crate::mcp_tools::types::{McpToolDescriptor, McpToolSource};

/// Adapter that converts MCP tools into ToolSpec entries for ToolRegistry.
pub struct McpToolAdapter;

const PROMPTFLEET_CAPABILITY_GATEWAY_SERVER_ID: &str = "promptfleet.capability_gateway";

/// Keep upstream identifiers together. Dispatch never derives either from the
/// model-facing alias and never invents request headers in a standalone SDK.
struct McpBinding {
    source: Arc<dyn McpToolSource>,
    server_id: String,
    tool_name: String,
}

impl McpBinding {
    async fn call(
        &self,
        args: serde_json::Value,
        headers: Option<&std::collections::HashMap<String, String>>,
    ) -> Result<serde_json::Value, String> {
        self.source
            .call_tool_with_headers(&self.server_id, &self.tool_name, args, headers)
            .await
            .map(|r| r.to_json())
            .map_err(|e| e.to_string())
    }
}

impl McpToolAdapter {
    /// Connect to all configured MCP servers, list their tools, and register
    /// them in the given [`ToolRegistry`].
    ///
    /// Reject the whole batch if any visible name is already in use.
    pub async fn register_mcp_tools(
        registry: &mut ToolRegistry,
        source: Arc<dyn McpToolSource>,
    ) -> Result<(), McpToolError> {
        Self::register_mcp_tools_with_policy(registry, source, &Default::default()).await
    }

    /// Connect and register with a per-server tool policy.
    pub async fn register_mcp_tools_with_policy(
        registry: &mut ToolRegistry,
        source: Arc<dyn McpToolSource>,
        policies: &std::collections::HashMap<String, ToolPolicy>,
    ) -> Result<(), McpToolError> {
        let mut pending = ToolRegistry::new();
        let default_policy = ToolPolicy::default();
        for tool in source.list_all_tools().await? {
            let policy = policies.get(&tool.server_id).unwrap_or(&default_policy);
            if let Some(spec) = Self::tool_to_spec(source.clone(), &tool, policy) {
                pending.try_register(spec).map_err(McpToolError::ConfigError)?;
            }
        }
        registry.merge(pending).map_err(McpToolError::ConfigError)
    }

    /// Convert a single MCP tool descriptor into a ToolSpec.
    ///
    /// Returns `None` if the tool is filtered out by the policy.
    pub fn tool_to_spec(
        source: Arc<dyn McpToolSource>,
        tool: &McpToolDescriptor,
        policy: &ToolPolicy,
    ) -> Option<ToolSpec> {
        // Apply exposure policy
        if !policy.is_exposed(&tool.name) {
            return None;
        }

        let canonical_name = canonical_tool_name(&tool.server_id, &tool.name);
        let binding = Arc::new(McpBinding {
            source,
            server_id: tool.server_id.clone(),
            tool_name: tool.name.clone(),
        });
        #[cfg(feature = "llm-engine")]
        let executor = ToolExecutor::WithContext(Arc::new(move |args, context| {
            let binding = binding.clone();
            Box::pin(async move { binding.call(args, Some(context.request_headers())).await })
        }));
        #[cfg(not(feature = "llm-engine"))]
        let executor = ToolExecutor::Simple(Arc::new(move |args| {
            let binding = binding.clone();
            Box::pin(async move { binding.call(args, None).await })
        }));

        Some(ToolSpec {
            name: canonical_name,
            description: tool.description.clone(),
            parameters: tool.input_schema.clone(),
            kind: ToolKind::Mcp,
            strict: false,
            parallel_ok: true,
            executor,
        })
    }
}

fn canonical_tool_name(server_id: &str, tool_name: &str) -> String {
    if server_id == PROMPTFLEET_CAPABILITY_GATEWAY_SERVER_ID {
        if let Some((connector, capability)) = tool_name.split_once("__") {
            return model_alias(ToolScope::App, connector, capability);
        }
    }
    model_alias(ToolScope::Plugin, server_id, tool_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_tools::types::{McpCallResult, McpContent};

    /// Mock MCP source for testing
    struct MockMcpSource {
        tools: Vec<McpToolDescriptor>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl McpToolSource for MockMcpSource {
        async fn list_tools(
            &self,
            server_id: &str,
        ) -> Result<Vec<McpToolDescriptor>, McpToolError> {
            Ok(self
                .tools
                .iter()
                .filter(|t| t.server_id == server_id)
                .cloned()
                .collect())
        }

        async fn call_tool(
            &self,
            server_id: &str,
            tool_name: &str,
            args: serde_json::Value,
        ) -> Result<McpCallResult, McpToolError> {
            Ok(McpCallResult {
                content: vec![McpContent::Text(
                    serde_json::json!({
                        "server_id": server_id, "tool_name": tool_name, "echo": args
                    }).to_string(),
                )],
                is_error: false,
            })
        }

        async fn health_check(&self, _server_id: &str) -> Result<bool, McpToolError> {
            Ok(true)
        }

        fn server_ids(&self) -> Vec<String> {
            self.tools
                .iter()
                .map(|t| t.server_id.clone())
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect()
        }
    }

    #[tokio::test]
    async fn register_mcp_tools_basic() {
        let source = Arc::new(MockMcpSource {
            tools: vec![
                McpToolDescriptor {
                    server_id: "tavily".into(),
                    name: "search".into(),
                    description: Some("Search the web".into()),
                    input_schema: serde_json::json!({
                        "type": "object",
                        "properties": { "query": { "type": "string" } }
                    }),
                },
                McpToolDescriptor {
                    server_id: "tavily".into(),
                    name: "extract".into(),
                    description: Some("Extract content from URL".into()),
                    input_schema: serde_json::json!({
                        "type": "object",
                        "properties": { "url": { "type": "string" } }
                    }),
                },
            ],
        });

        let mut registry = ToolRegistry::new();
        McpToolAdapter::register_mcp_tools(&mut registry, source)
            .await
            .unwrap();

        assert_eq!(registry.len(), 2);
        assert!(registry.get("plugin__tavily__search").is_some());
        assert!(registry.get("plugin__tavily__extract").is_some());

        let search = registry.get("plugin__tavily__search").unwrap();
        assert_eq!(search.description.as_deref(), Some("Search the web"));
        assert_eq!(search.kind, ToolKind::Mcp);
    }

    #[tokio::test]
    async fn register_with_policy_filtering() {
        let source = Arc::new(MockMcpSource {
            tools: vec![
                McpToolDescriptor {
                    server_id: "test".into(),
                    name: "allowed".into(),
                    description: None,
                    input_schema: serde_json::json!({}),
                },
                McpToolDescriptor {
                    server_id: "test".into(),
                    name: "denied".into(),
                    description: None,
                    input_schema: serde_json::json!({}),
                },
            ],
        });

        let mut policies = std::collections::HashMap::new();
        policies.insert(
            "test".into(),
            ToolPolicy {
                expose: vec!["allowed".into()],
                deny: vec![],
            },
        );

        let mut registry = ToolRegistry::new();
        McpToolAdapter::register_mcp_tools_with_policy(&mut registry, source, &policies)
            .await
            .unwrap();

        assert_eq!(registry.len(), 1);
        assert!(registry.get("plugin__test__allowed").is_some());
        assert!(registry.get("plugin__test__denied").is_none());
    }

    fn source(server_id: &str, names: &[&str]) -> Arc<dyn McpToolSource> {
        Arc::new(MockMcpSource {
            tools: names
                .iter()
                .map(|name| McpToolDescriptor {
                    server_id: server_id.into(),
                    name: (*name).into(),
                    description: None,
                    input_schema: serde_json::json!({}),
                })
                .collect(),
        })
    }

    #[tokio::test]
    async fn test_mcp_aliases_preserve_policy_and_call_the_exact_original_tool() {
        let gateway = PROMPTFLEET_CAPABILITY_GATEWAY_SERVER_ID;
        let key = "toolconn_01ksh73kkw204at2rtvw7bv2s4__tavily_search";
        for (server, name, alias) in [
            (gateway, key, format!("app__{key}")),
            (
                "Provider.One",
                "Get.notes",
                "plugin__provider_one__get_notes_9b1f68d73d84c892".to_string(),
            ),
        ] {
            let policies = std::collections::HashMap::from([(
                server.to_string(),
                ToolPolicy { expose: vec![name.into()], deny: vec![] },
            )]);
            let mut registry = ToolRegistry::new();
            McpToolAdapter::register_mcp_tools_with_policy(
                &mut registry,
                source(server, &[name, "get_notes"]),
                &policies,
            )
            .await
            .unwrap();

            assert_eq!(registry.len(), 1);
            let result = registry
                .execute(&alias, serde_json::json!({ "hello": "world" }))
                .await
                .unwrap();
            assert_eq!(result.name, alias);
            assert_eq!(result.output["server_id"], server);
            assert_eq!(result.output["tool_name"], name);
            assert_eq!(result.output["echo"]["hello"], "world");
        }
    }

    #[tokio::test]
    async fn test_mcp_alias_collision_rejects_the_entire_batch() {
        // A server may publish a literal name matching a different tool's alias.
        let generated = canonical_tool_name("docs", "get.notes");
        let literal = generated.strip_prefix("plugin__docs__").unwrap();
        let mut registry = ToolRegistry::new();
        let err = McpToolAdapter::register_mcp_tools(
            &mut registry,
            source("docs", &["other", "get.notes", literal]),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, McpToolError::ConfigError(_)));
        assert!(registry.is_empty());
    }

    #[tokio::test]
    async fn test_mcp_registration_preserves_existing_registry_on_conflict() {
        let mut registry = ToolRegistry::new();
        McpToolAdapter::register_mcp_tools(&mut registry, source("docs", &["read"]))
            .await
            .unwrap();
        let err = McpToolAdapter::register_mcp_tools(
            &mut registry,
            source("docs", &["edit", "read"]),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, McpToolError::ConfigError(_)));
        assert_eq!(registry.names().collect::<Vec<_>>(), ["plugin__docs__read"]);
    }
}
