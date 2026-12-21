# BungeeCord / Waterfall / Velocity 部署与开发者指南

[English](../BUNGEECORD.md) | **简体中文**

a05777MC 原生支持 BungeeCord、Waterfall 与 Velocity（`legacy` 转发）代理层的 IP 转发、Mojang `textures` 皮肤属性透传，以及全部 14 个 `"BungeeCord"` 插件消息子通道；面对 1.13+ 客户端时，协议层会自动将其映射为 `"bungeecord:main"`。

> 相关源码：
> - 握手解析与插件消息编解码：[crates/a05777mc-protocol/src/bungeecord.rs](../../crates/a05777mc-protocol/src/bungeecord.rs)
> - 信任代理 CIDR 校验与配置：[crates/a05777mc-types/src/config.rs](../../crates/a05777mc-types/src/config.rs)
> - 插件侧 `BungeeApi` 封装：[crates/a05777mc-plugin/src/bungee_api.rs](../../crates/a05777mc-plugin/src/bungee_api.rs)

## 1. 部署配置

### 1.1 BungeeCord / Waterfall `config.yml`

代理端需同时开启 `ip_forward`（向后端传递真实 IP、UUID 和皮肤属性）与 `online_mode`（由代理统一完成正版校验）：

```yaml
ip_forward: true
online_mode: true

servers:
  lobby:
    motd: '&1a05777MC Lobby Server'
    address: 127.0.0.1:25566
    restricted: false
```

### 1.2 后端 `server.toml`

后端需要关闭自身的 `online_mode` 并开启 `[bungeecord]`：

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

也可以直接通过 CLI 启动，等价于开启 `bungeecord.enabled = true` 并关闭 `network.online_mode`：

```bash
cargo run -p a05777mc-server -- --bind 127.0.0.1:25566 --bungeecord
```

> 代理后端的 `network.online_mode` 必须为 `false`，因为 Mojang 加密握手已在代理层完成；开启 `bungeecord.enabled` 后，服务端会在 Handshaking 阶段从 `server_address` 中提取转发的客户端 IP、UUID 与皮肤属性。内置登录插件 `a05777mc-auth` 在代理模式下默认自动停用（`config/auth.toml` 中 `require_in_bungeecord_mode = false`），正版代理后端与下游游戏子服无需再额外传 `--no-auth`；仅当该实例是专门负责离线登录的独立代理登录大厅（AuthLobby）时，再将 `require_in_bungeecord_mode` 设为 `true`。

### 1.3 Velocity（`legacy` 转发）与已验证代理兼容矩阵

Velocity 只需在 `velocity.toml` 中启用 `legacy` 转发即可直接对接：

```toml
player-info-forwarding-mode = "legacy"
```

以下主流代理均已完成真实进程端到端实测验证：

| 代理软件 | 转发配置 | 已验证客户端版本 | 说明 |
| :--- | :--- | :--- | :--- |
| **BungeeCord** | `ip_forward: true` | `1.8.9–26.4.1` | 完整 IP/UUID/皮肤属性转发与全部 14 个插件子通道 |
| **Waterfall** | `ip_forward: true` | `1.8.9–26.2` | 已验证至 Waterfall 上游支持的最高版本（`26.2`） |
| **Velocity** | `player-info-forwarding-mode = "legacy"` | `1.8.9–26.4.1` | 需使用 `legacy` 转发模式（不使用 Velocity `modern` 转发） |

## 2. `trusted_proxies` 白名单与防火墙清单

BungeeCord IP 转发的本质，是离线模式后端无条件信任握手包里声明的 UUID 与 IP。**如果后端端口裸露在公网，又没有配置防火墙和代理白名单，任何人自建代理就能伪造 OP 的 UUID 直接登入。** 这是群组服运维里最常见、后果也最严重的事故之一。

连接层会调用 `BungeeCordConfig::is_trusted_proxy` 强制校验来源 TCP 地址：`trusted_proxies` 支持 CIDR 网段（如 `"10.0.0.0/8"`、`"fd00::/8"`）与单 IP（自动按 `/32` 或 `/128` 匹配），非白名单来源或缺少合法转发头的 Login 连接会被直接断开。

