//! Permission provider trait and default wildcard-capable permission manager.

use crate::command::CommandSender;
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap, HashSet};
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

    /// Grants a permission node, wildcard (`"a05777mc.*"` / `"*"`), or explicit negation
    /// (`"-a05777mc.command.stop"` / `"-a05777mc.admin.*"`) to `uuid`.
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

    /// Returns a sorted snapshot of all server operator UUIDs.
    pub fn list_ops(&self) -> Vec<Uuid> {
        let mut ops: Vec<Uuid> = self.ops.read().iter().copied().collect();
        ops.sort();
        ops
    }

    /// Returns a deterministic snapshot of all per-player normalized permission nodes,
    /// with sorted permissions per UUID and omitting any players with empty sets.
    pub fn list_player_permissions(&self) -> BTreeMap<Uuid, Vec<String>> {
        let map = self.player_permissions.read();
        let mut snapshot = BTreeMap::new();
        for (&uuid, perms) in map.iter() {
            if perms.is_empty() {
                continue;
            }
            let mut sorted: Vec<String> = perms.iter().cloned().collect();
            sorted.sort();
            snapshot.insert(uuid, sorted);
        }
        snapshot
    }

    /// Merges persisted operator UUIDs and per-player permission lists into this manager.
    ///
    /// Permission strings are normalized using the same rules as [`Self::grant_permission`];
    /// invalid/empty patterns are ignored and empty permission sets are omitted. Locks `ops`
    /// and `player_permissions` sequentially (never nested) to avoid lock-ordering hazards.
    pub fn load_persisted(
        &self,
        ops: impl IntoIterator<Item = Uuid>,
        player_perms: impl IntoIterator<Item = (Uuid, Vec<String>)>,
    ) {
        let ops_batch: Vec<Uuid> = ops.into_iter().collect();
        let perms_batch: Vec<(Uuid, Vec<String>)> = player_perms
            .into_iter()
            .filter_map(|(uuid, nodes)| {
                let normalized: Vec<String> = nodes
                    .into_iter()
                    .filter_map(|raw| normalize_node(&raw))
                    .collect();
                if normalized.is_empty() {
                    None
                } else {
                    Some((uuid, normalized))
                }
            })
            .collect();

        if !ops_batch.is_empty() {
            let mut ops_guard = self.ops.write();
            ops_guard.extend(ops_batch);
        }
        if !perms_batch.is_empty() {
            let mut perms_guard = self.player_permissions.write();
            for (uuid, nodes) in perms_batch {
                perms_guard.entry(uuid).or_default().extend(nodes);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_ops_list_player_permissions_and_load_persisted_round_trip() {
        let u1 = Uuid::from_u128(1);
        let u2 = Uuid::from_u128(2);
        let u3 = Uuid::from_u128(3);

        let src = DefaultPermissionManager::new();
        src.add_op(u3);
        src.add_op(u1);
        assert_eq!(src.list_ops(), vec![u1, u3]);

        src.grant_permission(u2, "  a05777MC.Chat.Color ");
        src.grant_permission(u2, "a05777mc.admin.*");
        src.grant_permission(u2, "-a05777mc.admin.stop");
        src.grant_permission(u1, "a05777mc.play");
        // Grant and immediately revoke for u3 -> must be omitted from snapshot.
        src.grant_permission(u3, "temp.perm");
        assert!(src.revoke_permission(u3, "temp.perm"));

        let ops_snap = src.list_ops();
        let perms_snap = src.list_player_permissions();
        assert_eq!(ops_snap, vec![u1, u3]);
        assert_eq!(perms_snap.len(), 2);
        assert!(!perms_snap.contains_key(&u3));
        assert_eq!(perms_snap[&u1], vec!["a05777mc.play".to_string()]);
        assert_eq!(
            perms_snap[&u2],
            vec![
                "-a05777mc.admin.stop".to_string(),
                "a05777mc.admin.*".to_string(),
                "a05777mc.chat.color".to_string(),
            ]
        );

        // Reload into a manager that already has pre-existing state to verify merge behavior
        // plus normalization and rejection of invalid/empty entries.
        let dst = DefaultPermissionManager::new();
        dst.add_op(u2);
        dst.grant_permission(u1, "existing.node");

        let mut persisted_perms: Vec<(Uuid, Vec<String>)> = perms_snap.into_iter().collect();
        persisted_perms.push((
            u3,
            vec!["".to_string(), "  ".to_string(), ".*".to_string(), "--bad".to_string()],
        ));
        persisted_perms.push((u2, vec!["  UPPER.NODE  ".to_string()]));

        dst.load_persisted(ops_snap, persisted_perms);

        assert_eq!(dst.list_ops(), vec![u1, u2, u3]);
        assert!(dst.is_op(u1));
        assert!(dst.is_op(u2));
        assert!(dst.is_op(u3));

        let merged = dst.list_player_permissions();
        assert!(!merged.contains_key(&u3));
        assert_eq!(
            merged[&u1],
            vec!["a05777mc.play".to_string(), "existing.node".to_string()]
        );
        assert_eq!(
            merged[&u2],
            vec![
                "-a05777mc.admin.stop".to_string(),
                "a05777mc.admin.*".to_string(),
                "a05777mc.chat.color".to_string(),
                "upper.node".to_string(),
            ]
        );
        assert!(dst.player_has_permission(u2, "upper.node"));
    }
}
