//! Public cross-DSO friends & party social service API registered via [`crate::ServiceRegistry`].

use crate::server_api::ServerHandle;
use crate::services::CrossDsoService;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Read-only snapshot of an active party.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartySnapshot {
    pub id: u64,
    pub leader: Uuid,
    pub members: Vec<Uuid>,
}

/// Public friends and party social API registered in [`crate::ServiceRegistry`] as
/// `Arc<dyn SocialApi>`.
pub trait SocialApi: Send + Sync {
    /// Returns `true` if players `a` and `b` are mutual friends.
    fn are_friends(&self, a: Uuid, b: Uuid) -> bool;

    /// Returns all friend UUIDs of `uuid`.
    fn friends_of(&self, uuid: Uuid) -> Vec<Uuid>;

    /// Returns the number of currently online friends of `uuid`.
    fn online_friends_count(&self, server: &dyn ServerHandle, uuid: Uuid) -> usize;

    /// Returns a snapshot of the party containing `uuid`, if any.
    fn party_of(&self, uuid: Uuid) -> Option<PartySnapshot>;

    /// Returns the leader UUID of the party containing `uuid`, if any.
    fn party_leader(&self, uuid: Uuid) -> Option<Uuid>;

    /// Returns all members of `uuid`'s party, or `vec![uuid]` if `uuid` is not in a party.
    fn party_members_or_self(&self, uuid: Uuid) -> Vec<Uuid>;

    /// Opens the interactive friends chest GUI for `uuid`. Returns `true` if opened.
    fn open_friends_gui(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    /// Opens the interactive party management chest GUI for `uuid`. Returns `true` if opened.
    fn open_party_gui(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn SocialApi`
/// (derived from `"a05777mc.social.v1"`, from which `Arc<dyn SocialApi>` derives its
/// cross-DSO service schema ID).
pub const SOCIAL_API_SCHEMA_ID: u128 = crate::plugin::fnv1a_128(b"a05777mc.social.v1");

// SAFETY: `SOCIAL_API_SCHEMA_ID` is globally unique to `dyn SocialApi`. Any DSOs compiled against
// the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical trait-object
// vtable layout and method ABI. `Arc<dyn SocialApi>` automatically implements `CrossDsoService`
// via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn SocialApi {
    const SCHEMA_ID: u128 = SOCIAL_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use crate::server_api::PlayerSnapshot;
    use crate::services::ServiceRegistry;
    use a05777mc_types::{EntityId, Location};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::sync::Arc;

    struct DummySocial {
        alice: Uuid,
        bob: Uuid,
        party: PartySnapshot,
    }

    impl SocialApi for DummySocial {
        fn are_friends(&self, a: Uuid, b: Uuid) -> bool {
            (a == self.alice && b == self.bob) || (a == self.bob && b == self.alice)
        }

        fn friends_of(&self, uuid: Uuid) -> Vec<Uuid> {
            if uuid == self.alice {
                vec![self.bob]
            } else if uuid == self.bob {
                vec![self.alice]
            } else {
                Vec::new()
            }
        }

        fn online_friends_count(&self, server: &dyn ServerHandle, uuid: Uuid) -> usize {
            self.friends_of(uuid)
                .into_iter()
                .filter(|f| server.get_player(*f).is_some())
                .count()
        }

        fn party_of(&self, uuid: Uuid) -> Option<PartySnapshot> {
            self.party
                .members
                .contains(&uuid)
                .then(|| self.party.clone())
        }

        fn party_leader(&self, uuid: Uuid) -> Option<Uuid> {
            self.party_of(uuid).map(|p| p.leader)
        }

        fn party_members_or_self(&self, uuid: Uuid) -> Vec<Uuid> {
            self.party_of(uuid)
                .map(|p| p.members)
                .unwrap_or_else(|| vec![uuid])
        }
    }

    #[test]
    fn social_api_cross_dso_service_round_trip_and_defaults() {
        assert_ne!(SOCIAL_API_SCHEMA_ID, 0);
        assert_eq!(
            <dyn SocialApi as CrossDsoService>::SCHEMA_ID,
            SOCIAL_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn SocialApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn SocialApi> as CrossDsoService>::SCHEMA_ID,
            SOCIAL_API_SCHEMA_ID
        );

        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();
        let carol = Uuid::new_v4();
        let party = PartySnapshot {
            id: 42,
            leader: alice,
            members: vec![alice, bob],
        };

        let services = ServiceRegistry::new();
        let api: Arc<dyn SocialApi> = Arc::new(DummySocial {
            alice,
            bob,
            party: party.clone(),
        });
        services.register(api);

        let fetched = services
            .get::<Arc<dyn SocialApi>>()
            .expect("SocialApi service must resolve from ServiceRegistry");

        let mock = MockServerHandle::new();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            bob,
            "Bob",
            Location::default(),
            addr,
        ));

        assert!(fetched.are_friends(alice, bob));
        assert!(!fetched.are_friends(alice, carol));
        assert_eq!(fetched.friends_of(alice), vec![bob]);
        assert_eq!(fetched.online_friends_count(&mock, alice), 1);
        assert_eq!(fetched.online_friends_count(&mock, bob), 0);
        assert_eq!(fetched.party_of(alice), Some(party));
        assert_eq!(fetched.party_leader(bob), Some(alice));
        assert_eq!(fetched.party_leader(carol), None);
        assert_eq!(fetched.party_members_or_self(bob), vec![alice, bob]);
        assert_eq!(fetched.party_members_or_self(carol), vec![carol]);
        assert!(!fetched.open_friends_gui(&mock, alice));
        assert!(!fetched.open_party_gui(&mock, alice));

        assert!(services.remove::<Arc<dyn SocialApi>>());
        assert!(services.get::<Arc<dyn SocialApi>>().is_none());
    }
}
