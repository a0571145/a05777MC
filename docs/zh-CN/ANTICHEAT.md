# 内置反作弊说明（`a05777mc-anticheat` v2）

[English](../ANTICHEAT.md) | **简体中文**

`a05777mc-anticheat`（[crates/a05777mc-anticheat/src/lib.rs](../../crates/a05777mc-anticheat/src/lib.rs)）是**物理预测式进程内反作弊引擎**，直接运行在服务端数据包解码与 20 TPS 主循环路径中。进程内集成使其无需外部协议代理即可零拷贝读取 `WorldManager` 区块、玩家状态、下行发包时序与起床战争插件事件。

引擎为 100% 净室（clean-room）`AGPL-3.0-only` Rust 实现，设计理念受 GrimAC（`GPL-3.0-or-later`）与 NoCheatPlus 架构启发，结合 **1:1 原版 3D 移动预测引擎（双分支三角查表）**、**零堆分配 3D 多碰撞箱碰撞与射线遮挡**、**20Hz 战斗态事务追踪实体历史与 FairReach**、**多层 Aim / 本地纯 Rust 轻量 ML 分类与统计学 AutoClicker 分析**以及 **精确 Tick 级世界与协议完整性校验**，原生覆盖 Minecraft `1.8.9–26.4.1+`（Protocol `47..=779+`）。

## 1. 核心架构

### 1.1 1:1 原版 3D 移动预测引擎（`prediction.rs` & `aabb.rs`）

[prediction.rs](../../crates/a05777mc-anticheat/src/prediction.rs) 在每个移动 Tick 对客户端合法输入空间做穷举模拟（`forward/strafe ∈ {-1, 0, +1}`、疾跑、潜行防坠边、跳跃、物品使用 `0.2x` 减速、近战命中 `0.6x` 减速及 `< 0.03` 坐标省略径向不确定性），并与 [aabb.rs](../../crates/a05777mc-anticheat/src/aabb.rs) 中的精确 3D 扫描碰撞求解（`resolve_entity_collision_versioned`）耦合：

- **双分支三角函数 LUT 精度：** 每 Tick 同时评估 **Vanilla 65536 LUT**（`MathHelper`）与 **OptiFine FastMath 4096 LUT** 双分支，将残差容差收紧至 `BASE_RESIDUAL_TOL = 0.003`、`KB_RESIDUAL_TOL = 0.005`、`PRED_OFFSET_TRIGGER = 0.06`，在兼容 FastMath 客户端的同时封堵微量加速与偏移。
- **全介质与方块物理覆盖（`47..=779+`）：** 平地与空中阻力（`(vy - 0.08) * 0.98F`）、水体（含贴岸上跳与 `1.13+` 疾跑游泳）、岩浆、蜘蛛网、梯子/藤蔓（含 `1.9+` 梯顶开活板门与 `1.14+` 跳跃攀爬）、灵魂沙、冰/浮冰滑动系数、粘液块弹跳、`1.12+` 床弹跳、漂浮、缓降，以及覆盖式（`EntityVelocity`）与叠加式起床战争爆炸（`Explosion 0x27` 火球/TNT）击退。
- **移动、Velocity 与 KeepSprint 判定：**
  - **常规移动：** 检出 Fly、Glide、Jesus、WaterFly、LadderFastClimb、WebFly、微量 Speed/Strafe、OmniSprint、180° AirStrafe、NoSlow、Step 以及精确 GroundSpoof/NoFall（覆盖半砖、楼梯与方块边缘）。
  - **Velocity：** 基于事务包络预测与活跃的 `velocity_pred_buffer` 捕获 `88%–98%` 微量反击退、0% 反击退与伪造 Jump-Reset，严格执行 `1.8.9` 疾跑/击退附魔 `0.6x` 命中减速规则（无击退附魔时不放行白嫖 `0.36x` 同 Tick 双攻减速），兼容合法 Jump-Reset 与顶头/撞墙截断。默认动作 `"kick"`（`setback_vl = 5.0`，`max_vl = 15.0`）。
  - **KeepSprint：** 在速度药水与受击后战斗期间持续生效，仅排除击退实际落地的那一 Tick。

### 1.2 零堆分配 3D 多碰撞箱方块碰撞与遮挡（`collision.rs`）

