//! Public cross-DSO SkyWars matchmaking, kit/perk GUI & query service API registered via
//! [`crate::ServiceRegistry`].

use crate::server_api::ServerHandle;
use crate::services::{CrossDsoService, ServiceRegistry};
use uuid::Uuid;

/// Public SkyWars service API registered in [`crate::ServiceRegistry`] as `Arc<dyn SkywarsApi>`.
pub trait SkywarsApi: Send + Sync {
    /// Returns `true` if `uuid` is currently in SkyWars (waiting cage, countdown, active, ending,
    /// or spectating).
    fn is_in_skywars(&self, uuid: Uuid) -> bool;

    /// Returns `true` if `uuid` is currently a participant in a waiting, countdown, or active
    /// SkyWars match.
    fn is_in_active_skywars(&self, uuid: Uuid) -> bool;

    /// Returns the arena world name of `uuid`'s current SkyWars match, if any.
    fn player_match_world(&self, uuid: Uuid) -> Option<String>;

    /// Returns `(playing, waiting)` live player counts across all SkyWars matches.
    fn live_counts(&self) -> (usize, usize);

    /// Returns the live player count for the mode identified by `mode_key` (e.g., `"normal"` or
    /// `"insane"`).
    fn mode_live_counts(&self, mode_key: &str) -> usize;

    /// Joins `uuid` (or their party, if applicable) into the SkyWars mode identified by `mode_key`.
    /// Returns `true` if joined successfully.
    fn join_mode(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        mode_key: &str,
    ) -> bool;

    /// Opens the interactive SkyWars mode selector GUI for `uuid`. Returns `true` if opened.
    fn open_mode_selector(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool;

    /// Opens the interactive SkyWars kit selector GUI for `uuid`. Returns `true` if opened.
    fn open_kit_selector(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool;

    /// Opens the interactive SkyWars perk manager GUI for `uuid`. Returns `true` if opened.
    fn open_perk_manager(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool;

    /// Returns `(total_wins, total_kills)` for `uuid`.
    fn player_wins_and_kills(&self, uuid: Uuid) -> (u32, u32);
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn SkywarsApi`
/// (derived from `"a05777mc.skywars.v1"`, from which `Arc<dyn SkywarsApi>` derives its
/// cross-DSO service schema ID).
pub const SKYWARS_API_SCHEMA_ID: u128 = crate::plugin::fnv1a_128(b"a05777mc.skywars.v1");

// SAFETY: `SKYWARS_API_SCHEMA_ID` is globally unique to `dyn SkywarsApi`. Any DSOs compiled against
// the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical trait-object
// vtable layout and method ABI. `Arc<dyn SkywarsApi>` automatically implements `CrossDsoService`
// via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn SkywarsApi {
    const SCHEMA_ID: u128 = SKYWARS_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use std::sync::Arc;

    struct DummySkywars {
        player: Uuid,
        spectator: Uuid,
    }

    impl SkywarsApi for DummySkywars {
        fn is_in_skywars(&self, uuid: Uuid) -> bool {
            uuid == self.player || uuid == self.spectator
        }

        fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
            uuid == self.player
        }

        fn player_match_world(&self, uuid: Uuid) -> Option<String> {
            self.is_in_skywars(uuid)
                .then(|| "skywars_arena_1".to_string())
        }

        fn live_counts(&self) -> (usize, usize) {
            (10, 4)
        }

        fn mode_live_counts(&self, mode_key: &str) -> usize {
            match mode_key {
                "normal" => 8,
                "insane" => 6,
                _ => 0,
            }
        }

        fn join_mode(
            &self,
            _server: &dyn ServerHandle,
            _services: &ServiceRegistry,
            _uuid: Uuid,
            mode_key: &str,
        ) -> bool {
            matches!(mode_key, "normal" | "insane")
        }

        fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
            true
        }

        fn open_kit_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
            true
        }

        fn open_perk_manager(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
            true
        }

        fn player_wins_and_kills(&self, uuid: Uuid) -> (u32, u32) {
            if uuid == self.player {
                (14, 83)
            } else {
                (0, 0)
            }
        }
    }

    #[test]
    fn skywars_api_cross_dso_service_round_trip() {
        assert_ne!(SKYWARS_API_SCHEMA_ID, 0);
        assert_eq!(
            <dyn SkywarsApi as CrossDsoService>::SCHEMA_ID,
            SKYWARS_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn SkywarsApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn SkywarsApi> as CrossDsoService>::SCHEMA_ID,
            SKYWARS_API_SCHEMA_ID
        );

        let player = Uuid::new_v4();
        let spectator = Uuid::new_v4();
        let other = Uuid::new_v4();
        let services = ServiceRegistry::new();
        let api: Arc<dyn SkywarsApi> = Arc::new(DummySkywars { player, spectator });
        services.register(api);

        let fetched = services
            .get::<Arc<dyn SkywarsApi>>()
            .expect("SkywarsApi service must resolve from ServiceRegistry");
        let mock = MockServerHandle::new();

        assert!(fetched.is_in_skywars(player));
        assert!(fetched.is_in_active_skywars(player));
        assert!(fetched.is_in_skywars(spectator));
        assert!(!fetched.is_in_active_skywars(spectator));
        assert!(!fetched.is_in_skywars(other));
        assert!(!fetched.is_in_active_skywars(other));
        assert_eq!(
            fetched.player_match_world(player).as_deref(),
            Some("skywars_arena_1")
        );
        assert_eq!(
            fetched.player_match_world(spectator).as_deref(),
            Some("skywars_arena_1")
        );
        assert_eq!(fetched.player_match_world(other), None);
        assert_eq!(fetched.live_counts(), (10, 4));
        assert_eq!(fetched.mode_live_counts("normal"), 8);
        assert_eq!(fetched.mode_live_counts("insane"), 6);
        assert_eq!(fetched.mode_live_counts("unknown"), 0);
        assert!(fetched.join_mode(&mock, &services, other, "normal"));
        assert!(fetched.join_mode(&mock, &services, other, "insane"));
        assert!(!fetched.join_mode(&mock, &services, other, "mega"));
        assert!(fetched.open_mode_selector(&mock, other));
        assert!(fetched.open_kit_selector(&mock, other));
        assert!(fetched.open_perk_manager(&mock, other));
        assert_eq!(fetched.player_wins_and_kills(player), (14, 83));
        assert_eq!(fetched.player_wins_and_kills(other), (0, 0));

        assert!(services.remove::<Arc<dyn SkywarsApi>>());
        assert!(services.get::<Arc<dyn SkywarsApi>>().is_none());
    }
}
