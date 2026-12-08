# RustMC 内核反作弊指南（`rustmc-anticheat`）

RustMC 把反作弊引擎（[crates/rustmc-anticheat/src/lib.rs](../crates/rustmc-anticheat/src/lib.rs)）直接嵌在服务端的数据包解码与 Tick 管线里。不用装外置协议拦截插件，移动、战斗、挖掘和搭路校验就能第一时间拿到真实的 `WorldManager` 区块数据、玩家状态和精确时间戳；同时小游戏插件也能通过 `ServerHandle` 与事件总线做豁免和定制处罚。

做反作弊最怕的其实不是漏抓，而是把正常玩家拉回甚至踢掉——特别是跨版本客户端混战、高延迟追击、火球跳、踩地毯/半砖和快速搭路这几种高频场景。下面把引擎的防误判机制和 14 项检测的判定边界拆开说明。

---

## 1. 引擎机制与防误判设计

### 1.1 延迟补偿、精确方块碰撞与跨版本适配

- **1000 ms 历史 AABB 环形缓冲区（`PlayerCheckData::position_history`）**：每次位置更新都会写入带毫秒时间戳的 `AabbSample`，自动淘汰超过 `POSITION_HISTORY_WINDOW_MS = 1000` ms 的旧采样。评估近战攻击（`Reach` / `KillAura`）时，`aabbs_in_window` 会保留窗口左边界前紧邻的一帧并与首帧做插值，同时并入最新 `latest_aabb` 与攻击者 1-Tick 速度预测位置；回溯窗口结合双方 RTT（`attacker_ping + victim_ping / 2 + 250ms`，上限 `max(lag_compensation_ms, 600)`），再加上 Minecraft 原版的 `0.1` 格碰撞箱扩展，避免疾跑追人和高延迟对刀出现误判。
- **半高与异形方块精确顶面（`block_collision_top_y`）**：反作弊误判的一大常见元凶，是把所有非空气方块都按 `1.0` 格实心处理。引擎针对 Minecraft 1.8.9 的异形方块逐一建模顶面高度：地毯 `0.0625`、睡莲 `0.015625`、中继器/比较器 `0.125`、积雪层 `layers * 0.125`（1 层雪无碰撞，返回 `None`）、活板门 `0.1875/1.0`、阳光传感器 `0.375`、半砖 `0.5/1.0`、蛋糕 `0.5`、床 `0.5625`、附魔台 `0.75`、末地传送门框架 `0.8125`、箱子/灵魂沙 `0.875`、耕地 `0.9375`、栅栏/石墙/关闭栅栏门 `1.5`、打开栅栏门 `None` 以及楼梯 `0.5/1.0` 双台阶。地面支撑探针限定在 `±0.302` 水平足迹与 `[loc.y - 0.15, loc.y + 0.06]` 顶面区间内，消除贴墙假着地和床/地毯上方悬空误报；头顶探测收缩到 `±0.299`，避免蹭侧墙被当成顶头加速。
- **跨版本（1.8.9–26.4+）行为兼容**：自动过滤 `1.17+`（`>= 755`）交互时产生的同坐标重复 `PosRot` 包；兼容 `1.12+`（`>= 335`）床弹跳、`1.13+`（`>= 393`）游泳 `0.6`/`0.40` 高度、`1.14+`（`>= 477`）自动潜行 `1.5`/`1.27` 高度、`1.21.11+`（`>= 774`）新增的 `dig_status::STAB`（`7`），以及 `26.3+` 带坐标确认传送（`on_teleport_confirm_with_loc`）。
- **药水 RTT 延迟尾与状态同步**：正面药水（速度、急迫、跳跃提升、漂浮、缓降）失效时保留基于 RTT 的宽限尾；负面药水（缓慢、挖掘疲劳）则等待 `effective_ping + 100ms` 抵达客户端后再收紧判定，且 `FastBreak` 在 `START` 阶段快照挖掘疲劳等级，避免起床战争中途踩陷阱触发回溯误报。此外还内置服务端权威飞行（`set_player_flight` / `check_flight_ability`）、骑乘位置同步（`sync_passenger_position` / `on_passenger_eject`）、取消放置幽灵方块 1-RTT 保护（`on_cancelled_block_place`）与事件取消后的回拉状态恢复（`revert_cancelled_setback`）。
- **高延迟软化**：对于 `Timer`、`Velocity` 和 `AutoClicker` 方差启发式这类对网络抖动敏感的检测，当玩家采样 RTT 超过 `max_ping_for_strict_checks_ms`（默认 `250` ms）时会自动跳过严格判定。