把异形方块粗略当成 `1×1×1` 整格既会导致楼梯/半砖误报，也会被穿缝绕过。[collision.rs](../../crates/a05777mc-anticheat/src/collision.rs) 在栈内存上完成跨版本精确多碰撞箱建模：

- **单次 `sample_box` 栈缓存：**
  - 移动预测每个 Tick 仅调用 **1** 次 `BlockLookup::sample_box` 填充栈上 `LocalWorldCache`（`6 × 6 × 6 = 216` 个 `BlockState` 单元），零回退 `get_block` 查询；扫描碰撞结果写入固定栈容量 `BoxList`（`96` 个 AABB），物理热路径 **零堆分配**。
  - 3D 遮挡射线检测（`WallHit`、`BedFucker` 及起床战争床周防御层遮挡）将区块体采样至栈上 `RaycastWorldCache`（`1536` 个单元），执行零堆分配多盒 DDA 射线遍历，避免高频攻击或挖床触发逐射线区块锁争用。
- **精确多盒几何：** 完整建模实心方块、半砖、楼梯（2 盒）、栅栏/圆石墙（邻接连杆与 `1.5` 格高柱体）、木门/铁门、活板门、栅栏门、梯子、玻璃板、铁栏杆、箱子、床、地毯、积雪层、炼药锅（5 盒）、漏斗（5 盒）、活塞等。
- **3D 穿墙与射线遮挡：** 同时驱动 3D 多盒穿墙/隧道检测（`check_phase_3d`，含异形方块穿插、非最小轴脱困与 1-RTT 刚放方块宽限）和精确 3D 多盒 DDA 视线遮挡（`segment_blocked_by_3d_boxes`）。

### 1.3 跨版本 Transaction Ping-Pong 与实体同步（`transaction.rs`、`a05777mc-protocol`、`connection.rs`）

客户端上报的 KeepAlive 延迟容易被人为拖延以拉大回溯窗口或规避击退检测。[transaction.rs](../../crates/a05777mc-anticheat/src/transaction.rs) 配合 [a05777mc-protocol](../../crates/a05777mc-protocol/src/multiversion/translator.rs) 中的 `PlayClientbound::TransactionPing` / `PlayServerbound::TransactionPong` 及 [connection.rs](../../crates/a05777mc-server/src/network/connection.rs)，在有序 TCP 流上将服务端状态变更与客户端确认一一锚定：

- **透明跨版本线协议映射：** 在 `1.8.9–1.16.5`（`< 755`）使用严格负数的 `ConfirmTransaction(window_id = 0, action_number < 0, accepted = false)`（ID 范围 `-1..-32000`，避免与背包点击正序号冲突），并校验入站 `accepted` 布尔位；在 `1.17–26.4.1+`（`>= 755`）映射为 Play 阶段 `CommonPing` / `CommonPong`。
- **有界 FIFO 队列与 20Hz 战斗状态包络：** 为下行击退、爆炸、药水效果、飞行能力、游戏模式、传送、周期性 Ping 标记以及 **20Hz 战斗态 `EntityPosBatch`** 实体坐标批次建立有界 FIFO 队列（每玩家上限 `MAX_PENDING_TX = 1024`，并保留 `512` 条已淘汰 ID 历史，防止突发卡顿后的迟到 Pong 误报）。收到 Pong `#N` 即证明客户端已处理 `#N` 之前的全部状态包，同时计算出 EWMA 平滑的真实 Transaction RTT（延迟补偿上限封顶 `600 ms`）。
- **协议篡改与分层 `TransactionFreeze` 拦截：** 检出 `TransactionSpoof`（未知/重复 ID、乱序 Pong 及 `1.8.9–1.16.5` 异常 `accepted` 位）与 `PingSpoof`（KeepAlive Ping 持续远高于真实 Transaction RTT）。事务长时间无应答采用四层分级处置：
  - **`1.5 s`**：触发 **FairReach** 夹紧，压制 Backtrack / FakeLag 回溯套利。
  - **`3 s`**：活跃战斗/移动期发出软告警。
  - **`8 s`**：活跃期触发硬冻结违例（兼容下游 TCP RTO 重传窗口）。
  - **`18 s`**：空闲兜底超时。

