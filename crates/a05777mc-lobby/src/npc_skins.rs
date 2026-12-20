//! Built-in Mojang-signed player skin presets for Main Lobby NPCs.
//!
//! Each preset carries an authentic Mojang session-server `textures` property `(value, signature)`
//! so MC 1.8.9 clients render full custom player skins and capes on lobby NPCs without runtime
//! Mojang API calls.

/// Mojang-signed `textures` base64 payload for `a05777`.
pub const SKIN_A05777_VALUE: &str = "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMjI5NiwKICAicHJvZmlsZUlkIiA6ICI0YTI0MjJhNGQ0YjY0ZWUxYmU0NTU0ZDBkMjRiYWM5OSIsCiAgInByb2ZpbGVOYW1lIiA6ICJhMDU3NzciLAogICJzaWduYXR1cmVSZXF1aXJlZCIgOiB0cnVlLAogICJ0ZXh0dXJlcyIgOiB7CiAgICAiU0tJTiIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvZDUzZjhhYWQ3MjRkN2I1OTI1NTJmZTliNzNkNWIwN2UwY2IxNWEwODg3MmU4Njg4MWIxOTEwMDA5ZGY0ZTgxIiwKICAgICAgIm1ldGFkYXRhIiA6IHsKICAgICAgICAibW9kZWwiIDogInNsaW0iCiAgICAgIH0KICAgIH0sCiAgICAiQ0FQRSIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvN2M0MThkZmJkMzc0MTJhNTVlOWYxNDI1Yzk4MDdhNTkxYWQxMGNmNzFiMWVkYjU3NmE1ODdiZTkxMTRjMjc3ZiIKICAgIH0KICB9Cn0=";
/// Mojang Yggdrasil RSA signature for `a05777`.
pub const SKIN_A05777_SIGNATURE: &str = "GM2FdhEg/fY0+nU3S5Ud+Dt18uQUb/ZrVTn5d6v0nYXey2pB6j9hhoK7+LksfR2GGlpp8EAbA3yAxGoiL3wXVNlAha3BAN3An/VbIxBxDG+oGv3OSnyyhKpkBrTuch8YIMiBailvjqEDFtnO10W1QHvADfSqkPo/nWtK/eQ/By5JNX8s9HwPaK6/XI5LXiCzw+x9T5fxO9t/E3nqtAx+efQcgj4PZGQwyEmOA4HM7vovNMQK9ve0fmZF6UmIB3so+x/YzaF4gC3fEozU2FaBqVehay9aPQ4Zgm3caB/VRX6CaHc82equhWodRYJO/gpTfhiXjttXfcfV62BZThkXnp8go7xDXQdlacF9ruO43W3UFwYE3R3hwR5GiPqHwIF5AqSYT/aM+DUs8dDopE3hT7wDknkAFagqIsqW2S0zlkq70yQydoTmtIg8W6FBkjzbZWRLE55KMRudXMEW5X4HC4Uim4Go9ArXjzJsDmRoxP3/PfLrTEEIrfayPgG8NvJtqYIjyEmtLyzAF156/61ulvd+7uLelU6wOzDm727YpKb8gxE5/i5wGGFi868dRo+GPM/lTupSDDsdtbH9eV61Jnh5O35oTcQ94srXdDoRIyHZnCzFlIuUheJA2c6mbdB0HsVOb6qcCq07cdLtqc4faZ8aHorp7KqRiGVQ7zbac+E=";
/// Mojang-signed `(value, signature)` tuple for `a05777`.
pub const SKIN_A05777: (&str, &str) = (SKIN_A05777_VALUE, SKIN_A05777_SIGNATURE);

