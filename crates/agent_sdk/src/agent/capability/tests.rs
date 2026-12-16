use super::*;
use serde_json::json;
use std::sync::Arc;

const EDIT: Release<'static> = Release {
    spec: CapabilitySpec {
        id: "document.edit", version: 1, description: "Edit one selected document.",
        operations: &["read_block", "edit_block"],
    },
    instructions: "Read the selected block before proposing an edit.",
};

fn tool(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        kind: ToolKind::Function,
        description: None,
        parameters: json!({"type":"object","properties":{"id":{"type":"string","enum":["a"]}}}),
        strict: true,
        parallel_ok: false,
        executor: ToolExecutor::Simple(Arc::new(|_| panic!("activation must not execute a tool"))),
    }
}

fn tools() -> Vec<ToolSpec> {
    EDIT.spec.operations.iter().map(|name| tool(name)).collect()
}

fn base() -> Activation {
    Activation::new("base".into(), ToolRegistry::new())
}

#[test]
fn test_activation_partial_or_wrong_grant_leaves_no_guide_or_tools() {
    let mut run = base();
    let allowed = EDIT.spec.operations;
    assert!(!EDIT.spec.available(&["read_block"]));
    assert!(run.activate(EDIT, &["read_block"], tools(), None).is_err());
    let missing = Release { instructions: " ", ..EDIT };
    assert!(run.activate(missing, allowed, tools(), None).is_err());
    for specs in [
        vec![tool("read_block")],
        vec![tool("read_block"), tool("edit_record")],
        vec![tool("read_block"), tool("read_block")],
    ] {
        assert!(run.activate(EDIT, allowed, specs, None).is_err());
    }
    assert!(run.pin(EDIT.spec.id).is_none());
    let (prompt, registry) = run.into_parts();
    assert_eq!(prompt, "base");
    assert!(registry.is_empty());
}

#[test]
fn test_pinned_activation_requires_same_contract_and_fresh_permission() {
    let mut first = base();
    let allowed = EDIT.spec.operations;
    first.activate(EDIT, allowed, tools(), None).unwrap();
    let pin = first.pin(EDIT.spec.id);
    assert!(pin.is_some());
    let mut retry = base();
    let changed = Release { instructions: "Replace the entire document.", ..EDIT };
    assert!(retry.activate(changed, allowed, tools(), pin).is_err());
    let mut different_target = tools();
    different_target[0].parameters["properties"]["id"]["enum"] = json!(["b"]);
    assert!(retry.activate(EDIT, allowed, different_target, pin).is_err());
    assert!(retry.activate(EDIT, &[], tools(), pin).is_err());
    let mut reordered = tools();
    reordered.reverse();
    retry.activate(EDIT, allowed, reordered, pin).unwrap();
    let (prompt, registry) = retry.into_parts();
    assert_eq!(prompt, format!("base\n{}", EDIT.instructions));
    assert_eq!(registry.len(), 2);
}

#[test]
fn test_activation_collision_preserves_existing_tool_and_prompt() {
    let mut existing = ToolRegistry::new();
    let mut original = tool("edit_block");
    original.description = Some("original".into());
    existing.try_register(original).unwrap();
    let mut run = Activation::new("base".into(), existing);
    assert!(run.activate(EDIT, EDIT.spec.operations, tools(), None).is_err());
    let (prompt, registry) = run.into_parts();
    assert_eq!(prompt, "base");
    assert_eq!(registry.len(), 1);
    assert_eq!(registry.get("edit_block").unwrap().description.as_deref(), Some("original"));
}

#[cfg(not(target_arch = "wasm32"))]
#[tokio::test]
async fn test_activation_and_filtering_keep_the_host_gate_on_new_tools() {
    use crate::agent::tools::{ToolExecutionGate, ToolGateDecision, ToolGateOutcome, ToolGateRequest};
    use crate::agent::ToolContext;

    struct Revoked;
    impl ToolExecutionGate for Revoked {
        fn evaluate(
            &self,
            req: ToolGateRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ToolGateOutcome, String>> + Send>> {
            Box::pin(async move {
                Ok(ToolGateOutcome {
                    decision: ToolGateDecision::Deny { reason: "revoked".into() },
                    arguments: req.arguments,
                })
            })
        }
    }

    let registry = ToolRegistry::new().with_execution_gate(Arc::new(Revoked));
    let mut run = Activation::new(String::new(), registry);
    run.activate(EDIT, EDIT.spec.operations, tools(), None).unwrap();
    let (_, mut registry) = run.into_parts();
    assert_eq!(registry.names().collect::<Vec<_>>(), ["edit_block", "read_block"]);
    registry.retain(|name| name == "read_block");
    assert_eq!(registry.names().collect::<Vec<_>>(), ["read_block"]);
    let op = registry.get("read_block").unwrap();
    let dispatch = registry.prepare(op, json!({"id":"a"}), ToolContext::default()).await;
    assert!(matches!(dispatch, Err(reason) if reason.contains("revoked")));
}

#[test]
fn test_skill_only_release_grants_no_tools_and_cannot_rebind_its_identity() {
    let instructions = Release {
        spec: CapabilitySpec {
            id: "summary",
            version: 1,
            description: "Summarize supplied notes.",
            operations: &[],
        },
        instructions: "Use the supplied text only.",
    };
    let mut run = base();
    run.activate(instructions, &[], vec![], None).unwrap();
    let mut duplicate = instructions;
    duplicate.spec.version += 1;
    assert!(run.activate(duplicate, &[], vec![], None).is_err());
    let (prompt, registry) = run.into_parts();
    assert_eq!(prompt, "base\nUse the supplied text only.");
    assert!(registry.is_empty());
}