### 1.4 战斗、瞄准与连点分析（`checks_combat.rs`）

[checks_combat.rs](../../crates/a05777mc-anticheat/src/checks_combat.rs) 将基于事务同步的实体历史追踪与几何射线、量化残差数学、本地 ML 推理及点击流分布统计结合：

- **事务追踪 Reach、Hitbox 与 FairReach：**
  - **主路径（活跃事务实体追踪）：** 采用 **20Hz 战斗态事务追踪实体历史**（`EntityPosBatch` `1/32` 定点量化 + `EntityOtherPlayerMP` 3-tick 线性插值）并结合 **FairReach** 反 Backtrack 夹紧，将生存近战上限收紧至 **`3.01` 格**（创造 `5.25` 格；明显超距首刀即取消）。
  - **回退路径（未追踪实体 / 未启用事务追踪）：** 基于 `1000 ms` 位置环形历史构建有界回溯窗口 `(attacker_rtt + victim_rtt / 2 + 200).min(lag_compensation_ms)`（默认 `lag_compensation_ms = 500`），保留单条有界 `prev_before` 样本。生存模式近战上限采用三级阶梯：**`3.01` 格**（活跃事务实体追踪）、**`3.05` 格**（事务活跃但目标实体未入追踪表时的回退路径）、**`3.18 + ping_margin` 格（封顶 `3.30`）**（事务未活跃时）。
  - **跨版本碰撞箱扩展：** `1.8.9` 或未启用事务追踪时为 `0.10`（含 `+0.03` 坐标省略不确定性 → `0.13`）；`1.9+` 且启用事务追踪时收紧至 `0.02`（`+0.03` → `0.05`）。同时执行精确视线-AABB `Hitbox` 扩大检测（附带 1-Tick 后置转头回退豁免）。
- **Aim、KillAura 与本地纯 Rust ML 分类器：**
  - **双轴直接量化残差 `Aim-GCD`：** 在 **Pitch 与 Yaw 双轴** 直接执行鼠标灵敏度量化残差拟合（`Q ∈ [0.008, 1.2]`），吸收 `f32` 舍入误差并检出非鼠标合成转角。
  - **完整 KillAura / Aim 子检测：** `Aim-GCD`、`Aim-Constant`、`Aim-Lock`、`Aim-Track`、`Aim-Reversal`、`Aim-SnapStop`、`SilentSnapBack`、`SilentExitSnap`、`SilentVReturn`、`SilentStrafe`、`FOV`（收紧 `65°` 3D 视锥，含 1-Tick 后置转头回退）、`MultiAura`（免疫 Ping 伪造的客户端 Tick 多目标攻击）、`SwitchAura`（跨目标高速切换）、`AutoBlock`（三层 1–2 Tick 节律与物品使用攻击状态机）、`InvAttack`（开容器攻击，含 RTT + 200 ms 宽限）、`WallHit`（栈上 `RaycastWorldCache` 3D 多盒 DDA 遮挡）以及 `NoSwing`。
  - **32-Tick 攻击中心纯 Rust 本地 ML 瞄准分类器：** 在服务端进程内以零外部依赖运行纯 Rust 轻量模型推理，对 32-Tick 攻击中心战斗旋转窗口分类，检出带 GCD Fix 的 AimAssist 与 KillAura。
- **多层统计学与香农熵 AutoClicker：**
  - 结合客户端 Tick CPS（`> 22`）与墙钟 CPS（`> 26`）上限、亚毫秒零方差 / 去离群值连点检测（`std_dev < 1.5 ms`），以及香农熵恒定间隔检测（连续 `>= 28` 次点击中 `entropy < 0.15 bits` 或 `>= 95%` 间隔相同）。
  - 集成 **50/100 击长窗口统计学分布检测**——**峰度（Kurtosis）**、**偏度（Skewness）**、**离群值（Outliers）**、**重复比例（Duplicate ratio）** 与 **双击组内间距（DoubleClick）**——在拦截带随机抖动的连点器的同时，对人类蝴蝶点保持零误报。
  - 内置 **右键（RMB）搭桥连点检测**，显式排除原版长按 4-Tick 自动重复放置。

### 1.5 世界交互与协议完整性（`checks_world.rs` & `checks_protocol.rs`）

