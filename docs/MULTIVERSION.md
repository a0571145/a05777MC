# Multi-Version Compatibility (`1.8.9`–`26.4.1+`)

**English** | [简体中文](zh-CN/MULTIVERSION.md)

Rather than requiring a ViaVersion proxy, [`a05777mc_protocol::multiversion`](../crates/a05777mc-protocol/src/multiversion/mod.rs) translates wire packets directly inside each connection task. Clients from **1.8.9 (Protocol 47)** through **26.4.1 (Protocol 779)** — plus newer versions when `allow_future_protocols = true` — connect over standard TCP while the rest of the server sees canonical 1.8.9 packets.

## 1. Supported Versions and 31 Protocol Eras

Version policies live in [version.rs](../crates/a05777mc-protocol/src/multiversion/version.rs). During login, `ProtocolVersion::from_protocol_with_policy` checks `min_protocol`, `max_protocol`, and `allow_future_protocols` under `[multiversion]` and assigns one of 31 `ProtocolEra` values:

| Minecraft Version | Protocol | `ProtocolEra` | Key Wire Changes |
| :--- | :--- | :--- | :--- |
| `1.8.9` | `47` | `V1_8` | Canonical baseline; uses native codec without translation |
| `1.9`–`1.9.4` | `107`, `109`, `110` | `V1_9` | Attack cooldown (server injects `generic.attack_speed = 1024.0`), offhand interaction, paletted chunks, `ConfirmTeleportation` |
| `1.10`–`1.10.2` | `210` | `V1_10` | Entity metadata and sound ID updates |
| `1.11`–`1.11.2` | `315`, `316` | `V1_11` | Float cursor coordinates in block placement |
| `1.12`–`1.12.2` | `335`, `338`, `340` | `V1_12` | `KeepAlive` ID widens to `i64` in `1.12.2` (`340`) |
| `1.13`–`1.13.2` | `393`, `401`, `404` | `V1_13` | Flattened block/item IDs, `bool present + VarInt id` slots (`404`), namespaced plugin channels |
| `1.14`–`1.14.4` | `477`..`498` | `V1_14` | Reordered `Position` bit-packing, `MOTION_BLOCKING` Heightmaps NBT in chunks |
| `1.15`–`1.15.2` | `573`..`578` | `V1_15` | 3D 1024-int biome arrays |
| `1.16`–`1.16.1` | `735`, `736` | `V1_16` | 16-byte binary UUIDs in `LoginSuccess`, dimension/world codec NBT in `JoinGame` |
| `1.16.2`–`1.16.5` | `751`, `753`, `754` | `V1_16_2` | Revised dimension codec, section-packed `MultiBlockChange` |
| `1.17`–`1.17.1` | `755`, `756` | `V1_17` | Split Title packets, BitSet section masks in `ChunkData` |
| `1.18`–`1.18.2` | `757`, `758` | `V1_18` | Combined `ChunkDataAndUpdateLight`, 24 sections spanning `y = -64..319` |
| `1.19` | `759` | `V1_19` | `SystemChat` + `ChatCommand` split, optional public key in `LoginStart` |
| `1.19.1`–`1.19.2` | `760` | `V1_19_1` | Signed chat headers, optional UUID in `LoginStart` |
| `1.19.3` | `761` | `V1_19_3` | `PlayerListItem` split into `PlayerInfoUpdate` + `PlayerInfoRemove` |
| `1.19.4` | `762` | `V1_19_4` | Damage-type registry updates |
| `1.20`–`1.20.1` | `763` | `V1_20` | Drops `trust_edges` from chunk light data, updated item IDs |
| `1.20.2` | `764` | `V1_20_2` | Adds `Configuration` state, anonymous Network NBT, players spawned via `SpawnEntity` |
| `1.20.3`–`1.20.4` | `765` | `V1_20_3` | Play/Config text components switch to Network NBT |
| `1.20.5`–`1.20.6` | `766` | `V1_20_5` | Data Components item slots, `KnownPacks`, per-registry `RegistryData` |
| `1.21`–`1.21.1` | `767` | `V1_21` | `LoginSuccess` adds `strict_error_handling` flag |
| `1.21.2`–`1.21.3` | `768` | `V1_21_2` | Drops `strict_error_handling`, velocity-carrying `SynchronizePlayerPosition`, `PlayerInput` |
| `1.21.4` | `769` | `V1_21_4` | 1.21.4 packet IDs and registry tables |
| `1.21.5` | `770` | `V1_21_5` | Chunk containers omit `data_array_len`, prefixed Heightmaps array, animal variant registries |
| `1.21.6`–`1.21.8` | `771`, `772` | `V1_21_6` | Dialog and attribute updates |
| `1.21.9`–`1.21.10` | `773` | `V1_21_9` | `SpawnPosition` adds dimension identifier |
| `1.21.11` | `774` | `V1_21_11` | Adds `PlayerDigging` stab status (`STAB = 7`) and 1.21.11 packet IDs |
| `26.1`–`26.1.2` | `775` | `V26_1` | Year-based release numbering, updated packet IDs and registries |
| `26.2` | `776` | `V26_2` | 26.2 packet ID and registry table updates |
| `26.3` | `777` | `V26_3` | Coordinate-bearing `ConfirmTeleportation`, `VarInt` gamemode, shifted Config packet IDs |
| `26.4` / `26.4.1` | `778`, `779` | `V26_4` | X25519+HKDF Login encryption, deferred compression/options, `26.4` registries/states, `26.4.1` `minecraft:core` known pack; `LATEST_KNOWN_PROTOCOL = 779` |
| `> 779` | `780+` | `V26_4` | Forward-mapped onto `V26_4` when `allow_future_protocols = true` |

