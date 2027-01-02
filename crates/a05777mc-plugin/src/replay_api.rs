//! Public cross-DSO match replay recording & playback service API registered via
//! [`crate::ServiceRegistry`].

use crate::server_api::ServerHandle;
use crate::services::CrossDsoService;
use a05777mc_types::{BlockPos, BlockState};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Minigame category of a recorded match replay.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum ReplayMatchKind {
    Duels,
    BedWars,
    SkyWars,
}

/// Participant identity and visual metadata captured when starting a match replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayParticipantSeed {
    pub uuid: Uuid,
    pub username: String,
    pub team: Option<String>,
    pub skin_value: Option<String>,
    pub skin_signature: Option<String>,
}

/// Public match replay recording, query, and playback API registered in
/// [`crate::ServiceRegistry`] as `Arc<dyn ReplayApi>`.
pub trait ReplayApi: Send + Sync {
    /// Starts recording a match in `arena_world` backed by `template_dir`, returning the newly
    /// assigned replay ID if recording began.
    #[allow(clippy::too_many_arguments)]
    fn start_recording(
        &self,
        kind: ReplayMatchKind,
        mode: &str,
        arena_world: &str,
        template_dir: &str,
        map_name: &str,
        participants: Vec<ReplayParticipantSeed>,
    ) -> Option<String>;

    /// Records a block state transition at `pos` inside an actively recorded `arena_world`.
    fn record_block_change(
        &self,
        arena_world: &str,
        pos: BlockPos,
        old_state: BlockState,
        new_state: BlockState,
    );

    /// Records a structured custom timeline event (e.g., kill, bed break, pearl, golden apple)
    /// inside an actively recorded `arena_world`.
    fn record_custom_event(
        &self,
        arena_world: &str,
        kind: &str,
        actor: Option<Uuid>,
        target: Option<Uuid>,
        detail: &str,
    );

    /// Finalizes and persists the active recording for `arena_world`, returning the saved replay ID.
    fn finish_recording(&self, arena_world: &str, winner_summary: &str) -> Option<String>;

    /// Discards the active recording for `arena_world` without saving it.
    fn abort_recording(&self, arena_world: &str);

    /// Marks `replay_id` as locked/preserved against automatic retention pruning (e.g., linked to
    /// a moderation report). Returns `true` if the replay was found and locked.
    fn lock_replay(&self, replay_id: &str, reason: &str) -> bool;

    /// Returns the replay ID currently being recorded for `uuid`, if any.
    fn active_replay_for_player(&self, uuid: Uuid) -> Option<String>;

    /// Returns the most recently recorded replay ID involving `uuid`, if any.
    fn latest_replay_for_player(&self, uuid: Uuid) -> Option<String>;

    /// Returns `true` if `uuid` is currently watching a replay playback session.
    fn is_watching_replay(&self, uuid: Uuid) -> bool;