- **Scaffold 与建造（`checks_world.rs`）：** 校验光标命中向量边界与放置面平面（兼容 `1.11+` 潜影盒最高 `1.5` 格 Cursor Y）、直接参考方块 `AirPlace`（采用事务 RTT `effective_ping_ms` 宽限）、`5.25` 生存 / `6.5` 创造面 AABB 距离，以及 `Aabb::ray_hit_face` + 视线夹角 + 面向侧校验（附带 `150 ms` 甩头宽限与 1-Tick 后置转头回退，兼容 Ninja/Telly/Breezily 合法搭路）；同步覆盖 **`FastPlace`**、**`Tower`** 与 **`SafeWalk` / `Eagle`** 边缘潜行时序检测。
- **自适应分级 Tick 级 `FastBreak` 与 `Nuker`（`checks_world.rs`）：** 按原版 `expected_break_ticks` 精确核算挖掘 Tick（严格施加滞空 `0.2x` 与水下 `0.2x` 惩罚、工具材质、剪刀、效率、急迫及 `START` 快照挖掘疲劳，防止起床战争中途踩陷阱误报），采用 **自适应分级比例阈值（`0.82 / 0.88 / 0.92`）** 与事务 RTT `effective_ping_ms`；双轨比对客户端 Tick 与墙钟耗时，拦截 `No-START` 挖掘与同 Tick/`50 ms` `Nuker` 爆发，且 `dig_status::CANCEL` 路径保持零 `get_block` 调用。
- **3D 遮挡 `BedFucker` 与床周防御层保护（`checks_world.rs`）：** 依托栈上 `RaycastWorldCache`（`1536` 单元）对床碰撞箱 47 个采样点执行 3D 多盒射线遮挡检测（若全部候选眼位位于实心 3D 盒内则闭环判遮挡），并将遮挡检测扩展至 **起床战争床周 1–2 格防御方块壳层**；对裸露床校验视线朝向（`dot > -0.15`），并在 `START -> FINISH` 连续性上兼容防守方中途补羊毛封缝，同时拦截 `START` 后走到既有实墙后方 `> 1.5` 格的隔墙续挖绕过。
- **精确 `50.0 ms` `Timer` 与 `Blink`（`checks_protocol.rs`）：** 采用精确 `50.0 ms` 原版客户端 Tick 平衡桶（范围 `[-350, +500] ms`，达 `+220 ms` 触发并扣除 `140 ms`）与分场景有界停顿信用（**空闲 `1900 ms` / 活跃战斗与搭桥 `900 ms`**，存活 TTL **`3000 ms`**）；内置 `1.17+` 右键重复 `PosRot` 过滤及 Blink 突发检测（未停顿 `100 ms` 内 `>= 25` 包、停顿信用内 **`55` 个移动包 / 活跃期 `28` 包**，或 **`3000 ms`** 瞬时超额爆发）。
- **协议 `BadPackets`、`NoSlow` 与数据包隐私（`checks_protocol.rs`、`connection.rs`）：**
  - 拦截 `NaN`/`Inf`/超界坐标、异常 `yaw`/`pitch`（`±90.001°`）、越界与重复快捷栏槽位（`DuplicateSlot`）、无权生存飞行能力包、攻击自身、跨版本挖掘状态/朝向（支持 `1.21.11+` `dig_status::STAB = 7`）、放置面与 `1.11+` 潜影盒 Cursor Y（`<= 1.5`）、`ClickWindow` 越界与 `InventoryMove`。
  - 协议级 **`NoSlow`** 检测：`NoSlow-SprintUse` 与 1–2 Tick `NoSlow-PacketCycle` 仅在 `< 1.14` 与 `1.21.4` 启用（遵循 Mojang `MC-152728` 与 `25w04a` 回调，在 `1.14–1.21.3` 与 `1.21.5+` 豁免），而移动预测 `0.2x` 使用物品减速与 `NoSlow-SprintStart` 覆盖全版本。
  - 全局在 `< 1.20.5`（`< 766`）覆盖 **8 类 `PostPacket` 发包顺序校验**并按包细分作用域：`Animation`、`UseEntity`、`HeldItemChange`、`EntityAction` 及 `PlayerDigging`（仅状态 `0..=2`）覆盖 `< 1.20.5`；`PlayerBlockPlacement` 与 `UseEntity(Interact)` 覆盖 `< 1.17`；`ClickWindow` 覆盖 `< 1.13`（且豁免静止状态下服务端容器 GUI 点击）。
  - 校验 `1.8.9–1.16.5` `ConfirmTransaction` `accepted` 位、`TransactionSpoof`、`PingSpoof` 与四层 `TransactionFreeze`。
  - 提供可选 **`hide_enemy_health_and_enchants`**（默认 `false`）：开启后对敌对玩家的下行实体元数据（存活生命值伪装为 `20.0`、吸收盾为 `0.0`）与装备（耐久归 `0`、堆叠数归 `1`、具体附魔等级替换为纯发光附魔效果）做防透视伪装，同时保留自身、队友、生物与队伍皮革护甲染色。

