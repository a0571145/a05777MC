//! Bounded transaction synchronization timeline.
//!
//! Pairs server-to-client state transitions (knockback velocity, teleports, potion updates,
//! abilities, gamemode changes, block updates, and tracked entity positions) with strictly
//! negative transaction IDs (`ConfirmTransaction` on 1.8.9–1.16.5 and `Ping`/`Pong` on 1.17+).
//! Because Minecraft runs over ordered TCP, receiving a client pong for transaction `#N`
//! proves the client has already processed every server state update sent prior to `#N`.

use crate::aabb::Aabb;
use a05777mc_types::{BlockPos, BlockState, GameMode, Location};
use std::collections::VecDeque;

/// Hard cap on unconfirmed in-flight transactions per player to prevent memory DoS
/// if a malicious or stalled client stops acknowledging transactions.
pub const MAX_PENDING_TX: usize = 1024;

/// Hard cap on recently server-evicted transaction IDs retained so late client pongs
/// arriving after a temporary stall are ignored cleanly instead of triggering
/// [`TxPongAnomaly::UnknownOrDuplicateId`].
pub const MAX_EVICTED_TX_IDS: usize = 512;

/// Lowest (most negative) transaction ID before wrapping back to `-1`.
///
/// Always strictly negative (`-32000..=-1`) so on 1.8.9–1.16.5
/// `ConfirmTransaction(window_id = 0, action_number < 0, accepted = false)` never collides
/// with positive inventory `ClickWindow` action numbers (`>= 1`).
pub const MIN_TX_ID: i16 = -32_000;

/// Maximum recorded single-sample transaction RTT (5 seconds).
pub const MAX_RECORDED_RTT_MS: u32 = 5_000;

/// Upper bound applied by [`TransactionTracker::effective_rtt_ms`] so high-latency or
/// ping-spoofed clients cannot inflate lag-compensation windows arbitrarily.
pub const MAX_EFFECTIVE_RTT_MS: u32 = 600;

/// Minimum KeepAlive ping (ms) required before evaluating `PingSpoof`.
const PING_SPOOF_MIN_KEEPALIVE_MS: u32 = 300;

/// Fixed latency margin (ms) added to `3 * tx_rtt_ms` when checking `PingSpoof`.
const PING_SPOOF_MARGIN_MS: u32 = 200;

/// Accumulated buffer threshold required to report `PingSpoof`.
const PING_SPOOF_THRESHOLD: f64 = 4.0;

/// Reset value for [`TransactionTracker::raw_ping_spoof_buf`] after flagging `PingSpoof`.
const RAW_PING_SPOOF_RESET_BUF: f64 = 2.0;

/// Decay subtracted from [`TransactionTracker::raw_ping_spoof_buf`] on non-spoofed samples.
const RAW_PING_SPOOF_DECAY: f64 = 0.75;

/// Maximum age (ms) for [`TransactionTracker::last_paired_tx_rtt_ms`] to still belong to the
/// same KeepAlive probe as an inbound raw KeepAlive RTT sample.
const PAIRED_TX_MAX_AGE_MS: u64 = 4_000;

/// Compact fixed-point (1/32) wire entity position update (exact wire target across 1.8.9–26.4.1).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EntityPosUpdate {
    pub entity_id: i32,
    pub fx: i32,
    pub fy: i32,
    pub fz: i32,
    pub is_teleport: bool,
}

/// Server-side state event anchored to a transaction packet on the player's TCP timeline.
#[derive(Clone, Debug, PartialEq)]
pub enum TxEvent {
    /// Lightweight periodic ping / pre-tick boundary marker (used for RTT measurement, freeze
    /// detection, and idle -> active combat transitions).
    PingMarker,
    /// Server-sent velocity or explosion impulse awaiting client receipt confirmation.
    Velocity {
        vx: f64,
        vy: f64,
        vz: f64,
        is_explosion: bool,
        grace_ticks: u32,
    },
    /// Server-initiated teleport or setback position snapshot.
    Teleport { world: String, location: Location },
    /// Potion effect application sent to the client.
    PotionAdd {
        effect_id: i8,
        amplifier: i8,
        duration_ticks: i32,
    },
    /// Potion effect removal sent to the client.
    PotionRemove { effect_id: i8 },
    /// Flight/ability state transition sent to the client.
    Abilities { allow_flying: bool, is_flying: bool },
    /// GameMode transition sent to the client.
    Gamemode(GameMode),
    /// Block state transition visible to the client.
    BlockChange {
        pos: BlockPos,
        prev: BlockState,
        next: BlockState,
    },
    /// Tracked combat target position snapshot sent to the client.
    EntityPos {
        entity_id: i32,
        world: String,
        aabb: Aabb,
    },
    /// Server-sent hotbar slot change (`HeldItemChange` or `Respawn` slot reset) anchored on
    /// the player's TCP timeline so duplicate-slot checks know when the client acknowledged it.
    HeldSlot(i16),
    /// Coalesced per-tick batch of compact fixed-point (`1/32`) tracked entity position updates.
    EntityPosBatch(Vec<EntityPosUpdate>),
    /// Coalesced per-tick batch of destroyed/despawned entity IDs sent to the client.
    EntityDestroy(Vec<i32>),
    /// Coalesced per-tick batch of block change coordinates sent to the client.
    BlockChangeBatch(Vec<BlockPos>),
    /// Wire-ordered FIFO barrier clearing per-viewer tracked combat entities on
    /// `clear_viewer_tracking` / `Respawn` so stale outbound entity updates cannot re-populate
    /// old-world or pre-respawn entries.
    ClearTrackedEntities,
}

/// Compact stack-optimized container for transaction events confirmed by a single pong.
///
/// Avoids per-pong `Vec` heap allocation on the 99.9% FIFO fast path (`idx == 0`) where
/// exactly one transaction is confirmed, falling back to `Many(Vec<TxEvent>)` only on
/// out-of-order multi-event confirmations.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ConfirmedTxEvents {
    #[default]
    Empty,
    One(TxEvent),
    Many(Vec<TxEvent>),
}

impl ConfirmedTxEvents {
    /// Returns `true` if no transaction events were confirmed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::One(_) => false,
            Self::Many(v) => v.is_empty(),
        }
    }

    /// Returns the number of confirmed transaction events.
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::One(_) => 1,
            Self::Many(v) => v.len(),
        }
    }

    /// Views the confirmed events as a contiguous slice without allocating.
    #[inline]
    pub fn as_slice(&self) -> &[TxEvent] {
        match self {
            Self::Empty => &[],
            Self::One(ev) => std::slice::from_ref(ev),
            Self::Many(v) => v.as_slice(),
        }
    }

    /// Returns a reference to the first confirmed event, if any.
    #[inline]
    pub fn first(&self) -> Option<&TxEvent> {
        self.as_slice().first()
    }

    /// Returns a borrowing iterator over the confirmed events in FIFO order.
    #[inline]
    pub fn iter(&self) -> std::slice::Iter<'_, TxEvent> {
        self.as_slice().iter()
    }

    /// Appends a confirmed event, staying heap-free for up to one event.
    #[inline]
    pub fn push(&mut self, ev: TxEvent) {
        match self {
            Self::Empty => *self = Self::One(ev),
            Self::Many(v) => v.push(ev),
            Self::One(_) => {
                if let Self::One(first) = std::mem::replace(self, Self::Empty) {
                    let v = vec![first, ev];
                    *self = Self::Many(v);
                }
            }
        }
    }
}

impl std::ops::Index<usize> for ConfirmedTxEvents {
    type Output = TxEvent;

    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.as_slice()[index]
    }
}

