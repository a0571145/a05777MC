# BungeeCord / Waterfall 部署与开发者指南

RustMC 原生支持 **BungeeCord / Waterfall** 代理层的 IP 转发（IP Forwarding）、Mojang `textures` 皮肤属性透传，以及全部 14 个 `"BungeeCord"` 插件消息子通道（面对 `1.13+` 客户端由协议层自动映射到 `"bungeecord:main"`）。

> 相关源码：
> - 握手解析与插件消息编解码：[crates/rustmc-protocol/src/bungeecord.rs](../crates/rustmc-protocol/src/bungeecord.rs)
> - 信任代理 CIDR 校验与配置：[crates/rustmc-types/src/config.rs](../crates/rustmc-types/src/config.rs)
> - 插件侧 `BungeeApi` 封装：[crates/rustmc-plugin/src/bungee_api.rs](../crates/rustmc-plugin/src/bungee_api.rs)

---

## 1. 部署配置

### 1.1 BungeeCord / Waterfall `config.yml`

代理端必须同时开启 `ip_forward`（把真实玩家 IP、UUID 和皮肤属性带给后端）和 `online_mode`（由代理统一完成正版验证）：

```yaml
ip_forward: true
online_mode: true

servers:
  lobby:
    motd: '&1RustMC Lobby Server'
    address: 127.0.0.1:25566
    restricted: false
```

### 1.2 RustMC `server.toml`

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

也可以直接用命令行参数一键切换，等价于开启 `bungeecord.enabled = true` 与 `network.online_mode = false`：

```bash
cargo run -p rustmc-server -- --bind 127.0.0.1:25566 --bungeecord
```

> 注意：`network.online_mode` 在代理后端**必须**为 `false`，因为 Mojang 加密握手已经由 BungeeCord 完成；`bungeecord.enabled = true` 后，RustMC 会在 Handshaking 阶段从 `server_address` 里提取代理拼接的真实客户端 IP、UUID 和皮肤属性。

---

## 2. `trusted_proxies` CIDR 白名单与防火墙检查清单

BungeeCord IP 转发机制本质上是让处于离线模式的后端无条件信任握手包里声明的 UUID 和 IP。**如果后端端口裸露在公网，又没有配防火墙和信任代理白名单，任何人自己搭个本地代理就能伪造 OP 的 UUID 直接登录。** 这在多子服群组运维里是最常见、后果也最严重的事故之一，部署时一定不要偷懒。

RustMC 在连接层通过 `BungeeCordConfig::is_trusted_proxy(ip: IpAddr)` 对来源 TCP 地址做强制校验：
- `trusted_proxies` 同时支持 **CIDR 网段**（如 `"10.0.0.0/8"`、`"127.0.0.1/32"`、`"fd00::/8"`）和**单个 IP**（如 `"192.168.1.50"`，自动按 `/32` 或 `/128` 匹配）。
- 任何来自非白名单地址、或缺少合法转发头的 Login 连接都会在进入游戏前被直接断开。

### 上线前安全检查清单

- [ ] **同机部署只绑回环地址**：代理和 RustMC 在同一台机器时，直接设 `network.bind_address = "127.0.0.1:25566"`，不要监听 `0.0.0.0`。
- [ ] **收紧 `trusted_proxies`**：只填实际运行 BungeeCord/Waterfall 的主机 IP 或内网段，切勿图省事填 `0.0.0.0/0`。
- [ ] **系统防火墙双保险**：跨主机部署时，通过 `ufw` / `iptables` / 云厂商安全组屏蔽后端端口（例如 `25566`）的公网入站，只放行代理机 IP。
- [ ] **确认代理端 `online_mode: true`**：正版校验集中在代理入口完成，防止外部伪造离线名。
- [ ] **按需开启 `forward_forge_fml`**：只有需要放行 Forge/FML 整合包客户端时再设为 `true`。

---

## 3. BungeeCord 握手线格式（`\0` 分隔载荷）