## 2. 跨版本语义、并发热路径、自愈回拉与处罚阶梯

由于 `1.8.9` 至 `26.4.1+` 客户端同场竞技，引擎精细建模各版本差异：`1.8.9`（`0.005`）与 `1.9+`（`0.003`）速度归零阈值、`1.8.9`（`0.10`）与 `1.9+` 活跃事务（`0.02`）攻击碰撞箱扩展、`1.11+` 潜行防坠边与潜影盒 `1.5` 格 Cursor Y、`1.12+` 床弹跳、`1.13+` 水下疾跑游泳、游泳高度与 `ClickWindow` `PostPacket` 豁免、`1.14+` `1.5` 格下蹲高度、跳跃爬梯与 `MC-152728` / `25w04a` `NoSlow` 分版本门控（`NoSlow-SprintUse` / `NoSlow-PacketCycle` 仅在 `< 1.14` 与 `1.21.4` 启用）、`1.17+` 右键重复 `PosRot`（豁免 `PlayerBlockPlacement` / `UseEntity(Interact)` `PostPacket`）与 `CommonPing`、`1.20.5+` 发包顺序变化（全局豁免 `PostPacket`）、`1.21.11+` `dig_status::STAB` 以及 `26.3+` 带坐标传送确认。

热路径面向高并发低抖动设计：

- **按玩家懒衰减（Lazy VL Decay）：** 在玩家活跃事件上按时间差惰性结算 VL 衰减，避免主循环每 Tick 遍历并加锁全服在线玩家。
- **无锁 TLS 配置缓存：** 发包热路径通过线程本地（TLS）缓存读取编译后的 `[anticheat]` 配置快照，消除逐包抢占全局 `RwLock` 的锁争用。
- **零克隆残差重跑：** 移动残差复算仅保存最小物理状态快照，避免深拷贝完整 `PlayerCheckData`。

药水切换采用 RTT 感知宽限尾（正面效果过期短暂保留，负面效果等待抵达客户端后再收紧）。当 `Fly`、`NoFall`、`Phase` 或 `Step` 触发回拉时，[anticheat_bridge.rs](../../crates/a05777mc-server/src/anticheat_bridge.rs) 会自动向客户端重同步违例点周围 `3 × 3 × 3` 方块以自愈幽灵方块错位，且仅在回拉至服务端确认的实心地面时才重置累计摔落距离。

每位玩家在每项检测上均有独立的违例分 VL。每隔 `vl_decay_interval_secs`（默认 `15` 秒），惰性衰减自动扣除 `vl_decay_amount`（默认 `1.5`），触发违例后按阈值逐级处置：

| VL 区间 | 响应动作 |
| :--- | :--- |
| `vl < setback_vl` | 仅返回 `Alert`，向已订阅警报的管理员推送提示，不打断玩家操作。 |
| `setback_vl <= vl < max_vl` | 移动类检测（配置为 `"setback"`、`"kick"` 或 `"ban"` 时）将玩家拉回最近安全地面；非移动类检测取消本次攻击、挖掘或放置。 |
| `vl >= max_vl` | 按 `punish_action` 处置：`"ban"` 执行封禁，`"kick"` 在开启 `auto_kick_enabled` 时自动踢出，其余配置继续按 `"setback"`、`"cancel"` 或 `"alert"` 处理。 |

