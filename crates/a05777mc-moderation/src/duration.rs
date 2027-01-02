//! Human-readable duration parsing and bilingual (`zh` / `en`) formatting for `a05777mc-moderation`.

use a05777mc_types::ServerLanguage;

/// Upper bound for finite durations (100 years in seconds) to prevent timestamp overflow.
pub const MAX_DURATION_SECS: u64 = 100 * 365 * 86_400;

/// Parsed punishment duration specification.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ParsedDuration {
    /// Finite positive duration in seconds.
    Temporary(u64),
    /// Permanent / non-expiring punishment (`expires_unix_secs = None`).
    Permanent,
}

impl ParsedDuration {
    /// Converts this parsed duration into an optional Unix expiry timestamp relative to `now_unix_secs`.
    pub fn expires_at(self, now_unix_secs: i64) -> Option<i64> {
        match self {
            Self::Permanent => None,
            Self::Temporary(secs) => Some(now_unix_secs.saturating_add(secs as i64)),
        }
    }

    /// Returns the finite duration in seconds, or `None` if permanent.
    pub const fn as_secs(self) -> Option<u64> {
        match self {
            Self::Permanent => None,
            Self::Temporary(secs) => Some(secs),
        }
    }
}

/// Parses a human-readable duration token into [`ParsedDuration`].
///
/// Supported forms:
/// - Permanent keywords: `perm`, `permanent`, `forever`, `永久` (case-insensitive)
/// - Single units: `30s`, `10m`, `2h`, `7d`, `1w` (and common aliases like `sec`, `min`, `hr`, `day`, `wk`)
/// - Compound units: `1d12h30m`, `1w2d3h4m5s`
///
/// Rejects empty strings, bare numbers without units, zero durations (`0s`), unknown units,
/// and overflowing values.
pub fn parse_duration(input: &str) -> Option<ParsedDuration> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.eq_ignore_ascii_case("perm")
        || trimmed.eq_ignore_ascii_case("permanent")
        || trimmed.eq_ignore_ascii_case("forever")
        || trimmed == "永久"
    {
        return Some(ParsedDuration::Permanent);
    }

    let bytes = trimmed.as_bytes();
    let mut idx = 0usize;
    let mut total: u64 = 0;
    let mut segments = 0usize;

    while idx < bytes.len() {
        let num_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == num_start {
            return None;
        }
        let qty: u64 = trimmed[num_start..idx].parse().ok()?;

        let unit_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_alphabetic() {
            idx += 1;
        }
        if idx == unit_start {
            return None;
        }

        let unit = &trimmed[unit_start..idx];
        let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
            "d" | "day" | "days" => 86_400,
            "w" | "wk" | "wks" | "week" | "weeks" => 604_800,
            _ => return None,
        };

        let part = qty.checked_mul(multiplier)?;
        total = total.checked_add(part)?;
        segments += 1;
    }

    if segments == 0 || total == 0 || total > MAX_DURATION_SECS {
        return None;
    }

    Some(ParsedDuration::Temporary(total))
}

/// Formats a finite duration in seconds in Simplified Chinese or English.
///
/// Examples:
/// - `zh`: `"2天 3小时 15分钟"`, `"45秒"`
/// - `en`: `"2d 3h 15m"`, `"45s"`
pub fn format_duration_secs(total_secs: u64, lang: ServerLanguage) -> String {
    if total_secs == 0 {
        return lang.tr("0秒", "0s").to_string();
    }

    let days = total_secs / 86_400;
    let rem = total_secs % 86_400;
    let hours = rem / 3_600;
    let rem = rem % 3_600;
    let mins = rem / 60;
    let secs = rem % 60;

    let mut parts = Vec::with_capacity(4);
    if lang.is_en() {
        if days > 0 {
            parts.push(format!("{days}d"));
        }
        if hours > 0 {
            parts.push(format!("{hours}h"));
        }
        if mins > 0 {
            parts.push(format!("{mins}m"));
        }
        if secs > 0 {
            parts.push(format!("{secs}s"));
        }
    } else {
        if days > 0 {
            parts.push(format!("{days}天"));
        }
        if hours > 0 {
            parts.push(format!("{hours}小时"));
        }
        if mins > 0 {
            parts.push(format!("{mins}分钟"));
        }
        if secs > 0 {
            parts.push(format!("{secs}秒"));
        }
    }

    parts.join(" ")
}

