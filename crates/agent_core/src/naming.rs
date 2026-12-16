//! Portable model-facing tool names. Always retain the original identifiers for
//! authorization and dispatch. Aliases are display keys and cannot be decoded.

use sha2::{Digest, Sha256};

const MAX_LEN: usize = 64;

/// The owner of a model-facing tool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolScope {
    /// Platform capability.
    Pf,
    /// App connection.
    App,
    /// Plugin or standalone tool server.
    Plugin,
}

impl ToolScope {
    fn prefix(self) -> &'static str {
        match self {
            Self::Pf => "pf",
            Self::App => "app",
            Self::Plugin => "plugin",
        }
    }
}

/// Check the common lowercase snake_case alphabet. Double underscores separate
/// scope components. Unscoped bootstrap tools are permitted here.
pub fn is_portable_tool_name(name: &str) -> bool {
    name.len() <= MAX_LEN
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name.split("__").all(|part| {
            part.split('_').all(|word| {
                !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
        })
}

/// Check for a complete `scope__namespace__operation` alias.
pub fn is_scoped_tool_name(name: &str) -> bool {
    let mut parts = name.split("__");
    is_portable_tool_name(name)
        && matches!(parts.next(), Some("pf" | "app" | "plugin"))
        && parts.count() == 2
}

fn segment(raw: &str) -> String {
    let mut result = String::new();
    let mut separator = false;
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() {
            if separator && !result.is_empty() {
                result.push('_');
            }
            result.push(char::from(byte.to_ascii_lowercase()));
            separator = false;
        } else {
            separator = true;
        }
    }
    if result.is_empty() {
        result.push_str("unnamed");
    }
    result
}

/// Produce the same alias regardless of catalog order or which other tools are
/// present. Changed or truncated components get a digest of the original tuple.
/// Registries must still reject any duplicate alias before publishing a batch.
pub fn model_alias(scope: ToolScope, namespace: &str, operation: &str) -> String {
    let prefix = scope.prefix();
    let ns = segment(namespace);
    let op = segment(operation);
    let room = MAX_LEN - prefix.len() - 4; // two delimiters
    if ns == namespace && op == operation && ns.len() + op.len() <= room {
        return format!("{prefix}__{ns}__{op}");
    }

    let mut hash = Sha256::new();
    for field in [prefix, namespace, operation] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    let digest = format!("{:x}", hash.finalize());
    let suffix = &digest[..16];
    // Share space between long fields and give unused space to the other.
    let available = room - suffix.len() - 1;
    let ns_len = ns.len().min(available - op.len().min(available / 2));
    let ns = ns[..ns_len].trim_end_matches('_');
    let op = op[..op.len().min(available - ns.len())].trim_end_matches('_');
    format!("{prefix}__{ns}__{op}_{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_portable_names_recognize_bootstrap_and_scoped_tools() {
        assert!(is_portable_tool_name("list_tools"));
        assert!(!is_scoped_tool_name("list_tools"));
        assert_eq!(model_alias(ToolScope::Pf, "web", "search"), "pf__web__search");
        assert!(is_scoped_tool_name("app__123__find_notes"));
        for invalid in ["", "A", "1bad", "Foo.Bar", "a-b", "pf___web__get", "pf__web__", "_x"] {
            assert!(!is_portable_tool_name(invalid), "{invalid}");
        }
        for invalid in ["pf__search", "other__web__get", "pf__web__get__all"] {
            assert!(!is_scoped_tool_name(invalid), "{invalid}");
        }
        assert!(is_portable_tool_name(&"a".repeat(64)));
        assert!(!is_portable_tool_name(&"a".repeat(65)));
    }

    #[test]
    fn test_alias_lossy_components_keep_distinct_stable_identities() {
        let variants = [
            ("a", "b_c"), ("a_b", "c"), ("a", "b.c"), ("a", "b__c"),
            ("A", "b_c"), ("a", "b-c"), ("", "操作"), ("unnamed", "unnamed"),
        ];
        let aliases: std::collections::BTreeSet<_> = variants.into_iter()
            .map(|(ns, op)| model_alias(ToolScope::Plugin, ns, op))
            .collect();
        assert_eq!(aliases.len(), variants.len());
        assert!(aliases.iter().all(|name| is_scoped_tool_name(name)));
        assert!(aliases.contains("plugin__a__b_c"));
        assert!(aliases.contains("plugin__a_b__c"));
    }

    #[test]
    fn test_alias_overlength_preserves_both_components_and_hashes_full_identity() {
        let ns = "account_".repeat(17);
        let op = "search_records".repeat(16);
        let alias = model_alias(ToolScope::App, &ns, &op);
        assert!(is_scoped_tool_name(&alias));
        assert!(alias.starts_with("app__account_") && alias.contains("__search_records"));
        assert_ne!(alias, model_alias(ToolScope::App, &ns, &(op.clone() + "2")));
        assert_ne!(alias, model_alias(ToolScope::App, &(ns.clone() + "2"), &op));
        assert_eq!(alias, model_alias(ToolScope::App, &ns, &op));
    }
}
