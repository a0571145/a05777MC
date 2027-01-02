//! Empirical 200-player concurrent load, memory, and multi-arena BedWars benchmark E2E suite.
//!
//! Exercises the real a05777MC TCP server (`ServerBuilder`), multi-version wire translation & zlib
//! compression (`1.8.9` / `1.20.4` / `1.21.4`), core anticheat, chunk wire cache, entity tracking
//! & 20 Hz movement coalescing, and the full BedWars + Lobby + BwAddons + KillTitle + OwnerAnnouncer
//! plugin stack.

use anyhow::{bail, Context};
use bytes::BytesMut;
use a05777mc_bedwars::arena::IDLE_WORLD_UNLOAD_TICKS;
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaState, BedwarsApi, BedwarsPlayerStats};
use a05777mc_bwaddons::BwAddonsPlugin;
use a05777mc_integration_tests::multiversion_codec::{
    decode_login_clientbound, decode_play_clientbound, encode_chunk_batch_received,
    encode_confirm_teleportation, encode_login_start, encode_play_serverbound, DecodedLoginPacket,
};
use a05777mc_killtitle::KillTitlePlugin;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_owner_announcer::OwnerAnnouncerPlugin;
use a05777mc_plugin::{
    DamageCause, EventPriority, Plugin, PluginContext, PluginMetadata, ServerTickEvent,
    PLUGIN_API_VERSION,
};
use a05777mc_protocol::multiversion::{
    ConfigClientbound, ConfigServerbound, ProtocolVersion, LOGIN_ACKNOWLEDGED_PACKET_ID,
    NO_PACKET_ID,
};
use a05777mc_protocol::{
    HandshakingServerbound, NextState, PacketCodec, PacketEncode, PacketWriter, PlayClientbound,
    PlayServerbound,
};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{offline_uuid, BlockPos, BlockState, ItemStack, Location, ServerConfig, Slot};
use std::collections::{HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use uuid::Uuid;

// ============================================================================
// OS Telemetry Helpers (Linux `/proc/self/status`, `/proc/self/fd`, `getrusage`)
// ============================================================================

/// Returns `(vm_rss_mib, vm_hwm_mib)` from `/proc/self/status` on Linux (`(0.0, 0.0)` elsewhere).
fn read_proc_rss_mb() -> (f64, f64) {
    let Ok(raw) = std::fs::read_to_string("/proc/self/status") else {
        return (0.0, 0.0);
    };
    let mut rss_kb = 0.0f64;
    let mut hwm_kb = 0.0f64;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(tok) = rest.split_whitespace().next() {
                rss_kb = tok.parse::<f64>().unwrap_or(0.0);
            }
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            if let Some(tok) = rest.split_whitespace().next() {
                hwm_kb = tok.parse::<f64>().unwrap_or(0.0);
            }
        }
    }
    (rss_kb / 1024.0, hwm_kb / 1024.0)
}

/// Counts currently open file descriptors in `/proc/self/fd`.
fn count_open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|it| it.count())
        .unwrap_or(0)
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Copy, Clone, Default)]
struct LinuxTimeval {
    tv_sec: std::ffi::c_long,
    tv_usec: std::ffi::c_long,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Copy, Clone, Default)]
struct LinuxRusage {
    ru_utime: LinuxTimeval,
    ru_stime: LinuxTimeval,
    ru_rest: [std::ffi::c_long; 14],
}

#[cfg(target_os = "linux")]
extern "C" {
    fn getrusage(who: std::ffi::c_int, usage: *mut LinuxRusage) -> std::ffi::c_int;
}

/// Returns `(user_cpu_ms, sys_cpu_ms)` for the current process via `getrusage(RUSAGE_SELF)`.
fn read_cpu_usage_ms() -> (f64, f64) {
    #[cfg(target_os = "linux")]
    {
        let mut ru = LinuxRusage::default();
        // RUSAGE_SELF == 0 on Linux.
        let rc = unsafe { getrusage(0, &mut ru as *mut LinuxRusage) };
        if rc == 0 {
            let user_ms = (ru.ru_utime.tv_sec as f64) * 1000.0
                + (ru.ru_utime.tv_usec as f64) / 1000.0;
            let sys_ms = (ru.ru_stime.tv_sec as f64) * 1000.0
                + (ru.ru_stime.tv_usec as f64) / 1000.0;
            return (user_ms, sys_ms);
        }
        (0.0, 0.0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (0.0, 0.0)
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

// ============================================================================
// Server Tick Instrumentation Plugin (`TickProbePlugin`)
// ============================================================================

#[derive(Clone, Debug)]
struct TickSample {
    interval_ms: f64,
    plugin_ms: f64,
    est_work_ms: f64,
}

#[derive(Clone, Debug)]
struct TickStatsSummary {
    tick_count: usize,
    effective_tps: f64,
    mean_work_ms: f64,
    p95_work_ms: f64,
    max_work_ms: f64,
    mean_plugin_ms: f64,
    p95_plugin_ms: f64,
    max_plugin_ms: f64,
    mean_interval_ms: f64,
    p95_interval_ms: f64,
    max_interval_ms: f64,
}

struct TickRecorderInner {
    calibrating: bool,
    idle_points: Vec<(u64, Instant)>,
    grid_origin: Option<Instant>,
    recording: bool,
    window_start: Option<Instant>,
    last_sched_start: Option<Instant>,
    last_tick_end: Option<Instant>,
    samples: Vec<TickSample>,
}

/// Thread-safe tick timing recorder driven by [`TickProbePlugin`].
#[derive(Clone)]
struct TickRecorder {
    inner: Arc<Mutex<TickRecorderInner>>,
}

impl TickRecorder {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TickRecorderInner {
                calibrating: true,
                idle_points: Vec::with_capacity(32),
                grid_origin: None,
                recording: false,
                window_start: None,
                last_sched_start: None,
                last_tick_end: None,
                samples: Vec::with_capacity(256),
            })),
        }
    }

    fn on_sched_start(&self) {
        let mut g = self.inner.lock().unwrap();
        g.last_sched_start = Some(Instant::now());
    }

    fn on_tick_end(&self, tick: u64) {
        let now = Instant::now();
        let mut g = self.inner.lock().unwrap();

        if g.calibrating {
            g.idle_points.push((tick, now));
        }

        let prev_end = g.last_tick_end;
        let sched_start = g.last_sched_start.take();
        g.last_tick_end = Some(now);

        if g.recording {
            let interval_ms = prev_end
                .map(|p| now.saturating_duration_since(p).as_secs_f64() * 1000.0)
                .unwrap_or(50.0);
            let plugin_ms = sched_start
                .map(|s| now.saturating_duration_since(s).as_secs_f64() * 1000.0)
                .unwrap_or(0.0);

            // Tokio `MissedTickBehavior::Skip` wakes every tick on exact 50ms multiples from
            // `grid_origin`. Given `prev_end` ending at phase `prev_rem_ms` within its 50ms slot,
            // the current tick woke `(50.0 - prev_rem_ms)` ms after `prev_end`, so total tick work
            // is `interval_ms - (50.0 - prev_rem_ms)` (handles both normal ticks and >50ms stalls
            // with zero cumulative drift).
            let est_work_ms = if let (Some(origin), Some(prev)) = (g.grid_origin, prev_end) {
                let raw_prev_rem =
                    ((prev.saturating_duration_since(origin).as_nanos() % 50_000_000) as f64)
                        / 1_000_000.0;
                // Sub-millisecond early timer wake relative to idle origin wraps near 50ms -> 0ms.
                let prev_rem_ms = if raw_prev_rem > 49.0 { 0.0 } else { raw_prev_rem };
                let wait_ms = 50.0 - prev_rem_ms;
                (interval_ms - wait_ms).max(0.0).max(plugin_ms)
            } else {
                plugin_ms
            };

            g.samples.push(TickSample {
                interval_ms,
                plugin_ms,
                est_work_ms,
            });
        }
    }

    /// Locks the 50ms tick grid phase from idle ticks observed right after server startup.
    fn finish_idle_calibration(&self) {
        let mut g = self.inner.lock().unwrap();
        g.calibrating = false;
        if g.idle_points.is_empty() {
            return;
        }
        // Pick the minimum `(t_i - (tick_i - tick_0) * 50ms)` offset so idle work bias is minimized.
        let (first_tick, first_t) = g.idle_points[0];
        let mut best_origin = first_t;
        for &(tick, t) in &g.idle_points {
            let expected_delta = Duration::from_millis(tick.saturating_sub(first_tick) * 50);
            if let Some(candidate) = t.checked_sub(expected_delta) {
                if candidate < best_origin {
                    best_origin = candidate;
                }
            }
        }
        g.grid_origin = Some(best_origin);
    }

    fn start_window(&self) {
        let mut g = self.inner.lock().unwrap();
        g.samples.clear();
        g.window_start = Some(Instant::now());
        g.recording = true;
    }

    fn stop_window(&self) -> TickStatsSummary {
        let mut g = self.inner.lock().unwrap();
        g.recording = false;
        let wall_secs = g
            .window_start
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0)
            .max(1e-6);
        let samples = std::mem::take(&mut g.samples);
        drop(g);

        let n = samples.len();
        let mut works: Vec<f64> = samples.iter().map(|s| s.est_work_ms).collect();
        let mut plugins: Vec<f64> = samples.iter().map(|s| s.plugin_ms).collect();
        let mut intervals: Vec<f64> = samples.iter().map(|s| s.interval_ms).collect();
        works.sort_by(|a, b| a.total_cmp(b));
        plugins.sort_by(|a, b| a.total_cmp(b));
        intervals.sort_by(|a, b| a.total_cmp(b));

        let mean = |v: &[f64]| {
            if v.is_empty() {
                0.0
            } else {
                v.iter().sum::<f64>() / v.len() as f64
            }
        };

        TickStatsSummary {
            tick_count: n,
            effective_tps: (n as f64) / wall_secs,
            mean_work_ms: mean(&works),
            p95_work_ms: percentile(&works, 0.95),
            max_work_ms: works.last().copied().unwrap_or(0.0),
            mean_plugin_ms: mean(&plugins),
            p95_plugin_ms: percentile(&plugins, 0.95),
            max_plugin_ms: plugins.last().copied().unwrap_or(0.0),
            mean_interval_ms: mean(&intervals),
            p95_interval_ms: percentile(&intervals, 0.95),
            max_interval_ms: intervals.last().copied().unwrap_or(0.0),
        }
    }
}

/// Lightweight instrumentation plugin registered first so its `(1, 1)` task fires at the start
/// of `scheduler.tick()` and its `Monitor` `ServerTickEvent` fires at the end of every tick.
struct TickProbePlugin {
    recorder: TickRecorder,
}

impl Plugin for TickProbePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "bench-tick-probe".to_string(),
            name: "Bench Tick Probe".to_string(),
            version: "0.1.0".to_string(),
            authors: vec!["a05777MC Bench".to_string()],
            description: "High-resolution server tick instrumentation".to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let rec_sched = self.recorder.clone();
        ctx.schedule_timer(1, 1, move |_| {
            rec_sched.on_sched_start();
        });

        let rec_ev = self.recorder.clone();
        ctx.register_listener::<ServerTickEvent, _>(EventPriority::Monitor, move |ev| {
            rec_ev.on_tick_end(ev.tick);
        });
        Ok(())
    }
}

/// Thin wrapper allowing us to pass `BedwarsPlugin` into `ServerBuilder::with_plugin` while
/// keeping an `Arc<BedwarsPlugin>` handle to inspect `BedwarsManager` (for idle world unload
/// fast-forward and async stats flush verification).
struct SharedBedwarsPlugin(Arc<BedwarsPlugin>);

