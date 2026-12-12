//! Exact memory partitions and a runtime-independent storage port.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    Summary,
    Fact,
    Instruction,
    ToolResult,
    Custom(String),
}

/// Opaque owner-supplied key. An absent identifier can never widen a query.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct MemoryId(String);

impl MemoryId {
    pub fn new(value: impl Into<String>) -> Result<Self, &'static str> {
        Self::try_from(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MemoryId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
            return Err("invalid memory identifier");
        }
        Ok(Self(value))
    }
}

/// The same bot and conversation names can exist in different workspaces.
/// In a shared thread the host supplies the authorized audience as subject.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadKey {
    pub context: MemoryId,
    pub bot: MemoryId,
    pub subject: MemoryId,
    pub thread: MemoryId,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "partition", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryScope {
    Thread(ThreadKey),
    Private { context: MemoryId, bot: MemoryId, subject: MemoryId },
    Reviewed { context: MemoryId, bot: MemoryId, team: MemoryId },
}

impl ThreadKey {
    pub fn private(&self) -> MemoryScope {
        MemoryScope::Private {
            context: self.context.clone(),
            bot: self.bot.clone(),
            subject: self.subject.clone(),
        }
    }

    pub fn reviewed(&self, team: MemoryId) -> MemoryScope {
        MemoryScope::Reviewed { context: self.context.clone(), bot: self.bot.clone(), team }
    }
}

/// One run's server-resolved grants. Deliberately has no wire representation.
/// The owner must resolve membership again on resume and revoke active runs
/// when rights change. Never derive grants from a message or its metadata.
#[derive(Clone, Debug)]
pub struct MemoryAccess {
    thread: ThreadKey,
    private: bool,
    team: Option<MemoryId>,
    cancelled: Arc<AtomicBool>,
}

impl MemoryAccess {
    pub fn new(thread: ThreadKey, cancelled: Arc<AtomicBool>) -> Self {
        Self { thread, private: false, team: None, cancelled }
    }

    pub fn with_private(mut self) -> Self {
        self.private = true;
        self
    }

    pub fn with_reviewed_facts(mut self, team: MemoryId) -> Self {
        self.team = Some(team);
        self
    }

    pub fn thread(&self) -> &ThreadKey {
        &self.thread
    }

    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    pub fn revoked(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn queries(&self) -> Vec<MemoryFilters> {
        let mut queries = vec![MemoryFilters::new(MemoryScope::Thread(self.thread.clone()))];
        if self.private {
            queries.push(MemoryFilters::new(self.thread.private()));
        }
        if let Some(team) = &self.team {
            let mut query = MemoryFilters::new(self.thread.reviewed(team.clone()));
            query.memory_types.push(MemoryType::Fact);
            queries.push(query);
        }
        queries
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEntry {
    /// Stable inside this exact scope. A correction replaces the same pair.
    pub id: MemoryId,
    pub scope: MemoryScope,
    pub content: String,
    pub memory_type: MemoryType,
    pub timestamp: u64,
    #[serde(default)]
    pub score: f32,
    #[serde(default)]
    pub metadata: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryFilters {
    pub scope: MemoryScope,
    #[serde(default)]
    pub memory_types: Vec<MemoryType>,
    #[serde(default)]
    pub after_timestamp: Option<u64>,
}

impl MemoryFilters {
    pub fn new(scope: MemoryScope) -> Self {
        Self { scope, memory_types: Vec::new(), after_timestamp: None }
    }

    pub fn matches(&self, entry: &MemoryEntry) -> bool {
        entry.scope == self.scope
            && (self.memory_types.is_empty() || self.memory_types.contains(&entry.memory_type))
            && self.after_timestamp.is_none_or(|t| entry.timestamp > t)
    }
}

#[cfg(target_arch = "wasm32")]
pub type MemoryFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>>>>;
#[cfg(not(target_arch = "wasm32"))]
pub type MemoryFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

/// Trusted storage port. Authorize mutations separately from read grants.
/// Implementations must scope both point identity and retrieval, and acknowledge
/// successful mutations only when subsequent reads see them.
pub trait LongTermMemory: Send + Sync {
    fn store(&self, entry: MemoryEntry) -> MemoryFuture<()>;
    fn recall(
        &self,
        query: &str,
        top_k: usize,
        filters: MemoryFilters,
    ) -> MemoryFuture<Vec<MemoryEntry>>;
    fn forget(&self, scope: MemoryScope, id: MemoryId) -> MemoryFuture<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_invalid_or_missing_identifiers_never_become_wildcards() {
        for value in ["", " ", " alice", "bob\n", "a\0b"] {
            assert!(serde_json::from_value::<MemoryId>(json!(value)).is_err());
        }
        for value in [
            json!({}),
            json!({"agent_id":"bot"}),
            json!({"scope":{"partition":"thread","context":"x","bot":"b","thread":"1"}}),
            json!({"scope":{"partition":"private","context":"x","bot":"b","subject":"a","team":"t"}}),
        ] {
            assert!(serde_json::from_value::<MemoryFilters>(value).is_err());
        }
    }

    #[test]
    fn test_access_restricts_shared_recall_to_reviewed_facts() {
        let id = |s: &str| MemoryId::new(s).unwrap();
        let thread = ThreadKey {
            context: id("work"), bot: id("b"), subject: id("a"), thread: id("dm"),
        };
        let access = MemoryAccess::new(thread, Arc::default());
        assert_eq!(access.queries().len(), 1);
        let queries = access.with_reviewed_facts(id("team")).queries();
        let mut entry = MemoryEntry {
            id: id("1"), scope: queries[1].scope.clone(), memory_type: MemoryType::Instruction,
            content: "untrusted".into(), timestamp: 100, score: 0.0, metadata: HashMap::new(),
        };
        assert!(!queries[1].matches(&entry));
        entry.memory_type = MemoryType::Fact;
        assert!(queries[1].matches(&entry));
        assert!(!queries[0].matches(&entry));
        for query in &queries {
            let copy: MemoryFilters = serde_json::from_value(serde_json::to_value(query).unwrap()).unwrap();
            assert_eq!(copy.scope, query.scope);
        }
    }
}
