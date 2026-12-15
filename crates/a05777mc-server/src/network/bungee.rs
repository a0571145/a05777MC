//! BungeeCord / Waterfall server-side IP forwarding validation and identity extraction.

use a05777mc_protocol::{parse_bungeecord_handshake, BungeeCordHandshake};
use a05777mc_types::{BungeeCordConfig, ProfileProperty, ServerLanguage};
use std::net::{IpAddr, SocketAddr};
use uuid::Uuid;

/// Forwarded player identity extracted from a validated BungeeCord handshake.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForwardedIdentity {
    pub server_host: String,
    pub client_addr: SocketAddr,
    pub player_uuid: Uuid,
    pub properties: Vec<ProfileProperty>,
    pub is_fml: bool,
}

/// Reason a BungeeCord handshake was rejected.
#[derive(Debug, thiserror::Error, Clone, Eq, PartialEq)]
pub enum BungeeRejectReason {
    #[error("§c禁止直连后端子服，请通过 BungeeCord / Waterfall 代理加入！")]
    UntrustedProxy,
    #[error("§c未检测到有效的 BungeeCord IP 转发数据，请在代理配置中启用 ip_forward！")]
    MissingOrInvalidForwarding,
    #[error("§c服务器未开启 Forge/FML BungeeCord 转发支持，禁止 FML 客户端加入！")]
    ForgeNotAllowed,
}

impl BungeeRejectReason {
    /// Returns the localized disconnect message for `lang`.
    pub const fn localized_message(&self, lang: ServerLanguage) -> &'static str {
        match (self, lang) {
            (Self::UntrustedProxy, ServerLanguage::Zh) => {
                "§c禁止直连后端子服，请通过 BungeeCord / Waterfall 代理加入！"
            }
            (Self::UntrustedProxy, ServerLanguage::En) => {
                "§cDirect connections are not allowed. Please join through the BungeeCord / Waterfall proxy!"
            }
            (Self::MissingOrInvalidForwarding, ServerLanguage::Zh) => {
                "§c未检测到有效的 BungeeCord IP 转发数据，请在代理配置中启用 ip_forward！"
            }
            (Self::MissingOrInvalidForwarding, ServerLanguage::En) => {
                "§cMissing or invalid BungeeCord IP forwarding data. Please enable ip_forward in your proxy config!"
            }
            (Self::ForgeNotAllowed, ServerLanguage::Zh) => {
                "§c服务器未开启 Forge/FML BungeeCord 转发支持，禁止 FML 客户端加入！"
            }
            (Self::ForgeNotAllowed, ServerLanguage::En) => {
                "§cForge/FML BungeeCord forwarding is disabled on this server!"
            }
        }
    }
}

