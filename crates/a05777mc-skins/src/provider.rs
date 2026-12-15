//! Pluggable [`SkinProvider`] abstraction and pure-Rust TLS [`MojangSkinProvider`].

use crate::config::{is_valid_mc_username, SkinsConfig};
use anyhow::{anyhow, bail};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

/// Maximum response body size accepted from remote skin APIs (64 KiB).
pub const MAX_SKIN_HTTP_BODY_BYTES: u64 = 64 * 1024;

const MOJANG_PROFILE_BASE_URL: &str = "https://api.mojang.com/users/profiles/minecraft";
const MOJANG_SESSION_BASE_URL: &str = "https://sessionserver.mojang.com/session/minecraft/profile";
const ASHCON_USER_BASE_URL: &str = "https://api.ashcon.app/mojang/v2/user";

/// Signed Minecraft `"textures"` property payload returned by a [`SkinProvider`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkinTexture {
    pub value: String,
    pub signature: String,
}

/// Pluggable backend for resolving a Minecraft username to its signed skin texture.
pub trait SkinProvider: Send + Sync {
    /// Resolves `username` to `Ok(Some(SkinTexture))`, `Ok(None)` if no skin/account exists,
    /// or `Err(...)` on transient network/API errors.
    fn fetch_skin(&self, username: &str) -> anyhow::Result<Option<SkinTexture>>;
}

enum HttpOutcome {
    Body(Vec<u8>),
    NotFound,
    Retryable(anyhow::Error),
    Fatal(anyhow::Error),
}

/// Production [`SkinProvider`] backed by Mojang's official HTTPS APIs with optional Ashcon
/// fallback, powered by `ureq` + `rustls` (zero OpenSSL / native C TLS dependencies).
pub struct MojangSkinProvider {
    config: Arc<RwLock<SkinsConfig>>,
    mojang_profile_base: String,
    mojang_session_base: String,
    ashcon_user_base: String,
    cached_agent: Mutex<(u64, ureq::Agent)>,
}

impl MojangSkinProvider {
    /// Creates a [`MojangSkinProvider`] using live timeout and fallback settings from `config`.
    pub fn new(config: Arc<RwLock<SkinsConfig>>) -> Self {
        let timeout_secs = config.read().effective_http_timeout_secs();
        let agent = Self::build_agent(Duration::from_secs(timeout_secs));
        Self {
            config,
            mojang_profile_base: MOJANG_PROFILE_BASE_URL.to_string(),
            mojang_session_base: MOJANG_SESSION_BASE_URL.to_string(),
            ashcon_user_base: ASHCON_USER_BASE_URL.to_string(),
            cached_agent: Mutex::new((timeout_secs, agent)),
        }
    }

    /// Creates a [`MojangSkinProvider`] with static `timeout_secs` and `fallback_api_enabled`.
    pub fn with_settings(timeout_secs: u64, fallback_api_enabled: bool) -> Self {
        let cfg = SkinsConfig {
            http_timeout_secs: timeout_secs.clamp(1, 30),
            fallback_api_enabled,
            ..SkinsConfig::default()
        };
        Self::new(Arc::new(RwLock::new(cfg)))
    }

    /// Creates a [`MojangSkinProvider`] pointing at custom endpoint base URLs (for local testing).
    pub fn with_base_urls(
        config: Arc<RwLock<SkinsConfig>>,
        mojang_profile_base: impl Into<String>,
        mojang_session_base: impl Into<String>,
        ashcon_user_base: impl Into<String>,
    ) -> Self {
        let timeout_secs = config.read().effective_http_timeout_secs();
        let agent = Self::build_agent(Duration::from_secs(timeout_secs));
        Self {
            config,
            mojang_profile_base: mojang_profile_base.into().trim_end_matches('/').to_string(),
            mojang_session_base: mojang_session_base.into().trim_end_matches('/').to_string(),
            ashcon_user_base: ashcon_user_base.into().trim_end_matches('/').to_string(),
            cached_agent: Mutex::new((timeout_secs, agent)),
        }
    }