impl Plugin for SharedBedwarsPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.0.metadata()
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.0.on_enable(ctx)
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.0.on_disable(ctx)
    }
}

// ============================================================================
// High-Throughput Split-Socket Multi-Version Load Client (`LoadClient`)
// ============================================================================

#[derive(Default)]
struct ClientStats {
    packets_rx: AtomicU64,
    wire_bytes_rx: AtomicU64,
    decompressed_bytes_rx: AtomicU64,
    chunk_packets_rx: AtomicU64,
    keepalives_acked: AtomicU64,
    teleports_confirmed: AtomicU64,
    chat_packets_rx: AtomicU64,
    framing_errors: AtomicU64,
    sentinel_decode_errors: AtomicU64,
    setbacks_during_active: AtomicU64,
    joined: AtomicBool,
    header_received: AtomicBool,
    active_phase: AtomicBool,
    expected_disconnect: AtomicBool,
    unexpected_disconnect: AtomicBool,
    disconnect_reason: Mutex<Option<String>>,
    first_error: Mutex<Option<String>>,
    ac_alerts: Mutex<Vec<String>>,
    synced_pos: Mutex<(f64, f64, f64, f32, f32)>,
}

struct LoadClient {
    uuid: Uuid,
    username: String,
    version: ProtocolVersion,
    tx: Option<mpsc::Sender<(i32, Vec<u8>)>>,
    shutdown_tx: watch::Sender<bool>,
    stats: Arc<ClientStats>,
    action_seq: AtomicUsize,
    reader_handle: Option<JoinHandle<()>>,
    writer_handle: Option<JoinHandle<()>>,
}

