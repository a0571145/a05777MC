//! Public cross-DSO Duels matchmaking, kit editor & query service API registered via
//! [`crate::ServiceRegistry`].

use crate::server_api::ServerHandle;
use crate::services::{CrossDsoService, ServiceRegistry};
use uuid::Uuid;

/// Public Duels service API registered in [`crate::ServiceRegistry`] as `Arc<dyn DuelsApi>`.
pub trait DuelsApi: Send + Sync {
    /// Returns `true` if `uuid` is currently in an active duel match, spectating, or queued.
    fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool;

    /// Returns `true` if `uuid` is currently participating in an active duel match.
    fn is_in_active_duel(&self, uuid: Uuid) -> bool;

    /// Returns the arena world name of `uuid`'s current duel match, if any.
    fn player_match_world(&self, uuid: Uuid) -> Option<String>;

    /// Returns `(playing, queued)` live player counts across all Duels modes.
    fn live_counts(&self) -> (usize, usize);

    /// Returns `(playing, queued)` live player counts for the mode identified by `mode_key`.
    fn mode_live_counts(&self, mode_key: &str) -> (usize, usize);

    /// Opens the interactive Duels mode selector GUI for `uuid`. Returns `true` if opened.
    fn open_mode_selector(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool;

    /// Opens the interactive Duels kit editor GUI for `uuid` (optionally pre-selecting `mode_key`).
    /// Returns `true` if opened.
    fn open_kit_editor(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        mode_key: Option<&str>,
    ) -> bool;

    /// Enqueues `uuid` (or their party, if applicable) into the default queue for `mode_key`.
    /// Returns `true` if queued successfully.
    fn enqueue_mode_default(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        mode_key: &str,
    ) -> bool;

    /// Starts a private party duel between `team_a` and `team_b` in `mode_key`, initiated by
    /// `leader`.
    #[allow(clippy::too_many_arguments)]
    fn start_party_duel(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        leader: Uuid,
        team_a: Vec<Uuid>,
        team_b: Vec<Uuid>,
        mode_key: &str,
    ) -> Result<(), String>;

    /// Returns `(total_wins, streak)` for `uuid`.
    fn player_wins_and_streak(&self, uuid: Uuid) -> (u32, u32);
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn DuelsApi`
/// (derived from `"a05777mc.duels.v1"`, from which `Arc<dyn DuelsApi>` derives its
/// cross-DSO service schema ID).
pub const DUELS_API_SCHEMA_ID: u128 = crate::plugin::fnv1a_128(b"a05777mc.duels.v1");

// SAFETY: `DUELS_API_SCHEMA_ID` is globally unique to `dyn DuelsApi`. Any DSOs compiled against
// the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical trait-object
// vtable layout and method ABI. `Arc<dyn DuelsApi>` automatically implements `CrossDsoService`
// via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn DuelsApi {
    const SCHEMA_ID: u128 = DUELS_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use std::sync::Arc;

    struct DummyDuels {
        fighter: Uuid,
    }

    impl DuelsApi for DummyDuels {
        fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
            uuid == self.fighter
        }

        fn is_in_active_duel(&self, uuid: Uuid) -> bool {
            uuid == self.fighter
        }

        fn player_match_world(&self, uuid: Uuid) -> Option<String> {
            (uuid == self.fighter).then(|| "duels_arena_1".to_string())
        }

        fn live_counts(&self) -> (usize, usize) {
            (4, 2)
        }

        fn mode_live_counts(&self, mode_key: &str) -> (usize, usize) {
            if mode_key == "classic" {
                (2, 1)
            } else {
                (0, 0)
            }
        }

        fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
            true
        }

        fn open_kit_editor(
            &self,
            _server: &dyn ServerHandle,
            _uuid: Uuid,
            mode_key: Option<&str>,
        ) -> bool {
            mode_key.is_none_or(|k| !k.is_empty())
        }

        fn enqueue_mode_default(
            &self,
            _server: &dyn ServerHandle,
            _services: &ServiceRegistry,
            _uuid: Uuid,
            mode_key: &str,
        ) -> bool {
            !mode_key.is_empty()
        }

        fn start_party_duel(
            &self,
            _server: &dyn ServerHandle,
            _services: &ServiceRegistry,
            _leader: Uuid,
            team_a: Vec<Uuid>,
            team_b: Vec<Uuid>,
            mode_key: &str,
        ) -> Result<(), String> {
            if team_a.is_empty() || team_b.is_empty() || mode_key.is_empty() {
                Err("invalid teams or mode".to_string())
            } else {
                Ok(())
            }
        }

        fn player_wins_and_streak(&self, uuid: Uuid) -> (u32, u32) {
            if uuid == self.fighter {
                (25, 7)
            } else {
                (0, 0)
            }
        }
    }

    #[test]
    fn duels_api_cross_dso_service_round_trip() {
        assert_ne!(DUELS_API_SCHEMA_ID, 0);
        assert_eq!(
            <dyn DuelsApi as CrossDsoService>::SCHEMA_ID,
            DUELS_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn DuelsApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn DuelsApi> as CrossDsoService>::SCHEMA_ID,
            DUELS_API_SCHEMA_ID
        );

        let fighter = Uuid::new_v4();
        let other = Uuid::new_v4();
        let services = ServiceRegistry::new();
        let api: Arc<dyn DuelsApi> = Arc::new(DummyDuels { fighter });
        services.register(api);

        let fetched = services
            .get::<Arc<dyn DuelsApi>>()
            .expect("DuelsApi service must resolve from ServiceRegistry");
        let mock = MockServerHandle::new();

        assert!(fetched.is_in_duel_or_queue(fighter));
        assert!(fetched.is_in_active_duel(fighter));
        assert!(!fetched.is_in_duel_or_queue(other));
        assert_eq!(
            fetched.player_match_world(fighter).as_deref(),
            Some("duels_arena_1")
        );
        assert_eq!(fetched.live_counts(), (4, 2));
        assert_eq!(fetched.mode_live_counts("classic"), (2, 1));
        assert_eq!(fetched.mode_live_counts("sumo"), (0, 0));
        assert!(fetched.open_mode_selector(&mock, other));
        assert!(fetched.open_kit_editor(&mock, other, Some("uhc")));
        assert!(fetched.enqueue_mode_default(&mock, &services, other, "boxing"));
        assert!(fetched
            .start_party_duel(&mock, &services, fighter, vec![fighter], vec![other], "combo")
            .is_ok());
        assert!(fetched
            .start_party_duel(&mock, &services, fighter, vec![], vec![other], "combo")
            .is_err());
        assert_eq!(fetched.player_wins_and_streak(fighter), (25, 7));
        assert_eq!(fetched.player_wins_and_streak(other), (0, 0));

        assert!(services.remove::<Arc<dyn DuelsApi>>());
        assert!(services.get::<Arc<dyn DuelsApi>>().is_none());
    }
}
