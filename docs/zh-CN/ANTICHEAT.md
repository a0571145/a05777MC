# 内置反作弊说明（`a05777mc-anticheat`）

[English](../ANTICHEAT.md) | **简体中文**

`a05777mc-anticheat`（[crates/a05777mc-anticheat/src/lib.rs](../../crates/a05777mc-anticheat/src/lib.rs)）是直接嵌在服务端数据包处理路径里的基础反作弊模块。它的定位很明确：**不装外部协议代理也能拦住明显的飞行、加速、穿墙、超远攻击、连点器和隔墙拆床**，同时让起床战争和大厅插件能直接登记击退豁免或接管处罚。

它并不是一套高精度竞技反作弊。如果你运营公开高强度 PvP 服，了解它的边界比看检测列表更重要。

## 1. 已知局限性

- **基于阈值启发式，而非客户端物理逐 Tick 模拟**：引擎用原版重力、摩擦和攻击距离的近似公式校验状态，没有像 Grim 或 Polar 那样完整复现客户端每 Tick 的输入预测与碰撞求解。
- **跨版本与小游戏场景刻意留了宽容差**：为了同时兼容 1.8.9 到 26.4.1+ 客户端的物理细微差异，以及起床战争里的火球跳、TNT 击飞、搭路与高延迟对刀，多项判定主动放宽了容差。对网络抖动敏感的 `Timer`、`Velocity` 和 `AutoClicker` 方差启发式，在玩家 Ping 超过 `max_ping_for_strict_checks_ms`（默认 `250 ms`）后会直接跳过严格检查。
- **容易漏检的微调外挂**：轻微拉长攻击距离（如 `3.1–3.2` 格 Reach）、小幅度减击退（轻度 Velocity）、模仿人类节奏的 Legit Scaffold，以及加入随机间隔抖动的 Autoclicker 往往不会触发警报或踢出。
- **适用定位**：适合私服、测试服和轻度公开服做基础兜底；对反作弊抓捕率有强要求的生产环境，建议前置独立反作弊方案或在此基础上补强模拟层。

## 2. 防误判机制与处罚阶梯

反作弊在生产环境里最影响体验的往往是误拉回和误踢，因此引擎把不少精力花在规避合法动作误判上。

**延迟补偿与历史位置回溯**
每次位置更新都会写入带毫秒时间戳的碰撞箱采样，内部最多保留 `1000 ms` 历史记录。评估 `Reach` 与 `KillAura` 时，引擎会结合攻击者与受害者的 RTT 回溯目标历史位置，并纳入边界插值、1-Tick 速度外推以及原版 `0.1` 格碰撞箱扩展，减少疾跑追击与高延迟对刀误判。

**异形方块碰撞与跨版本差异**
引擎对 1.8.9 常见半高和异形方块（地毯、睡莲、半砖、楼梯、床、箱子、栅栏、积雪层、活板门等）分别建模了真实碰撞顶面高度，避免把玩家踩在低矮方块上误判成悬空或穿墙。同时针对跨版本客户端做了针对性适配，包括过滤 1.17+ 交互重复包、放行 1.12+ 床弹跳、兼容 1.13+ 游泳与 1.14+ 自动潜行高度，以及识别 1.21.11+ 的挖掘刺击状态和 26.3+ 坐标传送确认。

**药水延迟尾与状态同步**
速度、急迫、跳跃提升、漂浮等正面效果过期时会保留一段基于 RTT 的宽限期；缓慢和挖掘疲劳等负面效果会等效果抵达客户端后再收紧检测。挖掘疲劳还在开始挖掘阶段做快照，避免起床战争中途踩陷阱触发 `FastBreak` 误报。此外，引擎同步跟踪服务端授权飞行、骑乘坐标以及取消放置产生的幽灵方块，并在插件取消回拉事件时恢复对应状态。