/// Owning iterator over [`ConfirmedTxEvents`] with zero heap allocation for 0 or 1 events.
#[derive(Debug)]
pub enum ConfirmedTxEventsIntoIter {
    Empty,
    One(Option<TxEvent>),
    Many(std::vec::IntoIter<TxEvent>),
}

impl Iterator for ConfirmedTxEventsIntoIter {
    type Item = TxEvent;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::One(ev) => ev.take(),
            Self::Many(iter) => iter.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.len();
        (n, Some(n))
    }
}

impl ExactSizeIterator for ConfirmedTxEventsIntoIter {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::One(ev) => usize::from(ev.is_some()),
            Self::Many(iter) => iter.len(),
        }
    }
}

impl std::iter::FusedIterator for ConfirmedTxEventsIntoIter {}

impl IntoIterator for ConfirmedTxEvents {
    type Item = TxEvent;
    type IntoIter = ConfirmedTxEventsIntoIter;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        match self {
            Self::Empty => ConfirmedTxEventsIntoIter::Empty,
            Self::One(ev) => ConfirmedTxEventsIntoIter::One(Some(ev)),
            Self::Many(v) => ConfirmedTxEventsIntoIter::Many(v.into_iter()),
        }
    }
}

impl<'a> IntoIterator for &'a ConfirmedTxEvents {
    type Item = &'a TxEvent;
    type IntoIter = std::slice::Iter<'a, TxEvent>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Unconfirmed outbound transaction entry awaiting the client's matching pong.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingTx {
    pub id: i32,
    pub sent_ms: u64,
    pub event: TxEvent,
}

/// Protocol or latency anomaly detected while processing an inbound transaction pong.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TxPongAnomaly {
    /// Normal in-order transaction confirmation.
    None,
    /// Client acknowledged a transaction ID that is unknown, already confirmed, or outside the
    /// retained eviction window.
    UnknownOrDuplicateId(i32),
    /// Client skipped one or more earlier in-flight transactions (impossible on unmodified TCP clients).
    OutOfOrder { expected_min: i32, got: i32 },
    /// Reported KeepAlive ping significantly exceeds real transaction RTT across consecutive pongs.
    PingSpoof { keepalive_ms: u32, tx_rtt_ms: u32 },
    /// Client replied to a `1.8.9–1.16.5` `ConfirmTransaction` packet with `accepted == false`.
    UnacceptedTransaction(i32),
}

/// Outcome returned by [`TransactionTracker::on_pong`].
#[derive(Clone, Debug, PartialEq)]
pub struct TxPongResult {
    /// Events confirmed by this pong in strict FIFO send order (stack-allocated for 0 or 1 events).
    pub confirmed_events: ConfirmedTxEvents,
    /// Measured RTT (ms) for the acknowledged transaction, if matched.
    pub rtt_ms: Option<u32>,
    /// Detected transaction protocol or latency anomaly, if any.
    pub anomaly: TxPongAnomaly,
}

/// Per-player bounded transaction synchronization tracker.
#[derive(Clone, Debug)]
pub struct TransactionTracker {
    /// Next transaction ID to allocate (`-1, -2, ..., -32000`, wrapping back to `-1`).
    pub next_id: i16,
    /// FIFO queue of unconfirmed outbound transactions, capped at [`MAX_PENDING_TX`].
    pub pending: VecDeque<PendingTx>,
    /// Bounded FIFO queue of recently server-evicted transaction IDs, capped at
    /// [`MAX_EVICTED_TX_IDS`], so late client pongs after a burst stall do not false-kick.
    pub evicted_ids: VecDeque<i32>,
    /// Whether this client has replied to at least one valid transaction.
    ///
    /// `true` for real Minecraft clients and protocol harnesses; `false` for legacy
    /// in-memory unit tests that do not drive transaction round-trips.
    pub has_received_any_pong: bool,
    /// Most recent measured single-sample transaction RTT in milliseconds.
    pub last_tx_rtt_ms: u32,
    /// Exponentially weighted moving average of transaction RTT in milliseconds.
    pub smoothed_tx_rtt_ms: u32,
    /// Monotonic timestamp (ms) of the most recent valid transaction pong.
    pub last_pong_ms: u64,
    /// Cumulative count of out-of-order transaction acknowledgements observed.
    pub out_of_order_count: u32,
    /// Sliding sensitivity buffer tracking suspected KeepAlive ping spoofing (legacy fallback).
    pub ping_spoof_buf: f64,
    /// Transaction ID of the [`TxEvent::PingMarker`] sent right alongside the most recent
    /// `KeepAlive` packet.
    pub paired_ka_tx_id: Option<i32>,
    /// `(raw_tx_rtt_ms, acked_at_ms)` recorded when [`Self::paired_ka_tx_id`] is acknowledged.
    pub last_paired_tx_rtt_ms: Option<(u32, u64)>,
    /// Sliding sensitivity buffer tracking raw simultaneous KeepAlive vs paired transaction RTT
    /// discrepancies.
    pub raw_ping_spoof_buf: f64,
}

impl Default for TransactionTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TransactionTracker {
    /// Creates an empty [`TransactionTracker`] starting at transaction ID `-1`.
    pub fn new() -> Self {
        Self {
            next_id: -1,
            pending: VecDeque::with_capacity(32),
            evicted_ids: VecDeque::new(),
            has_received_any_pong: false,
            last_tx_rtt_ms: 0,
            smoothed_tx_rtt_ms: 0,
            last_pong_ms: 0,
            out_of_order_count: 0,
            ping_spoof_buf: 0.0,
            paired_ka_tx_id: None,
            last_paired_tx_rtt_ms: None,
            raw_ping_spoof_buf: 0.0,
        }
    }

    /// Neutralizes any in-flight [`TxEvent::Velocity`] entries into [`TxEvent::PingMarker`].
    ///
    /// Called on same-world teleports and setbacks so pre-teleport knockback transactions whose
    /// pongs arrive after the teleport never enqueue stale `confirmed_kbs` while preserving
    /// transaction ID ordering and RTT measurement.
    pub fn invalidate_pending_velocities(&mut self) {
        for tx in &mut self.pending {
            if matches!(tx.event, TxEvent::Velocity { .. }) {
                tx.event = TxEvent::PingMarker;
            }
        }
    }

    /// Allocates the next strictly negative transaction ID (`-1, -2, ..., -32000`, wrapping to `-1`).
    #[inline]
    pub fn allocate_id(&mut self) -> i32 {
        if self.next_id >= 0 || self.next_id < MIN_TX_ID {
            self.next_id = -1;
        }
        let id = self.next_id;
        self.next_id = if id <= MIN_TX_ID { -1 } else { id - 1 };
        id as i32
    }

    /// Records a newly sent transaction on the pending FIFO queue.
    ///
    /// Evicts the oldest unconfirmed entries when the queue reaches [`MAX_PENDING_TX`]
    /// so stalled or malicious clients cannot cause unbounded memory growth, while retaining
    /// evicted IDs in [`Self::evicted_ids`] (capped at [`MAX_EVICTED_TX_IDS`]) so legitimate
    /// late client pongs do not trigger [`TxPongAnomaly::UnknownOrDuplicateId`].
    pub fn record_sent(&mut self, id: i32, sent_ms: u64, event: TxEvent) {
        if !self.evicted_ids.is_empty() {
            if let Some(pos) = self.evicted_ids.iter().position(|&eid| eid == id) {
                self.evicted_ids.remove(pos);
            }
        }
        while self.pending.len() >= MAX_PENDING_TX {
            if let Some(evicted) = self.pending.pop_front() {
                if self.paired_ka_tx_id == Some(evicted.id) {
                    self.paired_ka_tx_id = None;
                }
                while self.evicted_ids.len() >= MAX_EVICTED_TX_IDS {
                    self.evicted_ids.pop_front();
                }
                self.evicted_ids.push_back(evicted.id);
            }
        }
        self.pending.push_back(PendingTx { id, sent_ms, event });
    }

