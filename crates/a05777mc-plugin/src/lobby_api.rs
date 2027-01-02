//! Public cross-DSO lobby routing & query service API registered via [`crate::ServiceRegistry`].

use crate::server_api::ServerHandle;
use crate::services::CrossDsoService;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Logical tier of a persistent lobby world.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum LobbyKind {
    Main,
    BedWars,
    Duels,
    SkyWars,
}

/// Public lobby routing and query API registered in [`crate::ServiceRegistry`] as
/// `Arc<dyn LobbyApi>`.
pub trait LobbyApi: Send + Sync {
    /// Returns the world name of the primary/main lobby.
    fn main_lobby_world(&self) -> String;

    /// Returns the world name of the BedWars lobby, if enabled/configured.
    fn bedwars_lobby_world(&self) -> Option<String>;

    /// Returns the world name of the Duels lobby, if enabled/configured.
    fn duels_lobby_world(&self) -> Option<String>;

    /// Returns the SkyWars sub-lobby world name, if configured and active.
    fn skywars_lobby_world(&self) -> Option<String> {
        None
    }

    /// Returns `true` if `world` is any configured lobby world.
    fn is_lobby_world(&self, world: &str) -> bool;

    /// Returns the [`LobbyKind`] associated with `world`, if it is a configured lobby world.
    fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind>;

    /// Transfers player `uuid` to the lobby world corresponding to `kind`, restoring lobby state.
    /// Returns `true` if the player was successfully sent.
    fn send_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool;

    /// Transfers player `uuid` to the main lobby world (defaults to [`Self::send_to_lobby`] with
    /// [`LobbyKind::Main`]).
    fn send_to_lobby_world(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.send_to_lobby(server, uuid, LobbyKind::Main)
    }
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn LobbyApi`
/// (derived from `"a05777mc.lobby.v1"`, from which `Arc<dyn LobbyApi>` derives its
/// cross-DSO service schema ID).
pub const LOBBY_API_SCHEMA_ID: u128 = crate::plugin::fnv1a_128(b"a05777mc.lobby.v1");

// SAFETY: `LOBBY_API_SCHEMA_ID` is globally unique to `dyn LobbyApi`. Any DSOs compiled against
// the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical trait-object
// vtable layout and method ABI. `Arc<dyn LobbyApi>` automatically implements `CrossDsoService`
// via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn LobbyApi {
    const SCHEMA_ID: u128 = LOBBY_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use crate::services::ServiceRegistry;
    use parking_lot::Mutex;
    use std::sync::Arc;

    struct DummyLobby {
        sent: Mutex<Vec<(Uuid, LobbyKind)>>,
    }

    impl LobbyApi for DummyLobby {
        fn main_lobby_world(&self) -> String {
            "lobby".to_string()
        }

        fn bedwars_lobby_world(&self) -> Option<String> {
            Some("bedwars_lobby".to_string())
        }

        fn duels_lobby_world(&self) -> Option<String> {
            Some("duels_lobby".to_string())
        }

        fn skywars_lobby_world(&self) -> Option<String> {
            Some("skywars_lobby".to_string())
        }

        fn is_lobby_world(&self, world: &str) -> bool {
            self.lobby_kind_of(world).is_some()
        }

        fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
            match world {
                "lobby" => Some(LobbyKind::Main),
                "bedwars_lobby" => Some(LobbyKind::BedWars),
                "duels_lobby" => Some(LobbyKind::Duels),
                "skywars_lobby" => Some(LobbyKind::SkyWars),
                _ => None,
            }
        }

        fn send_to_lobby(&self, _server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
            self.sent.lock().push((uuid, kind));
            true
        }
    }

    struct MinimalLobby;

    impl LobbyApi for MinimalLobby {
        fn main_lobby_world(&self) -> String {
            "lobby".to_string()
        }

        fn bedwars_lobby_world(&self) -> Option<String> {
            None
        }

        fn duels_lobby_world(&self) -> Option<String> {
            None
        }

        fn is_lobby_world(&self, world: &str) -> bool {
            world == "lobby"
        }

        fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
            (world == "lobby").then_some(LobbyKind::Main)
        }

        fn send_to_lobby(&self, _server: &dyn ServerHandle, _uuid: Uuid, _kind: LobbyKind) -> bool {
            true
        }
    }

    #[test]
    fn lobby_api_cross_dso_service_round_trip_and_default_delegation() {
        assert_ne!(LOBBY_API_SCHEMA_ID, 0);
        assert_eq!(
            <dyn LobbyApi as CrossDsoService>::SCHEMA_ID,
            LOBBY_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn LobbyApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn LobbyApi> as CrossDsoService>::SCHEMA_ID,
            LOBBY_API_SCHEMA_ID
        );

        let minimal = MinimalLobby;
        assert_eq!(minimal.skywars_lobby_world(), None);

        let dummy = Arc::new(DummyLobby {
            sent: Mutex::new(Vec::new()),
        });
        let services = ServiceRegistry::new();
        let api: Arc<dyn LobbyApi> = dummy.clone();
        services.register(api);

        let fetched = services
            .get::<Arc<dyn LobbyApi>>()
            .expect("LobbyApi service must resolve from ServiceRegistry");
        let mock = MockServerHandle::new();
        let player = Uuid::new_v4();

        assert_eq!(fetched.main_lobby_world(), "lobby");
        assert_eq!(
            fetched.bedwars_lobby_world().as_deref(),
            Some("bedwars_lobby")
        );
        assert_eq!(fetched.duels_lobby_world().as_deref(), Some("duels_lobby"));
        assert_eq!(
            fetched.skywars_lobby_world().as_deref(),
            Some("skywars_lobby")
        );
        assert!(fetched.is_lobby_world("lobby"));
        assert!(fetched.is_lobby_world("bedwars_lobby"));
        assert!(fetched.is_lobby_world("duels_lobby"));
        assert!(fetched.is_lobby_world("skywars_lobby"));
        assert!(!fetched.is_lobby_world("arena_1"));
        assert_eq!(fetched.lobby_kind_of("lobby"), Some(LobbyKind::Main));
        assert_eq!(
            fetched.lobby_kind_of("bedwars_lobby"),
            Some(LobbyKind::BedWars)
        );
        assert_eq!(fetched.lobby_kind_of("duels_lobby"), Some(LobbyKind::Duels));
        assert_eq!(
            fetched.lobby_kind_of("skywars_lobby"),
            Some(LobbyKind::SkyWars)
        );
        assert_eq!(fetched.lobby_kind_of("arena_1"), None);

        assert!(fetched.send_to_lobby(&mock, player, LobbyKind::Duels));
        assert!(fetched.send_to_lobby(&mock, player, LobbyKind::SkyWars));
        assert!(fetched.send_to_lobby_world(&mock, player));
        assert_eq!(
            *dummy.sent.lock(),
            vec![
                (player, LobbyKind::Duels),
                (player, LobbyKind::SkyWars),
                (player, LobbyKind::Main),
            ]
        );

        assert!(services.remove::<Arc<dyn LobbyApi>>());
        assert!(services.get::<Arc<dyn LobbyApi>>().is_none());
    }
}
