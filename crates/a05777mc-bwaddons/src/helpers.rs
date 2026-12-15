//! Shared active-player helpers for `a05777mc-bwaddons`.

use a05777mc_bedwars_api::{ArenaId, ArenaState, BedwarsApi};
use a05777mc_plugin::{PlayerSnapshot, ServerHandle};
use a05777mc_types::GameMode;
use uuid::Uuid;

/// Returns `(arena_id, player_snapshot)` if `uuid` is currently an active non-spectator
/// participant in an `ArenaState::Playing` BedWars match.
pub fn active_playing_player(
    bw: &dyn BedwarsApi,
    server: &dyn ServerHandle,
    uuid: Uuid,
) -> Option<(ArenaId, PlayerSnapshot)> {
    let arena_id = bw.player_arena(uuid)?;
    if bw.is_player_spectator(uuid) {
        return None;
    }
    let _team = bw.player_team(uuid)?;
    let arena = bw.get_arena(&arena_id)?;
    if arena.state != ArenaState::Playing {
        return None;
    }
    let snap = server.get_player(uuid)?;
    if snap.gamemode == GameMode::Spectator {
        return None;
    }
    if let Some(arena_world) = bw.arena_world(&arena_id) {
        if snap.world != arena_world {
            return None;
        }
    }
    Some((arena_id, snap))
}