    /// Convenience helper that allocates a new negative ID, records `event`, and returns the ID.
    #[inline]
    pub fn send_and_record(&mut self, sent_ms: u64, event: TxEvent) -> i32 {
        let id = self.allocate_id();
        self.record_sent(id, sent_ms, event);
        id
    }

    /// Marks `tx_id` as the paired [`TxEvent::PingMarker`] sent right alongside the most recent
    /// `KeepAlive` packet (stamped at socket-write time) for raw RTT comparison.
    #[inline]
    pub fn mark_keepalive_pair(&mut self, tx_id: i32) {
        self.paired_ka_tx_id = Some(tx_id);
    }

    /// Evaluates a raw KeepAlive RTT sample directly against the most recent paired transaction
    /// RTT sample ([`Self::last_paired_tx_rtt_ms`]) when acknowledged within the last `4000ms`.
    ///
    /// Comparing simultaneous raw RTTs eliminates EWMA decay asymmetry after transient WiFi or
    /// GC pauses where KeepAlive EWMA decays slowly while transaction RTT recovers immediately.
    ///
    /// Returns `Some((raw_ka_rtt_ms, paired_tx_rtt_ms))` when sustained KeepAlive delay spoofing
    /// is detected across consecutive probes.
    pub fn record_raw_keepalive_rtt(
        &mut self,
        raw_ka_rtt_ms: u32,
        now_ms: u64,
    ) -> Option<(u32, u32)> {
        let Some((paired_tx_rtt, acked_at_ms)) = self.last_paired_tx_rtt_ms else {
            if raw_ka_rtt_ms < PING_SPOOF_MIN_KEEPALIVE_MS {
                self.raw_ping_spoof_buf =
                    (self.raw_ping_spoof_buf - RAW_PING_SPOOF_DECAY).max(0.0);
            }
            return None;
        };

        if now_ms.saturating_sub(acked_at_ms) > PAIRED_TX_MAX_AGE_MS {
            if raw_ka_rtt_ms < PING_SPOOF_MIN_KEEPALIVE_MS {
                self.raw_ping_spoof_buf =
                    (self.raw_ping_spoof_buf - RAW_PING_SPOOF_DECAY).max(0.0);
            }
            return None;
        }

        // If the latest paired KeepAlive transaction is still pending (e.g., legitimate client
        // replied KeepAlive immediately before its paired Pong during a WiFi stall), its true RTT
        // is at least its current in-flight age, so floor `paired_tx_rtt` by that age.
        let pending_paired_age_ms = self.paired_ka_tx_id.and_then(|pid| {
            self.pending
                .iter()
                .rev()
                .find(|tx| tx.id == pid)
                .map(|tx| {
                    now_ms
                        .saturating_sub(tx.sent_ms)
                        .min(MAX_RECORDED_RTT_MS as u64) as u32
                })
        });
        let effective_tx_rtt =
            pending_paired_age_ms.map_or(paired_tx_rtt, |age| paired_tx_rtt.max(age));

        let is_spoof = raw_ka_rtt_ms >= PING_SPOOF_MIN_KEEPALIVE_MS
            && raw_ka_rtt_ms
                > effective_tx_rtt
                    .saturating_mul(3)
                    .saturating_add(PING_SPOOF_MARGIN_MS);

        if is_spoof {
            self.raw_ping_spoof_buf += 1.0;
            if self.raw_ping_spoof_buf >= PING_SPOOF_THRESHOLD {
                self.raw_ping_spoof_buf = RAW_PING_SPOOF_RESET_BUF;
                return Some((raw_ka_rtt_ms, effective_tx_rtt));
            }
        } else {
            self.raw_ping_spoof_buf = (self.raw_ping_spoof_buf - RAW_PING_SPOOF_DECAY).max(0.0);
        }

        None
    }

    /// Processes an inbound client pong (`ConfirmTransaction` / `Pong`) for `id`.
    ///
    /// - Returns [`TxPongAnomaly::None`] with no confirmed events if `id` was recently
    ///   server-evicted due to queue overflow, or [`TxPongAnomaly::UnknownOrDuplicateId`] if
    ///   `id` is genuinely unknown or already consumed.
    /// - If `id` is matched after earlier unconfirmed entries (`idx > 0`), confirms entries
    ///   `0..=idx` in FIFO order and flags [`TxPongAnomaly::OutOfOrder`].
    /// - Updates `last_tx_rtt_ms` and EWMA `smoothed_tx_rtt_ms`, records paired KeepAlive
    ///   transaction RTT when matched, and evaluates the hardened legacy
    ///   [`TxPongAnomaly::PingSpoof`] fallback against `keepalive_ping_ms`.
    pub fn on_pong(&mut self, id: i32, now_ms: u64, keepalive_ping_ms: u32) -> TxPongResult {
        self.on_pong_checked(id, now_ms, keepalive_ping_ms, true)
    }

    /// Processes a `1.8.9–1.16.5` `ConfirmTransaction` reply that carries an explicit `accepted`
    /// flag.
    ///
    /// Unmodified vanilla clients always reply with `accepted == true` when acknowledging a
    /// server-sent transaction ping. When `accepted == false`, returns
    /// [`TxPongAnomaly::UnacceptedTransaction`] without confirming pending events or polluting RTT.
    pub fn on_pong_with_accepted(
        &mut self,
        id: i32,
        accepted: bool,
        now_ms: u64,
        keepalive_ping_ms: u32,
        evaluate_ping_spoof: bool,
    ) -> TxPongResult {
        if !accepted {
            return TxPongResult {
                confirmed_events: ConfirmedTxEvents::Empty,
                rtt_ms: None,
                anomaly: TxPongAnomaly::UnacceptedTransaction(id),
            };
        }
        self.on_pong_checked(id, now_ms, keepalive_ping_ms, evaluate_ping_spoof)
    }