### 1.2 VL 衰减与处罚阶梯（`Alert → Cancel / Setback → Kick / Ban`）

每位玩家在每项检测（`CheckType`）上都有独立的违例分（VL）。`AnticheatEngine::tick_decay` 每隔 `vl_decay_interval_secs`（默认 `30` 秒）从各项 VL 中扣除 `vl_decay_amount`（默认 `1.0`）。

触发违例时（`record_violation`），按对应 `AnticheatCheckConfig` 逐级响应：

| VL 区间 | 响应动作 |
| --- | --- |
| `vl < setback_vl` | 仅返回 `ViolationAction::Alert`，向已订阅警报的管理员推送提示，不打断玩家操作。 |
| `setback_vl <= vl < max_vl` | 若 `punish_action` 为 `"setback"`（或移动类检测配置为 `"kick"`/`"ban"`），返回 `ViolationAction::Setback(last_safe_ground)` 将玩家拉回最近安全地面；若为 `"cancel"`（或非移动类检测配置为 `"kick"`/`"ban"`），返回 `ViolationAction::Cancel` 拦截本次攻击、挖掘或放置。 |
| `vl >= max_vl` | 按 `punish_action` 最终处置：`"ban"` → `ViolationAction::Ban`；`"kick"`（且 `auto_kick_enabled = true`）→ `ViolationAction::Kick`；其余配置继续按 `"setback"` / `"cancel"` / `"alert"` 执行。 |

---

## 2. 14 项检测详解（`CheckType`）