impl LoadClient {
    /// Connects over real TCP, performs multi-version Handshake + Login + optional `1.20.2+`
    /// Configuration phase, and launches background reader & writer tasks for sustained Play I/O.
    async fn connect_and_login(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        is_sentinel: bool,
    ) -> anyhow::Result<Self> {
        let mut tcp = timeout(Duration::from_secs(10), TcpStream::connect(addr))
            .await
            .with_context(|| format!("TCP connect timeout for {username}"))?
            .with_context(|| format!("TCP connect failed for {username}"))?;
        let _ = tcp.set_nodelay(true);

        let mut codec = PacketCodec::new();
        let mut read_buf = BytesMut::with_capacity(4096);
        let mut write_buf = BytesMut::with_capacity(512);

        async fn send_raw(
            tcp: &mut TcpStream,
            codec: &mut PacketCodec,
            write_buf: &mut BytesMut,
            pkt_id: i32,
            payload: &[u8],
        ) -> anyhow::Result<()> {
            write_buf.clear();
            codec.encode_frame_into(pkt_id, payload, write_buf)?;
            tcp.write_all(write_buf).await?;
            Ok(())
        }

        async fn recv_raw(
            tcp: &mut TcpStream,
            codec: &mut PacketCodec,
            read_buf: &mut BytesMut,
        ) -> anyhow::Result<(i32, Vec<u8>)> {
            loop {
                if let Some(pkt) = codec.try_decode_frame(read_buf)? {
                    return Ok(pkt);
                }
                let n = tcp.read_buf(read_buf).await?;
                if n == 0 {
                    bail!("unexpected EOF during login/config");
                }
            }
        }

        // 1. Handshake -> Login
        let hs = HandshakingServerbound::Handshake {
            protocol_version: version.protocol,
            server_address: "127.0.0.1".to_string(),
            server_port: addr.port(),
            next_state: NextState::Login,
        };
        send_raw(&mut tcp, &mut codec, &mut write_buf, hs.packet_id(), &hs.encode_payload())
            .await?;

        // 2. LoginStart
        let expected_uuid = offline_uuid(username);
        let start_payload = encode_login_start(version, username, expected_uuid);
        send_raw(&mut tcp, &mut codec, &mut write_buf, 0x00, &start_payload).await?;

        // 3. Login loop
        let mut pending_compression: Option<i32> = None;
        let assigned_uuid = loop {
            let (pkt_id, payload) = timeout(
                Duration::from_secs(10),
                recv_raw(&mut tcp, &mut codec, &mut read_buf),
            )
            .await
            .with_context(|| format!("login timeout for {username}"))??;

            match decode_login_clientbound(version, pkt_id, &payload)? {
                DecodedLoginPacket::SetCompression { threshold } => {
                    if version.uses_26_4_deferred_connection_options() {
                        pending_compression = Some(threshold);
                    } else {
                        codec.set_compression(threshold);
                    }
                }
                DecodedLoginPacket::Disconnect(reason) => {
                    bail!("login rejected for '{username}': {}", reason.to_plain_text());
                }
                DecodedLoginPacket::EncryptionRequest { .. }
                | DecodedLoginPacket::V26_4KeyRequest { .. }
                | DecodedLoginPacket::ApplyOptions { .. } => {
                    bail!("unexpected encryption packet for offline client '{username}'");
                }
                DecodedLoginPacket::LoginSuccess { uuid, .. } => {
                    break uuid;
                }
            }
        };

        // 4. Optional `1.20.2+` Configuration phase
        if version.uses_configuration_state() {
            send_raw(
                &mut tcp,
                &mut codec,
                &mut write_buf,
                LOGIN_ACKNOWLEDGED_PACKET_ID,
                &[],
            )
            .await?;
            if let Some(threshold) = pending_compression {
                codec.set_compression(threshold);
            }

            let client_info = ConfigServerbound::ClientInformation {
                locale: "en_US".to_string(),
                view_distance: 8,
                chat_mode: 0,
                chat_colors: true,
                displayed_skin_parts: 0x7F,
                main_hand: 1,
                enable_text_filtering: false,
                allow_server_listings: true,
                particle_status: (version.protocol >= 768).then_some(0),
            };
            let (info_id, info_payload) = client_info.encode(version);
            send_raw(&mut tcp, &mut codec, &mut write_buf, info_id, &info_payload).await?;

            loop {
                let (pkt_id, payload) = timeout(
                    Duration::from_secs(10),
                    recv_raw(&mut tcp, &mut codec, &mut read_buf),
                )
                .await
                .with_context(|| format!("config timeout for {username}"))??;
                let pkt = ConfigClientbound::decode(pkt_id, &payload, version).with_context(
                    || format!("failed to decode Config pkt 0x{pkt_id:02X} for {username}"),
                )?;
                match pkt {
                    ConfigClientbound::KeepAlive { id } => {
                        let (rid, rpayload) = ConfigServerbound::KeepAlive { id }.encode(version);
                        send_raw(&mut tcp, &mut codec, &mut write_buf, rid, &rpayload).await?;
                    }
                    ConfigClientbound::Ping { id } => {
                        let (rid, rpayload) = ConfigServerbound::Pong { id }.encode(version);
                        send_raw(&mut tcp, &mut codec, &mut write_buf, rid, &rpayload).await?;
                    }
                    ConfigClientbound::ClientboundKnownPacks { packs } => {
                        let reply_packs = packs
                            .into_iter()
                            .filter(|p| p.namespace == "minecraft" && p.id == "core")
                            .collect();
                        let (rid, rpayload) =
                            ConfigServerbound::ServerboundKnownPacks { packs: reply_packs }
                                .encode(version);
                        send_raw(&mut tcp, &mut codec, &mut write_buf, rid, &rpayload).await?;
                    }
                    ConfigClientbound::FinishConfiguration => {
                        let (rid, rpayload) =
                            ConfigServerbound::AcknowledgeFinishConfiguration.encode(version);
                        send_raw(&mut tcp, &mut codec, &mut write_buf, rid, &rpayload).await?;
                        break;
                    }
                    ConfigClientbound::Disconnect { reason } => {
                        bail!(
                            "disconnected during configuration for '{username}': {}",
                            reason.to_plain_text()
                        );
                    }
                    ConfigClientbound::CustomPayload { .. }
                    | ConfigClientbound::RegistryData(_)
                    | ConfigClientbound::UpdateTags { .. } => {}
                }
            }
        }

        // 5. Split socket into concurrent Play reader & writer tasks, preserving pipelined `read_buf`.
        let compression = codec.compression_threshold();
        let (mut read_half, mut write_half) = tcp.into_split();

        let (tx, mut rx) = mpsc::channel::<(i32, Vec<u8>)>(512);
        let (shutdown_tx, mut w_shutdown_rx) = watch::channel(false);
        let mut r_shutdown_rx = shutdown_tx.subscribe();
        let stats = Arc::new(ClientStats::default());

        let writer_handle = tokio::spawn(async move {
            let mut wcodec = PacketCodec::new();
            if let Some(th) = compression {
                wcodec.set_compression(th);
            }
            let mut wbuf = BytesMut::with_capacity(1024);
            loop {
                let first = tokio::select! {
                    biased;
                    _ = w_shutdown_rx.changed() => {
                        if *w_shutdown_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    pkt = rx.recv() => pkt,
                };
                let Some((pkt_id, payload)) = first else {
                    break;
                };
                wbuf.clear();
                if wcodec.encode_frame_into(pkt_id, &payload, &mut wbuf).is_err() {
                    break;
                }
                // Drain any immediately queued packets into the same write syscall.
                while wbuf.len() < 8192 {
                    match rx.try_recv() {
                        Ok((next_id, next_payload)) => {
                            if wcodec
                                .encode_frame_into(next_id, &next_payload, &mut wbuf)
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if write_half.write_all(&wbuf).await.is_err() {
                    break;
                }
                if wbuf.capacity() > 32 * 1024 {
                    wbuf = BytesMut::with_capacity(1024);
                }
            }
            let _ = write_half.shutdown().await;
        });

        let r_stats = Arc::clone(&stats);
        let r_tx = tx.clone();
        let r_username = username.to_string();
        let reader_handle = tokio::spawn(async move {
            let mut rcodec = PacketCodec::new();
            if let Some(th) = compression {
                rcodec.set_compression(th);
            }
            let ids = version.clientbound_ids();

            loop {
                // First drain any already-buffered frames (important for pipelined Login->Play frames).
                loop {
                    match rcodec.try_decode_frame(&mut read_buf) {
                        Ok(Some((pkt_id, payload))) => {
                            r_stats.packets_rx.fetch_add(1, Ordering::Relaxed);
                            r_stats
                                .decompressed_bytes_rx
                                .fetch_add(payload.len() as u64, Ordering::Relaxed);

                            if pkt_id == ids.chunk_data
                                || (version == ProtocolVersion::V1_8_9 && pkt_id == 0x26)
                            {
                                r_stats.chunk_packets_rx.fetch_add(1, Ordering::Relaxed);
                            }
                            if pkt_id == ids.chat
                                || (ids.system_chat != NO_PACKET_ID && pkt_id == ids.system_chat)
                            {
                                r_stats.chat_packets_rx.fetch_add(1, Ordering::Relaxed);
                            }

                            let is_control = pkt_id == ids.keep_alive
                                || (ids.ping != NO_PACKET_ID && pkt_id == ids.ping)
                                || (ids.confirm_transaction != NO_PACKET_ID
                                    && pkt_id == ids.confirm_transaction)
                                || pkt_id == ids.player_position_and_look
                                || (ids.chunk_batch_finished != NO_PACKET_ID
                                    && pkt_id == ids.chunk_batch_finished)
                                || pkt_id == ids.disconnect
                                || pkt_id == ids.player_list_header_footer
                                || pkt_id == ids.join_game;

                            if is_control || is_sentinel {
                                match decode_play_clientbound(version, pkt_id, &payload) {
                                    Ok(decoded) => {
                                        if let Some(ka64) = decoded.keep_alive_i64 {
                                            let ka_reply = if version.uses_i64_keep_alive() {
                                                let mut w = PacketWriter::new();
                                                w.write_i64(ka64);
                                                (version.serverbound_ids().keep_alive, w.into_inner())
                                            } else {
                                                encode_play_serverbound(
                                                    version,
                                                    &PlayServerbound::KeepAlive {
                                                        keep_alive_id: ka64 as i32,
                                                    },
                                                    0,
                                                )
                                                .unwrap()
                                            };
                                            let _ = r_tx.try_send(ka_reply);
                                            r_stats.keepalives_acked.fetch_add(1, Ordering::Relaxed);
                                        } else if let PlayClientbound::KeepAlive { keep_alive_id } =
                                            &decoded.packet
                                        {
                                            if let Ok(frame) = encode_play_serverbound(
                                                version,
                                                &PlayServerbound::KeepAlive {
                                                    keep_alive_id: *keep_alive_id,
                                                },
                                                0,
                                            ) {
                                                let _ = r_tx.try_send(frame);
                                                r_stats
                                                    .keepalives_acked
                                                    .fetch_add(1, Ordering::Relaxed);
                                            }
                                        }

                                        if let Some(tid) = decoded.teleport_id {
                                            if let Some(confirm) =
                                                encode_confirm_teleportation(version, tid)
                                            {
                                                let _ = r_tx.try_send(confirm);
                                            }
                                        }

                                        match &decoded.packet {
                                            PlayClientbound::ChatMessage { message, .. }
                                                if is_sentinel =>
                                            {
                                                let plain = message.to_plain_text();
                                                if plain.contains("Speed")
                                                    || plain.contains("移速")
                                                    || plain.contains("AC")
                                                    || plain.contains("反作弊")
                                                {
                                                    let mut alerts = r_stats.ac_alerts.lock().unwrap();
                                                    if alerts.len() < 8 {
                                                        alerts.push(plain);
                                                    }
                                                }
                                            }
                                            PlayClientbound::JoinGame { .. } => {
                                                r_stats.joined.store(true, Ordering::Release);
                                            }
                                            PlayClientbound::PlayerListHeaderAndFooter { .. } => {
                                                r_stats
                                                    .header_received
                                                    .store(true, Ordering::Release);
                                            }
                                            PlayClientbound::PlayerPositionAndLook {
                                                x,
                                                y,
                                                z,
                                                yaw,
                                                pitch,
                                                flags,
                                            } => {
                                                let (nx, ny, nz, nyaw, npitch) = {
                                                    let mut pos = r_stats.synced_pos.lock().unwrap();
                                                    let nx = if flags & 0x01 != 0 { pos.0 + x } else { *x };
                                                    let ny = if flags & 0x02 != 0 { pos.1 + y } else { *y };
                                                    let nz = if flags & 0x04 != 0 { pos.2 + z } else { *z };
                                                    let nyaw =
                                                        if flags & 0x08 != 0 { pos.3 + yaw } else { *yaw };
                                                    let npitch = if flags & 0x10 != 0 {
                                                        pos.4 + pitch
                                                    } else {
                                                        *pitch
                                                    };
                                                    *pos = (nx, ny, nz, nyaw, npitch);
                                                    (nx, ny, nz, nyaw, npitch)
                                                };
                                                // Match vanilla Minecraft client behavior across all
                                                // versions (1.8.9..=1.21.4): echo exact teleport
                                                // position right after ConfirmTeleportation so server
                                                // anticheat clears `pending_teleport` immediately.
                                                if let Ok(echo_frame) = encode_play_serverbound(
                                                    version,
                                                    &PlayServerbound::PlayerPositionAndLook {
                                                        x: nx,
                                                        feet_y: ny,
                                                        z: nz,
                                                        yaw: nyaw,
                                                        pitch: npitch,
                                                        on_ground: false,
                                                    },
                                                    0,
                                                ) {
                                                    let _ = r_tx.try_send(echo_frame);
                                                }
                                                r_stats
                                                    .teleports_confirmed
                                                    .fetch_add(1, Ordering::Relaxed);
                                                if r_stats.active_phase.load(Ordering::Acquire) {
                                                    r_stats
                                                        .setbacks_during_active
                                                        .fetch_add(1, Ordering::Relaxed);
                                                }
                                            }
                                            PlayClientbound::TransactionPing { id } => {
                                                if let Ok(frame) = encode_play_serverbound(
                                                    version,
                                                    &PlayServerbound::TransactionPong {
                                                        id: *id,
                                                        accepted: true,
                                                    },
                                                    0,
                                                ) {
                                                    let _ = r_tx.try_send(frame);
                                                }
                                            }
                                            PlayClientbound::ChunkBatchFinished { .. } => {
                                                if let Some(ack) =
                                                    encode_chunk_batch_received(version, 25.0)
                                                {
                                                    let _ = r_tx.try_send(ack);
                                                }
                                            }
                                            PlayClientbound::Disconnect { reason } => {
                                                let text = reason.to_plain_text();
                                                *r_stats.disconnect_reason.lock().unwrap() =
                                                    Some(text);
                                                if !r_stats
                                                    .expected_disconnect
                                                    .load(Ordering::Acquire)
                                                {
                                                    r_stats
                                                        .unexpected_disconnect
                                                        .store(true, Ordering::Release);
                                                }
                                                return;
                                            }
                                            _ => {}
                                        }
                                    }
                                    Err(err) => {
                                        if is_sentinel {
                                            r_stats
                                                .sentinel_decode_errors
                                                .fetch_add(1, Ordering::Relaxed);
                                        } else {
                                            r_stats.framing_errors.fetch_add(1, Ordering::Relaxed);
                                        }
                                        let mut first = r_stats.first_error.lock().unwrap();
                                        if first.is_none() {
                                            *first = Some(format!(
                                                "{r_username} ({version:?}) pkt 0x{pkt_id:02X}: {err}"
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            r_stats.framing_errors.fetch_add(1, Ordering::Relaxed);
                            let mut first = r_stats.first_error.lock().unwrap();
                            if first.is_none() {
                                *first = Some(format!(
                                    "{r_username} ({version:?}) framing/zlib error: {err}"
                                ));
                            }
                            if !r_stats.expected_disconnect.load(Ordering::Acquire) {
                                r_stats
                                    .unexpected_disconnect
                                    .store(true, Ordering::Release);
                            }
                            return;
                        }
                    }
                }

                if read_buf.is_empty() && read_buf.capacity() > 16 * 1024 {
                    read_buf = BytesMut::with_capacity(4096);
                }

                let read_res = tokio::select! {
                    biased;
                    _ = r_shutdown_rx.changed() => {
                        if *r_shutdown_rx.borrow() {
                            return;
                        }
                        continue;
                    }
                    res = read_half.read_buf(&mut read_buf) => res,
                };
                match read_res {
                    Ok(0) => {
                        if !r_stats.expected_disconnect.load(Ordering::Acquire) {
                            r_stats
                                .unexpected_disconnect
                                .store(true, Ordering::Release);
                        }
                        return;
                    }
                    Ok(n) => {
                        r_stats.wire_bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Err(err) => {
                        if !r_stats.expected_disconnect.load(Ordering::Acquire) {
                            r_stats
                                .unexpected_disconnect
                                .store(true, Ordering::Release);
                            let mut first = r_stats.first_error.lock().unwrap();
                            if first.is_none() {
                                *first = Some(format!("{r_username} read error: {err}"));
                            }
                        }
                        return;
                    }
                }
            }
        });

        Ok(Self {
            uuid: assigned_uuid,
            username: username.to_string(),
            version,
            tx: Some(tx),
            shutdown_tx,
            stats,
            action_seq: AtomicUsize::new(0),
            reader_handle: Some(reader_handle),
            writer_handle: Some(writer_handle),
        })
    }

    async fn wait_ready(&self, max_wait: Duration) -> anyhow::Result<()> {
        let deadline = Instant::now() + max_wait;
        loop {
            if self.stats.unexpected_disconnect.load(Ordering::Acquire) {
                let reason = self.stats.disconnect_reason.lock().unwrap().clone();
                let err = self.stats.first_error.lock().unwrap().clone();
                bail!(
                    "client '{}' ({:?}) disconnected while waiting ready: reason={reason:?}, err={err:?}",
                    self.username,
                    self.version
                );
            }
            if self.stats.joined.load(Ordering::Acquire)
                && self.stats.header_received.load(Ordering::Acquire)
                && self.stats.teleports_confirmed.load(Ordering::Acquire) >= 1
                && self.stats.chunk_packets_rx.load(Ordering::Acquire) >= 1
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!(
                    "client '{}' ({:?}) timed out waiting ready: joined={}, header={}, tp={}, chunks={}",
                    self.username,
                    self.version,
                    self.stats.joined.load(Ordering::Relaxed),
                    self.stats.header_received.load(Ordering::Relaxed),
                    self.stats.teleports_confirmed.load(Ordering::Relaxed),
                    self.stats.chunk_packets_rx.load(Ordering::Relaxed),
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn synced_pos(&self) -> (f64, f64, f64) {
        let p = *self.stats.synced_pos.lock().unwrap();
        (p.0, p.1, p.2)
    }

    fn set_active_phase(&self, active: bool) {
        self.stats.active_phase.store(active, Ordering::Release);
    }

    async fn send_play(&self, packet: &PlayServerbound) -> anyhow::Result<()> {
        let seq = self.action_seq.fetch_add(1, Ordering::Relaxed) as i32 + 1;
        let frame = encode_play_serverbound(self.version, packet, seq)?;
        if let Some(tx) = &self.tx {
            tx.send(frame)
                .await
                .map_err(|_| anyhow::anyhow!("writer closed for {}", self.username))?;
        }
        Ok(())
    }

    async fn send_position_and_look(
        &self,
        x: f64,
        feet_y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerPositionAndLook {
            x,
            feet_y,
            z,
            yaw,
            pitch,
            on_ground,
        })
        .await
    }

    async fn send_position(
        &self,
        x: f64,
        feet_y: f64,
        z: f64,
        on_ground: bool,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerPosition {
            x,
            feet_y,
            z,
            on_ground,
        })
        .await
    }

    async fn send_chat(&self, message: impl Into<String>) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::ChatMessage {
            message: message.into(),
        })
        .await
    }

    async fn send_animation(&self) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::Animation).await
    }

    async fn send_held_item_change(&self, slot: i16) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::HeldItemChange { slot })
            .await
    }

    async fn place_block_at(
        &self,
        placed_against: BlockPos,
        face: i8,
        block_item_id: i16,
        damage: i16,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerBlockPlacement {
            location: placed_against,
            face,
            held_item: Slot::Some(ItemStack::new(block_item_id, 64, damage)),
            cursor_x: 8,
            cursor_y: 8,
            cursor_z: 8,
        })
        .await
    }

    async fn send_digging(&self, status: u8, location: BlockPos, face: u8) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerDigging {
            status,
            location,
            face,
        })
        .await
    }

    async fn send_close_window(&self, window_id: u8) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::CloseWindow { window_id })
            .await
    }

    async fn disconnect(mut self) {
        self.stats.expected_disconnect.store(true, Ordering::Release);
        let _ = self.shutdown_tx.send(true);
        drop(self.tx.take());
        if let Some(w) = self.writer_handle.take() {
            let _ = timeout(Duration::from_secs(2), w).await;
        }
        if let Some(r) = self.reader_handle.take() {
            let _ = timeout(Duration::from_secs(2), r).await;
        }
    }
}

/// Connects `specs` clients in staggered concurrent waves to avoid saturating loopback `SOMAXCONN`.
async fn connect_clients_in_waves(
    addr: SocketAddr,
    specs: Vec<(String, ProtocolVersion, bool)>,
    wave_size: usize,
    wave_delay: Duration,
) -> anyhow::Result<Vec<LoadClient>> {
    let mut all_clients = Vec::with_capacity(specs.len());
    for chunk in specs.chunks(wave_size) {
        let mut handles = Vec::with_capacity(chunk.len());
        for (name, ver, is_sentinel) in chunk {
            let name = name.clone();
            let ver = *ver;
            let is_sentinel = *is_sentinel;
            handles.push(tokio::spawn(async move {
                let c = LoadClient::connect_and_login(addr, ver, &name, is_sentinel).await?;
                c.wait_ready(Duration::from_secs(15)).await?;
                Ok::<LoadClient, anyhow::Error>(c)
            }));
        }
        for h in handles {
            let client = h.await.context("client join task panicked")??;
            all_clients.push(client);
        }
        if !wave_delay.is_zero() {
            tokio::time::sleep(wave_delay).await;
        }
    }
    Ok(all_clients)
}

async fn disconnect_all_clients(clients: Vec<LoadClient>) {
    let handles: Vec<JoinHandle<()>> = clients
        .into_iter()
        .map(|c| tokio::spawn(async move { c.disconnect().await }))
        .collect();
    for h in handles {
        let _ = h.await;
    }
}

async fn wait_online_zero(handle: &Arc<dyn a05777mc_plugin::ServerHandle>, max_wait: Duration) -> usize {
    let deadline = Instant::now() + max_wait;
    loop {
        let n = handle.online_player_count();
        if n == 0 || Instant::now() >= deadline {
            return n;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ============================================================================
// Solid Floor Discovery Helper (prevents false-positive anticheat setbacks)
// ============================================================================

/// Computes the maximum safe flat walking radius centered at `(cx, y, cz)` where every tile
/// `(x, y-1, z)` is solid and `(x, y, z)`, `(x, y+1, z)` are air (with a 1-block margin so a
/// `0.6`-wide player hitbox never clips walls or ledges).
fn discover_safe_walk_radius(
    handle: &dyn a05777mc_plugin::ServerHandle,
    world: &str,
    cx: i32,
    y: i32,
    cz: i32,
    max_probe: i32,
) -> f64 {
    let is_walkable_tile = |x: i32, z: i32| -> bool {
        let floor = handle.get_block_in(world, BlockPos::new(x, y - 1, z)).block_id();
        let feet = handle.get_block_in(world, BlockPos::new(x, y, z)).block_id();
        let head = handle.get_block_in(world, BlockPos::new(x, y + 1, z)).block_id();
        // Exclude air, liquids, slabs/stairs/carpets/etc. where Y height differs from full block.
        let solid_full = floor != 0
            && !matches!(floor, 8 | 9 | 10 | 11 | 44 | 53 | 67 | 108 | 109 | 114 | 126 | 128 | 134 | 135 | 136 | 156 | 163 | 164 | 171 | 180 | 182);
        solid_full && feet == 0 && head == 0
    };

    // BFS from `(cx, cz)` across walkable tiles within `max_probe`
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    if is_walkable_tile(cx, cz) {
        visited.insert((cx, cz));
        queue.push_back((cx, cz));
    }
    while let Some((x, z)) = queue.pop_front() {
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let nx = x + dx;
            let nz = z + dz;
            if (nx - cx).abs() <= max_probe
                && (nz - cz).abs() <= max_probe
                && !visited.contains(&(nx, nz))
                && is_walkable_tile(nx, nz)
            {
                visited.insert((nx, nz));
                queue.push_back((nx, nz));
            }
        }
    }

    // Largest integer radius `r` where the entire `(cx-r..=cx+r, cz-r..=cz+r)` square is walkable.
    let mut safe_r = 0i32;
    'outer: for r in 1..=max_probe {
        for x in (cx - r)..=(cx + r) {
            for z in (cz - r)..=(cz + r) {
                if !visited.contains(&(x, z)) {
                    break 'outer;
                }
            }
        }
        safe_r = r;
    }

    // Leave 0.45 block margin inside the verified square for the 0.6-wide player AABB.
    ((safe_r as f64) - 0.45).max(0.25)
}

// ============================================================================
// Test Environment Builders
// ============================================================================

struct BenchEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    bwaddons_toml: PathBuf,
    owner_toml: PathBuf,
    killtitle_json: PathBuf,
    stats_file: PathBuf,
    plugins_dir: PathBuf,
    has_real_bw_lobby: bool,
}

fn prepare_bench_env(arena_files: &[(&str, &str)]) -> anyhow::Result<BenchEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let real_lobby_dir = repo.join("maps/bw_lobby");
    let has_real_bw_lobby = real_lobby_dir.join("region").is_dir();

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    if has_real_bw_lobby {
        lobby_cfg.world_dir = real_lobby_dir.display().to_string();
    } else {
        lobby_cfg.world_dir = String::new();
    }
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        let dir = repo.join("maps/bedwars_lobby");
        bw.world_dir = if dir.join("region").is_dir() {
            dir.display().to_string()
        } else {
            String::new()
        };
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        let dir = repo.join("maps/duels_lobby");
        dl.world_dir = if dir.join("region").is_dir() {
            dir.display().to_string()
        } else {
            String::new()
        };
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        let dir = repo.join("maps/skywars_lobby");
        sw.world_dir = if dir.join("region").is_dir() {
            dir.display().to_string()
        } else {
            String::new()
        };
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    let stats_file = data_dir.join("bedwars_stats.json");

    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", stats_file.display()),
        )
        .replace("fast_countdown_seconds = 5", "fast_countdown_seconds = 2")
        .replace("countdown_seconds = 20", "countdown_seconds = 2")
        .replace("respawn_seconds = 5", "respawn_seconds = 1");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for &(file_name, map_rel) in arena_files {
        let src = repo.join("config/bedwars/arenas").join(file_name);
        let raw = std::fs::read_to_string(&src)
            .with_context(|| format!("failed to read arena config {}", src.display()))?;
        let rewritten = raw.replace(
            &format!("world_dir = \"{map_rel}\""),
            &format!("world_dir = \"{}\"", repo.join(map_rel).display()),
        );
        std::fs::write(arenas_dir.join(file_name), rewritten)?;
    }

    let bwaddons_toml = root.join("bwaddons.toml");
    std::fs::copy(repo.join("config/bwaddons.toml"), &bwaddons_toml)?;
    let owner_toml = root.join("owner_announcer.toml");
    std::fs::copy(repo.join("config/owner_announcer.toml"), &owner_toml)?;
    let killtitle_json = data_dir.join("kill_titles.json");

    Ok(BenchEnv {
        _temp: temp,
        root,
        lobby_toml,
        bwaddons_toml,
        owner_toml,
        killtitle_json,
        stats_file,
        plugins_dir,
        has_real_bw_lobby,
    })
}