管理员警报与 `/ac` 提示会根据 `ServerConfig.language` 自动切换中英文：底层通过 `CheckType::localized_name` 和 `CheckViolation::format_staff_alert_localized` 输出，中文模式前缀为 `[反作弊]`，英文模式为 `[AntiCheat]`；而面向被踢出或封禁玩家的断开提示与反作弊封禁理由统一仅显示通用原因（`疑似作弊` / `Suspected cheating`），不向玩家泄露具体检测项名称、VL 或技术细节，服务端控制台日志与管理员告警仍保留完整诊断信息。

## 3. 适用范围与设计边界

`a05777mc-anticheat` v2 面向 **1.8.9 起床战争与多版本（`1.8.9–26.4.1+`）竞技小游戏** 专项打磨：

- **非 1.8.9 生存机制不在覆盖范围内：** 鞘翅滑翔与烟花加速、激流三叉戟、风弹、船/马/矿车等载具物理及完整原版生存生物 AI 属于起床战争之外的玩法，刻意未纳入预测器范围。
- **高延迟回退与防伪造：** 当客户端尚未建立有效事务同步或超过 `max_ping_for_strict_checks_ms`（默认 `250 ms`）时，部分对网络抖动敏感的回退项会适当放宽以保障高 Ping 合法玩家体验；而依托事务同步与客户端 Tick 的检测（带 FairReach 的 `Reach`、`MultiAura`、`AutoClicker` 熵与统计学、`Timer`、`TransactionSpoof`、`PingSpoof`、`TransactionFreeze` 以及世界检查 `effective_ping_ms` 边界）不受 KeepAlive Ping 伪造影响。
- **务实的安全定位：** 任何纯服务端反作弊都不可能保证对所有未知定制绕过 100% 免疫；高强度公开服建议结合管理员实时警报与 `AnticheatViolationEvent` / `AnticheatPunishEvent` 审计机制共同运营。

## 4. 全部 14 项检测说明（`CheckType`）

每项检测的默认 `setback_vl`、`max_vl` 和 `punish_action` 定义于 `default_anticheat_checks()`，配置说明见 [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-反作弊设置)：

