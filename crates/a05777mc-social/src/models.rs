//! Transient in-memory state models for friend requests, parties, invites, activity badges, and GUIs.

use a05777mc_plugin::{LobbyKind, PartySnapshot};
use std::collections::HashMap;
use std::time::Instant;
use uuid::Uuid;

/// A pending incoming friend request from `from` to `to`.
#[derive(Clone, Debug)]
pub struct FriendRequest {
    pub from: Uuid,
    pub from_name: String,
    pub to: Uuid,
    pub to_name: String,
    pub created_at: Instant,
    pub expires_at: Instant,
}

/// A live in-memory party with ordered members and optional disconnect grace tracking.
#[derive(Clone, Debug)]
pub struct Party {
    pub id: u64,
    pub leader: Uuid,
    pub members: Vec<Uuid>,
    pub created_at: Instant,
    pub offline_since: HashMap<Uuid, Instant>,
}

impl Party {
    /// Creates a new single-leader party.
    pub fn new(id: u64, leader: Uuid, now: Instant) -> Self {
        Self {
            id,
            leader,
            members: vec![leader],
            created_at: now,
            offline_since: HashMap::new(),
        }
    }

    /// Converts this live party into a public cross-DSO [`PartySnapshot`].
    pub fn to_snapshot(&self) -> PartySnapshot {
        PartySnapshot {
            id: self.id,
            leader: self.leader,
            members: self.members.clone(),
        }
    }

    /// Returns `true` if every member in this party is currently marked offline.
    pub fn all_members_offline(&self) -> bool {
        !self.members.is_empty()
            && self
                .members
                .iter()
                .all(|m| self.offline_since.contains_key(m))
    }

    /// Picks the next leader from remaining members, preferring the earliest online member.
    pub fn pick_next_leader(&self) -> Option<Uuid> {
        self.members
            .iter()
            .copied()
            .find(|m| !self.offline_since.contains_key(m))
            .or_else(|| self.members.first().copied())
    }
}

/// A pending party invitation sent from `leader` (for `party_id`) to `target`.
#[derive(Clone, Debug)]
pub struct PartyInvite {
    pub party_id: u64,
    pub leader: Uuid,
    pub leader_name: String,
    pub target: Uuid,
    pub target_name: String,
    pub created_at: Instant,
    pub expires_at: Instant,
}

/// Live activity status badge computed for a player across integrated plugins.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlayerActivityStatus {
    InBedwars(String),
    InDuels,
    InSkyWars,
    WatchingReplay,
    Lobby(LobbyKind),
    OtherWorld(String),
    Offline,
}

/// Action bound to a slot inside the interactive Friends Chest GUI (`window_id = 70`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FriendsGuiAction {
    FriendEntry { uuid: Uuid, username: String, online: bool },
    PendingRequest { from: Uuid, from_name: String },
    PrevPage,
    NextPage,
    OpenPartyGui,
    Close,
}

/// Tracks an open Friends GUI instance (`window_id = 70`) for a viewer.
#[derive(Clone, Debug)]
pub struct OpenFriendsGui {
    pub page: usize,
    pub slot_actions: HashMap<usize, FriendsGuiAction>,
}

/// Action bound to a slot inside the interactive Party Chest GUI (`window_id = 71`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PartyGuiAction {
    CreateParty,
    MemberEntry { uuid: Uuid, username: String, is_leader: bool },
    OpenFriendsGui,
    WarpParty,
    PartyDuel,
    TogglePartyChat,
    LeaveParty,
    DisbandParty,
    Close,
}

/// Tracks an open Party GUI instance (`window_id = 71`) for a viewer.
#[derive(Clone, Debug)]
pub struct OpenPartyGui {
    pub slot_actions: HashMap<usize, PartyGuiAction>,
}