**VL 衰减与处罚阶梯**
每位玩家在每项检测上都有独立的违例分 VL。主循环每隔 `vl_decay_interval_secs`（默认 30 秒）自动扣除 `vl_decay_amount`（默认 `1.0`）。触发违例后按对应检测的阈值逐级处置：

| VL 区间 | 响应动作 |
| :--- | :--- |
| `vl < setback_vl` | 仅返回 `Alert`，向已订阅警报的管理员推送提示，不打断玩家操作。 |
| `setback_vl <= vl < max_vl` | 移动类检测或配置为 `"setback"` 时将玩家拉回最近安全地面；非移动类或配置为 `"cancel"` 时取消本次攻击、挖掘或放置。 |
| `vl >= max_vl` | 按 `punish_action` 处置：`"ban"` 执行封禁，`"kick"` 在开启 `auto_kick_enabled` 时自动踢出，其余配置继续按原动作处理。 |

管理员警报与 `/ac` 提示会根据 `ServerConfig.language` 自动切换中英文：底层通过 `CheckType::localized_name` 和 `CheckViolation::format_staff_alert_localized` 输出，中文模式前缀为 `[反作弊]`，英文模式为 `[AntiCheat]`。

## 3. 14 项基础检测说明

每项检测的默认 `setback_vl`、`max_vl` 和 `punish_action` 统一维护在 [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-反作弊设置)，下面只说明各项检测的判定重点与主要豁免：

| 编号 | 检测项 (`config_key`) | 类别 | 判定重点与主要豁免 |
| :--- | :--- | :--- | :--- |
| 1 | `Fly` (`fly`) | 移动 | 按原版重力衰减校验空中垂直速度、顶头截断与 1.17+ 顶点双 Tick 合并；豁免创造/旁观/授权飞行、梯子、液体、蜘蛛网、粘液块、床弹跳、漂浮/缓降、幽灵方块与击退期。 |
| 2 | `Speed` (`speed`) | 移动 | 校验平地、空中、入水、蜘蛛网、冰面动量和顶头跑酷的水平位移上限，按击退水平初速动态计算宽限期。 |
| 3 | `NoFall` (`nofall`) | 移动 | 检测滞空下落时连续伪造着地，以及平地移动时持续伪造悬空；豁免弹跳面、漂浮/缓降与取消放置方块。 |
| 4 | `Phase` (`phase`) | 移动 | 检查收缩后的碰撞箱是否进入新实心完整方块，并对较长单次位移做分轴无碰撞路径检验；兼容现代游泳与自动潜行高度，仅旁观豁免。 |
| 5 | `Timer` (`timer`) | 时序 | 基于令牌桶检测客户端发包加速，并引入停顿信用抵扣吸收 GC 卡顿和 TCP 粘包补发；高 Ping 自动跳过。 |
| 6 | `Step` (`step`) | 移动 | 检测单包或多包累计异常垂直抬升，结合真实方块顶面区分合法的楼梯/半砖/床连续跨步；豁免梯子、液体、弹跳与击退期。 |
| 7 | `Velocity` (`velocity`) | 击退 | 核对服务端下发击退后的垂直与水平响应比例，考虑顶头/侧墙阻挡与合法反方向移动减速；高 Ping 自动跳过。 |
| 8 | `Reach` (`reach`) | 战斗 | 结合 1000 ms 历史位置回溯与延迟缓冲校验近战距离，生存/冒险基准上限 `3.15` 格（另加延迟缓冲），创造模式 `5.2` 格；同时支持铁傀儡等非玩家目标。 |
| 9 | `KillAura` (`killaura`) | 战斗 | 组合判定单客户端 Tick 多目标攻击、射线夹角过大、异常瞬转锁头，以及 3D DDA 穿墙打人。 |
| 10 | `AutoClicker` (`autoclicker`) | 战斗 | 结合活跃移动 Tick 估算真实客户端 CPS（上限 `20`），并用间隔方差启发式识别固定周期连点器；高 Ping 自动跳过方差检查。 |
| 11 | `Scaffold` (`scaffold`) | 建造 | 检测虚空搭块、距点击面过远，以及非原地替换方块时的异常背面放置，结合速度外推降低高速搭路误判。 |
| 12 | `FastBreak` (`fastbreak`) | 挖掘 | 检测单 Tick 破坏多个非瞬破方块，并按 1.8.9 工具材质、剪刀、效率、急迫与挖掘疲劳公式核对最短耗时。 |
| 13 | `BedFucker` (`bedfucker`) | 起床专项 | 对床方块碰撞箱做多点 3D DDA 视线遮挡检测，拦截跳过开始包直接完成或隔墙拆床；若开始挖掘时视线通透，允许 `1500 ms` 内正常完成以防中途被挡或击退误判。 |
| 14 | `BadPackets` (`badpackets`) | 协议 | 拦截 `NaN`/超界坐标、超界俯仰角、无权伪造飞行、攻击自身、非法挖掘/放置朝向与越界快捷栏槽位。 |