fn ensure_fallback_lobby_island(handle: &dyn a05777mc_plugin::ServerHandle) {
    let blocks: Vec<(BlockPos, BlockState)> = (-12..=12)
        .flat_map(|x| {
            (-12..=12).map(move |z| (BlockPos::new(x, 64, z), BlockState::new(1, 0)))
        })
        .collect();
    handle.set_blocks_batch("bw_lobby", &blocks);
    handle.set_world_spawn_location("bw_lobby", Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true));
}

// ============================================================================
// Benchmark 1: 200 Concurrent Multi-Version Players in Real `bw_lobby`
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn perf_200_players_lobby_concurrent_load_and_memory() -> anyhow::Result<()> {
    let profile_label = if cfg!(debug_assertions) {
        "DEBUG"
    } else {
        "RELEASE"
    };

    let env = prepare_bench_env(&[
        ("sunspire.toml", "maps/arenas/sunspire"),
        ("sunspire_doubles.toml", "maps/arenas/sunspire"),
        ("frostfjord_doubles.toml", "maps/arenas/frostfjord"),
        ("rush_sunspire.toml", "maps/arenas/sunspire"),
    ])?;

    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.max_players = 256;
    cfg.network.compression_threshold = 256;
    cfg.network.online_mode = false;
    // Synthetic localhost wave tests open up to 25 concurrent pre-auth sockets from 127.0.0.1
    // (exceeding the hardened production default of 8).
    cfg.network.max_unauthenticated_conns_per_ip = 64;
    cfg.world.view_distance = 8;
    cfg.world.level_type = "empty".to_string();
    cfg.world.maps_dir = repo_root().join("maps").display().to_string();
    cfg.world.lobby_world = if env.has_real_bw_lobby {
        Some("bw_lobby".to_string())
    } else {
        None
    };
    cfg.plugins.enabled = true;
    cfg.plugins.directory = env.plugins_dir.display().to_string();
    cfg.anticheat.enabled = true;

    let tick_recorder = TickRecorder::new();
    let bw_plugin = Arc::new(BedwarsPlugin::with_config_root(env.root.clone()));

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(TickProbePlugin {
            recorder: tick_recorder.clone(),
        }))
        .with_plugin(Box::new(SharedBedwarsPlugin(Arc::clone(&bw_plugin))))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(
            env.lobby_toml.clone(),
        )))
        .with_plugin(Box::new(KillTitlePlugin::with_data_path(&env.killtitle_json)))
        .with_plugin(Box::new(OwnerAnnouncerPlugin::with_config_path(
            &env.owner_toml,
        )))
        .build()?
        .start()?;

    let addr = server.local_addr();
    let handle = server.server_handle();

    if !env.has_real_bw_lobby {
        ensure_fallback_lobby_island(handle.as_ref());
    }

    // Calibrate the 50ms tick grid over ~12 idle ticks (0 players).
    tokio::time::sleep(Duration::from_millis(650)).await;
    tick_recorder.finish_idle_calibration();

    let (baseline_rss_mb, _baseline_hwm_mb) = read_proc_rss_mb();
    let baseline_fds = count_open_fds();

    // Probe real `bw_lobby` terrain around spawn (0.5, 65.0, 0.5) so all 200 clients walk on
    // verified solid ground without tripping false-positive anticheat setbacks.
    let safe_walk_radius = discover_safe_walk_radius(handle.as_ref(), "bw_lobby", 0, 65, 0, 10);

    // Build 200 multi-version client specs: 100 x 1.8.9, 50 x 1.20.4, 50 x 1.21.4
    // Designate 3 sentinel clients (1 per version) that run full payload decode on EVERY packet.
    let mut wave1_specs = Vec::with_capacity(200);
    for i in 0..200usize {
        let ver = if i < 100 {
            ProtocolVersion::V1_8_9
        } else if i < 150 {
            ProtocolVersion::V1_20_4
        } else {
            ProtocolVersion::V1_21_4
        };
        let is_sentinel = i == 0 || i == 100 || i == 150;
        wave1_specs.push((format!("LoadP{i:03}"), ver, is_sentinel));
    }

    let join_start = Instant::now();
    let clients = connect_clients_in_waves(addr, wave1_specs, 20, Duration::from_millis(45)).await?;
    let join_wall_ms = join_start.elapsed().as_secs_f64() * 1000.0;

    // Give initial chunk & lobby-join bursts 250ms to finish settling before active timing window.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        handle.online_player_count(),
        200,
        "all 200 players must be online after staggered join"
    );

    let (post_join_rss_mb, _) = read_proc_rss_mb();
    let rss_delta_after_join_mb = post_join_rss_mb - baseline_rss_mb;
    let mb_per_player_join = rss_delta_after_join_mb / 200.0;
    let post_join_fds = count_open_fds();

    // Snapshot per-client counters right before the 5-second sustained 20 Hz active load window.
    let clients: Vec<Arc<LoadClient>> = clients.into_iter().map(Arc::new).collect();
    let pre_packets: u64 = clients
        .iter()
        .map(|c| c.stats.packets_rx.load(Ordering::Relaxed))
        .sum();
    let pre_wire_bytes: u64 = clients
        .iter()
        .map(|c| c.stats.wire_bytes_rx.load(Ordering::Relaxed))
        .sum();
    for c in &clients {
        c.set_active_phase(true);
    }

    // Enable anticheat alerts on sentinel 0 (1.8.9) to inspect any violation details if triggered.
    server
        .permission_manager()
        .grant_permission(clients[0].uuid, "a05777mc.anticheat.alerts");
    server.anticheat().set_alerts(clients[0].uuid, true);

    let peak_rss_tracker = Arc::new(Mutex::new(post_join_rss_mb));
    let peak_rss_stop = Arc::new(AtomicBool::new(false));
    let rss_sampler = {
        let tracker = Arc::clone(&peak_rss_tracker);
        let stop = Arc::clone(&peak_rss_stop);
        tokio::spawn(async move {
            while !stop.load(Ordering::Acquire) {
                let (rss, _) = read_proc_rss_mb();
                {
                    let mut g = tracker.lock().unwrap();
                    if rss > *g {
                        *g = rss;
                    }
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
    };

    let (cpu_user_start, cpu_sys_start) = read_cpu_usage_ms();
    tick_recorder.start_window();
    let active_start = Instant::now();

    // Sustained 20 Hz load for 5 seconds (100 ticks) across all 200 real TCP clients.
    let active_ticks: usize = 100;
    let mut drivers = Vec::with_capacity(clients.len());
    for (idx, client) in clients.iter().enumerate() {
        let client = Arc::clone(client);
        let r = safe_walk_radius;
        drivers.push(tokio::spawn(async move {
            let mut seen_tp_count = client.stats.teleports_confirmed.load(Ordering::Acquire);
            let (mut x, mut y, mut z) = client.synced_pos();
            if !y.is_finite() || y < 1.0 {
                x = 0.5;
                y = 65.0;
                z = 0.5;
            }
            // Assign each client a distinct smooth direction on the verified solid floor.
            let base_angle = (idx as f64) * std::f64::consts::TAU / 200.0;
            let mut phase: f64 = 0.0;
            let step_speed = 0.14; // ~2.8 blocks/s, comfortably below vanilla 4.317 blocks/s walk
            let mut ticker = tokio::time::interval(Duration::from_millis(50));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            for tick in 0..active_ticks {
                ticker.tick().await;
                // Only re-sync position if the server actually issued a new PlayerPositionAndLook!
                let cur_tp_count = client.stats.teleports_confirmed.load(Ordering::Acquire);
                if cur_tp_count != seen_tp_count {
                    seen_tp_count = cur_tp_count;
                    let (sx, sy, sz) = client.synced_pos();
                    x = sx;
                    y = sy;
                    z = sz;
                }

                // Smooth bounded oscillation inside `[0.5 - r, 0.5 + r]` around spawn (0.5, 65.0, 0.5).
                phase += step_speed / r.max(0.5);
                let target_x = 0.5 + r * (base_angle + phase).cos() * 0.85;
                let target_z = 0.5 + r * (base_angle + phase).sin() * 0.85;
                let dx = target_x - x;
                let dz = target_z - z;
                let dist = (dx * dx + dz * dz).sqrt();
                if dist > step_speed {
                    x += dx * (step_speed / dist);
                    z += dz * (step_speed / dist);
                } else {
                    x = target_x;
                    z = target_z;
                }
                let yaw = (dz.atan2(dx).to_degrees() as f32) - 90.0;

                if client
                    .send_position_and_look(x, y, z, yaw, 0.0, true)
                    .await
                    .is_err()
                {
                    break;
                }

                // 10 chat msgs/sec across the 200-player fleet (every 2 ticks, 1 rotating speaker).
                if tick % 2 == 0 && (tick / 2) % 200 == idx {
                    let _ = client.send_chat(format!("bench200 tick={tick} p={idx}")).await;
                }

                // Periodic arm swings (40/sec across fleet) & held item swaps (20/sec across fleet).
                if tick % 10 == (idx % 10) && idx % 5 == 0 {
                    let _ = client.send_animation().await;
                }
                if tick % 20 == (idx % 20) && idx % 10 == 0 {
                    let _ = client.send_held_item_change(((tick / 20 + idx) % 9) as i16).await;
                }
            }
        }));
    }

    for d in drivers {
        let _ = d.await;
    }

    let active_wall_ms = active_start.elapsed().as_secs_f64() * 1000.0;
    let tick_stats = tick_recorder.stop_window();
    let (cpu_user_end, cpu_sys_end) = read_cpu_usage_ms();
    peak_rss_stop.store(true, Ordering::Release);
    let _ = rss_sampler.await;

    let (active_rss_mb, proc_hwm_mb) = read_proc_rss_mb();
    let peak_rss_mb = (*peak_rss_tracker.lock().unwrap()).max(active_rss_mb);
    let rss_delta_active_mb = active_rss_mb - baseline_rss_mb;
    let mb_per_player_active = rss_delta_active_mb / 200.0;
    let server_reported_tps = handle.tps();

    let delta_user_ms = (cpu_user_end - cpu_user_start).max(0.0);
    let delta_sys_ms = (cpu_sys_end - cpu_sys_start).max(0.0);
    let cpu_percent = ((delta_user_ms + delta_sys_ms) / active_wall_ms.max(1.0)) * 100.0;

    let mut total_packets_rx = 0u64;
    let mut total_wire_bytes_rx = 0u64;
    let mut total_keepalives_acked = 0u64;
    let mut total_chat_rx = 0u64;
    let mut unexpected_disconnects = 0usize;
    let mut framing_errors = 0u64;
    let mut sentinel_decode_errors = 0u64;
    let mut active_setbacks = 0u64;
    let mut sample_errors: Vec<String> = Vec::new();
    let mut sample_disconnects: Vec<String> = Vec::new();

    for c in &clients {
        c.set_active_phase(false);
        total_packets_rx += c.stats.packets_rx.load(Ordering::Relaxed);
        total_wire_bytes_rx += c.stats.wire_bytes_rx.load(Ordering::Relaxed);
        total_keepalives_acked += c.stats.keepalives_acked.load(Ordering::Relaxed);
        total_chat_rx += c.stats.chat_packets_rx.load(Ordering::Relaxed);
        framing_errors += c.stats.framing_errors.load(Ordering::Relaxed);
        sentinel_decode_errors += c.stats.sentinel_decode_errors.load(Ordering::Relaxed);
        active_setbacks += c.stats.setbacks_during_active.load(Ordering::Relaxed);
        if c.stats.unexpected_disconnect.load(Ordering::Relaxed) {
            unexpected_disconnects += 1;
            if sample_disconnects.len() < 5 {
                sample_disconnects.push(format!(
                    "{} ({:?}): reason={:?}, err={:?}",
                    c.username,
                    c.version,
                    c.stats.disconnect_reason.lock().unwrap().clone(),
                    c.stats.first_error.lock().unwrap().clone()
                ));
            }
        }
        if let Some(err) = c.stats.first_error.lock().unwrap().clone() {
            if sample_errors.len() < 5 {
                sample_errors.push(err);
            }
        }
    }

    let active_packets_rx = total_packets_rx.saturating_sub(pre_packets);
    let active_wire_mb = total_wire_bytes_rx.saturating_sub(pre_wire_bytes) as f64 / (1024.0 * 1024.0);
    let total_wire_mb = total_wire_bytes_rx as f64 / (1024.0 * 1024.0);
    let online_at_active_end = handle.online_player_count();

    // Collect anticheat violation breakdown by (protocol, check) across all 200 players.
    let mut ac_violations_by_check: std::collections::BTreeMap<String, (usize, f64)> =
        std::collections::BTreeMap::new();
    let ac_engine = server.anticheat();
    for c in &clients {
        for (chk, vl) in ac_engine.get_violations(c.uuid) {
            if vl > 0.0 {
                let entry = ac_violations_by_check
                    .entry(format!("{:?}:{chk:?}", c.version))
                    .or_insert((0, 0.0));
                entry.0 += 1;
                entry.1 += vl;
            }
        }
    }

    let sentinel_alerts = clients[0].stats.ac_alerts.lock().unwrap().clone();
    if !sentinel_alerts.is_empty() {
        eprintln!("Sample AC alerts on sentinel 0: {sentinel_alerts:#?}");
    }

    // Disconnect Wave 1 (200 clients) and verify clean teardown.
    let owned_clients: Vec<LoadClient> = clients
        .into_iter()
        .map(|arc| Arc::try_unwrap(arc).ok().expect("all driver tasks finished"))
        .collect();
    disconnect_all_clients(owned_clients).await;
    let remaining_after_w1 = wait_online_zero(&handle, Duration::from_secs(5)).await;
    assert_eq!(
        remaining_after_w1, 0,
        "all 200 wave-1 players must disconnect cleanly before wave 2"
    );
    // Verify tick grid phase calibration remained locked after the 200-player burst.
    tick_recorder.start_window();
    tokio::time::sleep(Duration::from_millis(550)).await;
    let post_w1_idle_tick_stats = tick_recorder.stop_window();
    let (rss_after_wave1_mb, _) = read_proc_rss_mb();
    let fds_after_wave1 = count_open_fds();

    // Wave 2 Leak Check: 100 clients join, move at 20 Hz for 1s (20 ticks), disconnect cleanly.
    let mut wave2_specs = Vec::with_capacity(100);
    for i in 0..100usize {
        let ver = if i < 50 {
            ProtocolVersion::V1_8_9
        } else if i < 75 {
            ProtocolVersion::V1_20_4
        } else {
            ProtocolVersion::V1_21_4
        };
        wave2_specs.push((format!("Wave2P{i:03}"), ver, i == 0 || i == 50 || i == 75));
    }
    let w2_clients = connect_clients_in_waves(addr, wave2_specs, 25, Duration::from_millis(35)).await?;
    assert_eq!(handle.online_player_count(), 100);
    let w2_clients: Vec<Arc<LoadClient>> = w2_clients.into_iter().map(Arc::new).collect();
    let mut w2_drivers = Vec::with_capacity(w2_clients.len());
    for (idx, c) in w2_clients.iter().enumerate() {
        let c = Arc::clone(c);
        let r = safe_walk_radius;
        w2_drivers.push(tokio::spawn(async move {
            let (mut x, y, mut z) = c.synced_pos();
            let angle = (idx as f64) * std::f64::consts::TAU / 100.0;
            let mut ticker = tokio::time::interval(Duration::from_millis(50));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            for t in 0..20usize {
                ticker.tick().await;
                let tx = 0.5 + r * 0.5 * (angle + (t as f64) * 0.1).cos();
                let tz = 0.5 + r * 0.5 * (angle + (t as f64) * 0.1).sin();
                let dx = tx - x;
                let dz = tz - z;
                let d = (dx * dx + dz * dz).sqrt();
                if d > 0.14 {
                    x += dx * (0.14 / d);
                    z += dz * (0.14 / d);
                } else {
                    x = tx;
                    z = tz;
                }
                if c.send_position_and_look(x, y, z, 0.0, 0.0, true).await.is_err() {
                    break;
                }
            }
        }));
    }
    for d in w2_drivers {
        let _ = d.await;
    }
    let w2_unexpected: usize = w2_clients
        .iter()
        .filter(|c| c.stats.unexpected_disconnect.load(Ordering::Relaxed))
        .count();
    let w2_owned: Vec<LoadClient> = w2_clients
        .into_iter()
        .map(|arc| Arc::try_unwrap(arc).ok().expect("w2 drivers done"))
        .collect();
    disconnect_all_clients(w2_owned).await;
    let remaining_after_w2 = wait_online_zero(&handle, Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (rss_after_wave2_mb, _) = read_proc_rss_mb();
    let fds_after_wave2 = count_open_fds();
    let wave_drift_mb = rss_after_wave2_mb - rss_after_wave1_mb;

    eprintln!(
        "\n==================== [200-PLAYER LOBBY BENCHMARK ({profile_label})] ====================\n\
         World / Plugins      : bw_lobby (real={}), view_distance=8, compression=256, anticheat=ON\n\
         Client Mix           : 200 real TCP (100x 1.8.9, 50x 1.20.4, 50x 1.21.4; 3 full-decode sentinels)\n\
         Safe Walk Radius     : {safe_walk_radius:.2} blocks around (0.5, 65.0, 0.5)\n\
         Join Wall Time (200) : {join_wall_ms:.1} ms\n\
         --- Memory (process total = server + 200 in-process TCP clients) ---\n\
         baseline_rss_mb      : {baseline_rss_mb:.2} MiB (FDs: {baseline_fds})\n\
         post_join_rss_mb     : {post_join_rss_mb:.2} MiB (delta: +{rss_delta_after_join_mb:.2} MiB, {mb_per_player_join:.3} MiB/player, FDs: {post_join_fds})\n\
         active_rss_mb        : {active_rss_mb:.2} MiB (delta: +{rss_delta_active_mb:.2} MiB, {mb_per_player_active:.3} MiB/player)\n\
         peak_rss_mb          : {peak_rss_mb:.2} MiB (VmHWM: {proc_hwm_mb:.2} MiB)\n\
         rss_after_wave1_mb   : {rss_after_wave1_mb:.2} MiB (FDs: {fds_after_wave1})\n\
         rss_after_wave2_mb   : {rss_after_wave2_mb:.2} MiB (drift w2-w1: {wave_drift_mb:+.2} MiB, FDs: {fds_after_wave2})\n\
         --- Server Tick & CPU (5s active 20 Hz window = {active_wall_ms:.1} ms) ---\n\
         ticks / TPS          : {} ticks | effective_tps={:.2} | server_tps={:.2}\n\
         tick_work_ms         : mean={:.2} ms | p95={:.2} ms | max={:.2} ms\n\
         plugin_tick_ms       : mean={:.2} ms | p95={:.2} ms | max={:.2} ms\n\
         tick_interval_ms     : mean={:.2} ms | p95={:.2} ms | max={:.2} ms\n\
         CPU (server+clients) : {cpu_percent:.1}% (user={delta_user_ms:.1} ms, sys={delta_sys_ms:.1} ms / wall={active_wall_ms:.1} ms)\n\
         --- Network & Integrity ---\n\
         packets_rx (total)   : {total_packets_rx} ({active_packets_rx} during 5s active = {:.0} pkt/s)\n\
         wire_mb (total)      : {total_wire_mb:.2} MiB ({active_wire_mb:.2} MiB during 5s active = {:.2} MiB/s)\n\
         keepalives_acked     : {total_keepalives_acked} | chat_deliveries={total_chat_rx}\n\
         online_at_active_end : {online_at_active_end} | unexpected_disconnects={unexpected_disconnects} (w2={w2_unexpected})\n\
         framing_errors       : {framing_errors} | sentinel_decode_errors={sentinel_decode_errors} | active_setbacks={active_setbacks}\n\
         post_w1_idle_grid_ms : mean={:.2} ms | max={:.2} ms (phase-drift sanity check)\n\
         ac_violations        : {ac_violations_by_check:?}\n\
         ====================================================================================\n",
        env.has_real_bw_lobby,
        tick_stats.tick_count,
        tick_stats.effective_tps,
        server_reported_tps,
        tick_stats.mean_work_ms,
        tick_stats.p95_work_ms,
        tick_stats.max_work_ms,
        tick_stats.mean_plugin_ms,
        tick_stats.p95_plugin_ms,
        tick_stats.max_plugin_ms,
        tick_stats.mean_interval_ms,
        tick_stats.p95_interval_ms,
        tick_stats.max_interval_ms,
        (active_packets_rx as f64) / (active_wall_ms / 1000.0).max(0.001),
        active_wire_mb / (active_wall_ms / 1000.0).max(0.001),
        post_w1_idle_tick_stats.mean_work_ms,
        post_w1_idle_tick_stats.max_work_ms,
    );

    if !sample_disconnects.is_empty() {
        eprintln!("Sample unexpected disconnects: {sample_disconnects:#?}");
    }
    if !sample_errors.is_empty() {
        eprintln!("Sample protocol/stream errors: {sample_errors:#?}");
    }

    server.shutdown();
    server.wait_stopped().await;

    // Universal correctness assertions (both Debug & Release)
    assert_eq!(
        online_at_active_end, 200,
        "all 200 players must stay online through the active phase"
    );
    assert_eq!(
        unexpected_disconnects, 0,
        "0 unexpected disconnects allowed during 200-player load: {sample_disconnects:?}"
    );
    assert_eq!(
        w2_unexpected, 0,
        "0 unexpected disconnects allowed during wave 2"
    );
    assert_eq!(
        framing_errors, 0,
        "0 framing/decompression errors allowed: {sample_errors:?}"
    );
    assert_eq!(
        sentinel_decode_errors, 0,
        "0 full Play payload decode errors allowed on 1.8.9/1.20.4/1.21.4 sentinels: {sample_errors:?}"
    );
    assert_eq!(remaining_after_w1, 0, "all 200 wave-1 players must clean up");
    assert_eq!(remaining_after_w2, 0, "all 100 wave-2 players must clean up");
    assert!(total_packets_rx > 10_000, "expected substantial Play traffic");
    assert!(total_wire_bytes_rx > 1024 * 1024, "expected >1 MiB wire traffic");
    assert!(
        wave_drift_mb < 80.0,
        "Wave-2 vs Wave-1 RSS drift {wave_drift_mb:.2} MiB exceeded 80 MiB leak budget"
    );

    // Performance & memory budgets calibrated for Release vs Debug
    if cfg!(debug_assertions) {
        assert!(
            rss_delta_active_mb < 600.0,
            "[DEBUG] rss_delta_active_mb {rss_delta_active_mb:.2} MiB exceeded 600 MiB budget"
        );
        assert!(
            tick_stats.tick_count >= 10,
            "[DEBUG] server tick loop stalled ({} ticks in 5s window)",
            tick_stats.tick_count
        );
    } else {
        assert!(
            rss_delta_active_mb < 350.0,
            "[RELEASE] rss_delta_active_mb {rss_delta_active_mb:.2} MiB exceeded 350 MiB budget"
        );
        assert!(
            tick_stats.effective_tps >= 19.0,
            "[RELEASE] effective_tps {:.2} fell below 19.0 TPS budget",
            tick_stats.effective_tps
        );
        assert!(
            tick_stats.mean_work_ms < 25.0,
            "[RELEASE] mean_tick_ms {:.2} ms exceeded 25.0 ms budget",
            tick_stats.mean_work_ms
        );
    }

    Ok(())
}

// ============================================================================
// Benchmark 2: 160 Players Across 10 Active BedWars Arenas (Rollback + Async IO + Idle Unload)
// ============================================================================

/// Finds a non-protected solid anchor block near `origin` whose top `target = anchor + (0, 1, 0)`
/// and `target + (0, 1, 0)` are `AIR`, along with an adjacent solid standing tile so the builder's
/// hitbox never intersects the placed wool blocks.
fn find_buildable_anchor_near(
    handle: &dyn a05777mc_plugin::ServerHandle,
    bw_api: &dyn BedwarsApi,
    arena_id: &str,
    world: &str,
    origin: Location,
) -> Option<(Location, BlockPos, BlockPos)> {
    let ox = origin.x.floor() as i32;
    let oy = origin.y.floor() as i32;
    let oz = origin.z.floor() as i32;
    let (bmin, bmax) = bw_api.arena_bounds(arena_id)?;

    let is_solid_base = |id: u16| id != 0 && !matches!(id, 8 | 9 | 10 | 11 | 26 | 54 | 130);

    for radius in 2..=20i32 {
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if dx.abs().max(dz.abs()) != radius {
                    continue;
                }
                for dy in -2..=1i32 {
                    let anchor = BlockPos::new(ox + dx, oy - 1 + dy, oz + dz);
                    let target = BlockPos::new(anchor.x, anchor.y + 1, anchor.z);
                    let above = BlockPos::new(anchor.x, anchor.y + 2, anchor.z);
                    if target.x <= bmin.x
                        || target.x >= bmax.x
                        || target.y <= bmin.y
                        || target.y >= bmax.y
                        || target.z <= bmin.z
                        || target.z >= bmax.z
                    {
                        continue;
                    }
                    if !is_solid_base(handle.get_block_in(world, anchor).block_id()) {
                        continue;
                    }
                    if handle.get_block_in(world, target) != BlockState::AIR
                        || handle.get_block_in(world, above) != BlockState::AIR
                    {
                        continue;
                    }
                    if bw_api.is_protected_placement(arena_id, target) {
                        continue;
                    }
                    // Look for an adjacent solid standing spot (1..=2 blocks away horizontally).
                    for (sdx, sdz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (2, 0), (-2, 0), (0, 2), (0, -2)] {
                        let sfloor = BlockPos::new(anchor.x + sdx, anchor.y, anchor.z + sdz);
                        let sfeet = BlockPos::new(sfloor.x, sfloor.y + 1, sfloor.z);
                        let shead = BlockPos::new(sfloor.x, sfloor.y + 2, sfloor.z);
                        if is_solid_base(handle.get_block_in(world, sfloor).block_id())
                            && handle.get_block_in(world, sfeet) == BlockState::AIR
                            && handle.get_block_in(world, shead) == BlockState::AIR
                        {
                            let sx = f64::from(sfeet.x) + 0.5;
                            let sy = f64::from(sfeet.y);
                            let sz = f64::from(sfeet.z) + 0.5;
                            let adx = (f64::from(anchor.x) + 0.5) - sx;
                            let ady = (f64::from(anchor.y) + 1.0) - (sy + 1.62);
                            let adz = (f64::from(anchor.z) + 0.5) - sz;
                            let horiz = (adx * adx + adz * adz).sqrt().max(1e-6);
                            let yaw = ((-adx).atan2(adz).to_degrees()) as f32;
                            let pitch = ((-ady).atan2(horiz).to_degrees()) as f32;
                            let stand_loc = Location::new(sx, sy, sz, yaw, pitch, true);
                            return Some((stand_loc, anchor, target));
                        }
                    }
                }
            }
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn perf_160_players_multi_arena_bedwars_load() -> anyhow::Result<()> {
    let profile_label = if cfg!(debug_assertions) {
        "DEBUG"
    } else {
        "RELEASE"
    };

    // 10 real 16-player arenas -> 10 x 16 = 160 active concurrent BedWars players!
    const ARENAS: [(&str, &str, &str); 10] = [
        (
            "clockwork_foundry_doubles",
            "clockwork_foundry_doubles.toml",
            "maps/arenas/clockwork_foundry",
        ),
        (
            "coral_atoll_doubles",
            "coral_atoll_doubles.toml",
            "maps/arenas/coral_atoll",
        ),
        (
            "ember_caldera_doubles",
            "ember_caldera_doubles.toml",
            "maps/arenas/ember_caldera",
        ),
        (
            "frostfjord_doubles",
            "frostfjord_doubles.toml",
            "maps/arenas/frostfjord",
        ),
        (
            "jade_pagoda_doubles",
            "jade_pagoda_doubles.toml",
            "maps/arenas/jade_pagoda",
        ),
        (
            "sakura_shrine_doubles",
            "sakura_shrine_doubles.toml",
            "maps/arenas/sakura_shrine",
        ),
        (
            "sunspire_doubles",
            "sunspire_doubles.toml",
            "maps/arenas/sunspire",
        ),
        (
            "windmill_vale_doubles",
            "windmill_vale_doubles.toml",
            "maps/arenas/windmill_vale",
        ),
        (
            "amber_bastion_quads",
            "amber_bastion_quads.toml",
            "maps/arenas/amber_bastion",
        ),
        (
            "crystal_caverns_quads",
            "crystal_caverns_quads.toml",
            "maps/arenas/crystal_caverns",
        ),
    ];

    let arena_pairs: Vec<(&str, &str)> = ARENAS.iter().map(|&(_, f, m)| (f, m)).collect();
    let env = prepare_bench_env(&arena_pairs)?;

    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.max_players = 200;
    cfg.network.compression_threshold = 256;
    cfg.network.online_mode = false;
    // Synthetic localhost wave tests open up to 25 concurrent pre-auth sockets from 127.0.0.1
    // (exceeding the hardened production default of 8).
    cfg.network.max_unauthenticated_conns_per_ip = 64;
    cfg.world.view_distance = 6;
    cfg.world.level_type = "empty".to_string();
    cfg.world.maps_dir = repo_root().join("maps").display().to_string();
    cfg.world.lobby_world = if env.has_real_bw_lobby {
        Some("bw_lobby".to_string())
    } else {
        None
    };
    cfg.plugins.enabled = true;
    cfg.plugins.directory = env.plugins_dir.display().to_string();
    cfg.anticheat.enabled = true;

    let tick_recorder = TickRecorder::new();
    let bw_plugin = Arc::new(BedwarsPlugin::with_config_root(env.root.clone()));

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(TickProbePlugin {
            recorder: tick_recorder.clone(),
        }))
        .with_plugin(Box::new(SharedBedwarsPlugin(Arc::clone(&bw_plugin))))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(
            env.lobby_toml.clone(),
        )))
        .with_plugin(Box::new(KillTitlePlugin::with_data_path(&env.killtitle_json)))
        .build()?
        .start()?;

    let addr = server.local_addr();
    let handle = server.server_handle();
    if !env.has_real_bw_lobby {
        ensure_fallback_lobby_island(handle.as_ref());
    }

    let bw_mgr = bw_plugin.manager().expect("BedwarsManager enabled");
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    // Calibrate idle 50ms tick grid.
    tokio::time::sleep(Duration::from_millis(650)).await;
    tick_recorder.finish_idle_calibration();

    let (baseline_rss_mb, _) = read_proc_rss_mb();

    // Connect 160 real TCP clients (80 x 1.8.9, 40 x 1.20.4, 40 x 1.21.4; 3 sentinels).
    let mut specs = Vec::with_capacity(160);
    for i in 0..160usize {
        let ver = if i < 80 {
            ProtocolVersion::V1_8_9
        } else if i < 120 {
            ProtocolVersion::V1_20_4
        } else {
            ProtocolVersion::V1_21_4
        };
        let is_sentinel = i == 0 || i == 80 || i == 120;
        specs.push((format!("BwP{i:03}"), ver, is_sentinel));
    }

    let clients = connect_clients_in_waves(addr, specs, 20, Duration::from_millis(40)).await?;
    assert_eq!(handle.online_player_count(), 160);
    let (post_join_rss_mb, _) = read_proc_rss_mb();

    // Join 16 players into each of the 10 arenas and force-start all 10 matches.
    let arena_setup_start = Instant::now();
    for (a_idx, &(arena_id, _, _)) in ARENAS.iter().enumerate() {
        let slice = &clients[(a_idx * 16)..((a_idx + 1) * 16)];
        for c in slice {
            bw_api
                .join_arena(c.uuid, arena_id)
                .with_context(|| format!("failed to join {} into {arena_id}", c.username))?;
        }
        bw_api
            .force_start(arena_id)
            .with_context(|| format!("failed to force_start {arena_id}"))?;
        assert_eq!(
            bw_api.get_arena(arena_id).expect("arena snapshot").state,
            ArenaState::Playing,
            "arena {arena_id} must be Playing"
        );
    }
    let arena_setup_ms = arena_setup_start.elapsed().as_secs_f64() * 1000.0;

    // Allow initial arena world chunks + team spawn teleports to settle.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let loaded_worlds_active = handle.world_names();
    for &(arena_id, _, _) in &ARENAS {
        let wname = bw_api
            .arena_world(arena_id)
            .expect("arena world configured");
        assert!(
            loaded_worlds_active.iter().any(|w| w == &wname),
            "arena world '{wname}' must be loaded during active match"
        );
    }

    // Prepare 1 builder per arena with wool + verified buildable anchor block (for placement,
    // break, and post-match rollback assertions).
    let mut placed_blocks_to_verify: Vec<(String, String, BlockPos)> = Vec::new();
    let mut broken_blocks_count = 0usize;
    let mut shop_opens_count = 0usize;
    let mut void_falls_triggered = 0usize;
    let mut combat_hits_triggered = 0usize;

    for (a_idx, &(arena_id, _, _)) in ARENAS.iter().enumerate() {
        let world = bw_api.arena_world(arena_id).expect("world");
        let builder = &clients[a_idx * 16];
        let team = bw_api.player_team(builder.uuid).expect("builder team");
        let team_spawn = bw_api
            .arena_team_spawns(arena_id)
            .into_iter()
            .find(|(c, _, _)| *c == team)
            .map(|(_, s, _)| s)
            .expect("team spawn");

        if let Some((stand_loc, anchor, target)) =
            find_buildable_anchor_near(handle.as_ref(), bw_api.as_ref(), arena_id, &world, team_spawn)
        {
            handle.anticheat_exempt_ticks(builder.uuid, 60);
            let _ = handle.teleport_player(builder.uuid, stand_loc);
            let _ = handle.set_player_slot(
                builder.uuid,
                36,
                Some(ItemStack::new(35, 64, i16::from(team.wool_meta()))),
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = builder
                .send_position_and_look(
                    stand_loc.x,
                    stand_loc.y,
                    stand_loc.z,
                    stand_loc.yaw,
                    stand_loc.pitch,
                    true,
                )
                .await;
            let _ = builder.send_held_item_change(0).await;
            tokio::time::sleep(Duration::from_millis(40)).await;

            // Place a 2-block pillar: bottom block kept for rollback check, top block broken.
            let target_top = BlockPos::new(target.x, target.y + 1, target.z);
            let _ = builder
                .place_block_at(anchor, 1, 35, i16::from(team.wool_meta()))
                .await;
            tokio::time::sleep(Duration::from_millis(50)).await;

            if handle.get_block_in(&world, target).block_id() == 35
                && bw_api.is_block_player_placed(arena_id, target)
            {
                placed_blocks_to_verify.push((arena_id.to_string(), world.clone(), target));
                let _ = builder
                    .place_block_at(target, 1, 35, i16::from(team.wool_meta()))
                    .await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                if handle.get_block_in(&world, target_top).block_id() == 35 {
                    let _ = builder.send_digging(0, target_top, 1).await;
                    let _ = builder.send_digging(2, target_top, 1).await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if handle.get_block_in(&world, target_top) == BlockState::AIR {
                        broken_blocks_count += 1;
                    }
                }
            } else {
                eprintln!(
                    "[diag] arena {arena_id} builder {} ({:?}) wool place did not commit at {target:?} (state={:?})",
                    builder.username,
                    builder.version,
                    handle.get_block_in(&world, target)
                );
            }
        } else {
            eprintln!("[diag] arena {arena_id} had no buildable anchor near {team_spawn:?}");
        }
    }

    assert!(
        placed_blocks_to_verify.len() >= 8,
        "expected >= 8 arenas to have verified real player-placed wool blocks, got {}",
        placed_blocks_to_verify.len()
    );

    // Run 5 seconds (100 ticks) of active multi-arena gameplay across all 160 players!
    let clients: Vec<Arc<LoadClient>> = clients.into_iter().map(Arc::new).collect();
    let pre_packets: u64 = clients
        .iter()
        .map(|c| c.stats.packets_rx.load(Ordering::Relaxed))
        .sum();
    let pre_wire_bytes: u64 = clients
        .iter()
        .map(|c| c.stats.wire_bytes_rx.load(Ordering::Relaxed))
        .sum();

    let (post_arena_start_rss_mb, _) = read_proc_rss_mb();
    let peak_rss_tracker = Arc::new(Mutex::new(post_arena_start_rss_mb));
    let peak_rss_stop = Arc::new(AtomicBool::new(false));
    let rss_sampler = {
        let tracker = Arc::clone(&peak_rss_tracker);
        let stop = Arc::clone(&peak_rss_stop);
        tokio::spawn(async move {
            while !stop.load(Ordering::Acquire) {
                let (rss, _) = read_proc_rss_mb();
                {
                    let mut g = tracker.lock().unwrap();
                    if rss > *g {
                        *g = rss;
                    }
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
    };

    let (cpu_user_start, cpu_sys_start) = read_cpu_usage_ms();
    tick_recorder.start_window();
    let active_start = Instant::now();

    // Background 20 Hz movement + periodic shop / combat / void-fall actions across all 160 players.
    let mut drivers = Vec::with_capacity(clients.len());
    for (idx, client) in clients.iter().enumerate() {
        let client = Arc::clone(client);
        let handle = Arc::clone(&handle);
        drivers.push(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(50));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut yaw: f32 = (idx as f32) * 2.25;
            for tick in 0..100usize {
                ticker.tick().await;
                let (sx, sy, sz) = client.synced_pos();
                yaw = (yaw + 6.0) % 360.0;
                // Trigger a real void fall on player slot 15 of each arena at tick 30
                // (exempting anticheat briefly so void-kill + respawn + stats save run cleanly).
                if idx % 16 == 15 && tick == 30 {
                    handle.anticheat_exempt_ticks(client.uuid, 40);
                    let _ = client.send_position(sx, 20.0, sz, false).await;
                    continue;
                }
                // Gentle rotation + micro-strafe staying on solid island spawn tile.
                let ox = ((tick as f64) * 0.25).sin() * 0.12;
                let oz = ((tick as f64) * 0.25).cos() * 0.12;
                if client
                    .send_position_and_look(sx + ox * 0.1, sy, sz + oz * 0.1, yaw, 0.0, true)
                    .await
                    .is_err()
                {
                    break;
                }
                if tick % 25 == (idx % 25) {
                    let _ = client.send_animation().await;
                }
            }
        }));
    }

    // Drive shop opens, combat damage/kills (with stats updates), and void fall tracking concurrently.
    for wave in 0..5usize {
        tokio::time::sleep(Duration::from_millis(900)).await;
        for a_idx in 0..ARENAS.len() {
            // Shop open & close on rotating players in every arena
            let shopper = &clients[a_idx * 16 + ((wave * 2 + 1) % 14)];
            if bw_api.open_item_shop(shopper.uuid).is_ok() {
                shop_opens_count += 1;
                let _ = shopper.send_close_window(60).await;
            }
            // Cross-team combat hit -> lethal kill on wave 2 to exercise kill credit + stats save
            let attacker = &clients[a_idx * 16 + 2];
            let victim = &clients[a_idx * 16 + 10];
            let a_team = bw_api.player_team(attacker.uuid);
            let v_team = bw_api.player_team(victim.uuid);
            if a_team.is_some() && a_team != v_team {
                let dmg = if wave == 2 { 25.0 } else { 4.0 };
                handle.damage_player(victim.uuid, dmg, Some(attacker.uuid), DamageCause::Melee);
                combat_hits_triggered += 1;
            }
        }
        if wave == 2 {
            void_falls_triggered += ARENAS.len();
        }
    }

    for d in drivers {
        let _ = d.await;
    }

    let active_wall_ms = active_start.elapsed().as_secs_f64() * 1000.0;
    let active_tick_stats = tick_recorder.stop_window();
    let (cpu_user_end, cpu_sys_end) = read_cpu_usage_ms();
    peak_rss_stop.store(true, Ordering::Release);
    let _ = rss_sampler.await;

    let (active_rss_mb, proc_hwm_mb) = read_proc_rss_mb();
    let peak_rss_mb = (*peak_rss_tracker.lock().unwrap()).max(active_rss_mb);
    let delta_user_ms = (cpu_user_end - cpu_user_start).max(0.0);
    let delta_sys_ms = (cpu_sys_end - cpu_sys_start).max(0.0);
    let cpu_percent = ((delta_user_ms + delta_sys_ms) / active_wall_ms.max(1.0)) * 100.0;

    let active_packets_rx: u64 = clients
        .iter()
        .map(|c| c.stats.packets_rx.load(Ordering::Relaxed))
        .sum::<u64>()
        .saturating_sub(pre_packets);
    let active_wire_mb = clients
        .iter()
        .map(|c| c.stats.wire_bytes_rx.load(Ordering::Relaxed))
        .sum::<u64>()
        .saturating_sub(pre_wire_bytes) as f64
        / (1024.0 * 1024.0);

    let mut unexpected_disconnects = 0usize;
    let mut framing_errors = 0u64;
    let mut sentinel_decode_errors = 0u64;
    let mut sample_errors: Vec<String> = Vec::new();
    for c in &clients {
        if c.stats.unexpected_disconnect.load(Ordering::Relaxed) {
            unexpected_disconnects += 1;
        }
        framing_errors += c.stats.framing_errors.load(Ordering::Relaxed);
        sentinel_decode_errors += c.stats.sentinel_decode_errors.load(Ordering::Relaxed);
        if let Some(err) = c.stats.first_error.lock().unwrap().clone() {
            if sample_errors.len() < 5 {
                sample_errors.push(err);
            }
        }
    }

    // ---- Match-End Teardown, Async Stats Saves (`FileStatsStorage`), & Rollback Verification ----
    tick_recorder.start_window();
    let teardown_start = Instant::now();
    let mut max_single_force_stop_ms = 0.0f64;
    for &(arena_id, _, _) in &ARENAS {
        let t0 = Instant::now();
        bw_api
            .force_stop(arena_id)
            .with_context(|| format!("force_stop failed for {arena_id}"))?;
        let dt_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if dt_ms > max_single_force_stop_ms {
            max_single_force_stop_ms = dt_ms;
        }
    }
    let total_force_stop_ms = teardown_start.elapsed().as_secs_f64() * 1000.0;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let teardown_tick_stats = tick_recorder.stop_window();

    // Verify all 10 arenas rolled back every placed block and returned to `Waiting` with 0 players.
    for &(arena_id, _, _) in &ARENAS {
        let snap = bw_api.get_arena(arena_id).expect("arena snapshot");
        assert_eq!(
            snap.state,
            ArenaState::Waiting,
            "arena {arena_id} must reset to Waiting after force_stop"
        );
        assert_eq!(
            snap.player_count, 0,
            "arena {arena_id} must have 0 players after force_stop"
        );
    }
    for (arena_id, world, pos) in &placed_blocks_to_verify {
        assert_eq!(
            handle.get_block_in(world, *pos),
            BlockState::AIR,
            "arena {arena_id} failed to roll back player-placed block at {pos:?}"
        );
        assert!(
            !bw_api.is_block_player_placed(arena_id, *pos),
            "arena {arena_id} still tracks rolled-back block {pos:?}"
        );
    }

    let (post_rollback_rss_mb, _) = read_proc_rss_mb();

    // Disconnect all 160 clients cleanly.
    let owned_clients: Vec<LoadClient> = clients
        .into_iter()
        .map(|arc| Arc::try_unwrap(arc).ok().expect("all bw drivers done"))
        .collect();
    disconnect_all_clients(owned_clients).await;
    let remaining_online = wait_online_zero(&handle, Duration::from_secs(5)).await;
    assert_eq!(remaining_online, 0, "all 160 clients must disconnect cleanly");

    // Fast-forward `IDLE_WORLD_UNLOAD_TICKS` (2,400 ticks = 120s game time) via `bw_mgr.tick()`
    // to verify all 10 idle arena worlds unload cleanly and release memory.
    let unload_start = Instant::now();
    for _ in 0..=(IDLE_WORLD_UNLOAD_TICKS + 10) {
        bw_mgr.tick();
    }
    let idle_unload_fast_forward_ms = unload_start.elapsed().as_secs_f64() * 1000.0;

    let loaded_worlds_after_unload = handle.world_names();
    for &(arena_id, _, _) in &ARENAS {
        let wname = bw_api.arena_world(arena_id).expect("arena world");
        assert!(
            !loaded_worlds_after_unload.iter().any(|w| w == &wname),
            "idle arena world '{wname}' was NOT unloaded after {IDLE_WORLD_UNLOAD_TICKS} idle ticks! still loaded: {loaded_worlds_after_unload:?}"
        );
    }

    // Verify async `FileStatsStorage` persisted player stats JSON cleanly (flush any remaining
    // coalesced window tail on teardown and parse the on-disk JSON).
    let flush_start = Instant::now();
    let _ = bw_mgr.flush_stats()?;
    let final_flush_ms = flush_start.elapsed().as_secs_f64() * 1000.0;

    let raw_stats_json = std::fs::read_to_string(&env.stats_file)
        .with_context(|| format!("expected stats JSON at {}", env.stats_file.display()))?;
    let persisted_stats: Vec<BedwarsPlayerStats> = serde_json::from_str(&raw_stats_json)
        .context("persisted bedwars_stats.json must be valid JSON")?;
    assert!(
        persisted_stats.len() >= 150,
        "expected >= 150 persisted player stats records across 160 match participants, got {}",
        persisted_stats.len()
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    let (post_world_unload_rss_mb, _) = read_proc_rss_mb();

    eprintln!(
        "\n================= [160-PLAYER 10-ARENA BEDWARS BENCHMARK ({profile_label})] =================\n\
         Arenas / Players     : 10 real Anvil arenas x 16 = 160 real TCP players (80x 1.8.9, 40x 1.20.4, 40x 1.21.4)\n\
         Arena Join+Start     : {arena_setup_ms:.1} ms (all 10 arena worlds loaded & Playing)\n\
         Simulated Gameplay   : placed_verified={}, broken={broken_blocks_count}, shops={shop_opens_count}, combat_hits={combat_hits_triggered}, void_falls={void_falls_triggered}\n\
         --- Memory (process total = server + 10 arena worlds + 160 TCP clients) ---\n\
         baseline_rss_mb      : {baseline_rss_mb:.2} MiB\n\
         post_160_join_rss_mb : {post_join_rss_mb:.2} MiB\n\
         post_10_arenas_rss   : {post_arena_start_rss_mb:.2} MiB\n\
         active_rss_mb        : {active_rss_mb:.2} MiB (peak: {peak_rss_mb:.2} MiB, VmHWM: {proc_hwm_mb:.2} MiB)\n\
         post_rollback_rss_mb : {post_rollback_rss_mb:.2} MiB\n\
         post_unload_rss_mb   : {post_world_unload_rss_mb:.2} MiB (10/10 arena worlds unloaded in {idle_unload_fast_forward_ms:.1} ms)\n\
         --- Active Match Tick & CPU (5s window = {active_wall_ms:.1} ms) ---\n\
         ticks / TPS          : {} ticks | effective_tps={:.2}\n\
         tick_work_ms         : mean={:.2} ms | p95={:.2} ms | max={:.2} ms\n\
         plugin_tick_ms       : mean={:.2} ms | p95={:.2} ms | max={:.2} ms\n\
         tick_interval_ms     : mean={:.2} ms | p95={:.2} ms | max={:.2} ms\n\
         CPU (server+clients) : {cpu_percent:.1}% (user={delta_user_ms:.1} ms, sys={delta_sys_ms:.1} ms)\n\
         --- Match-End Async Stats Save & Rollback ---\n\
         10x force_stop total : {total_force_stop_ms:.2} ms (max single arena: {max_single_force_stop_ms:.2} ms)\n\
         teardown_tick_ms     : max_work={:.2} ms | max_interval={:.2} ms (0 main-tick fsync stalls!)\n\
         persisted_stats_cnt  : {} players (final explicit flush: {final_flush_ms:.2} ms)\n\
         --- Network & Integrity ---\n\
         active_packets_rx    : {active_packets_rx} | active_wire_mb={active_wire_mb:.2} MiB\n\
         unexpected_disconn   : {unexpected_disconnects} | framing_errors={framing_errors} | sentinel_decode_errors={sentinel_decode_errors}\n\
         ============================================================================================\n",
        placed_blocks_to_verify.len(),
        active_tick_stats.tick_count,
        active_tick_stats.effective_tps,
        active_tick_stats.mean_work_ms,
        active_tick_stats.p95_work_ms,
        active_tick_stats.max_work_ms,
        active_tick_stats.mean_plugin_ms,
        active_tick_stats.p95_plugin_ms,
        active_tick_stats.max_plugin_ms,
        active_tick_stats.mean_interval_ms,
        active_tick_stats.p95_interval_ms,
        active_tick_stats.max_interval_ms,
        teardown_tick_stats.max_work_ms,
        teardown_tick_stats.max_interval_ms,
        persisted_stats.len(),
    );

    server.shutdown();
    server.wait_stopped().await;

    assert_eq!(unexpected_disconnects, 0, "0 unexpected disconnects in 10-arena BedWars");
    assert_eq!(
        framing_errors, 0,
        "0 framing/decompression errors allowed: {sample_errors:?}"
    );
    assert_eq!(
        sentinel_decode_errors, 0,
        "0 sentinel Play decode errors allowed: {sample_errors:?}"
    );

    if cfg!(debug_assertions) {
        assert!(
            active_tick_stats.effective_tps >= 10.0,
            "[DEBUG] 10-arena effective_tps {:.2} fell below 10.0",
            active_tick_stats.effective_tps
        );
    } else {
        assert!(
            active_tick_stats.effective_tps >= 19.0,
            "[RELEASE] 10-arena effective_tps {:.2} fell below 19.0",
            active_tick_stats.effective_tps
        );
        assert!(
            active_tick_stats.mean_work_ms < 25.0,
            "[RELEASE] 10-arena mean_tick_ms {:.2} ms exceeded 25.0 ms",
            active_tick_stats.mean_work_ms
        );
        // 10 arenas force_stop + 160 async save_stats calls must complete without blocking fsync stalls.
        assert!(
            max_single_force_stop_ms < 100.0,
            "[RELEASE] max single arena force_stop {max_single_force_stop_ms:.2} ms stalled (possible sync fsync!)"
        );
        assert!(
            (active_rss_mb - baseline_rss_mb) < 550.0,
            "[RELEASE] 10-arena + 160-player RSS delta {:.2} MiB exceeded 550 MiB budget",
            active_rss_mb - baseline_rss_mb
        );
    }

    Ok(())
}
