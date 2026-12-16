//! Portable metadata for discovering a task-scoped capability. No executors,
//! credentials, account references or permission decisions travel with it.
use serde::{Deserialize, Serialize};

/// A version covers the guide and the operations together. A host may borrow
/// the descriptor from its built-ins or a resolved package manifest.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct CapabilitySpec<'a> {
    pub id: &'a str,
    pub version: u32,
    pub description: &'a str,
    pub operations: &'a [&'a str],
}

impl CapabilitySpec<'_> {
    /// Discover only complete capabilities. A partial set of permissions
    /// cannot safely run instructions written for the whole set.
    pub fn available(&self, allowed: &[&str]) -> bool {
        self.operations.iter().all(|op| allowed.contains(op))
    }
}

/// An exact binding for a particular assignment. A change to a parameter
/// schema (including a different set of permitted targets) changes this pin.
/// Possession of a pin never grants an operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityPin {
    pub id: String,
    pub version: u32,
    pub sha256: String,
}