/// Mojang-signed `textures` base64 payload for `a057`.
pub const SKIN_A057_VALUE: &str = "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMjY4MSwKICAicHJvZmlsZUlkIiA6ICIxY2UwYThlMmI5NGE0YTM3YjY2MTU2OWMzOGUxM2FhOSIsCiAgInByb2ZpbGVOYW1lIiA6ICJhMDU3IiwKICAic2lnbmF0dXJlUmVxdWlyZWQiIDogdHJ1ZSwKICAidGV4dHVyZXMiIDogewogICAgIlNLSU4iIDogewogICAgICAidXJsIiA6ICJodHRwOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlLzlhMWQ4ZTVmYTViMTZlN2QyMDY4NWM4YWNjODVhMWIwZjUxZjRmN2I4MDc0ODQ5MzdkMGEwMTdlZjhlOTA0ZTQiLAogICAgICAibWV0YWRhdGEiIDogewogICAgICAgICJtb2RlbCIgOiAic2xpbSIKICAgICAgfQogICAgfSwKICAgICJDQVBFIiA6IHsKICAgICAgInVybCIgOiAiaHR0cDovL3RleHR1cmVzLm1pbmVjcmFmdC5uZXQvdGV4dHVyZS8yMzQwYzBlMDNkZDI0YTExYjE1YThiMzNjMmE3ZTllMzJhYmIyMDUxYjI0ODFkMGJhN2RlZmQ2MzVjYTdhOTMzIgogICAgfQogIH0KfQ==";
/// Mojang Yggdrasil RSA signature for `a057`.
pub const SKIN_A057_SIGNATURE: &str = "cCo33CNWRfbGji/Tp9TVcSnq5V7MgsnOrBUARjJPGni6JkhLDwdCyvKe1vhNRWrYaFYJkU9CaPyH8/hGYdoXCw+DavpqynBCYQzRvjaBNDHbPqxRgUoRybjRDRql3nHwsDQMcVNneDHby6Iur7f2LUr8SGZjBpu/L0SxwN0Sks/JSqKW+uEAyutIBfSYRuifTUUdmavk+koBwdUjyMopSj2d149IFDLOqyMIlmwIbRTS3xlRoNS0/OEpsNhjxzG+q3mAE4hs41Yjk/LnnxrBB6uRlDq5C7j5FJQPkL3e+X+Pxy6kqWWfpYy7szfiaIafNKkUtxvtEE21ie2WVxsiJuTCVg8wwQHOlVt6F0ZdUaMIgaywdIuwWYnsvIQ9LdjYrVb2Q8stg8fVJu1Iney959Q/h64ZsUQVcOm/hVrqJDliGX10tpMQgrhZjjYEr+CiZJfIe5avpFJTxNy8+IiyW5nSNKTeteQXEf8BkqH8ZYOTli5eAcaWQpkoOolWbHt65/AYKeYUi10CuVeABuFPJUZAh0O9kg/DmrMyY94kqHfCFpvVKtLG99/IPRu11uDJjczAnaoyeCSfd6CQr7QayAu8fDcTJnbLuk9rEhyFb7P9SodKeJSnMkHvwN8jW/5RC9z/NfG/6AKKHs5O72qoj/4a4c0Q2J7RICNyDzF8cqo=";
/// Mojang-signed `(value, signature)` tuple for `a057`.
pub const SKIN_A057: (&str, &str) = (SKIN_A057_VALUE, SKIN_A057_SIGNATURE);

