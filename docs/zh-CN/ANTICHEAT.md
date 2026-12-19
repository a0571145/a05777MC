# 内置反作弊说明（`a05777mc-anticheat` v2）

[English](../ANTICHEAT.md) | **简体中文**

`a05777mc-anticheat`（[crates/a05777mc-anticheat/src/lib.rs](../../crates/a05777mc-anticheat/src/lib.rs)）是全面重写的 **v2 物理预测式内置反作弊引擎**，直接运行在服务端数据包解码与 20 TPS 主循环路径中。进程内集成使其无需外部协议代理即可零拷贝读取 `WorldManager` 区块、玩家状态、下行发包时序与起床战争插件事件。

引擎为 100% 净室（clean-room）`AGPL-3.0-only` Rust 实现，设计理念受 GrimAC（`GPL-3.0-or-later`）与 NoCheatPlus 架构启发，全面以 **1:1 原版 3D 移动预测引擎**、**零堆分配 3D 多碰撞箱碰撞与遮挡**、**跨版本 Transaction Ping-Pong 延迟补偿**、**射线 Reach/Hitbox 与鼠标灵敏度 GCD 瞄准分析**以及 **精确 Tick 级世界与协议完整性校验**取代旧版粗粒度阈值启发式，原生覆盖 Minecraft `1.8.9–26.4.1+`（Protocol `47..=779+`）。

## 1. 核心架构

### 1.1 1:1 原版 3D 移动预测引擎（`prediction.rs` & `aabb.rs`）

[prediction.rs](../../crates/a05777mc-anticheat/src/prediction.rs) 不再依赖近似重力或水平速度上限，而是在每个移动 Tick 对客户端合法输入空间做穷举模拟（`forward/strafe ∈ {-1, 0, +1}`、疾跑、潜行防坠边、跳跃、物品使用 `0.2x` 减速、近战命中 `0.6x` 减速及 `< 0.03` 坐标省略不确定性），并与 [aabb.rs](../../crates/a05777mc-anticheat/src/aabb.rs) 中的精确 3D 扫描碰撞求解（`resolve_entity_collision_versioned`）耦合：

- **全介质与方块物理覆盖（`47..=779+`）：** 平地与空中阻力（`(vy - 0.08) * 0.98F`）、水体（含贴岸上跳与 `1.13+` 疾跑游泳）、岩浆、蜘蛛网、梯子/藤蔓（含 `1.9+` 梯顶开活板门与 `1.14+` 跳跃攀爬）、灵魂沙、冰/浮冰滑动系数、粘液块弹跳、`1.12+` 床弹跳、漂浮、缓降，以及覆盖式（`EntityVelocity`）与叠加式起床战争爆炸（`Explosion 0x27` 火球/TNT）击退。
- **高精度移动与击退抓捕：** 检出 Fly、Glide、Jesus、WaterFly、LadderFastClimb、WebFly、微调 Speed（`+10%`）、OmniSprint、180° AirStrafe、NoSlow、KeepSprint、Step、精确 GroundSpoof/NoFall（覆盖半砖、楼梯与方块边缘），以及基于预测的严格 Velocity/AntiKB（可检出低至 15–20% 的减击退与伪造 Jump-Reset，同时完整兼容合法 Jump-Reset、顶头/侧墙截断与 `0.6x` 命中减速）。

### 1.2 零堆分配 3D 多碰撞箱方块碰撞与遮挡（`collision.rs`）

把异形方块粗略当成 `1×1×1` 整格既会导致楼梯/半砖误报，也会被穿缝绕过。[collision.rs](../../crates/a05777mc-anticheat/src/collision.rs) 在栈内存上完成跨版本精确多碰撞箱建模：

