//! Permission provider trait and default wildcard-capable permission manager.

use crate::command::CommandSender;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Evaluates permission nodes for command senders and players.
pub trait PermissionProvider: Send + Sync {
    /// Returns `true` if `sender` is granted `permission`.
    fn has_permission(&self, sender: &CommandSender, permission: &str) -> bool;

    /// Returns `true` if the player identified by `uuid` is granted `permission`.
    fn player_has_permission(&self, uuid: Uuid, permission: &str) -> bool;

    /// Returns `true` if the player identified by `uuid` is a server operator.
    fn is_op(&self, uuid: Uuid) -> bool;
}

/// Normalizes a permission node (`trim().to_ascii_lowercase()`) and rejects invalid empty
/// or bare wildcard (`".*"`, `"-"`, `"-.*"`) entries.
fn normalize_node(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if let Some(rest) = trimmed.strip_prefix('-') {
        let pattern = rest.trim();
        if pattern.is_empty() || pattern == ".*" || pattern.starts_with('-') {
            return None;
        }
        Some(format!("-{pattern}"))
    } else if trimmed.is_empty() || trimmed == ".*" {
        None
    } else {
        Some(trimmed)
    }
}

/// Computes the specificity rank `(kind, prefix_len)` for a normalized positive permission
/// pattern against a normalized non-empty required permission.
///
/// Specificity ordering:
/// - Exact match: `(2, pattern.len())`
/// - Prefix wildcard (`prefix.*`): `(1, prefix.len())`
/// - Global wildcard (`*`): `(0, 0)`
fn match_specificity(pattern: &str, required: &str) -> Option<(u8, usize)> {
    if pattern.is_empty() || required.is_empty() || pattern == ".*" || pattern.starts_with('-') {
        return None;
    }
    if pattern == "*" {
        return Some((0, 0));
    }
    if pattern == required {
        return Some((2, pattern.len()));
    }
    if let Some(prefix) = pattern.strip_suffix(".*") {
        if prefix.is_empty() {
            return None;
        }
        if required == prefix
            || (required.len() > prefix.len()
                && required.as_bytes().get(prefix.len()) == Some(&b'.')
                && required.get(..prefix.len()) == Some(prefix))
        {
            return Some((1, prefix.len()));
        }
    }
    None
}

/// Evaluates a single normalized permission set (either per-player or default) against a
/// normalized non-empty required permission.
///
/// Returns `Some(true)` if granted, `Some(false)` if explicitly negated, or `None` if no
/// rule in `nodes` matched. More specific rules override less specific rules, and explicit
/// negation wins ties of equal specificity.
fn evaluate_permission_set(nodes: &HashSet<String>, required: &str) -> Option<bool> {
    let mut best: Option<((u8, usize), bool)> = None;
    for node in nodes {
        let (is_allow, pattern) = match node.strip_prefix('-') {
            Some(negated) => (false, negated.trim()),
            None => (true, node.as_str()),
        };
        let Some(spec) = match_specificity(pattern, required) else {
            continue;
        };
        match best {
            None => best = Some((spec, is_allow)),
            Some((best_spec, best_allow)) => {
                if spec > best_spec || (spec == best_spec && best_allow && !is_allow) {
                    best = Some((spec, is_allow));
                }
            }
        }
    }
    best.map(|(_, allow)| allow)
}

/// Default in-memory permission manager supporting ops, case-insensitive normalized nodes,
/// wildcards (`"*"` / `"prefix.*"`), and explicit negations (`"-node"` / `"-prefix.*"`).
///
/// The server console and server operators are granted every valid non-empty permission.
/// For non-op players, per-player grants and negations override default grants and negations,
/// and more specific rules override broader wildcards (with negation winning equal-specificity ties).
#[derive(Default)]
pub struct DefaultPermissionManager {
    ops: RwLock<HashSet<Uuid>>,
    player_permissions: RwLock<HashMap<Uuid, HashSet<String>>>,
    default_permissions: RwLock<HashSet<String>>,
}