## 4. 配置、权限与 `/ac` 指令

### 4.1 最小配置示例

完整的 `[anticheat]` 参数与全部 14 项默认阈值见 [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-反作弊设置)。在 `server.toml` 中可以按需覆写单项检测：

```toml
[anticheat]
enabled = true
lag_compensation_ms = 500
max_ping_for_strict_checks_ms = 250
auto_kick_enabled = true

[anticheat.checks.bedfucker]
enabled = true
max_vl = 6.0
setback_vl = 1.0
punish_action = "kick"
```

### 4.2 权限节点

- `a05777mc.anticheat.alerts`：接收实时反作弊警报，可用 `/ac alerts` 随时静音。
- `a05777mc.anticheat.bypass`：跳过反作弊严格检测。
- `a05777mc.anticheat.admin`：使用 `/ac` 管理指令。

### 4.3 管理员指令 `/ac`

`/ac`（别名 `/anticheat`）由 `a05777mc-server` 内置，桥接实现见 [crates/a05777mc-server/src/anticheat_bridge.rs](../../crates/a05777mc-server/src/anticheat_bridge.rs)：

- `/ac status` — 查看总开关、已启用检测数量、延迟补偿窗口、高 Ping 阈值与自动踢出状态。
- `/ac alerts` — 切换当前玩家是否接收实时警报，控制台默认始终记录日志。
- `/ac violations <player>`（别名 `vl`）— 查看指定玩家在各项检测上的当前 VL。
- `/ac exempt <player> [on|off]` — 开启或关闭指定玩家的临时反作弊豁免，省略第三参数默认开启。
- `/ac reset <player>` — 清零指定玩家的全部 VL 与内部计数缓冲。
- `/ac toggle <check>` — 运行期动态开关单项检测，支持 `fly`、`bedfucker` 等配置键。
- `/ac reload` — 重新读取启动配置文件中的 `[anticheat]` 段完成热更新，不影响其他运行期设置。

## 5. 插件豁免与事件钩子

小游戏里常见的火球跳、TNT 弹飞或自定义击退会突破常规移动上限，插件可以通过 `ServerHandle` 提前登记击退向量和豁免时长：

```rust
// 玩家被火球或 TNT 炸飞前，先登记预期击退并给予 20 ticks（1 秒）宽限
ctx.server.anticheat_register_knockback(player_uuid, vx, vy, vz);
ctx.server.anticheat_exempt_ticks(player_uuid, 20);
```

需要对接外部审计日志或自定义封禁系统时，可以订阅两个可取消事件：

- `AnticheatViolationEvent`：记录并推送警报前触发，包含 `uuid`、`username`、`check_name`、`vl`、`max_vl`、`detail`，取消后跳过本次违例。
- `AnticheatPunishEvent`：自动踢出或封禁前触发，包含 `uuid`、`username`、`check_name`、`vl`、`action`，适合接管处罚流程。

```rust
use a05777mc_plugin::{AnticheatPunishEvent, EventPriority};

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
