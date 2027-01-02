//! TOML configuration model for `a05777mc-social`.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default Chinese configuration file path.
pub const DEFAULT_CONFIG_PATH: &str = "config/social.toml";
/// Default English configuration file path.
pub const DEFAULT_CONFIG_EN_PATH: &str = "config/social.en.toml";
/// Default persistent social JSON file path.
pub const DEFAULT_DATA_PATH: &str = "data/social.json";

/// Runtime configuration for `a05777mc-social`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_max_friends")]
    pub max_friends: usize,
    #[serde(default = "default_expiry_secs")]
    pub friend_request_expiry_secs: u64,
    #[serde(default = "default_true")]
    pub friend_join_quit_notify: bool,
    #[serde(default = "default_friends_list_page_size")]
    pub friends_list_page_size: usize,
    #[serde(default = "default_true")]
    pub private_message_enabled: bool,
    #[serde(default = "default_max_chat_len")]
    pub private_message_max_len: usize,
    #[serde(default = "default_max_party_size")]
    pub max_party_size: usize,
    #[serde(default = "default_expiry_secs")]
    pub party_invite_expiry_secs: u64,
    #[serde(default = "default_party_offline_grace_secs")]
    pub party_offline_grace_secs: u64,
    #[serde(default = "default_true")]
    pub party_auto_follow_lobby: bool,
    #[serde(default = "default_party_duel_mode")]
    pub default_party_duel_mode: String,
    #[serde(default = "default_max_chat_len")]
    pub party_chat_max_len: usize,
}

const fn default_true() -> bool {
    true
}

const fn default_max_friends() -> usize {
    100
}

const fn default_expiry_secs() -> u64 {
    60
}

const fn default_friends_list_page_size() -> usize {
    8
}

const fn default_max_chat_len() -> usize {
    256
}

const fn default_max_party_size() -> usize {
    8
}

const fn default_party_offline_grace_secs() -> u64 {
    60
}

fn default_party_duel_mode() -> String {
    "classic".to_string()
}

impl Default for SocialConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            max_friends: default_max_friends(),
            friend_request_expiry_secs: default_expiry_secs(),
            friend_join_quit_notify: default_true(),
            friends_list_page_size: default_friends_list_page_size(),
            private_message_enabled: default_true(),
            private_message_max_len: default_max_chat_len(),
            max_party_size: default_max_party_size(),
            party_invite_expiry_secs: default_expiry_secs(),
            party_offline_grace_secs: default_party_offline_grace_secs(),
            party_auto_follow_lobby: default_true(),
            default_party_duel_mode: default_party_duel_mode(),
            party_chat_max_len: default_max_chat_len(),
        }
    }
}

impl SocialConfig {
    /// Loads a [`SocialConfig`] from `path`, falling back to [`SocialConfig::default`] if the
    /// file does not exist.
    pub fn load_or_default(path: &Path) -> anyhow::Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&raw)?;
        Ok(parsed.sanitized())
    }

    /// Clamps configuration bounds to safe runtime minimums.
    pub fn sanitized(mut self) -> Self {
        self.max_friends = self.max_friends.max(1);
        self.friend_request_expiry_secs = self.friend_request_expiry_secs.max(5);
        self.friends_list_page_size = self.friends_list_page_size.max(1);
        self.private_message_max_len = self.private_message_max_len.max(16);
        self.max_party_size = self.max_party_size.max(2);
        self.party_invite_expiry_secs = self.party_invite_expiry_secs.max(5);
        self.party_chat_max_len = self.party_chat_max_len.max(16);
        let mode = self.default_party_duel_mode.trim().to_ascii_lowercase();
        self.default_party_duel_mode = if mode.is_empty() {
            default_party_duel_mode()
        } else {
            mode
        };
        self
    }
}
