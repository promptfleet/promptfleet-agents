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

/// Where a host offers an operation. Deployment and publication are positive
/// grants. A personal preference may only narrow either grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Offer {
    Application,
    Deployment { assigned: bool },
    Teammate { assigned: bool, published: bool },
}

/// Host observations for this operation. An installation or an enabled
/// setting alone does not establish a connection or authorize a side effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Readiness {
    Ready,
    Review,
    Connection,
    Unavailable,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    OnRequest,
    Review,
    Connection,
    Unavailable,
    Unsupported,
    Account,
    Owner,
    Reconfirm,
}

/// A short discovery key selects one release within the current catalog.
/// A listing can explain a missing grant, but cannot confer it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry<'a> {
    pub key: &'a str,
    pub spec: CapabilitySpec<'a>,
    pub decision: Decision,
}

/// Validated metadata shared by automatic discovery and explicit loading.
/// Keep credentials, executor state and implementation-specific tools outside.
#[derive(Debug)]
pub struct Catalog<'a>(std::collections::BTreeMap<&'a str, Entry<'a>>);

impl<'a> Catalog<'a> {
    /// Build atomically. No first-wins or last-wins behavior for collisions.
    pub fn new(entries: impl IntoIterator<Item = Entry<'a>>) -> Result<Self, &'static str> {
        let mut index = std::collections::BTreeMap::new();
        let mut releases = std::collections::BTreeSet::new();
        let mut names = std::collections::BTreeSet::new();
        for entry in entries {
            let spec = entry.spec;
            if !crate::naming::is_portable_tool_name(entry.key) || spec.id.trim().is_empty()
                || spec.version == 0 || spec.description.trim().is_empty()
                || !releases.insert(spec.id) || index.insert(entry.key, entry).is_some()
                || spec.operations.iter().any(|op| {
                    !crate::naming::is_scoped_tool_name(op) || !names.insert(*op)
                })
            {
                return Err("Invalid or ambiguous catalog binding");
            }
        }
        Ok(Self(index))
    }

    /// The caller can render this small, ordered index without loading any schemas.
    pub fn entries(&self) -> impl Iterator<Item = &Entry<'a>> {
        self.0.values()
    }

    /// Use a freshly resolved catalog at activation. A reviewed item can
    /// become callable only after its owner confirms the required scope.
    pub fn select(&self, key: &str) -> Option<CapabilitySpec<'a>> {
        self.0.get(key).filter(|e| e.decision == Decision::OnRequest).map(|e| e.spec)
    }
}

/// A local explanation, never a transferable permission. A host must resolve
/// again against current grants before it executes the selected operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Access {
    pub offer: Offer,
    pub account_allows: bool,
    pub owner_enabled: bool,
    pub consent_current: bool,
}

impl Access {
    pub fn new(offer: Offer) -> Self {
        Self { offer, account_allows: true, owner_enabled: true, consent_current: true }
    }

    pub fn resolve(self, readiness: Readiness) -> Decision {
        let offered = match self.offer {
            Offer::Application => true,
            Offer::Deployment { assigned } => assigned,
            Offer::Teammate { assigned, published } => assigned && published,
        };
        if readiness == Readiness::Unsupported { return Decision::Unsupported; }
        if !offered || !self.account_allows { return Decision::Account; }
        if !self.owner_enabled { return Decision::Owner; }
        if !self.consent_current { return Decision::Reconfirm; }
        match readiness {
            Readiness::Ready => Decision::OnRequest,
            Readiness::Review => Decision::Review,
            Readiness::Connection => Decision::Connection,
            Readiness::Unavailable => Decision::Unavailable,
            Readiness::Unsupported => Decision::Unsupported,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_catalog_cannot_load_unreviewed_or_ambiguous_names() {
        let a = Entry {
            key: "lookup", decision: Decision::Review,
            spec: CapabilitySpec { id: "web.lookup", version: 1, description: "Public lookup.",
                operations: &["pf__web__lookup"] },
        };
        let b = Entry { key: "summarize", decision: Decision::OnRequest,
            spec: CapabilitySpec { id: "summary", description: "Summarize public facts.",
                operations: &[], ..a.spec } };
        let index = Catalog::new([b, a]).unwrap();
        assert_eq!(index.entries().map(|e| e.key).collect::<Vec<_>>(), ["lookup", "summarize"]);
        assert_eq!(index.select("lookup"), None);
        assert_eq!(index.select("pf__web__lookup"), None);
        assert_eq!(index.select("summarize"), Some(b.spec));
        assert!(Catalog::new([a, Entry { key: a.key, ..b }]).is_err());
        assert!(Catalog::new([a, Entry { spec: CapabilitySpec { id: "other", ..a.spec }, ..b }]).is_err());
        assert!(Catalog::new([Entry { key: "bad.key", ..a }]).is_err());
        assert!(Catalog::new([Entry { spec: CapabilitySpec { operations: &["lookup"], ..a.spec }, ..a }]).is_err());
    }

    #[test]
    fn test_application_respects_opt_out_and_separate_operation_grants() {
        let base = Access::new(Offer::Application);
        assert_eq!(base.resolve(Readiness::Ready), Decision::OnRequest);
        assert_eq!(base.resolve(Readiness::Review), Decision::Review);
        assert_eq!(base.resolve(Readiness::Connection), Decision::Connection);
        let off = Access { owner_enabled: false, ..base };
        assert_eq!(off.resolve(Readiness::Connection), Decision::Owner);
        let revoked = Access { consent_current: false, ..base };
        assert_eq!(revoked.resolve(Readiness::Ready), Decision::Reconfirm);
        assert_eq!(off.resolve(Readiness::Unsupported), Decision::Unsupported);
    }

    #[test]
    fn test_deployment_and_publication_are_positive_grants_that_users_can_only_narrow() {
        for assigned in [false, true] {
            let agent = Access::new(Offer::Deployment { assigned });
            assert_eq!(agent.resolve(Readiness::Ready) == Decision::OnRequest, assigned);
            for published in [false, true] {
                let member = Access::new(Offer::Teammate { assigned, published });
                assert_eq!(member.resolve(Readiness::Ready) == Decision::OnRequest, assigned && published);
                let opt_out = Access { owner_enabled: false, ..member };
                assert_ne!(opt_out.resolve(Readiness::Ready), Decision::OnRequest);
                let restricted = Access { account_allows: false, ..member };
                assert_eq!(restricted.resolve(Readiness::Ready), Decision::Account);
            }
        }
    }
}