- **单次 `sample_box` 栈缓存：** 每个移动 Tick 仅调用 **1** 次 `BlockLookup::sample_box` 填充栈上 `LocalWorldCache`（`6 × 6 × 6 = 216` 个 `BlockState` 单元），零回退 `get_block` 查询；扫描碰撞结果写入固定栈容量 `BoxList`（`96` 个 AABB），物理热路径 **零堆分配**。
- **精确多盒几何：** 完整建模实心方块、半砖、楼梯（2 盒）、栅栏/圆石墙（邻接连杆与 `1.5` 格高柱体）、木门/铁门、活板门、栅栏门、玻璃板、铁栏杆、箱子、床、地毯、积雪层、炼药锅（5 盒）、漏斗（5 盒）、活塞等。
- **3D 穿墙与射线遮挡：** 同时驱动 3D 多盒穿墙/隧道检测（`check_phase_3d`，含异形方块穿插、非最小轴脱困与 1-RTT 刚放方块宽限）和精确 3D 多盒 DDA 视线遮挡（`segment_blocked_by_3d_boxes`），用于 `KillAura` 穿墙与 `BedFucker`。

### 1.3 跨版本 Transaction Ping-Pong 延迟补偿（`transaction.rs`、`a05777mc-protocol`、`connection.rs`）

客户端上报的 KeepAlive 延迟容易被人为拖延以拉大回溯窗口或规避击退检测。[transaction.rs](../../crates/a05777mc-anticheat/src/transaction.rs) 配合 [a05777mc-protocol](../../crates/a05777mc-protocol/src/multiversion/translator.rs) 中的 `PlayClientbound::TransactionPing` / `PlayServerbound::TransactionPong` 及 [connection.rs](../../crates/a05777mc-server/src/network/connection.rs)，在有序 TCP 流上将服务端状态变更与客户端确认一一锚定：

- **透明跨版本线协议映射：** 在 `1.8.9–1.16.5`（`< 755`）使用严格负数的 `ConfirmTransaction(window_id = 0, action_number < 0, accepted = false)`（ID 范围 `-1..-32000`，避免与背包点击正序号冲突）；在 `1.17–26.4.1+`（`>= 755`）映射为 Play 阶段 `CommonPing` / `CommonPong`。
- **状态包络与不可伪造 RTT：** 为下行击退、爆炸、药水效果、飞行能力、游戏模式、传送及周期性 Ping 标记建立有界 FIFO 队列（每玩家上限 `MAX_PENDING_TX = 256`）。收到 Pong `#N` 即证明客户端已处理 `#N` 之前的全部状态包，同时计算出 EWMA 平滑的真实 Transaction RTT（延迟补偿上限封顶 `600 ms`）。
- **协议篡改拦截：** 检出 `TransactionSpoof`（未知/重复 ID 或原版 TCP 客户端不可能出现的乱序 Pong）以及 `PingSpoof`（KeepAlive Ping 持续远高于真实 Transaction RTT）。

### 1.4 战斗与瞄准分析（`checks_combat.rs`）

[checks_combat.rs](../../crates/a05777mc-anticheat/src/checks_combat.rs) 将基于 Transaction RTT 的紧致延迟补偿与几何射线、鼠标量化数学及点击流熵分析结合：

- **Transaction-RTT 射线 Reach 与 Hitbox：** 基于 `1000 ms` 位置环形历史构建紧致回溯窗口 `(attacker_rtt + victim_rtt / 2 + 150).min(lag_compensation_ms)`，为静止后刚移动的目标保留单条有界 `prev_before` 样本并做子步插值。启用事务同步时生存近战最近点上限收紧至 `3.05` 格（创造 `5.25` 格；原版 `+0.10` / `+0.13` 碰撞箱扩展；明显超距首刀即取消），并结合精确视线-AABB 相交检测 `Hitbox` 扩大（附带 1-Tick 后置转头回退豁免）。
- **鼠标灵敏度 GCD 与匀速自瞄：** 在活跃战斗窗口内对俯仰角变化量执行浮点欧几里得 GCD 校验，对照原版鼠标量化公式（`f³ × 1.2`，吸收 `f32` 舍入误差并捕获 `< 0.005` 的非鼠标合成转角），同步检测恒定角速度线性自瞄。
- **KillAura 组合判定：** 集成收紧的 `65°` 3D FOV 视锥、跨 Tick 瞬转锁头、免疫 Ping 伪造的客户端 Tick 级 `MultiAura`、精确 3D 多盒 DDA 墙体遮挡（门、半砖、楼梯、箱子、玻璃、墙体）以及 `NoSwing` 未挥手校验。
- **三层客户端 Tick 与香农熵 AutoClicker：** 结合客户端 Tick CPS（`> 22`）与墙钟 CPS（`> 26`）上限、亚毫秒零方差连点检测（`std_dev < 1.5 ms`），以及香农熵恒定间隔检测（连续 `>= 28` 次点击中 `entropy < 0.15 bits` 或 `>= 95%` 间隔相同且 `H < 0.25`）——可精准检出 10/20 CPS 恒定 Tick 宏与 `50 ms` 整数倍绕过，同时对 16–20 CPS 人类合法蝴蝶点保持零误报。

