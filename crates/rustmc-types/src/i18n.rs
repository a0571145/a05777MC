//! Server localization language selection (`zh` / `en`).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Active server localization language.
///
/// Defaults to [`ServerLanguage::Zh`] (Simplified Chinese) for full backward
/// compatibility with existing configurations and tests. Switch to
/// [`ServerLanguage::En`] via `language = "en"` in `server.toml` (or
/// `server.en.toml`) or `--lang en` on the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerLanguage {
    #[default]
    #[serde(
        alias = "zh-CN",
        alias = "zh_CN",
        alias = "zh-cn",
        alias = "zh_cn",
        alias = "cn",
        alias = "chinese",
        alias = "ZH"
    )]
    Zh,
    #[serde(
        alias = "en-US",
        alias = "en_US",
        alias = "en-us",
        alias = "en_us",
        alias = "english",
        alias = "EN"
    )]
    En,
}

impl ServerLanguage {
    /// Returns `true` if the active language is English.
    #[inline]
    pub const fn is_en(self) -> bool {
        matches!(self, Self::En)
    }

    /// Returns `true` if the active language is Simplified Chinese.
    #[inline]
    pub const fn is_zh(self) -> bool {
        matches!(self, Self::Zh)
    }

    /// Returns the canonical ISO-639-1 language code (`"zh"` or `"en"`).
    #[inline]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    /// Selects between a Simplified Chinese and an English string slice at zero cost.
    #[inline]
    pub const fn tr<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }

    /// Parses a language string case-insensitively.
    ///
    /// Accepts `"zh"`, `"zh-cn"`, `"zh_cn"`, `"cn"`, `"chinese"`, `"en"`,
    /// `"en-us"`, `"en_us"`, `"english"`.
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh_cn" | "cn" | "chinese" => Some(Self::Zh),
            "en" | "en-us" | "en_us" | "english" => Some(Self::En),
            _ => None,
        }
    }
}

impl fmt::Display for ServerLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl FromStr for ServerLanguage {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s).ok_or_else(|| {
            format!("unsupported server language '{s}' (expected 'zh' or 'en')")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_zh_and_helpers_work() {
        assert_eq!(ServerLanguage::default(), ServerLanguage::Zh);
        assert!(ServerLanguage::Zh.is_zh());
        assert!(!ServerLanguage::Zh.is_en());
        assert_eq!(ServerLanguage::Zh.code(), "zh");
        assert_eq!(ServerLanguage::Zh.to_string(), "zh");
        assert_eq!(ServerLanguage::Zh.tr("中文", "English"), "中文");

        assert!(ServerLanguage::En.is_en());
        assert!(!ServerLanguage::En.is_zh());
        assert_eq!(ServerLanguage::En.code(), "en");
        assert_eq!(ServerLanguage::En.to_string(), "en");
        assert_eq!(ServerLanguage::En.tr("中文", "English"), "English");
    }

    #[test]
    fn parse_str_and_from_str_accept_all_aliases_case_insensitively() {
        for raw in ["zh", "ZH", "zh-CN", "zh_CN", "zh-cn", "zh_cn", "cn", "CN", "chinese", " Chinese "] {
            assert_eq!(ServerLanguage::parse_str(raw), Some(ServerLanguage::Zh), "raw={raw}");
            assert_eq!(raw.parse::<ServerLanguage>().unwrap(), ServerLanguage::Zh);
        }
        for raw in ["en", "EN", "en-US", "en_US", "en-us", "en_us", "english", " English "] {
            assert_eq!(ServerLanguage::parse_str(raw), Some(ServerLanguage::En), "raw={raw}");
            assert_eq!(raw.parse::<ServerLanguage>().unwrap(), ServerLanguage::En);
        }
        assert_eq!(ServerLanguage::parse_str("fr"), None);
        assert!("ja".parse::<ServerLanguage>().is_err());
    }

    #[test]
    fn serde_round_trip_and_aliases() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Wrapper {
            #[serde(default)]
            language: ServerLanguage,
        }

        let default_w: Wrapper = toml::from_str("").unwrap();
        assert_eq!(default_w.language, ServerLanguage::Zh);

        for raw in ["zh", "zh-CN", "zh_CN", "zh-cn", "cn", "chinese"] {
            let parsed: Wrapper = toml::from_str(&format!("language = \"{raw}\"")).unwrap();
            assert_eq!(parsed.language, ServerLanguage::Zh, "raw={raw}");
        }
        for raw in ["en", "en-US", "en_US", "en-us", "english"] {
            let parsed: Wrapper = toml::from_str(&format!("language = \"{raw}\"")).unwrap();
            assert_eq!(parsed.language, ServerLanguage::En, "raw={raw}");
        }

        let serialized_en = toml::to_string(&Wrapper {
            language: ServerLanguage::En,
        })
        .unwrap();
        assert!(serialized_en.contains("language = \"en\""));
        let serialized_zh = toml::to_string(&Wrapper {
            language: ServerLanguage::Zh,
        })
        .unwrap();
        assert!(serialized_zh.contains("language = \"zh\""));
    }
}