    /// Opens the interactive replay browser chest GUI for `uuid`. Returns `true` if opened.
    fn open_replay_browser(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    /// Starts a replay playback session for `uuid` watching `replay_id`.
    fn start_watching_replay(
        &self,
        _server: &dyn ServerHandle,
        _uuid: Uuid,
        _replay_id: &str,
    ) -> Result<(), String> {
        Err("not supported".into())
    }
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn ReplayApi`
/// (derived from `"a05777mc.replay.v1"`, from which `Arc<dyn ReplayApi>` derives its
/// cross-DSO service schema ID).
pub const REPLAY_API_SCHEMA_ID: u128 = crate::plugin::fnv1a_128(b"a05777mc.replay.v1");

// SAFETY: `REPLAY_API_SCHEMA_ID` is globally unique to `dyn ReplayApi`. Any DSOs compiled against
// the same `PLUGIN_ABI_FINGERPRINT` and shared system allocator share an identical trait-object
// vtable layout and method ABI. `Arc<dyn ReplayApi>` automatically implements `CrossDsoService`
// via `a05777mc-plugin`'s blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl CrossDsoService for dyn ReplayApi {
    const SCHEMA_ID: u128 = REPLAY_API_SCHEMA_ID;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use crate::services::ServiceRegistry;
    use parking_lot::Mutex;
    use std::sync::Arc;

    type RecordedBlockChange = (String, BlockPos, BlockState, BlockState);
    type RecordedCustomEvent = (String, String, Option<Uuid>, Option<Uuid>, String);

    #[derive(Default)]
    struct DummyReplay {
        active_id: Mutex<Option<String>>,
        latest_id: Mutex<Option<String>>,
        blocks: Mutex<Vec<RecordedBlockChange>>,
        events: Mutex<Vec<RecordedCustomEvent>>,
        locked: Mutex<Vec<(String, String)>>,
    }

    impl ReplayApi for DummyReplay {
        fn start_recording(
            &self,
            kind: ReplayMatchKind,
            mode: &str,
            arena_world: &str,
            _template_dir: &str,
            _map_name: &str,
            _participants: Vec<ReplayParticipantSeed>,
        ) -> Option<String> {
            let id = format!("{kind:?}:{mode}:{arena_world}");
            *self.active_id.lock() = Some(id.clone());
            Some(id)
        }

        fn record_block_change(
            &self,
            arena_world: &str,
            pos: BlockPos,
            old_state: BlockState,
            new_state: BlockState,
        ) {
            self.blocks
                .lock()
                .push((arena_world.to_string(), pos, old_state, new_state));
        }

        fn record_custom_event(
            &self,
            arena_world: &str,
            kind: &str,
            actor: Option<Uuid>,
            target: Option<Uuid>,
            detail: &str,
        ) {
            self.events.lock().push((
                arena_world.to_string(),
                kind.to_string(),
                actor,
                target,
                detail.to_string(),
            ));
        }

        fn finish_recording(&self, _arena_world: &str, _winner_summary: &str) -> Option<String> {
            let id = self.active_id.lock().take();
            *self.latest_id.lock() = id.clone();
            id
        }

        fn abort_recording(&self, _arena_world: &str) {
            *self.active_id.lock() = None;
        }

        fn lock_replay(&self, replay_id: &str, reason: &str) -> bool {
            self.locked
                .lock()
                .push((replay_id.to_string(), reason.to_string()));
            true
        }

        fn active_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
            self.active_id.lock().clone()
        }

        fn latest_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
            self.latest_id.lock().clone()
        }

        fn is_watching_replay(&self, _uuid: Uuid) -> bool {
            false
        }
    }

    #[test]
    fn replay_api_cross_dso_service_round_trip_and_defaults() {
        assert_ne!(REPLAY_API_SCHEMA_ID, 0);
        assert_eq!(
            <dyn ReplayApi as CrossDsoService>::SCHEMA_ID,
            REPLAY_API_SCHEMA_ID
        );
        assert_ne!(<Arc<dyn ReplayApi> as CrossDsoService>::SCHEMA_ID, 0);
        assert_ne!(
            <Arc<dyn ReplayApi> as CrossDsoService>::SCHEMA_ID,
            REPLAY_API_SCHEMA_ID
        );

        let dummy = Arc::new(DummyReplay::default());
        let services = ServiceRegistry::new();
        let api: Arc<dyn ReplayApi> = dummy.clone();
        services.register(api);

        let fetched = services
            .get::<Arc<dyn ReplayApi>>()
            .expect("ReplayApi service must resolve from ServiceRegistry");
        let mock = MockServerHandle::new();
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();

        let seed = ReplayParticipantSeed {
            uuid: alice,
            username: "Alice".to_string(),
            team: Some("Red".to_string()),
            skin_value: Some("val".to_string()),
            skin_signature: Some("sig".to_string()),
        };
        let replay_id = fetched
            .start_recording(
                ReplayMatchKind::Duels,
                "uhc",
                "duels_1",
                "templates/uhc",
                "Colosseum",
                vec![seed],
            )
            .expect("start_recording must return id");
        assert_eq!(
            fetched.active_replay_for_player(alice).as_deref(),
            Some(replay_id.as_str())
        );

        let pos = BlockPos::new(1, 65, 2);
        fetched.record_block_change(
            "duels_1",
            pos,
            BlockState::AIR,
            BlockState::new(4, 0),
        );
        fetched.record_custom_event("duels_1", "kill", Some(alice), Some(bob), "diamond_sword");
        assert_eq!(dummy.blocks.lock().len(), 1);
        assert_eq!(dummy.events.lock().len(), 1);

        let finished = fetched.finish_recording("duels_1", "Alice won");
        assert_eq!(finished.as_deref(), Some(replay_id.as_str()));
        assert_eq!(fetched.active_replay_for_player(alice), None);
        assert_eq!(
            fetched.latest_replay_for_player(alice).as_deref(),
            Some(replay_id.as_str())
        );
        assert!(fetched.lock_replay(&replay_id, "report #1"));
        assert!(!fetched.is_watching_replay(alice));
        assert!(!fetched.open_replay_browser(&mock, alice));
        assert!(fetched
            .start_watching_replay(&mock, alice, &replay_id)
            .is_err());

        fetched.abort_recording("duels_1");

        let sw_id = fetched
            .start_recording(
                ReplayMatchKind::SkyWars,
                "insane",
                "skywars_1",
                "templates/skywars/shire",
                "Shire",
                Vec::new(),
            )
            .expect("SkyWars replay recording must return id");
        assert!(sw_id.starts_with("SkyWars:"));
        fetched.abort_recording("skywars_1");

        assert!(services.remove::<Arc<dyn ReplayApi>>());
        assert!(services.get::<Arc<dyn ReplayApi>>().is_none());
    }
}