    fn agent_for_timeout(&self, timeout_secs: u64) -> ureq::Agent {
        let mut guard = self.cached_agent.lock();
        if guard.0 != timeout_secs {
            guard.1 = Self::build_agent(Duration::from_secs(timeout_secs));
            guard.0 = timeout_secs;
        }
        guard.1.clone()
    }

    fn build_agent(timeout: Duration) -> ureq::Agent {
        ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .timeout(timeout)
            .user_agent("a05777MC-Skins/0.1")
            .build()
    }

    fn fetch_json_bytes(agent: &ureq::Agent, url: &str) -> HttpOutcome {
        match agent.get(url).call() {
            Ok(resp) => {
                if resp.status() == 204 {
                    return HttpOutcome::NotFound;
                }
                match read_limited_body(resp, MAX_SKIN_HTTP_BODY_BYTES) {
                    Ok(bytes) => HttpOutcome::Body(bytes),
                    Err(err) => HttpOutcome::Fatal(err),
                }
            }
            Err(ureq::Error::Status(status, _)) => match status {
                204 | 404 => HttpOutcome::NotFound,
                429 | 500..=599 => {
                    HttpOutcome::Retryable(anyhow!("远程皮肤接口返回 HTTP {status}"))
                }
                _ => HttpOutcome::Fatal(anyhow!("远程皮肤接口返回异常状态码 HTTP {status}")),
            },
            Err(ureq::Error::Transport(transport)) => {
                HttpOutcome::Retryable(anyhow!("皮肤接口网络请求失败: {transport}"))
            }
        }
    }

    fn fetch_from_mojang(
        &self,
        agent: &ureq::Agent,
        username: &str,
    ) -> Result<Option<SkinTexture>, (bool, anyhow::Error)> {
        let profile_url = format!("{}/{username}", self.mojang_profile_base);
        let uuid_bytes = match Self::fetch_json_bytes(agent, &profile_url) {
            HttpOutcome::Body(b) => b,
            HttpOutcome::NotFound => return Ok(None),
            HttpOutcome::Retryable(e) => return Err((true, e)),
            HttpOutcome::Fatal(e) => return Err((false, e)),
        };
        let uuid_hex = parse_mojang_uuid_response(&uuid_bytes).map_err(|e| (false, e))?;

        let session_url = format!("{}/{uuid_hex}?unsigned=false", self.mojang_session_base);
        let session_bytes = match Self::fetch_json_bytes(agent, &session_url) {
            HttpOutcome::Body(b) => b,
            HttpOutcome::NotFound => return Ok(None),
            HttpOutcome::Retryable(e) => return Err((true, e)),
            HttpOutcome::Fatal(e) => return Err((false, e)),
        };
        parse_mojang_profile_response(&session_bytes).map_err(|e| (false, e))
    }

    fn fetch_from_ashcon(
        &self,
        agent: &ureq::Agent,
        username: &str,
    ) -> anyhow::Result<Option<SkinTexture>> {
        let url = format!("{}/{username}", self.ashcon_user_base);
        let bytes = match Self::fetch_json_bytes(agent, &url) {
            HttpOutcome::Body(b) => b,
            HttpOutcome::NotFound => return Ok(None),
            HttpOutcome::Retryable(e) | HttpOutcome::Fatal(e) => return Err(e),
        };
        parse_ashcon_response(&bytes)
    }
}