| 编号 | 检测项 (`config_key`) | 类别 | 判定核心与覆盖范围 |
| :---: | :--- | :--- | :--- |
| 1 | `Fly` (`fly`) | 移动 | 双分支三角 LUT（`BASE_RESIDUAL_TOL = 0.003`、`PRED_OFFSET_TRIGGER = 0.06`）的 1:1 3D 垂直移动预测，完整模拟重力、水/岩浆/蜘蛛网/梯子/藤蔓/粘液块/床弹跳/漂浮/缓降与叠加爆炸击退；检出 Fly、Glide、Jesus、WaterFly、LadderFastClimb、WebFly。 |
| 2 | `Speed` (`speed`) | 移动 | Vanilla 65536 + OptiFine FastMath 4096 双分支 LUT 的 1:1 穷举输入空间水平预测（`BASE_RESIDUAL_TOL = 0.003`、`PRED_OFFSET_TRIGGER = 0.06`）、覆盖速度药水与受击后战斗（仅排除击退落地 Tick）的 `KeepSprint`，全版本生效的移动预测 `0.2x` 使用物品减速与 `NoSlow-SprintStart`，以及仅在 `< 1.14` 与 `1.21.4` 启用的 `NoSlow-SprintUse` 与 1–2 Tick `NoSlow-PacketCycle`（遵循 `MC-152728` / `25w04a`）；检出微量 Speed/Strafe、OmniSprint、180° AirStrafe、NoSlow、KeepSprint。 |
| 3 | `NoFall` (`nofall`) | 移动 | 精确 3D 多盒 `GroundSpoof` 校验，对照真实扫描碰撞支撑核验客户端 `on_ground` 声明，覆盖整块、半砖、楼梯、方块边缘、弹跳块与刚放方块宽限。 |
| 4 | `Phase` (`phase`) | 移动 | 零堆分配 3D 多盒穿透与扫描穿墙检测（`check_phase_3d`），覆盖实心块及门、活板门、栅栏、墙体、梯子、玻璃板、铁栏杆、箱子、楼梯、半砖、床、炼药锅、漏斗等异形方块，含非最小轴脱困与 1-RTT 宽限。 |
| 5 | `Timer` (`timer`) | 时序 | 精确 `50.0 ms` 有界平衡桶（`[-350, +500] ms`，`+220 ms` 触发，扣除 `140 ms`）配合分场景停顿信用（空闲 `1900 ms` / 活跃战斗搭桥 `900 ms`，TTL `3000 ms`）、`1.17+` 右键重复 `PosRot` 过滤及 Blink 突发检测（`3000 ms` 瞬时超额爆发，`100 ms` 内 `>= 25` 未停顿包或 `55` 停顿 / `28` 活跃移动包）。 |
| 6 | `Step` (`step`) | 移动 | 通过 `step_height = 0.6` 精确 3D 多盒扫描碰撞核对单 Tick 与跨 Tick 异常抬升，区分真实楼梯、半砖、床、跳跃提升、梯子、液体、弹跳与击退。 |
| 7 | `Velocity` (`velocity`) | 击退 | 结合事务包络对 `EntityVelocity` 与叠加式爆炸（`Explosion 0x27`）做预测校验（`KB_RESIDUAL_TOL = 0.005`），通过活跃 `velocity_pred_buffer` 捕获 `88%–98%` 微反击退、0% 反击退与伪造 Jump-Reset，严格执行 `1.8.9` `0.6x` 疾跑/击退附魔减速规则（无击退附魔不放行 `0.36x` 双攻减速）。默认 `"kick"`（`setback_vl = 5.0`，`max_vl = 15.0`）。 |
| 8 | `Reach` (`reach`) | 战斗 | 主路径 20Hz 战斗态事务追踪实体历史（`EntityPosBatch` `1/32` 定点量化 + 3-tick `EntityOtherPlayerMP` 插值 + FairReach 反 Backtrack），生存模式采用三级距离上限（活跃事务实体 `3.01`、事务活跃但未追踪实体回退 `3.05`、事务未活跃 `3.18 + ping_margin` 封顶 `3.30`；创造 `5.25` 格；回退 `+200 ms` 窗口封顶 `lag_compensation_ms = 500`）；跨版本碰撞箱扩展（`1.8.9`/无事务 `0.10`/`0.13`，`1.9+` 活跃事务 `0.02`/`0.05`）+ 精确视线-AABB `Hitbox` 检测（1-Tick 后置转头回退）。 |
| 9 | `KillAura` (`killaura`) | 战斗 | Pitch/Yaw 双轴直接量化残差 `Aim-GCD`（`Q ∈ [0.008, 1.2]`）、`Aim-Constant`、`Aim-Lock`、`Aim-Track`、`Aim-Reversal`、`Aim-SnapStop`、`SilentSnapBack`、`SilentExitSnap`、`SilentVReturn`、`SilentStrafe`、`FOV`（`65°`）、`MultiAura`、`SwitchAura`、`AutoBlock`（三层 1–2 Tick 节律）、`InvAttack`、`WallHit`（`RaycastWorldCache` 3D DDA）、`NoSwing` 以及 32-Tick 攻击中心纯 Rust 本地 ML 瞄准分类器。 |
| 10 | `AutoClicker` (`autoclicker`) | 战斗 | 客户端 Tick（`> 22`）与墙钟（`> 26`）CPS 上限、亚毫秒零方差/去离群值检测（`std_dev < 1.5 ms`）、香农熵恒定 Tick 宏检测（`>= 28` 次点击）、50/100 击长窗口 Kurtosis/Skewness/Outliers/Duplicate ratio/DoubleClick 组内间距分析，以及排除原版 4-Tick 长按连放的 RMB 搭桥连点检测。 |
| 11 | `Scaffold` (`scaffold`) | 建造 | 校验光标命中向量与面平面（兼容 `1.11+` 潜影盒 Cursor Y `<= 1.5`）、`AirPlace`（事务 RTT `effective_ping_ms` 宽限）、`5.25` 生存 / `6.5` 创造面 AABB 距离、`Aabb::ray_hit_face` + 视线夹角 + 面向侧校验（`150 ms` 甩头宽限与 1-Tick 后置转头回退），以及 `FastPlace`、`Tower`、`SafeWalk` / `Eagle`。 |
| 12 | `FastBreak` (`fastbreak`) | 挖掘 | 原版 Tick 级 `expected_break_ticks`（含 `0.2x` 滞空与水下惩罚、工具材质、剪刀、效率、急迫、`START` 快照挖掘疲劳）、自适应分级比例阈值（`0.82 / 0.88 / 0.92`）、事务 RTT `effective_ping_ms`、客户端 Tick/墙钟双轨比对、`No-START` 与 `Nuker` 爆发检测。 |
| 13 | `BedFucker` (`bedfucker`) | 起床专项 | 栈上 `RaycastWorldCache`（`1536` 单元）47 点床碰撞箱 3D 多盒射线遮挡（眼位全在实心盒内闭环拦截）+ 起床战争床周 1–2 格防御壳层遮挡、裸露床朝向校验（`dot > -0.15`）及 `START -> FINISH` 连续性判定。默认 `"kick"`（`setback_vl = 1.0`，`max_vl = 10.0`）。 |
| 14 | `BadPackets` (`badpackets`) | 协议 | 拦截 `NaN`/`Inf`/超界坐标、非法 `yaw`/`pitch`（`±90.001°`）、越界与重复快捷栏槽位、无权生存飞行、攻击自身、非法挖掘状态/面（放行 `1.21.11+` `STAB = 7`）、非法放置面与光标（兼容 `1.11+` 潜影盒 Cursor Y `<= 1.5`）、`ClickWindow` 越界与 `InventoryMove`、8 类 `PostPacket`（全局 `< 1.20.5`：`Animation`、`UseEntity`、`HeldItemChange`、`EntityAction`、`PlayerDigging` 状态 `0..=2`；`< 1.17`：`PlayerBlockPlacement`、`UseEntity(Interact)`；`< 1.13`：`ClickWindow` 且静止服务端容器 GUI 豁免）、`1.8.9–1.16.5` `ConfirmTransaction` `accepted` 校验、`TransactionSpoof`、`PingSpoof` 以及分层 `TransactionFreeze`（`1.5 s` / `3 s` / `8 s` / `18 s`）。 |