上线前安全检查：

- [ ] **同机部署只绑回环地址**：代理和后端在同一主机时，设 `bind_address = "127.0.0.1:25566"`，不要监听 `0.0.0.0`。
- [ ] **收紧 `trusted_proxies`**：仅填写运行代理的主机 IP 或内网段，切勿填 `0.0.0.0/0`。
- [ ] **系统防火墙双保险**：跨机部署时用 `ufw`、`iptables` 或安全组封锁后端端口的公网入站，仅放行代理 IP。
- [ ] **确认代理开启 `online_mode: true`**：正版校验统一放在代理入口。
- [ ] **按需开启 `forward_forge_fml`**：仅在需要放行 Forge/FML 客户端时设为 `true`。

## 3. BungeeCord 握手线格式

代理连接后端时，会用 ASCII NUL（`\0`）把客户端元信息拼在 `0x00 Handshake` 的 `server_address` 字段之后。`parse_bungeecord_handshake` 兼容全部三种常见格式，并同时接受 32 位无连字符与 36 位连字符 UUID：

### 3.1 3 段格式（无皮肤属性）

```text
<server_host>\0<client_ip>\0<undashed_uuid>
```

示例：`test.rustmc.dev\0192.168.1.50\0b50ad385829d3141a2167e7d7539ba7f`

### 3.2 4 段格式（含皮肤属性 JSON）

```text
<server_host>\0<client_ip>\0<undashed_uuid>\0<properties_json>
```

其中 `<properties_json>` 为 `Vec<ProfileProperty>` 的 JSON 数组：

```json
[{"name":"textures","value":"eyJ0ZXh0dXJlcyI6e319","signature":"sig123"}]
```

### 3.3 Forge / FML 变体

Forge 客户端会在 `server_address` 附加 `\0FML\0`，解析器兼容以下三种拼接形态并置位 `BungeeCordHandshake::is_fml = true`：

- `host\0FML\0\0ip\0uuid[ \0properties ]`
- `host\0FML\0ip\0uuid[ \0properties ]`
- `host\0ip\0uuid\0FML\0`

## 4. `"BungeeCord"` 插件消息子通道

代理与后端在 Play 阶段借由 `PluginMessage`（S→C `0x3F` / C→S `0x17`，通道名 `"BungeeCord"`）交换控制指令。负载遵循 Java `DataOutputStream.writeUTF` 格式，每个字符串前带 2 字节大端无符号长度。

> 协议限制：BungeeCord 插件消息没有独立控制通道，必须借道**至少一名在线玩家的连接**收发；后端无人在线时无法发送。

