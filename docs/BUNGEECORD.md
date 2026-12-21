# BungeeCord / Waterfall / Velocity Deployment & Developer Guide

**English** | [简体中文](zh-CN/BUNGEECORD.md)

a05777MC supports BungeeCord, Waterfall, and Velocity (`legacy` forwarding) IP forwarding, Mojang `textures` property forwarding, and all 14 `"BungeeCord"` plugin message subchannels (mapped to `"bungeecord:main"` automatically for `1.13+` clients).

> Source files:
> - Handshake parser and plugin message codec: [bungeecord.rs](../crates/a05777mc-protocol/src/bungeecord.rs)
> - Trusted proxy CIDR matching and config: [config.rs](../crates/a05777mc-types/src/config.rs)
> - Plugin-side `BungeeApi`: [bungee_api.rs](../crates/a05777mc-plugin/src/bungee_api.rs)

## 1. Deployment Configuration

### 1.1 BungeeCord / Waterfall `config.yml`

Turn on both `ip_forward` (passes the real client IP, UUID, and skin properties to backends) and `online_mode` (authenticates players at the proxy):

```yaml
ip_forward: true
online_mode: true

servers:
  lobby:
    motd: '&1a05777MC Lobby Server'
    address: 127.0.0.1:25566
    restricted: false
```

### 1.2 Backend `server.toml`

Set `network.online_mode = false` on the backend and enable `[bungeecord]`:

```toml
[network]
bind_address = "127.0.0.1:25566"
online_mode = false
compression_threshold = 256

[bungeecord]
enabled = true
trusted_proxies = ["127.0.0.1/32", "::1/128"]
forward_forge_fml = false
```

You can also toggle both flags from the command line:

```bash
cargo run -p a05777mc-server -- --bind 127.0.0.1:25566 --bungeecord
```

`network.online_mode` must stay `false` behind a proxy because Mojang authentication already happened at the proxy edge. With `bungeecord.enabled = true`, the backend extracts the client's real IP, UUID, and skin properties from the handshake's `server_address` field.

The built-in `a05777mc-auth` plugin automatically disables itself when `bungeecord.enabled = true` (default `require_in_bungeecord_mode = false` in `config/auth.toml`), so proxy-authenticated servers and downstream game sub-servers no longer need `--no-auth`. Only set `require_in_bungeecord_mode = true` in `config/auth.toml` if this backend is a dedicated offline proxy AuthLobby server.

### 1.3 Velocity (`legacy` Forwarding) & Verified Proxy Compatibility

Velocity works out of the box when configured to use `legacy` BungeeCord forwarding in `velocity.toml`:

```toml
player-info-forwarding-mode = "legacy"
```

Verified live compatibility against real proxy builds:

| Proxy | Forwarding Setting | Verified Client Versions | Notes |
| :--- | :--- | :--- | :--- |
| **BungeeCord** | `ip_forward: true` | `1.8.9–26.4.1` | Full IP/UUID/skin forwarding & all 14 plugin subchannels |
| **Waterfall** | `ip_forward: true` | `1.8.9–26.2` | Verified up to Waterfall's highest supported protocol (`26.2`) |
| **Velocity** | `player-info-forwarding-mode = "legacy"` | `1.8.9–26.4.1` | Use `legacy` forwarding mode (Velocity `modern` forwarding is not used) |

## 2. `trusted_proxies` CIDR Allowlist and Firewall Checklist

BungeeCord IP forwarding relies on an offline-mode backend trusting the UUID and IP injected into the handshake packet. **If the backend port is exposed to the public internet without a firewall and a tight allowlist, anyone can run a local proxy and log in using an operator's UUID.**

The connection handler checks every incoming TCP peer against `BungeeCordConfig::is_trusted_proxy(ip)`. Entries in `trusted_proxies` accept CIDR blocks (`"10.0.0.0/8"`, `"127.0.0.1/32"`, `"fd00::/8"`) or single IPs (`"192.168.1.50"`, matched as `/32` or `/128`). Connections from unlisted IPs — or without a valid forwarding header — are rejected before Play.

Pre-launch checklist:

- [ ] **Bind loopback on single-host setups**: Set `network.bind_address = "127.0.0.1:25566"` instead of `0.0.0.0` when the proxy and backend share a host.
- [ ] **Restrict `trusted_proxies`**: Include only your proxy IPs or private subnet — never `0.0.0.0/0`.
- [ ] **Firewall backend ports**: Across hosts, drop public traffic to the backend port (`25566`) in `ufw`, `iptables`, or cloud security groups and allow only the proxy host.
- [ ] **Verify `online_mode: true` on the proxy**: Keep Mojang authentication enabled at the proxy edge.
- [ ] **Leave `forward_forge_fml = false` unless needed**: Turn it on only if you intentionally accept Forge/FML clients.

## 3. BungeeCord Handshake Wire Format

When connecting to a backend, BungeeCord appends client metadata to `0x00 Handshake`'s `server_address` using ASCII NUL (`\0`) delimiters. `parse_bungeecord_handshake` ([bungeecord.rs](../crates/a05777mc-protocol/src/bungeecord.rs)) handles all three standard layouts.

### 3.1 3-Part Format (No Profile Properties)

```text
<server_host>\0<client_ip>\0<undashed_uuid>
```

Example:

```text
test.rustmc.dev\0192.168.1.50\0b50ad385829d3141a2167e7d7539ba7f
```

### 3.2 4-Part Format (With Mojang Profile Properties JSON)

```text
<server_host>\0<client_ip>\0<undashed_uuid>\0<properties_json>
```

`<properties_json>` is a JSON array of `ProfileProperty`:

```json
[{"name":"textures","value":"eyJ0ZXh0dXJlcyI6e319","signature":"sig123"}]
```

`parse_uuid_flexible` accepts both 32-character undashed and 36-character hyphenated UUIDs.

### 3.3 Forge / FML Variants (`\0FML\0`)

Forge clients attach `\0FML\0` to `server_address`. The parser handles all three layouts produced after proxy rewriting and sets `BungeeCordHandshake::is_fml = true`:

- `host\0FML\0\0ip\0uuid[ \0properties ]`
- `host\0FML\0ip\0uuid[ \0properties ]`
- `host\0ip\0uuid\0FML\0`

## 4. `"BungeeCord"` Plugin Message Subchannels

During `Play`, the proxy and backend exchange control messages over `PluginMessage` (S→C `0x3F`, C→S `0x17`, channel `BUNGEECORD_CHANNEL = "BungeeCord"`). Strings inside subchannel payloads use Java `DataOutputStream.writeUTF` framing: a 2-byte big-endian `u16` length followed by UTF-8 bytes.

Because BungeeCord has no separate control socket, every message rides on an online player's connection (`via_player: Uuid`). Backends with zero online players cannot send proxy messages.

| Subchannel | Request (Backend → Proxy) | Response (Proxy → Backend) | `BungeeApi` Method / `BungeeResponse` Variant |
| :--- | :--- | :--- | :--- |
| `Connect` | `UTF("Connect")`, `UTF(server)` | None (proxy transfers player) | `connect_player(player_uuid, server)` |
| `ConnectOther` | `UTF("ConnectOther")`, `UTF(player)`, `UTF(server)` | None | `connect_other(via_player, target_player_name, server)` |
| `IP` | `UTF("IP")` | `UTF("IP")`, `UTF(ip)`, `i32(port)` | `request_ip(player_uuid)` → `BungeeResponse::Ip { ip, port }` |
| `PlayerCount` | `UTF("PlayerCount")`, `UTF(server\|"ALL")` | `UTF("PlayerCount")`, `UTF(server)`, `i32(count)` | `request_player_count(via_player, server)` → `BungeeResponse::PlayerCount { server, count }` |
| `PlayerList` | `UTF("PlayerList")`, `UTF(server\|"ALL")` | `UTF("PlayerList")`, `UTF(server)`, `UTF("p1, p2")` | `request_player_list(via_player, server)` → `BungeeResponse::PlayerList { server, players }` |
| `GetServers` | `UTF("GetServers")` | `UTF("GetServers")`, `UTF("s1, s2")` | `request_servers(via_player)` → `BungeeResponse::GetServers(Vec<String>)` |
| `GetServer` | `UTF("GetServer")` | `UTF("GetServer")`, `UTF(server)` | `request_current_server(player_uuid)` → `BungeeResponse::GetServer(String)` |
| `Message` | `UTF("Message")`, `UTF(player)`, `UTF(message)` | None | `send_proxy_message(via_player, target_player_name, message)` |
| `Forward` | `UTF("Forward")`, `UTF(server\|"ALL"\|"ONLINE")`, `UTF(subchannel)`, `i16(len)`, `bytes` | `UTF(subchannel)`, `u16(len)`, `bytes` | `forward(via_player, target_server, subchannel, payload)` → `BungeeResponse::Forwarded { subchannel, data }` |
| `ForwardToPlayer` | `UTF("ForwardToPlayer")`, `UTF(player)`, `UTF(subchannel)`, `i16(len)`, `bytes` | `UTF(subchannel)`, `u16(len)`, `bytes` | `forward_to_player(via_player, target_player_name, subchannel, payload)` → `BungeeResponse::Forwarded { subchannel, data }` |
| `UUID` | `UTF("UUID")` | `UTF("UUID")`, `UTF(undashed_uuid)` | `request_uuid(player_uuid)` → `BungeeResponse::Uuid(String)` |
| `UUIDOther` | `UTF("UUIDOther")`, `UTF(player)` | `UTF("UUIDOther")`, `UTF(player)`, `UTF(undashed_uuid)` | `request_uuid_other(via_player, target_player_name)` → `BungeeResponse::UuidOther { player, uuid }` |
| `ServerIP` | `UTF("ServerIP")`, `UTF(server)` | `UTF("ServerIP")`, `UTF(server)`, `UTF(ip)`, `u16(port)` | `request_server_ip(via_player, server)` → `BungeeResponse::ServerIp { server, ip, port }` |
| `KickPlayer` | `UTF("KickPlayer")`, `UTF(player)`, `UTF(reason)` | None | `kick_proxy_player(via_player, target_player_name, reason)` |