/// Validates an incoming Login handshake against [`BungeeCordConfig`].
///
/// Returns:
/// - `Ok(None)` when `config.enabled` is `false`.
/// - `Ok(Some(identity))` when `config.enabled` is `true`, `peer_addr` is in `trusted_proxies`,
///   and `server_address` parses as a valid BungeeCord forwarded handshake.
/// - `Err(BungeeRejectReason)` if the proxy is untrusted, FML forwarding is disallowed, or the
///   forwarding payload is invalid.
pub fn validate_bungeecord_login(
    config: &BungeeCordConfig,
    peer_addr: SocketAddr,
    server_address: &str,
) -> Result<Option<ForwardedIdentity>, BungeeRejectReason> {
    if !config.enabled {
        return Ok(None);
    }

    if !config.is_trusted_proxy(peer_addr.ip()) {
        return Err(BungeeRejectReason::UntrustedProxy);
    }

    let parsed: BungeeCordHandshake = parse_bungeecord_handshake(server_address)
        .map_err(|_| BungeeRejectReason::MissingOrInvalidForwarding)?;

    if parsed.is_fml && !config.forward_forge_fml {
        return Err(BungeeRejectReason::ForgeNotAllowed);
    }

    let forwarded_ip: IpAddr = parsed
        .client_ip
        .parse()
        .map_err(|_| BungeeRejectReason::MissingOrInvalidForwarding)?;

    Ok(Some(ForwardedIdentity {
        server_host: parsed.server_host,
        client_addr: SocketAddr::new(forwarded_ip, peer_addr.port()),
        player_uuid: parsed.player_uuid,
        properties: parsed.properties,
        is_fml: parsed.is_fml,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::{format_uuid_undashed, offline_uuid};
    use std::net::Ipv4Addr;

    #[test]
    fn bungeecord_disabled_allows_direct_handshake() {
        let cfg = BungeeCordConfig::default();
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5)), 40000);
        assert_eq!(
            validate_bungeecord_login(&cfg, peer, "play.example.com").unwrap(),
            None
        );
    }

    #[test]
    fn bungeecord_enabled_rejects_untrusted_proxy() {
        let cfg = BungeeCordConfig {
            enabled: true,
            trusted_proxies: vec!["10.0.0.1/32".to_string()],
            forward_forge_fml: false,
        };
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40001);
        let uuid = offline_uuid("Alice");
        let raw = format!("host\0198.51.100.10\0{}", format_uuid_undashed(&uuid));
        assert_eq!(
            validate_bungeecord_login(&cfg, peer, &raw),
            Err(BungeeRejectReason::UntrustedProxy)
        );
        assert!(BungeeRejectReason::UntrustedProxy
            .to_string()
            .contains("禁止直连后端子服"));
    }

    #[test]
    fn bungeecord_enabled_rejects_direct_unforwarded_handshake() {
        let cfg = BungeeCordConfig {
            enabled: true,
            trusted_proxies: vec!["127.0.0.1/32".to_string()],
            forward_forge_fml: false,
        };
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40002);
        assert_eq!(
            validate_bungeecord_login(&cfg, peer, "play.example.com"),
            Err(BungeeRejectReason::MissingOrInvalidForwarding)
        );
        assert!(BungeeRejectReason::MissingOrInvalidForwarding
            .to_string()
            .contains("ip_forward"));
    }

    #[test]
    fn bungeecord_enabled_accepts_4_part_and_fml() {
        let cfg = BungeeCordConfig {
            enabled: true,
            trusted_proxies: vec!["127.0.0.1/32".to_string()],
            forward_forge_fml: true,
        };
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40003);
        let uuid = offline_uuid("Notch");
        let undashed = format_uuid_undashed(&uuid);

        let props = vec![ProfileProperty {
            name: "textures".to_string(),
            value: "dGVzdA==".to_string(),
            signature: Some("c2ln".to_string()),
        }];
        let props_json = serde_json::to_string(&props).unwrap();
        let raw4 = format!("play.example.com\0198.51.100.42\0{undashed}\0{props_json}");
        let id4 = validate_bungeecord_login(&cfg, peer, &raw4)
            .unwrap()
            .unwrap();
        assert_eq!(id4.client_addr.ip(), "198.51.100.42".parse::<IpAddr>().unwrap());
        assert_eq!(id4.player_uuid, uuid);
        assert_eq!(id4.properties, props);
        assert!(!id4.is_fml);

        let raw_fml = format!("play.example.com\0FML\0198.51.100.43\0{undashed}");
        let id_fml = validate_bungeecord_login(&cfg, peer, &raw_fml)
            .unwrap()
            .unwrap();
        assert_eq!(id_fml.client_addr.ip(), "198.51.100.43".parse::<IpAddr>().unwrap());
        assert_eq!(id_fml.player_uuid, uuid);
        assert!(id_fml.is_fml);
    }

    #[test]
    fn bungeecord_rejects_fml_when_forward_forge_fml_disabled() {
        let cfg = BungeeCordConfig {
            enabled: true,
            trusted_proxies: vec!["127.0.0.1/32".to_string()],
            forward_forge_fml: false,
        };
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40004);
        let uuid = offline_uuid("ForgeUser");
        let undashed = format_uuid_undashed(&uuid);
        let raw_fml = format!("play.example.com\0FML\0198.51.100.44\0{undashed}");
        assert_eq!(
            validate_bungeecord_login(&cfg, peer, &raw_fml),
            Err(BungeeRejectReason::ForgeNotAllowed)
        );
    }
}