代理连接后端时，会把客户端元信息用 ASCII NUL（`\0`）拼接在 `0x00 Handshake` 的 `server_address` 字段后面。`parse_bungeecord_handshake`（[crates/rustmc-protocol/src/bungeecord.rs](../crates/rustmc-protocol/src/bungeecord.rs)）兼容全部三种常见格式：

### 3.1 3 段格式（不带皮肤属性）

```text
<server_host>\0<client_ip>\0<undashed_uuid>
```

示例：

```text
test.rustmc.dev\0192.168.1.50\0b50ad385829d3141a2167e7d7539ba7f
```

### 3.2 4 段格式（携带 Mojang 皮肤属性 JSON）

```text
<server_host>\0<client_ip>\0<undashed_uuid>\0<properties_json>
```

其中 `<properties_json>` 是 `Vec<ProfileProperty>` 的 JSON 数组：

```json
[{"name":"textures","value":"eyJ0ZXh0dXJlcyI6e319","signature":"sig123"}]
```

`parse_uuid_flexible` 同时接受 **32 位无连字符 UUID** 和 **36 位标准连字符 UUID**。

### 3.3 Forge / FML 变体（`\0FML\0`）

Forge 客户端会在 `server_address` 后附加 `\0FML\0`，经过代理拼接后常见以下三种形态，解析器全部支持并会标记 `BungeeCordHandshake::is_fml = true`：

- `host\0FML\0\0ip\0uuid[ \0properties ]`
- `host\0FML\0ip\0uuid[ \0properties ]`
- `host\0ip\0uuid\0FML\0`

---

## 4. `"BungeeCord"` 插件消息子通道参考

代理与后端在 Play 阶段借由 `PluginMessage` 数据包（S→C `0x3F` / C→S `0x17`，通道常量 `BUNGEECORD_CHANNEL = "BungeeCord"`）交换控制指令。

所有子通道负载都遵循 **Java `DataOutputStream.writeUTF` / `DataInputStream.readUTF`** 编码：每个字符串前带 **2 字节大端 `u16` 长度**（对应 `write_utf` / `read_utf`）。

> 协议限制：BungeeCord 插件消息没有独立控制连接，必须借道**至少一名在线玩家的连接**（`via_player: Uuid`）收发；后端无人在线时发不出去。

### 4.1 全部 14 个子通道汇总