/// Mojang-signed `textures` base64 payload for `IKEv2`.
pub const SKIN_IKEV2_VALUE: &str = "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMzEwOSwKICAicHJvZmlsZUlkIiA6ICI0ZTUxOGY0Nzk2Zjg0ZWJkYmQxZjQ4NjMwNDAwNTVmYyIsCiAgInByb2ZpbGVOYW1lIiA6ICJJS0V2MiIsCiAgInNpZ25hdHVyZVJlcXVpcmVkIiA6IHRydWUsCiAgInRleHR1cmVzIiA6IHsKICAgICJTS0lOIiA6IHsKICAgICAgInVybCIgOiAiaHR0cDovL3RleHR1cmVzLm1pbmVjcmFmdC5uZXQvdGV4dHVyZS80MTM2MjU5NDIxZDMyMzc2Nzk1MGMyYTk1YzA5ODQ5MGQ0OTFmMTg3ZTQ1YzNiOGJmNTdhOTRlNzRmYjlhMmYyIiwKICAgICAgIm1ldGFkYXRhIiA6IHsKICAgICAgICAibW9kZWwiIDogInNsaW0iCiAgICAgIH0KICAgIH0sCiAgICAiQ0FQRSIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvMjhkZTRhODE2ODhhZDE4YjQ5ZTczNWEyNzNlMDg2YzE4ZjFlMzk2Njk1NjEyM2NjYjU3NDAzNGMwNmY1ZDMzNiIKICAgIH0KICB9Cn0=";
/// Mojang Yggdrasil RSA signature for `IKEv2`.
pub const SKIN_IKEV2_SIGNATURE: &str = "pwXhA8SWT67rE0MYgn4GXptf3l10UswvDZ9FIs5LwHQNMfa1TQ7/PAIX4AaiGFw9DaLOX0ElQflr8EYjPqxNwQ0UfBMfJhZdKSiXmxye7XnOa4RM06sBcGQrIlNtBKMzAaZTjTmnqUILaToIEZUuW91gaJBiIERSwvRsRFhtcp0UsnyhQDmG8+MBvrJ/CKvispZB4921jGhgkoNQMffcnqiDOg6N66+pRaf7OMoZ733gflmRXE3q4gAPgNLEP1KHg6pLLYNQfI6srsfZOFvmyGFunKbgyBgsf7A2UvvJ6H6sbUpUNph5DI9QXsrw2/vVSZSBRxhZa++xLONsyjSJcOSlkidqfx9siZWR+kP/o7Bp1lR6DFDEKgfSt+Lf1jwccu6huWq/gHY6Qv5wLVzMoeL/Vh/RvesWJQwtmmN7I4xt1j3BAWUgnYsPEH6dIHMQeY3vIaPl9AUGI5eGypNDcxC9xyAcL8iPqRfO9sVyZ82Ndp2/6bo0iXhLskFdD+qP5XZQdi1FeTwZusV8CEp9cBFd1h1LrKsPMP+2Ss+sCTNBkMuq8fF1Y7fdJTe+wvZlBqE3mUUCKc1lm1vJ2t/TlSwLs2Fg70VITIoEY7P4yV95b4pqIyV5NzEBxFW4ARjzajyaG9jYcNFakNapdM7ft2gtXX0WhvMt48xpPEt/CaE=";
/// Mojang-signed `(value, signature)` tuple for `IKEv2`.
pub const SKIN_IKEV2: (&str, &str) = (SKIN_IKEV2_VALUE, SKIN_IKEV2_SIGNATURE);

/// Mojang-signed `textures` base64 payload for `Kulomi_`.
pub const SKIN_KULOMI_VALUE: &str = "ewogICJ0aW1lc3RhbXAiIDogMTc5NzczMjgyMzUxMCwKICAicHJvZmlsZUlkIiA6ICIzZDA0ZDI5M2I2MDI0ZWE0OGM5ZGY1YzFhYjlmODgwYiIsCiAgInByb2ZpbGVOYW1lIiA6ICJLdWxvbWlfIiwKICAic2lnbmF0dXJlUmVxdWlyZWQiIDogdHJ1ZSwKICAidGV4dHVyZXMiIDogewogICAgIlNLSU4iIDogewogICAgICAidXJsIiA6ICJodHRwOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlLzU3Y2M1MWEzMDE3YmZhNmJmYjViYjYwNDRkNGU4M2QyMjNmYjgwODkyM2EwYjk0NGRmZmFlNjAyZjgxMDQzMGIiLAogICAgICAibWV0YWRhdGEiIDogewogICAgICAgICJtb2RlbCIgOiAic2xpbSIKICAgICAgfQogICAgfSwKICAgICJDQVBFIiA6IHsKICAgICAgInVybCIgOiAiaHR0cDovL3RleHR1cmVzLm1pbmVjcmFmdC5uZXQvdGV4dHVyZS8yOGRlNGE4MTY4OGFkMThiNDllNzM1YTI3M2UwODZjMThmMWUzOTY2OTU2MTIzY2NiNTc0MDM0YzA2ZjVkMzM2IgogICAgfQogIH0KfQ==";
/// Mojang Yggdrasil RSA signature for `Kulomi_`.
pub const SKIN_KULOMI_SIGNATURE: &str = "db+V5Npi/IAn6jMIus3b+SINKRDsuIaI7YppdzrvXLHYBm2Ycwt3HoSzSqeFM00zyxIXhbp9qJyMMFOWeU/sFb0FzI8tbGNxpGyJ0710uLqJYEuIC14EN3vOSdjcm1O+K3yLkAnJ3SwvCa68WkHWh+YUbTcfIixPWlMQzOFbLuQgw2DbnV8+D7zhWSfYLsN8XPP/n5W1PuEdXftsnPB0qhm5ZrXRZTsDpHnv/DJP1mJpUsd/by4gJJn6Vqchm7qqWtffTs3YYhVeuvkHj0RuHakm0FvnlahGYCAjho1KECHoMehNnJ9iwqYtfroU+RyxzFCM3WRyDfeRSxGNyjPTF9r4Rq9J8UWu3MyAt/JP1pAbJun6PCw7ZNYi2XUBpJoTkBvgPuie0XuWQMeGuyhj2WpwtziWb9GwC6T78WOgD1QPFoGbIKQqLY4DuSo5teuFSa131qGgc0aeOTJbmDHE2i6LkQg92p+/3dTuPrq0osmh+oMxvGek05syBWD2CWZCu35+qbfdC++8lfGlQlNAOaQzIu0JwEM88vmTodxsSt1pBb9m3HLrXmZGcqd1MHcXdWnxJmX0ps0yP0rL1EB0EgRyX4LXfyjAMHWeZRJ/9lzyyN9hp/0+KoeD6cibCplp2JBWGP2ufrH7BVXuiR2RDhKLC4g9OMzW/PspGm2u11I=";
/// Mojang-signed `(value, signature)` tuple for `Kulomi_`.
pub const SKIN_KULOMI: (&str, &str) = (SKIN_KULOMI_VALUE, SKIN_KULOMI_SIGNATURE);

