//! Public cross-DSO authentication query service API registered via [`crate::ServiceRegistry`].

use crate::services::CrossDsoService;
use uuid::Uuid;

/// Public authentication query API registered in [`crate::ServiceRegistry`] as
/// `Arc<dyn AuthApi>`.
pub trait AuthApi: Send + Sync {
    /// Returns `true` if `uuid` is currently online and authenticated (not locked).
    fn is_authenticated(&self, uuid: Uuid) -> bool;

    /// Returns `true` if `uuid` is currently online and restricted under pre-login lockdown.
    fn is_locked(&self, uuid: Uuid) -> bool;

    /// Returns `true` if an account exists for `username` (case-insensitive).
    fn is_registered(&self, username: &str) -> bool;
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn AuthApi`
/// (from which `Arc<dyn AuthApi>` derives its cross-DSO service schema ID).
pub const AUTH_API_SCHEMA_ID: u128 = 0x4155_5448_4150_495f_3035_3737_374d_4301;

// SAFETY: `AUTH_API_SCHEMA_ID` is globally unique to `dyn AuthApi`. Any DSOs compiled against
// the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical trait-object
// vtable layout and method ABI. `Arc<dyn AuthApi>` automatically implements `CrossDsoService`
// via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn AuthApi {
    const SCHEMA_ID: u128 = AUTH_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ServiceRegistry;
    use std::sync::Arc;

    struct DummyAuth {
        authed: Uuid,
        locked: Uuid,
    }

    impl AuthApi for DummyAuth {
        fn is_authenticated(&self, uuid: Uuid) -> bool {
            uuid == self.authed
        }

        fn is_locked(&self, uuid: Uuid) -> bool {
            uuid == self.locked
        }

        fn is_registered(&self, username: &str) -> bool {
            username.eq_ignore_ascii_case("Steve")
        }
    }

    #[test]
    fn auth_api_cross_dso_service_round_trip() {
        assert_eq!(
            <dyn AuthApi as CrossDsoService>::SCHEMA_ID,
            AUTH_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn AuthApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn AuthApi> as CrossDsoService>::SCHEMA_ID,
            AUTH_API_SCHEMA_ID
        );

        let authed = Uuid::new_v4();
        let locked = Uuid::new_v4();
        let services = ServiceRegistry::new();
        let api: Arc<dyn AuthApi> = Arc::new(DummyAuth { authed, locked });
        services.register(api);

        let fetched = services
            .get::<Arc<dyn AuthApi>>()
            .expect("AuthApi service must resolve from ServiceRegistry");
        assert!(fetched.is_authenticated(authed));
        assert!(!fetched.is_locked(authed));
        assert!(fetched.is_locked(locked));
        assert!(!fetched.is_authenticated(locked));
        assert!(fetched.is_registered("steve"));
        assert!(!fetched.is_registered("Alex"));
        assert!(services.remove::<Arc<dyn AuthApi>>());
        assert!(services.get::<Arc<dyn AuthApi>>().is_none());
    }
}