    /// Processes an inbound client pong (`ConfirmTransaction` / `Pong`) for `id`, optionally
    /// gating legacy `PingSpoof` accumulation to fresh KeepAlive samples so a single transient
    /// KeepAlive lag spike cannot trigger repeated `PingSpoof` flags across back-to-back
    /// transactions.
    pub fn on_pong_checked(
        &mut self,
        id: i32,
        now_ms: u64,
        keepalive_ping_ms: u32,
        evaluate_ping_spoof: bool,
    ) -> TxPongResult {
        let Some(idx) = self.pending.iter().position(|tx| tx.id == id) else {
            if let Some(evicted_pos) = self.evicted_ids.iter().position(|&eid| eid == id) {
                self.evicted_ids.remove(evicted_pos);
                return TxPongResult {
                    confirmed_events: ConfirmedTxEvents::Empty,
                    rtt_ms: None,
                    anomaly: TxPongAnomaly::None,
                };
            }
            return TxPongResult {
                confirmed_events: ConfirmedTxEvents::Empty,
                rtt_ms: None,
                anomaly: TxPongAnomaly::UnknownOrDuplicateId(id),
            };
        };

        let expected_min = if idx > 0 {
            self.out_of_order_count = self.out_of_order_count.saturating_add(1);
            self.pending.front().map(|tx| tx.id)
        } else {
            None
        };

        let mut matched_sent_ms = 0u64;
        let mut matched_paired_sent_ms: Option<u64> = None;
        let confirmed_events = if idx == 0 {
            if let Some(tx) = self.pending.pop_front() {
                matched_sent_ms = tx.sent_ms;
                if self.paired_ka_tx_id == Some(tx.id) {
                    matched_paired_sent_ms = Some(tx.sent_ms);
                    self.paired_ka_tx_id = None;
                }
                ConfirmedTxEvents::One(tx.event)
            } else {
                ConfirmedTxEvents::Empty
            }
        } else {
            let mut events = Vec::with_capacity(idx + 1);
            for step in 0..=idx {
                if let Some(tx) = self.pending.pop_front() {
                    if step == idx {
                        matched_sent_ms = tx.sent_ms;
                    }
                    if self.paired_ka_tx_id == Some(tx.id) {
                        matched_paired_sent_ms = Some(tx.sent_ms);
                        self.paired_ka_tx_id = None;
                    }
                    events.push(tx.event);
                }
            }
            ConfirmedTxEvents::Many(events)
        };

        let rtt_ms = now_ms
            .saturating_sub(matched_sent_ms)
            .min(MAX_RECORDED_RTT_MS as u64) as u32;
        self.last_tx_rtt_ms = rtt_ms;
        self.last_pong_ms = now_ms;

        if let Some(paired_sent_ms) = matched_paired_sent_ms {
            let paired_rtt_ms = now_ms
                .saturating_sub(paired_sent_ms)
                .min(MAX_RECORDED_RTT_MS as u64) as u32;
            self.last_paired_tx_rtt_ms = Some((paired_rtt_ms, now_ms));
        }

        let had_prior_pong = self.has_received_any_pong;
        if had_prior_pong {
            self.smoothed_tx_rtt_ms = update_ewma_u32(self.smoothed_tx_rtt_ms, rtt_ms);
        } else {
            self.smoothed_tx_rtt_ms = rtt_ms;
            self.has_received_any_pong = true;
        }

        let is_ping_spoof = had_prior_pong
            && evaluate_ping_spoof
            && keepalive_ping_ms >= PING_SPOOF_MIN_KEEPALIVE_MS
            && keepalive_ping_ms
                > self
                    .smoothed_tx_rtt_ms
                    .saturating_mul(3)
                    .saturating_add(PING_SPOOF_MARGIN_MS);

        if had_prior_pong && evaluate_ping_spoof {
            if is_ping_spoof {
                self.ping_spoof_buf = (self.ping_spoof_buf + 1.0).min(10.0);
            } else {
                self.ping_spoof_buf = (self.ping_spoof_buf - 0.5).max(0.0);
            }
        }

        let anomaly = if let Some(expected_min) = expected_min {
            TxPongAnomaly::OutOfOrder {
                expected_min,
                got: id,
            }
        } else if is_ping_spoof && self.ping_spoof_buf >= PING_SPOOF_THRESHOLD {
            TxPongAnomaly::PingSpoof {
                keepalive_ms: keepalive_ping_ms,
                tx_rtt_ms: self.smoothed_tx_rtt_ms,
            }
        } else {
            TxPongAnomaly::None
        };

        TxPongResult {
            confirmed_events,
            rtt_ms: Some(rtt_ms),
            anomaly,
        }
    }

    /// Returns `true` once this client has acknowledged at least one valid transaction.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.has_received_any_pong
    }

    /// Returns the effective RTT (ms) for lag compensation, capped at [`MAX_EFFECTIVE_RTT_MS`].
    ///
    /// Uses `smoothed_tx_rtt_ms` when transaction sync is active, otherwise falls back to
    /// `fallback_keepalive_ms`.
    #[inline]
    pub fn effective_rtt_ms(&self, fallback_keepalive_ms: u32) -> u32 {
        let raw = if self.has_received_any_pong {
            self.smoothed_tx_rtt_ms
        } else {
            fallback_keepalive_ms
        };
        raw.min(MAX_EFFECTIVE_RTT_MS)
    }

    /// Returns the age (in ms) of the oldest unconfirmed transaction, or `None` if empty.
    #[inline]
    pub fn oldest_unconfirmed_age_ms(&self, now_ms: u64) -> Option<u64> {
        self.pending
            .front()
            .map(|tx| now_ms.saturating_sub(tx.sent_ms))
    }

    /// Returns the number of currently unconfirmed transactions in flight.
    #[inline]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Returns `true` if there are no unconfirmed transactions in flight.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Sanitizes pending transactions across a world change or respawn.
    ///
    /// Preserves `has_received_any_pong`, `smoothed_tx_rtt_ms`, [`TxEvent::PingMarker`], and
    /// wire-ordered [`TxEvent::ClearTrackedEntities`] barriers, while stripping stale
    /// old-world payloads (downgrading them to [`TxEvent::PingMarker`]) so old-world
    /// velocity/teleport/block/entity events cannot leak into the new world while
    /// already-transmitted TCP transaction IDs remain valid when the client replies.
    pub fn clear_on_world_or_respawn(&mut self) {
        for tx in &mut self.pending {
            if !matches!(tx.event, TxEvent::PingMarker | TxEvent::ClearTrackedEntities) {
                tx.event = TxEvent::PingMarker;
            }
        }
    }
}