### 1.5 世界交互与协议完整性（`checks_world.rs` & `checks_protocol.rs`）

- **Scaffold（`checks_world.rs`）：** 校验光标命中向量边界与放置面平面、直接参考方块 `AirPlace`（含 1-RTT 破坏与取消放置宽限）、`5.25` 生存 / `6.5` 创造面 AABB 距离，以及 `Aabb::ray_hit_face` + 视线夹角 + 面向侧校验（附带 `150 ms` 甩头宽限与 1-Tick 后置转头回退，兼容 Ninja/Telly/Breezily 合法搭路）。
- **精确 Tick 级 FastBreak 与 Nuker（`checks_world.rs`）：** 按原版 `expected_break_ticks` 精确核算挖掘 Tick，严格施加滞空 `0.2x` 与水下 `0.2x` 挖掘减速、工具材质、剪刀、效率、急迫及 `START` 快照挖掘疲劳（防止起床战争中途踩陷阱误报）；双轨比对客户端 Tick 与墙钟耗时，拦截 `No-START` 挖掘与同 Tick/`50 ms` `Nuker` 爆发，且 `dig_status::CANCEL` 路径保持零 `get_block` 调用。
- **3D 遮挡与朝向 BedFucker（`checks_world.rs`）：** 对床碰撞箱 47 个采样点执行 3D 多盒射线遮挡检测（若全部候选眼位位于实心 3D 盒内则闭环判遮挡），对裸露床校验视线朝向（`dot > -0.15`），并在 `START -> FINISH` 连续性上兼顾防守方中途补羊毛封缝不误判，同时拦截 `START` 后走到既有实墙后方 `> 1.5` 格的隔墙续挖绕过。
- **精确 `50.0 ms` Timer 与 Blink（`checks_protocol.rs`）：** 采用精确 `50.0 ms` 原版客户端 Tick 平衡桶（范围 `[-350, +500] ms`，达 `+220 ms` 触发并扣除 `140 ms`）与有界 GC 冻结信用（上限 `2500 ms`、存活 `2500 ms`），彻底封堵 `46.5 ms`（`1.075x`）永久加速与长时 Blink 攒桶；内置 `1.17+` 右键重复 `PosRot` 过滤及 Blink 洪峰检测（未停顿状态下 `100 ms` 内 `>= 25` 包，或爆发超额 `> 2500 ms`）。
- **协议 BadPackets（`checks_protocol.rs`）：** 拦截 `NaN`/`Inf`/超界坐标、异常 `yaw`/`pitch`（`±90.001°`）、越界与重复快捷栏槽位（`DuplicateSlot`）、无权生存飞行能力包、攻击自身、跨版本挖掘状态/朝向（支持 `1.21.11+` `dig_status::STAB = 7`）、放置面与光标越界、`ClickWindow` 越界与 `InventoryMove`、`1.8.9–1.20.4` `PostPacket` 发包时序、`NoSlow-SprintUse` 以及 `TransactionSpoof` / `PingSpoof`。

## 2. 跨版本适配、自愈回拉与处罚阶梯

由于 `1.8.9` 至 `26.4.1+` 客户端同场竞技，引擎精细建模各版本差异：`1.8.9`（`0.005`）与 `1.9+`（`0.003`）速度归零阈值、`1.11+` 潜行防坠边、`1.12+` 床弹跳、`1.13+` 水下疾跑游泳与游泳高度、`1.14+` `1.5` 格下蹲高度与跳跃爬梯、`1.17+` 右键重复 `PosRot` 过滤、`1.20.5+` 发包顺序变化（豁免 `PostPacket`）、`1.21.11+` `dig_status::STAB` 以及 `26.3+` 带坐标传送确认。

