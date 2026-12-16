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