/// Integer EWMA update with `alpha = 0.25` that converges monotonically from both sides
/// without getting stuck on 1ms differences or overflowing.
#[inline]
fn update_ewma_u32(prev: u32, sample: u32) -> u32 {
    let prev64 = prev as u64;
    let sample64 = sample as u64;
    if sample64 >= prev64 {
        (prev64 * 3 + sample64).div_ceil(4) as u32
    } else {
        ((prev64 * 3 + sample64) / 4) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_allocation_strictly_negative_and_wraps_cleanly() {
        let mut tracker = TransactionTracker::new();
        assert_eq!(tracker.allocate_id(), -1);
        assert_eq!(tracker.allocate_id(), -2);
        assert_eq!(tracker.allocate_id(), -3);

        // Advance through the remaining 31,997 IDs down to -32000.
        let mut last = -3;
        for expected in (-32_000..=-4).rev() {
            let id = tracker.allocate_id();
            assert_eq!(id, expected);
            assert!(id < 0, "transaction ID must always be strictly negative");
            assert!(i16::try_from(id).is_ok(), "transaction ID must fit in i16");
            last = id;
        }
        assert_eq!(last, -32_000);

        // Next allocation wraps cleanly back to -1.
        assert_eq!(tracker.allocate_id(), -1);
        assert_eq!(tracker.allocate_id(), -2);

        // Corrupted positive or out-of-range next_id recovers defensively to -1.
        tracker.next_id = 0;
        assert_eq!(tracker.allocate_id(), -1);
        tracker.next_id = 123;
        assert_eq!(tracker.allocate_id(), -1);
        tracker.next_id = i16::MIN;
        assert_eq!(tracker.allocate_id(), -1);
    }

    #[test]
    fn fifo_confirmation_ewma_rtt_and_effective_rtt_caps() {
        let mut tracker = TransactionTracker::new();
        assert!(!tracker.is_active());
        assert!(tracker.is_empty());
        assert_eq!(tracker.effective_rtt_ms(120), 120);
        assert_eq!(tracker.effective_rtt_ms(950), MAX_EFFECTIVE_RTT_MS);
        assert_eq!(tracker.oldest_unconfirmed_age_ms(1000), None);

        let id1 = tracker.send_and_record(
            1000,
            TxEvent::Velocity {
                vx: 0.4,
                vy: 0.42,
                vz: -0.2,
                is_explosion: false,
                grace_ticks: 10,
            },
        );
        let id2 = tracker.send_and_record(
            1050,
            TxEvent::BlockChange {
                pos: BlockPos::new(1, 64, 2),
                prev: BlockState::AIR,
                next: BlockState::new(35, 14),
            },
        );
        let id3 = tracker.send_and_record(
            1100,
            TxEvent::PotionAdd {
                effect_id: 1,
                amplifier: 1,
                duration_ticks: 200,
            },
        );
        assert_eq!(tracker.pending_len(), 3);
        assert_eq!(tracker.oldest_unconfirmed_age_ms(1080), Some(80));

        // Pong 1: RTT = 40ms -> establishes baseline smoothed RTT = 40ms.
        let r1 = tracker.on_pong(id1, 1040, 45);
        assert_eq!(r1.anomaly, TxPongAnomaly::None);
        assert_eq!(r1.rtt_ms, Some(40));
        assert_eq!(r1.confirmed_events.len(), 1);
        assert!(matches!(r1.confirmed_events[0], TxEvent::Velocity { .. }));
        assert!(tracker.is_active());
        assert_eq!(tracker.last_tx_rtt_ms, 40);
        assert_eq!(tracker.smoothed_tx_rtt_ms, 40);
        assert_eq!(tracker.last_pong_ms, 1040);
        assert_eq!(tracker.effective_rtt_ms(500), 40);

        // Pong 2: RTT = 80ms -> EWMA blends 40 -> 50.
        let r2 = tracker.on_pong(id2, 1130, 80);
        assert_eq!(r2.anomaly, TxPongAnomaly::None);
        assert_eq!(r2.rtt_ms, Some(80));
        assert!(matches!(
            r2.confirmed_events.as_slice(),
            [TxEvent::BlockChange { .. }]
        ));
        assert_eq!(tracker.smoothed_tx_rtt_ms, 50);

        // Pong 3: extreme delay (9000ms) -> single-sample RTT capped at 5000ms.
        let r3 = tracker.on_pong(id3, 10_100, 80);
        assert_eq!(r3.anomaly, TxPongAnomaly::None);
        assert_eq!(r3.rtt_ms, Some(MAX_RECORDED_RTT_MS));
        assert!(matches!(
            r3.confirmed_events.as_slice(),
            [TxEvent::PotionAdd {
                effect_id: 1,
                amplifier: 1,
                duration_ticks: 200
            }]
        ));
        assert!(tracker.smoothed_tx_rtt_ms > MAX_EFFECTIVE_RTT_MS);
        assert_eq!(tracker.effective_rtt_ms(50), MAX_EFFECTIVE_RTT_MS);
        assert!(tracker.is_empty());
    }

    #[test]
    fn unknown_and_duplicate_ids_are_flagged_without_corrupting_state() {
        let mut tracker = TransactionTracker::new();

        // Unknown ID on empty queue leaves tracker inactive.
        let bad = tracker.on_pong(-99, 500, 40);
        assert_eq!(bad.anomaly, TxPongAnomaly::UnknownOrDuplicateId(-99));
        assert_eq!(bad.rtt_ms, None);
        assert!(bad.confirmed_events.is_empty());
        assert!(!tracker.is_active());

        let id1 = tracker.send_and_record(1000, TxEvent::PingMarker);
        let id2 = tracker.send_and_record(1050, TxEvent::Gamemode(GameMode::Survival));

        let ok1 = tracker.on_pong(id1, 1030, 30);
        assert_eq!(ok1.anomaly, TxPongAnomaly::None);
        assert_eq!(tracker.pending_len(), 1);

        // Duplicate replay of id1 must not pop id2.
        let dup = tracker.on_pong(id1, 1040, 30);
        assert_eq!(dup.anomaly, TxPongAnomaly::UnknownOrDuplicateId(id1));
        assert_eq!(dup.rtt_ms, None);
        assert!(dup.confirmed_events.is_empty());
        assert_eq!(tracker.pending_len(), 1);

        // id2 still confirms cleanly afterwards.
        let ok2 = tracker.on_pong(id2, 1080, 30);
        assert_eq!(ok2.anomaly, TxPongAnomaly::None);
        assert_eq!(
            ok2.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::Gamemode(GameMode::Survival))
        );
    }

    #[test]
    fn out_of_order_confirms_prefix_in_fifo_order_and_flags_anomaly() {
        let mut tracker = TransactionTracker::new();
        let id1 = tracker.send_and_record(1000, TxEvent::PingMarker);
        let id2 = tracker.send_and_record(
            1050,
            TxEvent::Abilities {
                allow_flying: true,
                is_flying: false,
            },
        );
        let id3 = tracker.send_and_record(1100, TxEvent::Gamemode(GameMode::Creative));

        // Client skips id1 and id2 and answers id3 directly.
        let res = tracker.on_pong(id3, 1140, 40);
        assert_eq!(
            res.anomaly,
            TxPongAnomaly::OutOfOrder {
                expected_min: id1,
                got: id3,
            }
        );
        assert_eq!(res.rtt_ms, Some(40));
        assert_eq!(tracker.out_of_order_count, 1);
        assert!(tracker.is_empty());
        assert_eq!(
            res.confirmed_events,
            ConfirmedTxEvents::Many(vec![
                TxEvent::PingMarker,
                TxEvent::Abilities {
                    allow_flying: true,
                    is_flying: false,
                },
                TxEvent::Gamemode(GameMode::Creative),
            ])
        );

        // Late reply for skipped id2 is now unknown/duplicate.
        let late = tracker.on_pong(id2, 1150, 40);
        assert_eq!(late.anomaly, TxPongAnomaly::UnknownOrDuplicateId(id2));
    }

    #[test]
    fn ping_spoof_detection_requires_sustained_discrepancy_and_recovers_cleanly() {
        let mut tracker = TransactionTracker::new();

        // Pong 1 establishes baseline tx RTT = 30ms.
        let id0 = tracker.send_and_record(1000, TxEvent::PingMarker);
        let r0 = tracker.on_pong(id0, 1030, 500);
        assert_eq!(r0.anomaly, TxPongAnomaly::None);
        assert_eq!(tracker.smoothed_tx_rtt_ms, 30);

        // Spoofed KeepAlive = 500ms while real tx RTT stays 30ms (threshold = 3*30 + 200 = 290ms).
        let id1 = tracker.send_and_record(1100, TxEvent::PingMarker);
        let r1 = tracker.on_pong(id1, 1130, 500);
        assert_eq!(r1.anomaly, TxPongAnomaly::None);
        assert!((tracker.ping_spoof_buf - 1.0).abs() < 1e-9);

        let id2 = tracker.send_and_record(1200, TxEvent::PingMarker);
        let r2 = tracker.on_pong(id2, 1230, 500);
        assert_eq!(r2.anomaly, TxPongAnomaly::None);
        assert!((tracker.ping_spoof_buf - 2.0).abs() < 1e-9);

        let id3 = tracker.send_and_record(1300, TxEvent::PingMarker);
        let r3 = tracker.on_pong(id3, 1330, 500);
        assert_eq!(r3.anomaly, TxPongAnomaly::None);
        assert!((tracker.ping_spoof_buf - 3.0).abs() < 1e-9);

        let id4 = tracker.send_and_record(1400, TxEvent::PingMarker);
        let r4 = tracker.on_pong(id4, 1430, 500);
        assert_eq!(
            r4.anomaly,
            TxPongAnomaly::PingSpoof {
                keepalive_ms: 500,
                tx_rtt_ms: 30,
            }
        );

        // Legitimate keepalive immediately stops flagging and decays buffer.
        let id5 = tracker.send_and_record(1500, TxEvent::PingMarker);
        let r5 = tracker.on_pong(id5, 1530, 35);
        assert_eq!(r5.anomaly, TxPongAnomaly::None);
        assert!((tracker.ping_spoof_buf - 3.5).abs() < 1e-9);

        // High-ping legitimate player (tx_rtt ~250ms, keepalive 320ms) must never flag.
        let mut legit = TransactionTracker::new();
        for i in 0..8u64 {
            let sent = 2000 + i * 500;
            let id = legit.send_and_record(sent, TxEvent::PingMarker);
            let res = legit.on_pong(id, sent + 250, 320);
            assert_eq!(res.anomaly, TxPongAnomaly::None);
        }
        assert_eq!(legit.ping_spoof_buf, 0.0);

        // KeepAlive < 300ms must never flag even with tiny tx RTT.
        let mut low_ka = TransactionTracker::new();
        for i in 0..8u64 {
            let sent = 3000 + i * 100;
            let id = low_ka.send_and_record(sent, TxEvent::PingMarker);
            let res = low_ka.on_pong(id, sent + 10, 299);
            assert_eq!(res.anomaly, TxPongAnomaly::None);
        }
        assert_eq!(low_ka.ping_spoof_buf, 0.0);
    }

    #[test]
    fn pending_queue_is_hard_capped_at_max_pending_tx() {
        assert_eq!(MAX_PENDING_TX, 1024);
        let mut tracker = TransactionTracker::new();
        for i in 0..1_200u64 {
            tracker.send_and_record(i * 50, TxEvent::PingMarker);
        }

        assert_eq!(tracker.pending_len(), MAX_PENDING_TX);
        // Oldest 176 transactions (-1..=-176) were evicted; front is -177 (sent at 176 * 50 = 8800).
        assert_eq!(tracker.evicted_ids.len(), 176);
        assert_eq!(tracker.pending.front().unwrap().id, -177);
        assert_eq!(tracker.pending.back().unwrap().id, -1_200);
        assert_eq!(tracker.oldest_unconfirmed_age_ms(20_000), Some(11_200));
    }

    #[test]
    fn evicted_tx_ids_tolerate_late_pongs_while_rejecting_spoofed_and_duplicate_ids() {
        let mut tracker = TransactionTracker::new();
        let total = (MAX_PENDING_TX + 200) as u64;
        for i in 0..total {
            tracker.send_and_record(i * 10, TxEvent::PingMarker);
        }

        assert_eq!(tracker.pending_len(), MAX_PENDING_TX);
        assert_eq!(tracker.evicted_ids.len(), 200);

        // Late pong for a server-evicted ID must return None instead of UnknownOrDuplicateId.
        let evicted_ok = tracker.on_pong(-1, 20_000, 50);
        assert_eq!(
            evicted_ok,
            TxPongResult {
                confirmed_events: ConfirmedTxEvents::Empty,
                rtt_ms: None,
                anomaly: TxPongAnomaly::None,
            }
        );

        // Replaying the same evicted ID a second time is now a duplicate and MUST be flagged.
        let evicted_dup = tracker.on_pong(-1, 20_010, 50);
        assert_eq!(evicted_dup.anomaly, TxPongAnomaly::UnknownOrDuplicateId(-1));
        assert_eq!(evicted_dup.rtt_ms, None);
        assert!(evicted_dup.confirmed_events.is_empty());

        // Another evicted ID at the tail of the evicted window also returns None once.
        let evicted_last = tracker.on_pong(-200, 20_020, 50);
        assert_eq!(evicted_last.anomaly, TxPongAnomaly::None);
        assert_eq!(evicted_last.rtt_ms, None);
        assert!(evicted_last.confirmed_events.is_empty());

        // Truly fake / never-sent IDs still flag UnknownOrDuplicateId.
        let spoofed = tracker.on_pong(-9_999, 20_030, 50);
        assert_eq!(spoofed.anomaly, TxPongAnomaly::UnknownOrDuplicateId(-9_999));
        assert_eq!(spoofed.rtt_ms, None);

        // First surviving pending ID (-201) confirms cleanly in-order.
        let first_pending = tracker.on_pong(-201, 20_040, 50);
        assert_eq!(first_pending.anomaly, TxPongAnomaly::None);
        assert_eq!(
            first_pending.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        );
        assert!(first_pending.rtt_ms.is_some());

        // Evicted-ID memory stays strictly bounded at MAX_EVICTED_TX_IDS (512).
        let mut bounded = TransactionTracker::new();
        let overflow_total = MAX_PENDING_TX + MAX_EVICTED_TX_IDS + 50;
        for i in 0..overflow_total {
            bounded.send_and_record((i as u64) * 5, TxEvent::PingMarker);
        }
        assert_eq!(bounded.pending_len(), MAX_PENDING_TX);
        assert_eq!(bounded.evicted_ids.len(), MAX_EVICTED_TX_IDS);
        // -1 was pushed out of the 512-entry evicted ring, while -51 and -562 remain tolerated.
        assert_eq!(
            bounded.on_pong(-1, 50_000, 40).anomaly,
            TxPongAnomaly::UnknownOrDuplicateId(-1)
        );
        assert_eq!(bounded.on_pong(-51, 50_010, 40).anomaly, TxPongAnomaly::None);
        assert_eq!(
            bounded.on_pong(-562, 50_020, 40).anomaly,
            TxPongAnomaly::None
        );
        assert_eq!(
            bounded.on_pong(-563, 50_030, 40).anomaly,
            TxPongAnomaly::None
        );
    }

    #[test]
    fn raw_paired_keepalive_survives_wifi_spike_without_false_pingspoof() {
        let mut tracker = TransactionTracker::new();

        // 3 baseline normal probes at 30ms RTT.
        for probe in 0..3u64 {
            let t_send = 1_000 + probe * 1_500;
            let tx_id = tracker.send_and_record(t_send, TxEvent::PingMarker);
            tracker.mark_keepalive_pair(tx_id);
            let pong = tracker.on_pong_checked(tx_id, t_send + 30, 30, false);
            assert_eq!(pong.anomaly, TxPongAnomaly::None);
            assert_eq!(tracker.record_raw_keepalive_rtt(30, t_send + 30), None);
        }
        assert_eq!(tracker.raw_ping_spoof_buf, 0.0);

        // 2.5s WiFi/GC spike (Case A: Pong arrives right before KeepAlive).
        let t_spike_a = 6_000u64;
        let tx_spike_a = tracker.send_and_record(t_spike_a, TxEvent::PingMarker);
        tracker.mark_keepalive_pair(tx_spike_a);
        let pong_a = tracker.on_pong_checked(tx_spike_a, t_spike_a + 2_500, 2_500, false);
        assert_eq!(pong_a.anomaly, TxPongAnomaly::None);
        assert_eq!(tracker.last_paired_tx_rtt_ms, Some((2_500, t_spike_a + 2_500)));
        assert_eq!(
            tracker.record_raw_keepalive_rtt(2_500, t_spike_a + 2_500),
            None
        );
        assert_eq!(tracker.raw_ping_spoof_buf, 0.0);

        // Burst of fast PvP transactions immediately after recovery (EWMA tx RTT snaps to ~30ms
        // while KeepAlive EWMA would still be inflated if we compared EWMAs).
        for i in 0..10u64 {
            let t = 9_000 + i * 50;
            let id = tracker.send_and_record(t, TxEvent::PingMarker);
            let _ = tracker.on_pong_checked(id, t + 25, 900, false);
        }
        assert!(tracker.smoothed_tx_rtt_ms < 200);

        // 2.8s WiFi/GC spike (Case B: KeepAlive arrives immediately BEFORE its paired Pong).
        let t_spike_b = 10_500u64;
        let tx_spike_b = tracker.send_and_record(t_spike_b, TxEvent::PingMarker);
        tracker.mark_keepalive_pair(tx_spike_b);
        // KA arrives at t + 2800ms before paired Pong is processed; pending age floors paired RTT.
        assert_eq!(
            tracker.record_raw_keepalive_rtt(2_800, t_spike_b + 2_800),
            None
        );
        assert_eq!(tracker.raw_ping_spoof_buf, 0.0);
        let pong_b = tracker.on_pong_checked(tx_spike_b, t_spike_b + 2_800, 2_800, false);
        assert_eq!(pong_b.anomaly, TxPongAnomaly::None);

        // Recovery back to 30ms over 5 subsequent probes: zero false PingSpoof.
        for probe in 0..5u64 {
            let t_send = 14_000 + probe * 1_500;
            let tx_id = tracker.send_and_record(t_send, TxEvent::PingMarker);
            tracker.mark_keepalive_pair(tx_id);
            let _ = tracker.on_pong_checked(tx_id, t_send + 30, 30, false);
            assert_eq!(tracker.record_raw_keepalive_rtt(30, t_send + 30), None);
        }
        assert_eq!(tracker.raw_ping_spoof_buf, 0.0);

        // Stale paired tx (> 4000ms old) must not falsely accumulate PingSpoof.
        assert_eq!(tracker.record_raw_keepalive_rtt(700, 30_000), None);
        assert_eq!(tracker.raw_ping_spoof_buf, 0.0);
    }

    #[test]
    fn raw_paired_keepalive_detects_deliberate_keepalive_delay() {
        let mut tracker = TransactionTracker::new();

        // Deliberate KeepAlive delay (raw KA = 500ms) while paired Tx replies in 30ms
        // (500 >= 300 && 500 > 30*3 + 200 = 290) across 4 probes -> detected on probe #4!
        for probe in 0..4u64 {
            let t_send = 1_000 + probe * 1_500;
            let tx_id = tracker.send_and_record(t_send, TxEvent::PingMarker);
            tracker.mark_keepalive_pair(tx_id);
            let pong = tracker.on_pong_checked(tx_id, t_send + 30, 500, false);
            assert_eq!(pong.anomaly, TxPongAnomaly::None);
            assert_eq!(tracker.last_paired_tx_rtt_ms, Some((30, t_send + 30)));

            let res = tracker.record_raw_keepalive_rtt(500, t_send + 500);
            if probe < 3 {
                assert_eq!(res, None, "must wait for 4 probes before flagging");
                assert!((tracker.raw_ping_spoof_buf - (probe + 1) as f64).abs() < 1e-9);
            } else {
                assert_eq!(res, Some((500, 30)));
                assert!((tracker.raw_ping_spoof_buf - 2.0).abs() < 1e-9);
            }
        }

        // Switching back to honest KeepAlive probes decays raw_ping_spoof_buf by 0.75 per probe.
        let t5 = 7_000u64;
        let tx5 = tracker.send_and_record(t5, TxEvent::PingMarker);
        tracker.mark_keepalive_pair(tx5);
        let _ = tracker.on_pong_checked(tx5, t5 + 30, 30, false);
        assert_eq!(tracker.record_raw_keepalive_rtt(30, t5 + 30), None);
        assert!((tracker.raw_ping_spoof_buf - 1.25).abs() < 1e-9);

        // Sub-300ms KeepAlive (299ms) never triggers PingSpoof even with low paired Tx RTT.
        let t6 = 8_500u64;
        let tx6 = tracker.send_and_record(t6, TxEvent::PingMarker);
        tracker.mark_keepalive_pair(tx6);
        let _ = tracker.on_pong_checked(tx6, t6 + 10, 299, false);
        assert_eq!(tracker.record_raw_keepalive_rtt(299, t6 + 299), None);
        assert!((tracker.raw_ping_spoof_buf - 0.5).abs() < 1e-9);

        let t7 = 10_000u64;
        let tx7 = tracker.send_and_record(t7, TxEvent::PingMarker);
        tracker.mark_keepalive_pair(tx7);
        let _ = tracker.on_pong_checked(tx7, t7 + 35, 300, false);
        // 300 <= 35*3 + 200 (305) -> not spoofed, decays to 0.0.
        assert_eq!(tracker.record_raw_keepalive_rtt(300, t7 + 300), None);
        assert_eq!(tracker.raw_ping_spoof_buf, 0.0);
    }

    #[test]
    fn clear_on_world_or_respawn_strips_stale_events_while_preserving_rtt_and_ids() {
        let mut tracker = TransactionTracker::new();
        let init_id = tracker.send_and_record(1000, TxEvent::PingMarker);
        let init_res = tracker.on_pong(init_id, 1060, 60);
        assert_eq!(init_res.anomaly, TxPongAnomaly::None);
        assert!(tracker.is_active());
        assert_eq!(tracker.smoothed_tx_rtt_ms, 60);

        let id_vel = tracker.send_and_record(
            1100,
            TxEvent::Velocity {
                vx: 0.5,
                vy: 0.4,
                vz: 0.0,
                is_explosion: false,
                grace_ticks: 10,
            },
        );
        let id_tp = tracker.send_and_record(
            1110,
            TxEvent::Teleport {
                world: "old_world".to_string(),
                location: Location::new(10.0, 64.0, 10.0, 0.0, 0.0, true),
            },
        );
        let id_ent = tracker.send_and_record(
            1120,
            TxEvent::EntityPos {
                entity_id: 42,
                world: "old_world".to_string(),
                aabb: Aabb::from_player_location(&Location::new(2.0, 64.0, 2.0, 0.0, 0.0, true)),
            },
        );
        let id_pot = tracker.send_and_record(1130, TxEvent::PotionRemove { effect_id: 1 });
        let id_slot = tracker.send_and_record(1135, TxEvent::HeldSlot(4));
        let id_mark = tracker.send_and_record(1140, TxEvent::PingMarker);

        tracker.clear_on_world_or_respawn();

        // Activity and smoothed RTT must remain intact.
        assert!(tracker.is_active());
        assert_eq!(tracker.smoothed_tx_rtt_ms, 60);

        // In-flight client replies remain valid in FIFO order and only confirm PingMarkers.
        for (idx, id) in [id_vel, id_tp, id_ent, id_pot, id_slot, id_mark]
            .into_iter()
            .enumerate()
        {
            let res = tracker.on_pong(id, 1200 + (idx as u64) * 10, 60);
            assert_eq!(res.anomaly, TxPongAnomaly::None);
            assert_eq!(
                res.confirmed_events,
                ConfirmedTxEvents::One(TxEvent::PingMarker)
            );
        }
        assert!(tracker.is_empty());
    }

    #[test]
    fn held_slot_event_confirms_in_fifo_order() {
        let mut tracker = TransactionTracker::new();
        let id = tracker.send_and_record(1000, TxEvent::HeldSlot(3));
        let res = tracker.on_pong(id, 1025, 25);
        assert_eq!(res.anomaly, TxPongAnomaly::None);
        assert_eq!(res.rtt_ms, Some(25));
        assert_eq!(
            res.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::HeldSlot(3))
        );
    }

    #[test]
    fn entity_pos_batch_destroy_block_batch_and_ping_marker_lifecycle() {
        let mut tracker = TransactionTracker::new();
        assert!(!tracker.is_active());
        assert_eq!(tracker.oldest_unconfirmed_age_ms(1000), None);
        assert_eq!(tracker.effective_rtt_ms(90), 90);

        // Pre-tick idle -> active combat boundary marker
        let id_marker = tracker.send_and_record(1000, TxEvent::PingMarker);
        let batch = vec![
            EntityPosUpdate {
                entity_id: 7,
                fx: 320,
                fy: 2048,
                fz: -160,
                is_teleport: false,
            },
            EntityPosUpdate {
                entity_id: 9,
                fx: -640,
                fy: 2080,
                fz: 96,
                is_teleport: true,
            },
        ];
        let id_batch = tracker.send_and_record(1050, TxEvent::EntityPosBatch(batch.clone()));
        let id_destroy = tracker.send_and_record(1100, TxEvent::EntityDestroy(vec![7, 11]));
        let block_batch = vec![BlockPos::new(1, 64, 2), BlockPos::new(2, 64, 2)];
        let id_blocks =
            tracker.send_and_record(1150, TxEvent::BlockChangeBatch(block_batch.clone()));

        assert_eq!(tracker.pending_len(), 4);
        assert_eq!(tracker.oldest_unconfirmed_age_ms(1120), Some(120));

        let r0 = tracker.on_pong(id_marker, 1040, 40);
        assert_eq!(r0.anomaly, TxPongAnomaly::None);
        assert_eq!(r0.rtt_ms, Some(40));
        assert_eq!(
            r0.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        );
        assert!(tracker.is_active());
        assert_eq!(tracker.effective_rtt_ms(200), 40);
        assert_eq!(tracker.oldest_unconfirmed_age_ms(1120), Some(70));

        let r1 = tracker.on_pong(id_batch, 1090, 40);
        assert_eq!(r1.anomaly, TxPongAnomaly::None);
        assert_eq!(r1.rtt_ms, Some(40));
        assert_eq!(
            r1.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::EntityPosBatch(batch))
        );

        let r2 = tracker.on_pong(id_destroy, 1140, 40);
        assert_eq!(r2.anomaly, TxPongAnomaly::None);
        assert_eq!(
            r2.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::EntityDestroy(vec![7, 11]))
        );

        let r3 = tracker.on_pong(id_blocks, 1190, 40);
        assert_eq!(r3.anomaly, TxPongAnomaly::None);
        assert_eq!(
            r3.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::BlockChangeBatch(block_batch))
        );
        assert!(tracker.is_empty());

        // World change / respawn strips pending EntityPosBatch / EntityDestroy / BlockChangeBatch
        // down to PingMarker while preserving IDs and RTT.
        let id_stale_pos = tracker.send_and_record(
            2000,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: 99,
                fx: 32,
                fy: 64,
                fz: 32,
                is_teleport: false,
            }]),
        );
        let id_stale_des = tracker.send_and_record(2010, TxEvent::EntityDestroy(vec![99]));
        let id_stale_blk =
            tracker.send_and_record(2020, TxEvent::BlockChangeBatch(vec![BlockPos::new(0, 64, 0)]));
        tracker.clear_on_world_or_respawn();
        for (i, id) in [id_stale_pos, id_stale_des, id_stale_blk]
            .into_iter()
            .enumerate()
        {
            let res = tracker.on_pong(id, 2060 + (i as u64) * 10, 40);
            assert_eq!(res.anomaly, TxPongAnomaly::None);
            assert_eq!(
                res.confirmed_events,
                ConfirmedTxEvents::One(TxEvent::PingMarker)
            );
        }
        assert!(tracker.is_empty());
    }

    #[test]
    fn unaccepted_transaction_flags_anomaly_without_mutating_pending_or_rtt() {
        let mut tracker = TransactionTracker::new();
        let id1 = tracker.send_and_record(1000, TxEvent::PingMarker);

        // Malicious 1.8.9–1.16.5 ConfirmTransaction with accepted == false
        let bad = tracker.on_pong_with_accepted(id1, false, 1020, 20, true);
        assert_eq!(
            bad,
            TxPongResult {
                confirmed_events: ConfirmedTxEvents::Empty,
                rtt_ms: None,
                anomaly: TxPongAnomaly::UnacceptedTransaction(id1),
            }
        );
        assert!(!tracker.is_active());
        assert_eq!(tracker.pending_len(), 1);
        assert_eq!(tracker.smoothed_tx_rtt_ms, 0);
        assert_eq!(tracker.oldest_unconfirmed_age_ms(1030), Some(30));

        // Subsequent valid accepted == true reply confirms cleanly
        let ok = tracker.on_pong_with_accepted(id1, true, 1035, 35, true);
        assert_eq!(ok.anomaly, TxPongAnomaly::None);
        assert_eq!(ok.rtt_ms, Some(35));
        assert_eq!(
            ok.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        );
        assert!(tracker.is_active());
        assert_eq!(tracker.effective_rtt_ms(100), 35);
        assert!(tracker.is_empty());
    }

    #[test]
    fn confirmed_tx_events_fifo_uses_zero_alloc_one_variant_and_preserves_clear_tracked_entities() {
        // 1. Verify ConfirmedTxEvents stack transitions and iterators (Empty -> One -> Many).
        let mut evs = ConfirmedTxEvents::default();
        assert!(evs.is_empty());
        assert_eq!(evs.len(), 0);
        assert_eq!(evs.first(), None);
        assert!(evs.as_slice().is_empty());
        assert_eq!(evs.iter().count(), 0);

        evs.push(TxEvent::PingMarker);
        assert!(matches!(evs, ConfirmedTxEvents::One(TxEvent::PingMarker)));
        assert!(!evs.is_empty());
        assert_eq!(evs.len(), 1);
        assert_eq!(evs.first(), Some(&TxEvent::PingMarker));
        assert_eq!(evs[0], TxEvent::PingMarker);
        assert_eq!(evs.as_slice(), &[TxEvent::PingMarker]);
        let borrowed: Vec<&TxEvent> = (&evs).into_iter().collect();
        assert_eq!(borrowed, vec![&TxEvent::PingMarker]);

        let owned_one: Vec<TxEvent> = evs.clone().into_iter().collect();
        assert_eq!(owned_one, vec![TxEvent::PingMarker]);
        let mut iter_one = evs.clone().into_iter();
        assert_eq!(iter_one.len(), 1);
        assert_eq!(iter_one.next(), Some(TxEvent::PingMarker));
        assert_eq!(iter_one.len(), 0);
        assert_eq!(iter_one.next(), None);

        evs.push(TxEvent::ClearTrackedEntities);
        assert!(matches!(evs, ConfirmedTxEvents::Many(ref v) if v.len() == 2));
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[1], TxEvent::ClearTrackedEntities);
        let owned_many: Vec<TxEvent> = evs.into_iter().collect();
        assert_eq!(
            owned_many,
            vec![TxEvent::PingMarker, TxEvent::ClearTrackedEntities]
        );

        // 2. Verify FIFO pong (`idx == 0`) yields `ConfirmedTxEvents::One` (zero heap Vec alloc)
        //    and `TxEvent::ClearTrackedEntities` survives `clear_on_world_or_respawn`.
        let mut tracker = TransactionTracker::new();
        let id_old_ent = tracker.send_and_record(
            1_000,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: 7,
                fx: 32,
                fy: 2048,
                fz: 32,
                is_teleport: false,
            }]),
        );
        let id_clear = tracker.send_and_record(1_010, TxEvent::ClearTrackedEntities);
        let id_old_vel = tracker.send_and_record(
            1_020,
            TxEvent::Velocity {
                vx: 0.4,
                vy: 0.4,
                vz: 0.0,
                is_explosion: false,
                grace_ticks: 10,
            },
        );

        // World/respawn sanitizes stale payloads to PingMarker but preserves ClearTrackedEntities!
        tracker.clear_on_world_or_respawn();

        let r_old = tracker.on_pong(id_old_ent, 1_040, 40);
        assert_eq!(r_old.anomaly, TxPongAnomaly::None);
        assert!(matches!(
            r_old.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        ));

        let r_clear = tracker.on_pong(id_clear, 1_050, 40);
        assert_eq!(r_clear.anomaly, TxPongAnomaly::None);
        assert!(matches!(
            r_clear.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::ClearTrackedEntities)
        ));
        assert_eq!(r_clear.confirmed_events.len(), 1);
        assert_eq!(
            r_clear.confirmed_events.first(),
            Some(&TxEvent::ClearTrackedEntities)
        );

        let r_vel = tracker.on_pong(id_old_vel, 1_060, 40);
        assert_eq!(r_vel.anomaly, TxPongAnomaly::None);
        assert!(matches!(
            r_vel.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        ));
        assert!(tracker.is_empty());
    }
}