impl SkinProvider for MojangSkinProvider {
    fn fetch_skin(&self, username: &str) -> anyhow::Result<Option<SkinTexture>> {
        if !is_valid_mc_username(username) {
            bail!("无效的 Minecraft 用户名: {username}");
        }

        let (timeout_secs, fallback_enabled) = {
            let cfg = self.config.read();
            (cfg.effective_http_timeout_secs(), cfg.fallback_api_enabled)
        };
        let agent = self.agent_for_timeout(timeout_secs);

        match self.fetch_from_mojang(&agent, username) {
            Ok(result) => Ok(result),
            Err((retryable, mojang_err)) => {
                if retryable && fallback_enabled {
                    tracing::debug!(
                        username = %username,
                        error = %mojang_err,
                        "Mojang 皮肤接口不可用，正在尝试 Ashcon 备用接口"
                    );
                    match self.fetch_from_ashcon(&agent, username) {
                        Ok(result) => Ok(result),
                        Err(ashcon_err) => Err(anyhow!(
                            "Mojang 与 Ashcon 皮肤接口均请求失败 (Mojang: {mojang_err}; Ashcon: {ashcon_err})"
                        )),
                    }
                } else {
                    Err(mojang_err)
                }
            }
        }
    }
}

fn read_limited_body(resp: ureq::Response, max_bytes: u64) -> anyhow::Result<Vec<u8>> {
    if let Some(len_str) = resp.header("Content-Length") {
        if let Ok(len) = len_str.trim().parse::<u64>() {
            if len > max_bytes {
                bail!("皮肤接口响应体过大 ({len} 字节 > 上限 {max_bytes} 字节)");
            }
        }
    }
    let mut buf = Vec::new();
    resp.into_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        bail!("皮肤接口响应体超过 {max_bytes} 字节限制");
    }
    Ok(buf)
}

#[derive(Deserialize)]
struct MojangUuidResponse {
    id: String,
}

#[derive(Deserialize)]
struct MojangSessionResponse {
    #[serde(default)]
    properties: Vec<MojangSessionProperty>,
}

#[derive(Deserialize)]
struct MojangSessionProperty {
    name: String,
    value: String,
    #[serde(default)]
    signature: Option<String>,
}

#[derive(Deserialize)]
struct AshconUserResponse {
    #[serde(default)]
    textures: Option<AshconTextures>,
}

#[derive(Deserialize)]
struct AshconTextures {
    #[serde(default)]
    raw: Option<AshconRawTexture>,
}

#[derive(Deserialize)]
struct AshconRawTexture {
    #[serde(default)]
    value: String,
    #[serde(default)]
    signature: String,
}

/// Parses `GET /users/profiles/minecraft/{username}` and validates the 32-char hex UUID.
pub(crate) fn parse_mojang_uuid_response(body: &[u8]) -> anyhow::Result<String> {
    let parsed: MojangUuidResponse = serde_json::from_slice(body)?;
    let id = parsed.id.trim();
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("Mojang 返回了无效的 32 位 UUID: {id}");
    }
    Ok(id.to_ascii_lowercase())
}

/// Parses `GET /session/minecraft/profile/{uuid}?unsigned=false` and extracts signed `"textures"`.
pub(crate) fn parse_mojang_profile_response(body: &[u8]) -> anyhow::Result<Option<SkinTexture>> {
    let parsed: MojangSessionResponse = serde_json::from_slice(body)?;
    for prop in parsed.properties {
        if prop.name == "textures" {
            let value = prop.value.trim();
            let signature = prop.signature.as_deref().map(str::trim).unwrap_or("");
            if !value.is_empty() && !signature.is_empty() {
                return Ok(Some(SkinTexture {
                    value: value.to_string(),
                    signature: signature.to_string(),
                }));
            }
        }
    }
    Ok(None)
}

/// Parses `GET https://api.ashcon.app/mojang/v2/user/{username}` and extracts `textures.raw`.
pub(crate) fn parse_ashcon_response(body: &[u8]) -> anyhow::Result<Option<SkinTexture>> {
    let parsed: AshconUserResponse = serde_json::from_slice(body)?;
    let Some(raw) = parsed.textures.and_then(|t| t.raw) else {
        return Ok(None);
    };
    let value = raw.value.trim();
    let signature = raw.signature.trim();
    if value.is_empty() || signature.is_empty() {
        return Ok(None);
    }
    Ok(Some(SkinTexture {
        value: value.to_string(),
        signature: signature.to_string(),
    }))
}