## 2. Per-Connection Translation Pipeline

```text
  Client (1.8.9 .. 26.4.1+)
          |
          v  [TCP / MinecraftStream]
  VersionTranslator (one instance per connection)
    |- Outbound: canonical PlayClientbound (1.8.9) -> encode_play_clientbound() -> 1..N target wire frames
    `- Inbound:  target wire frame                 -> decode_play_serverbound() -> Option<PlayServerbound (1.8.9)>
          |
          v
  a05777mc-server core (World / Anticheat / EventBus / BedWars / SkyWars / Duels / Lobby)
```

Protocol 47 clients bypass translation and go straight through the native codec. For `1.9`–`26.4.1+` clients, `VersionTranslator` tracks per-connection state (`next_teleport_id`, `pending_teleports`, `window_state_id`, and passenger-to-vehicle bindings) and expands single canonical packets into multiple target packets where required — for example, `JoinGame` into `JoinGame + EntityProperties`, or `1.17+` `Title` into `SetTitleText`, `SetSubtitleText`, and `SetTitleTimes`.

Acknowledgements that do not exist in 1.8.9 (`ConfirmTeleportation`, `ClientTickEnd`, `ChunkBatchReceived`) are consumed inside `decode_play_serverbound`, returning `Ok(None)`. Because `1.19+` clients send slash commands via `ChatCommand` or `ChatCommandSigned` without a leading `'/'`, the decoder prepends `'/'` and emits a canonical `PlayServerbound::ChatMessage` so command dispatch works identically across all versions.

## 3. `1.20.2+` Configuration Phase (Protocol `>= 764`)

Starting with 1.20.2 (`764`), clients enter `Configuration` between `Login` and `Play` to exchange brand info, known packs, and registries ([config_phase.rs](../crates/a05777mc-protocol/src/multiversion/config_phase.rs)):

```mermaid
sequenceDiagram
    participant C as "Client (>= 1.20.2 / 764+)"
    participant S as "a05777MC Server"

    C->>S: LoginStart (name + 16-byte UUID)
    Note over C,S: Optional EncryptionRequest/Response and SetCompression
    S->>C: LoginSuccess (0x02, UUID + name + properties)
    C->>S: LoginAcknowledged (0x03)
    Note over C,S: Enter Configuration state
    S->>C: CustomPayload ("minecraft:brand")
    alt 1.20.2 - 1.20.4 (764..=765)
        S->>C: RegistryData (single CodecNbt)
    else 1.20.5 - 26.4.1+ (766+)
        S->>C: ClientboundKnownPacks (minecraft:core)
        S->>C: RegistryData (per-registry: dimension_type / biome / damage_type / chat_type / variants)
    end
    S->>C: FinishConfiguration
    C->>S: ClientInformation / CustomPayload / ServerboundKnownPacks
    C->>S: AcknowledgeFinishConfiguration
    Note over C,S: Enter Play state and send JoinGame + chunks