| 子通道 | 请求格式（后端 → 代理） | 响应格式（代理 → 后端） | `BungeeApi` 方法 / `BungeeResponse` 变体 |
| :--- | :--- | :--- | :--- |
| `Connect` | `UTF("Connect")`, `UTF(server)` | 无响应，代理切服 | `connect_player(player_uuid, server)` |
| `ConnectOther` | `UTF("ConnectOther")`, `UTF(player)`, `UTF(server)` | 无响应 | `connect_other(via_player, target_player_name, server)` |
| `IP` | `UTF("IP")` | `UTF("IP")`, `UTF(ip)`, `i32(port)` | `request_ip(player_uuid)` → `Ip { ip, port }` |
| `PlayerCount` | `UTF("PlayerCount")`, `UTF(server\|"ALL")` | `UTF("PlayerCount")`, `UTF(server)`, `i32(count)` | `request_player_count(via_player, server)` → `PlayerCount` |
| `PlayerList` | `UTF("PlayerList")`, `UTF(server\|"ALL")` | `UTF("PlayerList")`, `UTF(server)`, `UTF("p1, p2")` | `request_player_list(via_player, server)` → `PlayerList` |
| `GetServers` | `UTF("GetServers")` | `UTF("GetServers")`, `UTF("s1, s2")` | `request_servers(via_player)` → `GetServers(Vec<String>)` |
| `GetServer` | `UTF("GetServer")` | `UTF("GetServer")`, `UTF(server)` | `request_current_server(player_uuid)` → `GetServer(String)` |
| `Message` | `UTF("Message")`, `UTF(player)`, `UTF(message)` | 无响应 | `send_proxy_message(via_player, target_player_name, message)` |
| `Forward` | `UTF("Forward")`, `UTF(server\|"ALL"\|"ONLINE")`, `UTF(subchannel)`, `i16(len)`, `bytes` | `UTF(subchannel)`, `u16(len)`, `bytes` | `forward(via_player, target_server, subchannel, payload)` → `Forwarded` |
| `ForwardToPlayer` | `UTF("ForwardToPlayer")`, `UTF(player)`, `UTF(subchannel)`, `i16(len)`, `bytes` | `UTF(subchannel)`, `u16(len)`, `bytes` | `forward_to_player(via_player, target_player_name, subchannel, payload)` → `Forwarded` |
| `UUID` | `UTF("UUID")` | `UTF("UUID")`, `UTF(undashed_uuid)` | `request_uuid(player_uuid)` → `Uuid(String)` |
| `UUIDOther` | `UTF("UUIDOther")`, `UTF(player)` | `UTF("UUIDOther")`, `UTF(player)`, `UTF(undashed_uuid)` | `request_uuid_other(via_player, target_player_name)` → `UuidOther` |
| `ServerIP` | `UTF("ServerIP")`, `UTF(server)` | `UTF("ServerIP")`, `UTF(server)`, `UTF(ip)`, `u16(port)` | `request_server_ip(via_player, server)` → `ServerIp` |
| `KickPlayer` | `UTF("KickPlayer")`, `UTF(player)`, `UTF(reason)` | 无响应 | `kick_proxy_player(via_player, target_player_name, reason)` |

底层 `BungeeCordPluginMessage`（[crates/a05777mc-protocol/src/bungeecord.rs](../../crates/a05777mc-protocol/src/bungeecord.rs)）还暴露了 `encode()`、`decode_request()`、`decode_response()` 以及 `"MC|Brand"` 编解码工具，方便编写协议测试或代理模拟器。

## 5. 插件开发示例

在插件中可通过 `PluginContext::bungee` 或 `CommandContext::bungee` 发送代理请求，并订阅 `PluginMessageEvent` 接收回包。

### 5.1 跨服传送指令

下面示例注册 `/goto` 与别名 `/server`，刻意避开 `/lobby` 和 `/hub`——这两个指令已由内置主大厅插件 `a05777mc-lobby` 占用，避免在群组大厅服里发生指令冲突：

```rust
use a05777mc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use a05777mc_types::{ChatColor, ChatComponent};

struct GotoCommand;

impl CommandHandler for GotoCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "goto".to_string(),
            aliases: vec!["server".to_string()],
            description: "连接到指定 BungeeCord 子服".to_string(),
            usage: "/goto <server>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let CommandSender::Player { uuid, .. } = &ctx.sender else {
            ctx.reply(ChatComponent::text("仅玩家可执行跨服指令。").color(ChatColor::Red));
            return Ok(());
        };

        let target = ctx.args.first().map(String::as_str).unwrap_or("survival");
        ctx.bungee.connect_player(*uuid, target)?;
        Ok(())
    }
}
```

### 5.2 监听代理响应与自定义转发消息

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
                    let msg = ChatComponent::text(format!("当前所在子服: {name}"))
                        .color(ChatColor::Aqua);
                    let _ = server.send_message(ev.uuid, msg);
                }
                BungeeResponse::PlayerCount { server: target, count } => {
                    let msg = ChatComponent::text(format!("{target} 在线人数: {count}"))
                        .color(ChatColor::Green);
                    let _ = server.send_message(ev.uuid, msg);
                }
                BungeeResponse::Forwarded { subchannel, data } => {
                    tracing::info!(%subchannel, len = data.len(), "收到其他子服转发的自定义消息");
                }
                _ => {}
            }
        }
    });
}
```

### 5.3 向全部子服广播自定义消息

```rust
// 借由任意在线玩家连接，向代理上的 ALL 子服广播自定义子通道 "MySync"
ctx.bungee.forward(player_uuid, "ALL", "MySync", b"sync_payload")?;
```
