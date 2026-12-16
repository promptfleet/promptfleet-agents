//! Assemble one assignment from host-selected capabilities. Discovery is
//! metadata-only. Activation binds reviewed instructions to the exact tools
//! supplied by the owning host, without calling a skill or a tool handler.
use super::tools::{ToolExecutor, ToolKind, ToolRegistry, ToolSpec};
pub use agent_core::capability::{Access, CapabilityPin, CapabilitySpec, Catalog, Decision, Entry, Offer, Readiness};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The guide and operation contract ship as a single versioned release.
/// A guide can be reused by several releases with different operations.
#[derive(Clone, Copy)]
pub struct Release<'a> {
    pub spec: CapabilitySpec<'a>,
    pub instructions: &'a str,
    /// Optional reviewed material, addressed by release-local keys only.
    pub references: &'a [(&'a str, &'a str)],
}

/// Only the registry owns an activated guide. Its lifetime follows the
/// operations through filtering, merging and assignment handoffs.
pub(super) struct Binding {
    pub pin: CapabilityPin,
    pub operations: Vec<String>,
    pub instructions: String,
    references: BTreeMap<String, String>,
}

/// One invocation context. Construct a fresh one on a handoff, even when
/// several steps share a task. An activation never expands a host grant.
pub struct Activation {
    prompt: String,
    registry: ToolRegistry,
}

impl Activation {
    /// Base tools and their existing execution gates belong to the caller.
    pub fn new(prompt: String, registry: ToolRegistry) -> Self {
        Self { prompt, registry }
    }

    /// Validate host tools before any capability can be added.
    pub fn from_tools(prompt: String, tools: impl IntoIterator<Item = ToolSpec>) -> Result<Self, String> {
        let mut registry = ToolRegistry::new();
        for tool in tools {
            registry.try_register(tool)?;
        }
        Ok(Self::new(prompt, registry))
    }

    pub fn tools(&self) -> &ToolRegistry {
        &self.registry
    }

    pub fn pin(&self, id: &str) -> Option<&CapabilityPin> {
        self.registry.bindings.iter().find(|b| b.pin.id == id).map(|b| &b.pin)
    }

    /// Check the current grant and optional prior binding before changing the
    /// prompt or registry. Adding the same operation twice is always an error.
    pub fn activate(
        &mut self,
        release: Release<'_>,
        allowed: &[&str],
        tools: Vec<ToolSpec>,
        expected: Option<&CapabilityPin>,
    ) -> Result<(), String> {
        let spec = release.spec;
        if spec.id.trim().is_empty() || spec.version == 0 || spec.description.trim().is_empty()
            || release.instructions.trim().is_empty() || self.pin(spec.id).is_some()
        {
            return Err("Missing or duplicate capability release".into());
        }
        if !spec.available(allowed) {
            return Err("Capability outside the current grant".into());
        }

        let mut references = BTreeMap::new();
        for &(key, text) in release.references {
            if !agent_core::naming::is_portable_tool_name(key) || key.contains("__")
                || text.trim().is_empty() || references.insert(key.to_owned(), text.to_owned()).is_some()
            {
                return Err("Invalid release reference".into());
            }
        }

        // Match by name, never by position. The guide cannot claim a tool
        // supplied by another release or smuggle an unrelated extra tool.
        let mut pending = ToolRegistry::new();
        let mut schemas = BTreeMap::new();
        for tool in tools {
            if !agent_core::naming::is_portable_tool_name(&tool.name) || !spec.operations.contains(&tool.name.as_str())
                || !tool.parameters.is_object() || matches!(tool.kind, ToolKind::Skill | ToolKind::Frontend)
                || matches!(tool.executor, ToolExecutor::Frontend)
            {
                return Err("Unsupported capability operation".into());
            }
            schemas.insert(tool.name.clone(), serde_json::json!([
                tool.kind.as_str(), tool.description, tool.parameters, tool.strict, tool.parallel_ok
            ]));
            pending.try_register(tool)?;
        }
        if pending.len() != spec.operations.len()
            || spec.operations.iter().any(|name| pending.get(name).is_none())
        {
            return Err("Capability operation mismatch".into());
        }
        // Object insertion order can differ between hosts (preserve_order).
        // Executors and their captured secrets are deliberately excluded.
        let mut contract = serde_json::json!([spec, release.instructions, references, schemas]);
        contract.sort_all_objects();
        let pin = CapabilityPin {
            id: spec.id.to_owned(),
            version: spec.version,
            sha256: format!("{:x}", Sha256::digest(contract.to_string().as_bytes())),
        };
        if expected.is_some_and(|prior| prior != &pin) {
            return Err("Capability binding changed".into());
        }

        pending.bindings.push(std::sync::Arc::new(Binding {
            pin,
            operations: schemas.into_keys().collect(),
            references,
            instructions: release.instructions.to_owned(),
        }));
        self.registry.merge(pending)
    }

    /// Optional material never enters the prompt automatically. Resolve
    /// only against the exact release still bound in this assignment.
    pub fn reference(&self, pin: &CapabilityPin, key: &str) -> Option<&str> {
        self.registry.bindings.iter().find(|b| &b.pin == pin)?
            .references.get(key).map(String::as_str)
    }

    /// The base prompt stays separate. The engine includes active guides
    /// only on requests carrying this registry, never in saved history.
    pub fn into_parts(self) -> (String, ToolRegistry) {
        (self.prompt, self.registry)
    }
}

#[cfg(test)]
mod tests;