```

Since `1.20.5` split `RegistryData` into separate per-registry packets, newer releases keep adding required registries — such as `1.21.5`'s `pig_variant`, `cow_variant`, `chicken_variant`, `frog_variant`, `cat_variant`, and `wolf_sound_variant`. Missing even one causes the client to disconnect before Play, so `build_initial_config_packets` emits the exact set expected for the negotiated protocol version.

## 4. Key Translation Details

### 4.1 Flattened Blocks and Item Slots (`blocks.rs`, `items.rs`)

Below protocol `393` (`1.8.9`–`1.12.2`), blocks keep `(block_id << 4) | (meta & 0x0F)`. From `1.13` (`>= 393`) onward, `translate_block_state` and `reverse_block_state` bidirectionally map 1.8.9 block-and-metadata pairs — colored wool, terracotta, stained glass, double-block beds with facing and head/foot bits, end stone, obsidian, sea lanterns, quartz, and more — to modern flattened block state IDs so mining, placement, and collision lookups agree.

Item slots (`encode_slot` / `decode_slot`) switch across four eras:

- `1.8.9`–`1.12.2`: `i16 id + i8 count + i16 damage + NBT`
- `1.13`–`1.13.1`: omits `damage`
- `1.13.2`–`1.20.4`: `bool present + VarInt id + i8 count + NBT`
- `1.20.5`–`26.4.1+`: Data Components (`VarInt count`, `VarInt id`, `VarInt components_to_add`, `VarInt components_to_remove`)

### 4.2 Chunk Translation (`chunk_translator.rs`)

Implemented in [chunk_translator.rs](../crates/a05777mc-protocol/src/multiversion/chunk_translator.rs):

1. `1.8.9` (`47`) passes non-interleaved bytes straight through.
2. `1.9`–`1.12.2` (`107..=340`) re-encodes into 16 paletted sections with block light, sky light, and 256-byte biomes.
3. `1.13`–`1.17.1` (`393..=756`) flattens block states, adds `MOTION_BLOCKING` Heightmaps NBT, and switches to BitSet masks in `1.17+`.
4. `1.18`–`26.4.1+` (`757+`) emits 24-section `ChunkDataAndUpdateLight` covering `y = -64..319`: 4 bottom air sections (`y = -64..-1`), 16 translated 1.8.9 sections (`y = 0..255`, `plains` biome), 4 top air sections (`y = 256..319`), Heightmaps (NBT through `1.21.4`, type-prefixed long array in `1.21.5+`), and 26 sky/block light sections including top and bottom borders.
5. Canonical 1.8.9 chunk unloads (`primary_bit_mask == 0 && data.is_empty()`) rewrite into the dedicated `UnloadChunk` packet for `>= 107`: `(chunk_x: i32, chunk_z: i32)` on `107..764`, and packed `((chunk_z as i64) << 32) | ((chunk_x as u32) as i64)` on `>= 764`.

### 4.3 `1.20.3+` Network NBT Text Components and `Position` Packing

From `1.20.2` registries and `1.20.3` (`>= 765`) text components onward, root compound NBT tags omit the 2-byte name length and name bytes (`0x0A` leads directly into child tags until `0x00`). `write_text_component` and `read_text_component` switch between JSON strings and anonymous Network NBT by protocol version while preserving `text`, `translate`, `color`, styles, `clickEvent`, `hoverEvent`, and `extra`.

For `Position` bit-packing, `1.8.9`–`1.13.2` uses `X(26) | Y(12) | Z(26)`, while `1.14+` (`>= 477`) packs `X(26) | Z(26) | Y(12)`.

### 4.4 Plugin Channel Namespaces and 1.8.9 Attack Speed

Because `1.13+` (`>= 393`) requires namespaced plugin channels, the translator maps `MC|Brand` ↔ `minecraft:brand`, `BungeeCord` ↔ `bungeecord:main`, and `MC|BOpen` ↔ `minecraft:book_open` automatically.

Leaving `1.9+` swing cooldowns active puts modern clients at a steep disadvantage against 1.8.9 players in BedWars. With `legacy_pvp_1_8 = true`, `encode_play_clientbound` appends an `EntityProperties` packet right after `JoinGame` for `>= 107` clients that sets `generic.attack_speed` to `1024.0`. The translator automatically selects the right key for each era: `"generic.attackSpeed"` on `1.9`–`1.15.2`, `"minecraft:generic.attack_speed"` on `1.16`–`1.20.4`, and registry ID `3` on `1.20.5+`.

### 4.5 Bidirectional Mount and Dismount Translation

Outbound entity mounting translates canonical `0x1B AttachEntity` into `SetPassengers` for `1.9`–`26.4.1+` clients (exact per-era packet IDs live in [packet_ids.rs](../crates/a05777mc-protocol/src/multiversion/packet_ids.rs)). Each connection keeps a `passenger_to_vehicle` map: attaching records the pair and sends `SetPassengers(vehicle_id, [entity_id])`; detaching (`vehicle_id < 0`, `leash = false`) looks up the previous vehicle and sends an empty passenger list; leash packets are ignored.

Inbound dismount handling normalizes `SteerVehicle` (`1.8.9`–`1.21.1`) and `1.21.2+` `PlayerInput` (`0x29`) into canonical `PlayServerbound::SteerVehicle`. On `protocol >= 768`, the single-byte input bitmask maps directional bits (`0x01`/`0x02`/`0x04`/`0x08`) to `forward`/`sideways`, `0x10` to `JUMP`, and `0x20` (sneak) to `UNMOUNT`, which triggers `EntityDismountEvent` on the server.

### 4.6 Native Multi-Version Workstations & Gameplay Mechanics

Across `1.8.9`–`26.4.1`, the server translates interactive gameplay mechanics natively over the same canonical core:

- **2×2 Inventory Crafting & 3×3 Crafting Table (`58`, `window_id = 52`)**: Recipe matching, output crafting, shift-click crafting, and ingredient return on window close work across all protocol eras.
- **Enchanting Table (`116`, `window_id = 53`) & Bottles o' Enchanting (`384`)**: Scans a `5×2×5` bookshelf ring for offer levels, sends cross-version enchantment clues (`WindowProperty`), consumes Lapis Lazuli (`351:4`) and player levels, and supports throwable Bottles o' Enchanting.
- **Anvil (`145`, `window_id = 54`)**: Supports combining and upgrading enchantments, applying enchanted books, material repair, and sanitized cross-version item renaming.
- **Snowballs (`332`), Eggs (`344`) & Hotbar Armor Equip**: Throwable Snowballs and Eggs apply knockback with void-kill credit and anticheat knockback sync; right-clicking armor from the hotbar equips empty slots on all versions and swaps occupied slots on `1.19.4+`.

## 5. Configuration and Plugin Queries

Under `[multiversion]` in `server.toml`:

```toml
[multiversion]
enabled = true
min_protocol = 47
max_protocol = 779
allow_future_protocols = true
legacy_pvp_1_8 = true
```

Setting `enabled = false` restricts logins to Protocol `47` only. Plugins can inspect a player's resolved version via `ServerHandle` or `PlayerSnapshot`:

```rust
if let Some(proto) = ctx.server.player_protocol_version(player_uuid) {
    let ver_name = ctx.server.player_version_name(player_uuid).unwrap_or_default();
    tracing::info!("Client version: {ver_name} (protocol={proto})");
}
```