| 编号 | 检测名称 (`config_key`) | 类别 | 默认 `setback_vl` / `max_vl` / `punish_action` | 检测原理与豁免条件 |
| --- | --- | --- | --- | --- |
| 1 | `Fly` (`fly`) | 移动 | `3.0` / `15.0` / `"kick"` | 按原版重力公式 `expected_vy = (prev_vy - 0.08) * 0.98`（`1.9+` 零速度截断 `0.003`，`1.8.9` 为 `0.005`）校验空中垂直速度、顶头截断以及 `1.17+` 顶点 2-Tick 合并重力；豁免创造/旁观/授权飞行、梯子/藤蔓、液体、蜘蛛网、粘液块、`1.12+` 床弹跳、漂浮/缓降药水、取消放置幽灵块与击退抵达宽限期。 |
| 2 | `Speed` (`speed`) | 移动 | `4.0` / `20.0` / `"setback"` | 对照原版水平移动物理：平地冲刺基准上限 `0.315`（+`0.03` 容差），落地首 Tick 保留 `0.91` 空气摩擦延续（`prev * 0.91 + 0.135 + 起跳0.205`），入水采用 `prev * 0.80 + 0.045` 阻尼衰减并补偿流水，蜘蛛网仅在 `prev_in_cobweb` 时生效 `0.16` 上限，冰面空中动量保留至离开冰面连续 2 Tick，顶头跑酷放宽至 `0.695` 并延续 1 Tick，空中按 Shift 重置潜行计时，击退宽限按水平速度动态计算并在抵达时刷新。 |
| 3 | `NoFall` (`nofall`) | 移动 | `3.0` / `15.0` / `"setback"` | ① 滞空 `air_ticks >= 3` 且下落（`dy < -0.05`）时伪造 `on_ground = true` 每 Tick 累进 `+1.0`（连续 2 Tick 触发，躲开单 Tick 幽灵块或脚下被挖的误判）；② 平地持续移动（`horiz >= 0.05` 且无头顶阻挡）伪造 `on_ground = false`（`NoGround`）；豁免弹跳面、漂浮/缓降与取消放置幽灵块。 |
| 4 | `Phase` (`phase`) | 移动 | `1.0` / `10.0` / `"setback"` | 检测收缩后的玩家 AABB 是否穿入新的完整实心方块（`is_full_cube` 排除半高方块与伸出活塞）；对 `dist > 0.6` 位移执行步数封顶（`<= 64`）的分轴无碰撞路径检验（直线、`Y→X→Z`、`Y→Z→X`、`X/Z→Y` 与 `Y+0.6` 跨步），兼顾拐角合法移动与穿墙拦截；兼容 `1.14+` 自动潜行 `1.4` 与 `1.13+` 游泳/爬行 `0.55` 高度；仅旁观模式豁免。 |
| 5 | `Timer` (`timer`) | 时序 | `5.0` / `15.0` / `"setback"` | 采用 `46.5 ms` 令牌桶（余额达 `200.0 ms` 触发）配合停顿信用抵扣（真实间隔 `>= 150ms` 时计入最多 `1200ms`、有效期 `1s` 的信用，优先吸收客户端 GC 卡顿或 TCP 粘包后的集中补发，同时保留对持续变速和超额 Blink 的检出）；服务端自身主线程卡顿宽限阈值为 `120ms`。 |
| 6 | `Step` (`step`) | 移动 | `2.0` / `12.0` / `"setback"` | 检测单 Tick 或多包累计垂直跨步 `dy > 0.625 + jump_amplifier * 0.15`；借助 `has_exact_surface_at_y` 核对真实碰撞顶面，区分合法的楼梯/半砖/床连续跨步与悬空分包 Step（不依赖易抖动的 `< 45ms` 墙钟）；豁免梯子、液体、蜘蛛网、粘液/`1.12+` 床弹跳、漂浮与击退期。 |
| 7 | `Velocity` (`velocity`) | 击退 | `5.0` / `15.0` / `"alert"` | 校验 `PendingKnockback` 的垂直（要求 `>= 40%`）与水平击退合规性，跨 Tick 锁存顶头/侧墙阻挡状态，并扣除原版玩家反方向加速（含跳跃复位）与 `1.8.9` 攻击后 `100ms` 内的 `0.6x` 疾跑减速；超过严格 Ping 阈值自动跳过。 |
| 8 | `Reach` (`reach`) | 战斗 | `3.0` / `12.0` / `"cancel"` | 结合历史位置窗口（含窗口左边界外紧邻采样插值）与最新 AABB（含 `0.1` 扩展），同时测试当前坐标、1-Tick 速度外推攻击位以及 `1.14+`/`1.13+` 潜行/游泳眼高；提供 `check_attack_with_aabb` 支持铁傀儡等非玩家目标；生存/冒险上限 `3.15 + ping_buffer`，创造模式 `5.2`。 |
| 9 | `KillAura` (`killaura`) | 战斗 | `3.0` / `12.0` / `"kick"` | 四项组合判定：① **客户端 Tick MultiAura**：每个非重复移动包清零计数，拦截无移动包间隔下同时攻击多名实体；② **射线 FOV**：射线-AABB 相交命中或眼位在扩展盒内记 `0°`，否则取 8 顶点+6 面心最小夹角，阈值 `75°`；③ **瞬转锁头（Snap）**：每次移动包更新 `prev_tick_angles` 并在攻击后推进参考角，避免合法大甩头连击误报；④ **穿墙攻击**：3D DDA 检测扩展 `±0.36`、5 层高度与当前/上帧眼位是否全部被实心块挡住。 |
| 10 | `AutoClicker` (`autoclicker`) | 战斗 | `6.0` / `20.0` / `"cancel"` | 记录最近 `45` 次点击：移动活跃时按最近 `20` 个客户端 Tick 估算真实客户端 CPS（上限 `20`，避免 TCP 合并包误判）；方差启发式保留全部 `<= 250ms` 间隔（不再丢弃 `< 30ms` 以免蝴蝶点误判），并排除 `< 40` 次样本内的 `50ms` Tick 量化倍数，继续拦截非 `50ms` 周期宏与持续零方差连点器。 |
| 11 | `Scaffold` (`scaffold`) | 建造 | `3.0` / `12.0` / `"cancel"` | ① **AirPlace**：确认点击面与六邻面存在可附着方块（含蜘蛛网、红石线、农作物、绊线等）；② **表面 AABB 距离**：到被点击面最近点 `<= 5.8` 格（含 1-Tick 速度外推）；③ **视角与面朝向**：通过 `check_block_place_ext(..., replacing_in_place)` 豁免原地替换草/雪层时的背面放置，并结合 1-Tick 速度外推避免高速搭路误报。 |
| 12 | `FastBreak` (`fastbreak`) | 挖掘 | `2.0` / `10.0` / `"cancel"` | ① **Nuker**：同一客户端 Tick 完成 `>= 3` 个非瞬破方块；② **工具耗时公式**：`check_dig_with_tool` 按 Minecraft 1.8.9 原版公式计算工具材质（含金工具 `12.0`、剪刀、效率附魔、急迫与 `START` 时快照的挖掘疲劳）对应的最短耗时，放行合法秒挖（如剪刀+效率 V 羊毛、金镐/钻镐+效率 V+急迫挖石头/硬化粘土），并取 `max(wall_elapsed, client_tick_delta * 50)` 防 TCP 合并包误判。 |
| 13 | `BedFucker` (`bedfucker`) | 起床专项 | `1.0` / `6.0` / `"kick"` | 对床（`ID 26`）完整 `1.0×0.5625×1.0` 碰撞箱上的 27 个采样点（中心 + 6 面心 + 8 顶点 + 12 棱中点）与当前/上帧/1-Tick 侧移眼位（含 `1.14+` 潜行 `1.27` 与 `1.13+` 游泳 `0.40`）执行 3D DDA 射线遮挡检测；如果 `START` 阶段已验证视线通透，则允许 `1500ms` 内且距离 `<= 6.5` 格的 `FINISH` 完成（防止防守方中途补羊毛或击退误判），同时拦截跳过 `START` 直接发 `FINISH` 或隔墙偷床的行为。 |
| 14 | `BadPackets` (`badpackets`) | 协议完整性 | `1.0` / `5.0` / `"kick"` | 拦截明显异常的载荷：移动坐标 `NaN`/`Inf` 或超出 `±30,000,000`、`yaw > ±10,000,000`、俯仰角 `|pitch| > 90.001°`、无权限伪造飞行能力（`check_flight_ability`）、攻击自身、非法挖掘状态/朝向（`1.21.11+` / `protocol >= 774` 合法放行 `dig_status::STAB = 7`）、非法放置朝向（非 `0..=5` 且非 `255`）、越界快捷栏槽位（非 `0..=8`）。 |

