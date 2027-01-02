//! Public cross-DSO moderation service API registered via [`crate::ServiceRegistry`].

use crate::server_api::ServerHandle;
use crate::services::CrossDsoService;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Read-only snapshot of an active player mute.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuteSnapshot {
    pub uuid: Uuid,
    pub reason: String,
    pub expires_unix_secs: Option<i64>,
    pub issued_by: String,
}

/// Read-only snapshot of an active temporary or permanent ban record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BanSnapshot {
    pub uuid: Option<Uuid>,
    pub username: Option<String>,
    pub reason: String,
    pub expires_unix_secs: Option<i64>,
    pub issued_by: String,
}

/// Public moderation query and action API registered in [`crate::ServiceRegistry`] as
/// `Arc<dyn ModerationApi>`.
pub trait ModerationApi: Send + Sync {
    /// Returns the currently active mute for `uuid`, if any.
    fn active_mute(&self, uuid: Uuid) -> Option<MuteSnapshot>;

    /// Returns the currently active temporary ban matching `uuid` or `username`, if any.
    fn active_tempban(&self, uuid: Option<Uuid>, username: Option<&str>) -> Option<BanSnapshot>;

    /// Removes any active temporary ban matching `target` (username or UUID string) so `/unban`
    /// can clear tempbans alongside permanent bans. Returns `true` if a tempban was removed.
    fn remove_tempban_by_target(&self, target: &str) -> bool;

    /// Returns the number of currently open player reports awaiting staff review.
    fn open_reports_count(&self) -> usize;

    /// Opens the interactive player report GUI for `reporter` targeting `target_name`.
    /// Returns `true` if opened.
    fn open_report_gui(
        &self,
        _server: &dyn ServerHandle,
        _reporter: Uuid,
        _target_name: &str,
    ) -> bool {
        false
    }
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn ModerationApi`
/// (derived from `"a05777mc.moderation.v1"`, from which `Arc<dyn ModerationApi>` derives its
/// cross-DSO service schema ID).
pub const MODERATION_API_SCHEMA_ID: u128 = crate::plugin::fnv1a_128(b"a05777mc.moderation.v1");

// SAFETY: `MODERATION_API_SCHEMA_ID` is globally unique to `dyn ModerationApi`. Any DSOs compiled
// against the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical
// trait-object vtable layout and method ABI. `Arc<dyn ModerationApi>` automatically implements
// `CrossDsoService` via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn ModerationApi {
    const SCHEMA_ID: u128 = MODERATION_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use crate::services::ServiceRegistry;
    use parking_lot::Mutex;
    use std::sync::Arc;

    struct DummyModeration {
        mute: MuteSnapshot,
        ban: Mutex<Option<BanSnapshot>>,
        reports: usize,
    }

    impl ModerationApi for DummyModeration {
        fn active_mute(&self, uuid: Uuid) -> Option<MuteSnapshot> {
            (uuid == self.mute.uuid).then(|| self.mute.clone())
        }

        fn active_tempban(&self, uuid: Option<Uuid>, username: Option<&str>) -> Option<BanSnapshot> {
            let guard = self.ban.lock();
            let ban = guard.as_ref()?;
            let uuid_match = uuid.is_some() && ban.uuid == uuid;
            let name_match = username.is_some_and(|u| {
                ban.username
                    .as_deref()
                    .is_some_and(|b| b.eq_ignore_ascii_case(u))
            });
            (uuid_match || name_match).then(|| ban.clone())
        }

        fn remove_tempban_by_target(&self, target: &str) -> bool {
            let mut guard = self.ban.lock();
            let matches = guard.as_ref().is_some_and(|b| {
                b.username
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(target))
            });
            if matches {
                *guard = None;
                true
            } else {
                false
            }
        }

        fn open_reports_count(&self) -> usize {
            self.reports
        }
    }

    #[test]
    fn moderation_api_cross_dso_service_round_trip_and_defaults() {
        assert_ne!(MODERATION_API_SCHEMA_ID, 0);
        assert_eq!(
            <dyn ModerationApi as CrossDsoService>::SCHEMA_ID,
            MODERATION_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn ModerationApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn ModerationApi> as CrossDsoService>::SCHEMA_ID,
            MODERATION_API_SCHEMA_ID
        );

        let muted = Uuid::new_v4();
        let banned = Uuid::new_v4();
        let mute_snap = MuteSnapshot {
            uuid: muted,
            reason: "Spam".to_string(),
            expires_unix_secs: Some(1_900_000_000),
            issued_by: "Admin".to_string(),
        };
        let ban_snap = BanSnapshot {
            uuid: Some(banned),
            username: Some("Griefer".to_string()),
            reason: "Cheating".to_string(),
            expires_unix_secs: Some(1_900_086_400),
            issued_by: "Staff".to_string(),
        };

        let services = ServiceRegistry::new();
        let api: Arc<dyn ModerationApi> = Arc::new(DummyModeration {
            mute: mute_snap.clone(),
            ban: Mutex::new(Some(ban_snap.clone())),
            reports: 3,
        });
        services.register(api);

        let fetched = services
            .get::<Arc<dyn ModerationApi>>()
            .expect("ModerationApi service must resolve from ServiceRegistry");
        let mock = MockServerHandle::new();

        assert_eq!(fetched.active_mute(muted), Some(mute_snap));
        assert_eq!(fetched.active_mute(banned), None);
        assert_eq!(
            fetched.active_tempban(Some(banned), None),
            Some(ban_snap.clone())
        );
        assert_eq!(fetched.active_tempban(None, Some("griefer")), Some(ban_snap));
        assert_eq!(fetched.open_reports_count(), 3);
        assert!(!fetched.open_report_gui(&mock, muted, "Griefer"));

        assert!(fetched.remove_tempban_by_target("griefer"));
        assert!(!fetched.remove_tempban_by_target("griefer"));
        assert_eq!(fetched.active_tempban(Some(banned), Some("Griefer")), None);

        assert!(services.remove::<Arc<dyn ModerationApi>>());
        assert!(services.get::<Arc<dyn ModerationApi>>().is_none());
    }
}