## 5. 配置、权限与 `/ac` 指令

### 5.1 最小配置示例

完整的 `[anticheat]` 参数与全部 14 项阈值配置结构见 [CONFIGURATION.md](./CONFIGURATION.md#17-anticheat-反作弊设置)。在 `server.toml` 中可以按需覆写单项检测：

```toml
[anticheat]
enabled = true
alert_permission = "a05777mc.anticheat.alerts"
bypass_permission = "a05777mc.anticheat.bypass"
vl_decay_interval_secs = 15
vl_decay_amount = 1.5
lag_compensation_ms = 500
max_ping_for_strict_checks_ms = 250
auto_kick_enabled = true
hide_enemy_health_and_enchants = false
disabled_worlds = []

[anticheat.checks.velocity]
enabled = true
max_vl = 15.0
setback_vl = 5.0
punish_action = "kick"

[anticheat.checks.bedfucker]
enabled = true
max_vl = 10.0
setback_vl = 1.0
punish_action = "kick"
```

每项检测均可在 `[anticheat.checks.<config_key>]` 下独立配置 `enabled`、`max_vl`、`setback_vl` 与 `punish_action`（`"alert"`、`"cancel"`、`"setback"`、`"kick"` 或 `"ban"`）。开启 `hide_enemy_health_and_enchants = true` 可对敌对玩家启用发包级血量、吸收盾、装备耐久、堆叠数与附魔等级伪装；`disabled_worlds` 可配置跳过检测的世界名称列表。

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

`a05777mc-anticheat` 为 **100% 净室（clean-room）Rust 原创实现**，统一采用 **GNU Affero General Public License v3.0（`AGPL-3.0-only`）** 开源（详见 [LICENSE](../../LICENSE)）。其整体架构受公开可观测的原版 Minecraft 客户端物理机制及与 GPLv3/AGPLv3/MIT/Apache-2.0 兼容的开源反作弊设计理念启发——包括 [GrimAC](https://github.com/GrimAnticheat/Grim)（`GPL-3.0-or-later`，依据 GPLv3 第 13 条与 `AGPL-3.0` 兼容）与 NoCheatPlus——未复制或转译任何闭源、专有或与许可证不兼容的代码。