At the protocol layer, `BungeeCordPluginMessage` ([bungeecord.rs](../crates/a05777mc-protocol/src/bungeecord.rs)) also provides `encode`, `decode_request`, `decode_response`, and `encode_mc_brand` / `decode_mc_brand` for `"MC|Brand"`.

## 5. Plugin Examples (`BungeeApi`)

Plugins call proxy operations via `PluginContext::bungee` or `CommandContext::bungee` and handle responses by listening to `PluginMessageEvent`.

### 5.1 Server-Switch Command

This example registers `/goto` (avoiding collisions with `a05777mc-lobby`, which owns `/lobby` and `/hub` when enabled):

```rust
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use a05777mc_types::{ChatColor, ChatComponent};

struct GotoCommand;

impl CommandHandler for GotoCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "goto".to_string(),
            aliases: vec!["server".to_string()],
            description: "Connect to another BungeeCord backend".to_string(),
            usage: "/goto [server]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let CommandSender::Player { uuid, .. } = &ctx.sender else {
            ctx.reply(ChatComponent::text("Only players can switch servers.").color(ChatColor::Red));
            return Ok(());
        };

        let target = ctx.args.first().map(String::as_str).unwrap_or("lobby");
        ctx.bungee.connect_player(*uuid, target)?;
        Ok(())
    }
}
```

### 5.2 Handling `"BungeeCord"` Replies and Forwarded Messages

```rust
use a05777mc_plugin::{
    parse_bungee_response, BungeeResponse, EventPriority, PluginContext, PluginMessageEvent,
    BUNGEECORD_CHANNEL,
};
use a05777mc_types::{ChatColor, ChatComponent};
use std::sync::Arc;

pub fn register_bungee_listeners(ctx: &PluginContext) {
    let server = Arc::clone(&ctx.server);

    ctx.register_listener::<PluginMessageEvent, _>(EventPriority::Normal, move |ev| {
        if ev.channel != BUNGEECORD_CHANNEL {
            return;
        }

        if let Some(resp) = parse_bungee_response(&ev.data) {
            match resp {
                BungeeResponse::GetServer(name) => {
                    let msg = ChatComponent::text(format!("Current server: {name}"))
                        .color(ChatColor::Aqua);
                    let _ = server.send_message(ev.uuid, msg);
                }
                BungeeResponse::PlayerCount { server: target, count } => {
                    let msg = ChatComponent::text(format!("{target} online: {count}"))
                        .color(ChatColor::Green);
                    let _ = server.send_message(ev.uuid, msg);
                }
                BungeeResponse::Forwarded { subchannel, data } => {
                    tracing::info!(%subchannel, len = data.len(), "Received forwarded proxy message");
                }
                _ => {}
            }
        }
    });
}
```

### 5.3 Broadcasting Across All Backends (`Forward`)

```rust
// Broadcast custom subchannel "MySync" to ALL backend servers via an online player
ctx.bungee.forward(player_uuid, "ALL", "MySync", b"sync_payload")?;
```