/// Formats an optional duration (`None` = permanent) in `zh` or `en`.
pub fn format_duration_opt(duration_secs: Option<u64>, lang: ServerLanguage) -> String {
    match duration_secs {
        None => lang.tr("永久", "Permanent").to_string(),
        Some(secs) => format_duration_secs(secs, lang),
    }
}

/// Formats remaining time until `expires_unix_secs` relative to `now_unix_secs` (`None` = permanent).
pub fn format_remaining_duration(
    expires_unix_secs: Option<i64>,
    now_unix_secs: i64,
    lang: ServerLanguage,
) -> String {
    match expires_unix_secs {
        None => lang.tr("永久", "Permanent").to_string(),
        Some(exp) => {
            let remaining = exp.saturating_sub(now_unix_secs).max(0) as u64;
            format_duration_secs(remaining, lang)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_compound_and_permanent_durations() {
        assert_eq!(parse_duration("30s"), Some(ParsedDuration::Temporary(30)));
        assert_eq!(parse_duration("10m"), Some(ParsedDuration::Temporary(600)));
        assert_eq!(parse_duration("2h"), Some(ParsedDuration::Temporary(7_200)));
        assert_eq!(
            parse_duration("7d"),
            Some(ParsedDuration::Temporary(7 * 86_400))
        );
        assert_eq!(
            parse_duration("1w"),
            Some(ParsedDuration::Temporary(7 * 86_400))
        );
        assert_eq!(
            parse_duration("1d12h30m"),
            Some(ParsedDuration::Temporary(86_400 + 12 * 3_600 + 30 * 60))
        );
        assert_eq!(
            parse_duration(" 2W1d4h5m6s "),
            Some(ParsedDuration::Temporary(
                2 * 604_800 + 86_400 + 4 * 3_600 + 5 * 60 + 6
            ))
        );
        assert_eq!(parse_duration("perm"), Some(ParsedDuration::Permanent));
        assert_eq!(parse_duration("PERMANENT"), Some(ParsedDuration::Permanent));
        assert_eq!(parse_duration("forever"), Some(ParsedDuration::Permanent));
        assert_eq!(parse_duration("永久"), Some(ParsedDuration::Permanent));
    }

    #[test]
    fn reject_invalid_and_zero_durations() {
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("   "), None);
        assert_eq!(parse_duration("0s"), None);
        assert_eq!(parse_duration("0d0h0m"), None);
        assert_eq!(parse_duration("123"), None);
        assert_eq!(parse_duration("spamming"), None);
        assert_eq!(parse_duration("10x"), None);
        assert_eq!(parse_duration("1d-2h"), None);
        assert_eq!(parse_duration("-5m"), None);
        assert_eq!(parse_duration("999999999999999999999d"), None);
        assert_eq!(parse_duration("50000d"), None);
    }

    #[test]
    fn format_remaining_zh_and_en() {
        let two_d_3h_15m = 2 * 86_400 + 3 * 3_600 + 15 * 60;
        assert_eq!(
            format_duration_secs(two_d_3h_15m, ServerLanguage::Zh),
            "2天 3小时 15分钟"
        );
        assert_eq!(
            format_duration_secs(two_d_3h_15m, ServerLanguage::En),
            "2d 3h 15m"
        );
        assert_eq!(format_duration_secs(45, ServerLanguage::Zh), "45秒");
        assert_eq!(format_duration_secs(45, ServerLanguage::En), "45s");
        assert_eq!(
            format_remaining_duration(None, 1_000, ServerLanguage::Zh),
            "永久"
        );
        assert_eq!(
            format_remaining_duration(None, 1_000, ServerLanguage::En),
            "Permanent"
        );
        assert_eq!(
            format_remaining_duration(Some(1_045), 1_000, ServerLanguage::Zh),
            "45秒"
        );
        assert_eq!(
            format_remaining_duration(Some(1_045), 1_000, ServerLanguage::En),
            "45s"
        );
        assert_eq!(
            format_remaining_duration(Some(900), 1_000, ServerLanguage::En),
            "0s"
        );
    }
}