药水切换采用 RTT 感知宽限尾（正面效果过期短暂保留，负面效果等待抵达客户端后再收紧）。当 `Fly`、`NoFall`、`Phase` 或 `Step` 触发回拉时，[anticheat_bridge.rs](../../crates/a05777mc-server/src/anticheat_bridge.rs) 会自动向客户端重同步违例点周围 `3 × 3 × 3` 方块以自愈幽灵方块错位，且仅在回拉至服务端确认的实心地面时才重置累计摔落距离。

每位玩家在每项检测上均有独立的违例分 VL。主循环每隔 `vl_decay_interval_secs`（默认 30 秒）自动扣除 `vl_decay_amount`（默认 `1.0`），触发违例后按阈值逐级处置：

| VL 区间 | 响应动作 |
| :--- | :--- |
| `vl < setback_vl` | 仅返回 `Alert`，向已订阅警报的管理员推送提示，不打断玩家操作。 |
| `setback_vl <= vl < max_vl` | 移动类检测（配置为 `"setback"`、`"kick"` 或 `"ban"` 时）将玩家拉回最近安全地面；非移动类检测取消本次攻击、挖掘或放置。 |
| `vl >= max_vl` | 按 `punish_action` 处置：`"ban"` 执行封禁，`"kick"` 在开启 `auto_kick_enabled` 时自动踢出，其余配置继续按 `"setback"`、`"cancel"` 或 `"alert"` 处理。 |

管理员警报与 `/ac` 提示会根据 `ServerConfig.language` 自动切换中英文：底层通过 `CheckType::localized_name` 和 `CheckViolation::format_staff_alert_localized` 输出，中文模式前缀为 `[反作弊]`，英文模式为 `[AntiCheat]`；而面向被踢出或封禁玩家的断开提示与反作弊封禁理由统一仅显示通用原因（`疑似作弊` / `Suspected cheating`），不向玩家泄露具体检测项名称、VL 或技术细节，服务端控制台日志与管理员告警仍保留完整诊断信息。

## 3. 适用范围与设计边界

`a05777mc-anticheat` v2 面向 **1.8.9 起床战争与多版本（`1.8.9–26.4.1+`）竞技小游戏** 专项打磨：

- **非 1.8.9 生存机制不在覆盖范围内：** 鞘翅滑翔与烟花加速、激流三叉戟、风弹、船/马/矿车等载具物理及完整原版生存生物 AI 属于起床战争之外的玩法，刻意未纳入预测器范围。
- **高延迟回退与防伪造：** 当客户端尚未建立有效事务同步或超过 `max_ping_for_strict_checks_ms`（默认 `250 ms`）时，部分对网络抖动敏感的传统回退项会适当放宽以保障高 Ping 合法玩家体验；而依托事务同步与客户端 Tick 的检测（`Reach`、`MultiAura`、`AutoClicker` 香农熵、`Timer`、`TransactionSpoof`、`PingSpoof`）不受 KeepAlive Ping 伪造影响。
- **务实的安全定位：** 任何纯服务端反作弊都不可能保证对所有未知定制绕过 100% 免疫；高强度公开服建议结合管理员实时警报与 `AnticheatViolationEvent` / `AnticheatPunishEvent` 审计机制共同运营。

## 4. 全部 14 项检测说明（`CheckType`）

每项检测的默认 `setback_vl`、`max_vl` 和 `punish_action` 统一维护在 [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-反作弊设置)：