| 子通道 | 请求格式（后端 → 代理） | 响应格式（代理 → 后端） | `BungeeApi` 方法 / `BungeeResponse` 变体 |
| --- | --- | --- | --- |
| `Connect` | `UTF("Connect")`, `UTF(server)` | 无响应（代理切换该玩家子服） | `connect_player(player_uuid, server)` |
| `ConnectOther` | `UTF("ConnectOther")`, `UTF(player)`, `UTF(server)` | 无响应 | `connect_other(via_player, target_player_name, server)` |
| `IP` | `UTF("IP")` | `UTF("IP")`, `UTF(ip)`, `i32(port)` | `request_ip(player_uuid)` → `BungeeResponse::Ip { ip, port }` |
| `PlayerCount` | `UTF("PlayerCount")`, `UTF(server\|"ALL")` | `UTF("PlayerCount")`, `UTF(server)`, `i32(count)` | `request_player_count(via_player, server)` → `BungeeResponse::PlayerCount { server, count }` |
| `PlayerList` | `UTF("PlayerList")`, `UTF(server\|"ALL")` | `UTF("PlayerList")`, `UTF(server)`, `UTF("p1, p2")` | `request_player_list(via_player, server)` → `BungeeResponse::PlayerList { server, players }` |
| `GetServers` | `UTF("GetServers")` | `UTF("GetServers")`, `UTF("s1, s2")` | `request_servers(via_player)` → `BungeeResponse::GetServers(Vec<String>)` |
| `GetServer` | `UTF("GetServer")` | `UTF("GetServer")`, `UTF(server)` | `request_current_server(player_uuid)` → `BungeeResponse::GetServer(String)` |
| `Message` | `UTF("Message")`, `UTF(player)`, `UTF(message)` | 无响应 | `send_proxy_message(via_player, target_player_name, message)` |
| `Forward` | `UTF("Forward")`, `UTF(server\|"ALL"\|"ONLINE")`, `UTF(subchannel)`, `i16(len)`, `bytes` | `UTF(subchannel)`, `u16(len)`, `bytes` | `forward(via_player, target_server, subchannel, payload)` → `BungeeResponse::Forwarded { subchannel, data }` |
| `ForwardToPlayer` | `UTF("ForwardToPlayer")`, `UTF(player)`, `UTF(subchannel)`, `i16(len)`, `bytes` | `UTF(subchannel)`, `u16(len)`, `bytes` | `forward_to_player(via_player, target_player_name, subchannel, payload)` → `BungeeResponse::Forwarded { subchannel, data }` |
| `UUID` | `UTF("UUID")` | `UTF("UUID")`, `UTF(undashed_uuid)` | `request_uuid(player_uuid)` → `BungeeResponse::Uuid(String)` |
| `UUIDOther` | `UTF("UUIDOther")`, `UTF(player)` | `UTF("UUIDOther")`, `UTF(player)`, `UTF(undashed_uuid)` | `request_uuid_other(via_player, target_player_name)` → `BungeeResponse::UuidOther { player, uuid }` |
| `ServerIP` | `UTF("ServerIP")`, `UTF(server)` | `UTF("ServerIP")`, `UTF(server)`, `UTF(ip)`, `u16(port)` | `request_server_ip(via_player, server)` → `BungeeResponse::ServerIp { server, ip, port }` |
| `KickPlayer` | `UTF("KickPlayer")`, `UTF(player)`, `UTF(reason)` | 无响应 | `kick_proxy_player(via_player, target_player_name, reason)` |

底层 `rustmc-protocol` 中的 `BungeeCordPluginMessage`（[crates/rustmc-protocol/src/bungeecord.rs](../crates/rustmc-protocol/src/bungeecord.rs)）另外暴露了 `encode()`、`decode_request()`、`decode_response()` 以及 `"MC|Brand"` 的 `encode_mc_brand` / `decode_mc_brand`，方便做协议测试或写代理模拟器。

---

## 5. 插件开发示例（`BungeeApi`）

在插件里可以通过 `PluginContext::bungee` 或 `CommandContext::bungee` 调用代理指令，并通过订阅 `PluginMessageEvent` 接收回包。

### 5.1 跨服传送指令

```rust
use rustmc_plugin::{CommandContext, CommandHandler, CommandSender, CommandSpec};
use rustmc_types::{ChatColor, ChatComponent};

struct HubCommand;

impl CommandHandler for HubCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "hub".to_string(),
            aliases: vec!["lobby".to_string()],
            description: "连接到指定 BungeeCord 子服".to_string(),
            usage: "/hub [server]".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let CommandSender::Player { uuid, .. } = &ctx.sender else {
            ctx.reply(ChatComponent::text("仅玩家可执行跨服指令。").color(ChatColor::Red));
            return Ok(());
        };

        let target = ctx.args.first().map(String::as_str).unwrap_or("lobby");
        ctx.bungee.connect_player(*uuid, target)?;
        Ok(())
    }
}
```

### 5.2 监听 `"BungeeCord"` 响应与自定义跨服消息

```rust
use rustmc_plugin::{
    parse_bungee_response, BungeeResponse, EventPriority, PluginContext, PluginMessageEvent,
    BUNGEECORD_CHANNEL,
};
use rustmc_types::{ChatColor, ChatComponent};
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

### 5.3 向全部子服广播自定义消息（`Forward`）

```rust
// 借助任意在线玩家连接，向代理上的 ALL 子服广播自定义子通道 "MySync"
ctx.bungee.forward(player_uuid, "ALL", "MySync", b"sync_payload")?;
```