---

## 3. 配置、权限与 `/ac` 管理指令

### 3.1 `server.toml` 配置示例

```toml
[anticheat]
enabled = true
alert_permission = "rustmc.anticheat.alerts"
bypass_permission = "rustmc.anticheat.bypass"
vl_decay_interval_secs = 30
vl_decay_amount = 1.0
lag_compensation_ms = 500
max_ping_for_strict_checks_ms = 250
auto_kick_enabled = true

[anticheat.checks.bedfucker]
enabled = true
max_vl = 6.0
setback_vl = 1.0
punish_action = "kick"
```

全部 14 项检测都能在 `[anticheat.checks.<config_key>]` 下独立配置 `enabled`、`max_vl`、`setback_vl` 和 `punish_action`（支持 `"alert"`、`"cancel"`、`"setback"`、`"kick"`、`"ban"`）。

### 3.2 权限节点

- `rustmc.anticheat.alerts`：接收 `[反作弊]` 实时警报（可用 `/ac alerts` 或 `AnticheatEngine::toggle_alerts` 随时静音）。
- `rustmc.anticheat.bypass`：跳过反作弊严格检测。
- `rustmc.anticheat.admin`：使用 `/ac` 管理指令。

### 3.3 管理员指令 `/ac`（别名 `/anticheat`）