| 编号 | 检测项 (`config_key`) | 类别 | 判定核心与覆盖范围 |
| :---: | :--- | :--- | :--- |
| 1 | `Fly` (`fly`) | 移动 | 1:1 3D 垂直移动预测，完整模拟重力、水/岩浆/蜘蛛网/梯子/藤蔓/粘液块/床弹跳/漂浮/缓降与叠加爆炸击退；检出 Fly、Glide、Jesus、WaterFly、LadderFastClimb、WebFly。 |
| 2 | `Speed` (`speed`) | 移动 | 1:1 穷举输入空间水平预测（方向输入、疾跑、潜行、物品使用、命中减速、冰/灵魂沙摩擦、`< 0.03` 不确定性）及 `NoSlow-SprintUse` 协议校验；检出 `+10%` 微调加速、OmniSprint、180° AirStrafe、NoSlow、KeepSprint。 |
| 3 | `NoFall` (`nofall`) | 移动 | 精确 3D 多盒 `GroundSpoof` 校验，对照真实扫描碰撞支撑核验客户端 `on_ground` 声明，覆盖整块、半砖、楼梯、方块边缘、弹跳块与刚放方块宽限。 |
| 4 | `Phase` (`phase`) | 移动 | 零堆分配 3D 多盒穿透与扫描穿墙检测（`check_phase_3d`），覆盖实心块及门、活板门、栅栏、墙体、玻璃板、铁栏杆、箱子、楼梯、半砖、床、炼药锅、漏斗等异形方块，含非最小轴脱困与 1-RTT 宽限。 |
| 5 | `Timer` (`timer`) | 时序 | 精确 `50.0 ms` 有界平衡桶（`[-350, +500] ms`，`+220 ms` 触发）配合有界 GC 停顿信用、`1.17+` 右键重复 `PosRot` 过滤及 Blink 洪峰/超额爆发检测（`100 ms` 内 `>= 25` 包或超额 `> 2500 ms`）。 |
| 6 | `Step` (`step`) | 移动 | 通过 `step_height = 0.6` 精确 3D 多盒扫描碰撞核对单 Tick 与跨 Tick 异常抬升，区分真实楼梯、半砖、床、跳跃提升、梯子、液体、弹跳与击退。 |
| 7 | `Velocity` (`velocity`) | 击退 | 结合事务包络对 `EntityVelocity` 与叠加式爆炸（`Explosion 0x27`）做预测级校验，可捕获 0% 反击退、15–20% 微调减击退与伪造 Jump-Reset，兼容合法 Jump-Reset、顶头/撞墙与 `0.6x` 命中减速。 |
| 8 | `Reach` (`reach`) | 战斗 | 基于 Transaction RTT 紧致回溯的最近点距离检测（事务活跃时生存上限 `3.05` 格，创造 `5.25` 格，`+0.10`/`+0.13` 扩展，明显超距首刀即取消）+ 精确视线-AABB `Hitbox` 扩大检测（含 1-Tick 后置转头回退）。 |
| 9 | `KillAura` (`killaura`) | 战斗 | 组合原版鼠标灵敏度 GCD（`f³ × 1.2`）与恒定线性自瞄分析、收紧 `65°` 3D FOV、瞬转锁头、免疫 Ping 伪造的客户端 Tick `MultiAura`、3D 多盒 DDA 穿墙检测及 `NoSwing`。 |
| 10 | `AutoClicker` (`autoclicker`) | 战斗 | 三层检测：客户端 Tick（`> 22`）与墙钟（`> 26`）CPS 上限、亚毫秒零方差检测（`std_dev < 1.5 ms`）、香农熵恒定 Tick 宏检测（`>= 28` 次点击，免疫 Ping 伪造与 `50 ms` 整数倍绕过，人类蝴蝶点 0 误报）。 |
| 11 | `Scaffold` (`scaffold`) | 建造 | 校验光标命中向量与面平面、直接参考方块 `AirPlace`、`5.25` 生存 / `6.5` 创造面 AABB 距离，以及 `Aabb::ray_hit_face` + 视线夹角 + 面向侧校验（含 `150 ms` 甩头宽限与 1-Tick 后置转头回退）。 |
| 12 | `FastBreak` (`fastbreak`) | 挖掘 | 原版 Tick 级 `expected_break_ticks`（含 `0.2x` 滞空与 `0.2x` 水下惩罚、工具材质、剪刀、效率、急迫、`START` 快照挖掘疲劳）、客户端 Tick/墙钟双轨比对、`No-START` 与 `Nuker` 爆发检测。 |
| 13 | `BedFucker` (`bedfucker`) | 起床专项 | 47 个床采样点 3D 多盒射线遮挡检测（眼位全部在实心盒内闭环拦截）、裸露床朝向校验（`dot > -0.15`），以及阻断 `> 1.5` 格绕墙续挖、同时宽容中途补羊毛封缝的 `START -> FINISH` 连续性判定。 |
| 14 | `BadPackets` (`badpackets`) | 协议 | 拦截 `NaN`/`Inf`/超界坐标、非法 `yaw`/`pitch`（`±90.001°`）、越界与重复快捷栏槽位、无权生存飞行、自残攻击、非法挖掘状态/面（放行 `1.21.11+` `dig_status::STAB = 7`）、非法放置面/光标、`ClickWindow` 越界与 `InventoryMove`、`1.8.9–1.20.4` `PostPacket`、`TransactionSpoof` 与 `PingSpoof`。 |