impl DefaultPermissionManager {
    /// Creates an empty [`DefaultPermissionManager`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Promotes `uuid` to server operator.
    pub fn add_op(&self, uuid: Uuid) {
        self.ops.write().insert(uuid);
    }

    /// Demotes `uuid` from server operator. Returns `true` if they were an op.
    pub fn remove_op(&self, uuid: Uuid) -> bool {
        self.ops.write().remove(&uuid)
    }

    /// Grants a permission node, wildcard (`"rustmc.*"` / `"*"`), or explicit negation
    /// (`"-rustmc.command.stop"` / `"-rustmc.admin.*"`) to `uuid`.
    ///
    /// Invalid/empty nodes and bare `".*"` are ignored.
    pub fn grant_permission(&self, uuid: Uuid, permission: impl Into<String>) {
        let raw = permission.into();
        let Some(node) = normalize_node(&raw) else {
            return;
        };
        self.player_permissions
            .write()
            .entry(uuid)
            .or_default()
            .insert(node);
    }

    /// Revokes an exact normalized permission node entry from `uuid`. Returns `true` if present.
    pub fn revoke_permission(&self, uuid: Uuid, permission: &str) -> bool {
        let Some(node) = normalize_node(permission) else {
            return false;
        };
        let mut map = self.player_permissions.write();
        if let Some(perms) = map.get_mut(&uuid) {
            let removed = perms.remove(&node);
            if perms.is_empty() {
                map.remove(&uuid);
            }
            removed
        } else {
            false
        }
    }

    /// Grants a default permission node (or negation) to all players.
    ///
    /// Invalid/empty nodes and bare `".*"` are ignored.
    pub fn grant_default(&self, permission: impl Into<String>) {
        let raw = permission.into();
        let Some(node) = normalize_node(&raw) else {
            return;
        };
        self.default_permissions.write().insert(node);
    }

    /// Revokes a default permission node from all players.
    pub fn revoke_default(&self, permission: &str) -> bool {
        let Some(node) = normalize_node(permission) else {
            return false;
        };
        self.default_permissions.write().remove(&node)
    }

    /// Removes all per-player permission grants and op status for `uuid`.
    pub fn clear_player(&self, uuid: Uuid) {
        self.ops.write().remove(&uuid);
        self.player_permissions.write().remove(&uuid);
    }
}

impl PermissionProvider for DefaultPermissionManager {
    fn has_permission(&self, sender: &CommandSender, permission: &str) -> bool {
        match sender {
            CommandSender::Console => {
                let required = permission.trim().to_ascii_lowercase();
                !(required.is_empty() || required == ".*" || required.starts_with('-'))
            }
            CommandSender::Player { uuid, .. } => self.player_has_permission(*uuid, permission),
        }
    }

    fn player_has_permission(&self, uuid: Uuid, permission: &str) -> bool {
        let required = permission.trim().to_ascii_lowercase();
        if required.is_empty() || required == ".*" || required.starts_with('-') {
            return false;
        }
        if self.is_op(uuid) {
            return true;
        }
        if let Some(perms) = self.player_permissions.read().get(&uuid) {
            if let Some(decision) = evaluate_permission_set(perms, &required) {
                return decision;
            }
        }
        evaluate_permission_set(&self.default_permissions.read(), &required).unwrap_or(false)
    }

    fn is_op(&self, uuid: Uuid) -> bool {
        self.ops.read().contains(&uuid)
    }
}

/// Checks whether a granted permission pattern (`"*"`, `"prefix.*"`, or exact) satisfies `required`.
///
/// Both arguments are compared case-insensitively after trimming whitespace. Empty strings,
/// bare `".*"`, and negation patterns (`"-..."`) always return `false`.
pub fn matches_permission(granted: &str, required: &str) -> bool {
    let granted = granted.trim().to_ascii_lowercase();
    let required = required.trim().to_ascii_lowercase();
    if granted.is_empty()
        || required.is_empty()
        || granted == ".*"
        || required == ".*"
        || granted.starts_with('-')
        || required.starts_with('-')
    {
        return false;
    }
    match_specificity(&granted, &required).is_some()
}