/// Looks up a built-in Mojang-signed `(value, signature)` NPC skin preset by player name
/// (case-insensitive for `"a05777"`, `"a057"`, `"ikev2"`, and `"kulomi_"`).
pub fn lookup_builtin_npc_skin(name: &str) -> Option<(&'static str, &'static str)> {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("a05777") {
        Some(SKIN_A05777)
    } else if trimmed.eq_ignore_ascii_case("a057") {
        Some(SKIN_A057)
    } else if trimmed.eq_ignore_ascii_case("ikev2") {
        Some(SKIN_IKEV2)
    } else if trimmed.eq_ignore_ascii_case("kulomi_") {
        Some(SKIN_KULOMI)
    } else {
        None
    }
}

/// Returns the default built-in player skin name for a standard Main Lobby NPC ID.
///
/// Distribution has zero adjacent duplicates along the 6-NPC showcase arc plus the center-front
/// showcase NPC and South Floating Memorial Island founder statue:
/// - `bw_rush` (center-front showcase): `a05777`
/// - `bw_founder_statue` (South Floating Memorial Island 8x founder monument): `a05777`
/// - `bw_solo` (arc #1): `IKEv2`
/// - `bw_doubles` (arc #2): `Kulomi_`
/// - `bw_quads` (arc #3): `a057`
/// - `bw_quick_join` (arc #4): `IKEv2`
/// - `bw_stats` (arc #5): `Kulomi_`
/// - `bw_shop` (arc #6): `a057`
pub fn default_skin_name_for_lobby_npc(npc_id: &str) -> Option<&'static str> {
    match npc_id {
        "bw_rush" | "bw_founder_statue" => Some("a05777"),
        "bw_solo" | "bw_quick_join" => Some("IKEv2"),
        "bw_doubles" | "bw_stats" => Some("Kulomi_"),
        "bw_quads" | "bw_shop" => Some("a057"),
        _ => None,
    }
}

/// Resolves the final `(skin_value, skin_signature)` for a Main Lobby NPC.
///
/// Resolution order:
/// 1. Explicit non-empty `skin_value` (with optional non-empty `skin_signature`).
/// 2. Explicit `skin_name`:
///    - Empty string or `"none"` (case-insensitive) explicitly opts out (`(None, None)`).
///    - Otherwise looks up [`lookup_builtin_npc_skin`].
/// 3. Missing `skin_name` (`None`, e.g. legacy `lobby.toml` on disk): falls back to
///    [`default_skin_name_for_lobby_npc`] -> [`lookup_builtin_npc_skin`].
pub fn resolve_lobby_npc_skin(
    npc_id: &str,
    skin_name: Option<&str>,
    skin_value: Option<&str>,
    skin_signature: Option<&str>,
) -> (Option<String>, Option<String>) {
    if let Some(value) = skin_value.filter(|v| !v.trim().is_empty()) {
        let sig = skin_signature
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        return (Some(value.to_string()), sig);
    }

    if let Some(name) = skin_name {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return (None, None);
        }
        return lookup_builtin_npc_skin(trimmed)
            .map_or((None, None), |(v, s)| (Some(v.to_string()), Some(s.to_string())));
    }

    default_skin_name_for_lobby_npc(npc_id)
        .and_then(lookup_builtin_npc_skin)
        .map_or((None, None), |(v, s)| (Some(v.to_string()), Some(s.to_string())))
}