## 5. 配置、权限与 `/ac` 指令

### 5.1 最小配置示例

完整的 `[anticheat]` 参数与全部 14 项默认阈值见 [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-反作弊设置)。在 `server.toml` 中可以按需覆写单项检测：

```toml
[anticheat]
enabled = true
alert_permission = "a05777mc.anticheat.alerts"
bypass_permission = "a05777mc.anticheat.bypass"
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

### 5.2 权限节点

- `a05777mc.anticheat.alerts`：接收实时反作弊警报，可用 `/ac alerts` 随时静音。
- `a05777mc.anticheat.bypass`：跳过反作弊严格检测。
- `a05777mc.anticheat.admin`：使用 `/ac` 管理指令。

### 5.3 管理员指令 `/ac`

`/ac`（别名 `/anticheat`）由 `a05777mc-server` 内置，桥接实现见 [crates/a05777mc-server/src/anticheat_bridge.rs](../../crates/a05777mc-server/src/anticheat_bridge.rs)：

- `/ac status` — 查看总开关、已启用检测数量、延迟补偿窗口、高 Ping 阈值与自动踢出状态。
- `/ac alerts` — 切换当前玩家是否接收实时警报，控制台默认始终记录日志。
- `/ac violations <player>`（别名 `vl`）— 查看指定玩家在各项检测上的当前 VL。
- `/ac exempt <player> [on|off]` — 开启或关闭指定玩家的临时反作弊豁免，省略第三参数默认开启。
- `/ac reset <player>` — 清零指定玩家的全部 VL 与内部计数缓冲。
- `/ac toggle <check>` — 运行期动态开关单项检测，支持 `fly`、`bedfucker` 等配置键。
- `/ac reload` — 重新读取启动配置文件中的 `[anticheat]` 段完成热更新，不影响其他运行期设置。

## 6. 插件豁免与事件钩子

小游戏里常见的火球跳、TNT 弹飞或自定义击退会突破常规移动上限，插件可以通过 `ServerHandle` 提前登记击退向量和豁免时长：

```rust
// 玩家被火球或 TNT 炸飞前，先登记预期击退并给予 20 ticks（1 秒）宽限
ctx.server.anticheat_register_knockback(player_uuid, vx, vy, vz);
ctx.server.anticheat_exempt_ticks(player_uuid, 20);
```

需要对接外部审计日志或自定义封禁系统时，可以订阅两个可取消事件：

- `AnticheatViolationEvent`：记录并推送警报前触发，包含 `uuid`、`username`、`check_name`、`vl`、`max_vl`、`detail`，取消后会退回本次增加的 VL、跳过违例并撤销待执行的回拉。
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

## 7. 许可证合规说明

`a05777mc-anticheat` 为 **100% 净室（clean-room）Rust 原创实现**，统一采用 **GNU Affero General Public License v3.0（`AGPL-3.0-only`）** 开源（详见 [LICENSE](../../LICENSE)）。其整体架构受公开可观测的原版 Minecraft 客户端物理机制及与 GPLv3 兼容的开源反作弊设计理念启发——包括 [GrimAC](https://github.com/GrimAnticheat/Grim)（`GPL-3.0-or-later`，依据 GPLv3 第 13 条与 `AGPL-3.0` 兼容）与 NoCheatPlus——未复制或转译任何闭源、专有或与许可证不兼容的代码。