`/ac` 指令由 `rustmc-server` 内置，经 [crates/rustmc-server/src/anticheat_bridge.rs](../crates/rustmc-server/src/anticheat_bridge.rs) 衔接 `WorldManagerBlockLookup`、`alerts_muted` 与 `process_violations`。警报统一由 `CheckType::display_name_zh()` 和 `CheckViolation::format_staff_alert()` 格式化为 `§c§l[反作弊] §f<玩家> §7触发 §e<检测中文名> §7(VL: x/y) §8- <中文详情>`，踢出原因统一为 `§c[反作弊] 检测到异常行为：...`。

- `/ac status` — 查看总开关、已启用检测数量、延迟补偿窗口、高 Ping 阈值与自动踢出状态。
- `/ac alerts` — 切换当前玩家是否接收 `[反作弊]` 实时警报（控制台默认始终记录日志）。
- `/ac violations <player>`（子命令别名 `vl`）— 查看指定玩家在各项检测上的当前 VL。
- `/ac exempt <player> [on|off]` — 开启或关闭指定玩家的临时反作弊豁免（省略第三参数或传入非 `off`/`false`/`0` 默认开启）。
- `/ac reset <player>` — 清零指定玩家的全部 VL 与内部计数缓冲。
- `/ac toggle <check>` — 运行期动态开关单项检测（支持 `fly`、`bedfucker` 等 `config_key`，由 `CheckType::from_config_key` / `from_name` 解析）。
- `/ac reload` — 按服务端启动时的主配置文件路径（默认 `server.toml` 或 `--config` 指定路径）重新读取并校验 `[anticheat]` 段完成热更新，不影响其他运行期配置；若文件已不存在则回退到初始配置。

---

## 4. 插件豁免与事件钩子

小游戏里经常有火球跳、TNT 弹飞、搭路蛋、跨世界传送等超出原版常规物理的动作，插件可以直接通过 `ServerHandle` 和 `EventBus` 告知反作弊：

### 4.1 临时豁免与击退登记

```rust
// 玩家被火球或 TNT 炸飞前，先登记预期击退并给予 20 ticks（1 秒）宽限
ctx.server.anticheat_register_knockback(player_uuid, vx, vy, vz);
ctx.server.anticheat_exempt_ticks(player_uuid, 20);
```

### 4.2 监听或拦截违例与处罚事件

- `AnticheatViolationEvent { uuid, username, check_name, vl, max_vl, detail, cancelled }`（`Cancellable`）：记录并发出警报前触发；调用 `ev.set_cancelled(true)` 可取消该次违例。
- `AnticheatPunishEvent { uuid, username, check_name, vl, action, cancelled }`（`Cancellable`）：执行自动踢出或封禁前触发；适合外部插件接入自定义封禁系统或审计日志。

```rust
use rustmc_plugin::{AnticheatPunishEvent, Cancellable, EventPriority};

ctx.register_listener::<AnticheatPunishEvent, _>(EventPriority::Normal, |ev| {
    tracing::warn!(
        player = %ev.username,
        check = %ev.check_name,
        vl = ev.vl,
        action = %ev.action,
        "审计反作弊自动处罚"
    );
});
```
