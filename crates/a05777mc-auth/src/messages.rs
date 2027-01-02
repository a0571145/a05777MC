//! Bilingual (`ServerLanguage::Zh` / `ServerLanguage::En`) user-facing messages for
//! `a05777mc-auth`.

use crate::config::PERM_AUTH_ADMIN;
use crate::crypto::PasswordValidationError;
use crate::storage::AuthAccount;
use a05777mc_types::{ChatComponent, ServerLanguage};

/// Chat prefix for authentication messages.
pub fn prefix(lang: ServerLanguage) -> &'static str {
    lang.tr("§8[§b登录验证§8] §r", "§8[§bAuth§8] §r")
}

fn prefixed(lang: ServerLanguage, body: &str) -> ChatComponent {
    ChatComponent::from_legacy_str(&format!("{}{body}", prefix(lang)))
}

// ---------------------------------------------------------------------------
// Pre-authentication prompts (chat / title / subtitle / action bar)
// ---------------------------------------------------------------------------

pub fn prompt_register_chat(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§e请先注册账号：§f/register <密码> <确认密码>",
            "§ePlease register first: §f/register <password> <confirm>",
        ),
    )
}

pub fn prompt_register_title(lang: ServerLanguage) -> ChatComponent {
    ChatComponent::from_legacy_str(lang.tr("§e请注册账号", "§ePlease Register"))
}

pub fn prompt_register_subtitle(lang: ServerLanguage) -> ChatComponent {
    ChatComponent::from_legacy_str(lang.tr(
        "§7输入 §f/register <密码> <确认密码>",
        "§7Use §f/register <password> <confirm>",
    ))
}

pub fn prompt_register_actionbar(lang: ServerLanguage, remaining_secs: u64) -> ChatComponent {
    let text = if lang.is_en() {
        format!("§eUse §f/register <password> <confirm> §eto register §7({remaining_secs}s left)")
    } else {
        format!("§e请使用 §f/register <密码> <确认密码> §e注册 §7(剩余 {remaining_secs} 秒)")
    };
    ChatComponent::from_legacy_str(&text)
}

pub fn prompt_login_chat(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§e请输入密码登录：§f/login <密码>",
            "§ePlease log in: §f/login <password>",
        ),
    )
}

pub fn prompt_login_title(lang: ServerLanguage) -> ChatComponent {
    ChatComponent::from_legacy_str(lang.tr("§e请登录账号", "§ePlease Log In"))
}

pub fn prompt_login_subtitle(lang: ServerLanguage) -> ChatComponent {
    ChatComponent::from_legacy_str(lang.tr("§7输入 §f/login <密码>", "§7Use §f/login <password>"))
}

pub fn prompt_login_actionbar(lang: ServerLanguage, remaining_secs: u64) -> ChatComponent {
    let text = if lang.is_en() {
        format!("§eUse §f/login <password> §eto log in §7({remaining_secs}s left)")
    } else {
        format!("§e请使用 §f/login <密码> §e登录 §7(剩余 {remaining_secs} 秒)")
    };
    ChatComponent::from_legacy_str(&text)
}

// ---------------------------------------------------------------------------
// Session resume & success messages
// ---------------------------------------------------------------------------

pub fn session_resumed(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§a已自动恢复登录会话，欢迎回来！",
            "§aSession restored automatically. Welcome back!",
        ),
    )
}

pub fn register_success(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§a注册成功，欢迎进入服务器！",
            "§aRegistration complete. Welcome!",
        ),
    )
}

pub fn login_success(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr("§a登录成功，欢迎回来！", "§aLogged in successfully. Welcome back!"),
    )
}

pub fn password_changed(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr("§a密码修改成功。", "§aYour password has been updated."),
    )
}

pub fn logout_success(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§e你已退出登录，请使用 §f/login <密码> §e重新验证。",
            "§eYou have logged out. Use §f/login <password> §eto log back in.",
        ),
    )
}

pub fn unregister_success(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§e账号已注销，如需继续游玩请重新注册。",
            "§eYour account has been unregistered. Register again to continue.",
        ),
    )
}

// ---------------------------------------------------------------------------
// Player command usage hints
// ---------------------------------------------------------------------------

pub fn usage_register(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用法：§f/register <密码> <确认密码>",
            "§cUsage: §f/register <password> <confirm>",
        ),
    )
}

pub fn usage_register_extra_args(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用法：§f/register <密码> <确认密码> §7（密码中不能包含空格）",
            "§cUsage: §f/register <password> <confirm> §7(passwords cannot contain spaces)",
        ),
    )
}

pub fn usage_login(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr("§c用法：§f/login <密码>", "§cUsage: §f/login <password>"),
    )
}

pub fn usage_login_extra_args(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用法：§f/login <密码> §7（密码中不能包含空格）",
            "§cUsage: §f/login <password> §7(passwords cannot contain spaces)",
        ),
    )
}

pub fn usage_changepassword(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用法：§f/changepassword <旧密码> <新密码>",
            "§cUsage: §f/changepassword <oldPassword> <newPassword>",
        ),
    )
}

pub fn usage_changepassword_extra_args(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用法：§f/changepassword <旧密码> <新密码> §7（密码中不能包含空格）",
            "§cUsage: §f/changepassword <oldPassword> <newPassword> §7(passwords cannot contain spaces)",
        ),
    )
}

pub fn usage_logout(lang: ServerLanguage) -> ChatComponent {
    prefixed(lang, lang.tr("§c用法：§f/logout", "§cUsage: §f/logout"))
}

pub fn usage_unregister(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用法：§f/unregister <当前密码>",
            "§cUsage: §f/unregister <currentPassword>",
        ),
    )
}

// ---------------------------------------------------------------------------
// Error, validation, lockout, and kick messages
// ---------------------------------------------------------------------------

pub fn already_logged_in(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr("§c你已经登录了。", "§cYou are already logged in."),
    )
}

pub fn not_logged_in(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr("§c请先登录后再执行该操作。", "§cYou must log in first."),
    )
}

pub fn already_registered(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c该账号已注册，请使用 §f/login <密码> §c登录。",
            "§cThis account is already registered. Use §f/login <password>§c.",
        ),
    )
}

pub fn not_registered(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c该账号尚未注册，请使用 §f/register <密码> <确认密码> §c注册。",
            "§cThis account is not registered yet. Use §f/register <password> <confirm>§c.",
        ),
    )
}

pub fn passwords_do_not_match(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c两次输入的密码不一致，请重试。",
            "§cPasswords do not match. Please try again.",
        ),
    )
}

pub fn wrong_password(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr("§c密码错误，请重试。", "§cIncorrect password. Please try again."),
    )
}

pub fn wrong_password_attempts(lang: ServerLanguage, remaining: u32) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cIncorrect password. §e{remaining} §cattempt(s) remaining.")
    } else {
        format!("§c密码错误，还剩 §e{remaining} §c次尝试机会。")
    };
    prefixed(lang, &body)
}

pub fn password_validation_error(
    lang: ServerLanguage,
    err: &PasswordValidationError,
) -> ChatComponent {
    let body = match err {
        PasswordValidationError::TooShort { min } => {
            if lang.is_en() {
                format!("§cPassword must be at least §e{min} §ccharacters long.")
            } else {
                format!("§c密码长度不能少于 §e{min} §c个字符。")
            }
        }
        PasswordValidationError::TooLong { max } => {
            if lang.is_en() {
                format!("§cPassword must be at most §e{max} §ccharacters long.")
            } else {
                format!("§c密码长度不能超过 §e{max} §c个字符。")
            }
        }
        PasswordValidationError::Utf16TooLong { max_utf16 } => {
            if lang.is_en() {
                format!(
                    "§cPassword is too long for Minecraft chat (max §e{max_utf16} §cUTF-16 code units)."
                )
            } else {
                format!(
                    "§c密码编码过长，超出聊天长度限制（最多 §e{max_utf16} §c个 UTF-16 单元）。"
                )
            }
        }
        PasswordValidationError::ContainsWhitespace => lang
            .tr(
                "§c密码不能包含空格或空白字符。",
                "§cPassword cannot contain spaces or whitespace.",
            )
            .to_string(),
        PasswordValidationError::ContainsControlChar => lang
            .tr(
                "§c密码不能包含不可见控制字符。",
                "§cPassword cannot contain control characters.",
            )
            .to_string(),
        PasswordValidationError::ContainsIllegalChar => lang
            .tr(
                "§c密码不能包含 § 符号或不可见格式字符。",
                "§cPassword cannot contain section signs (§) or invisible format characters.",
            )
            .to_string(),
        PasswordValidationError::MatchesUsername => lang
            .tr(
                "§c密码不能与你的用户名相同。",
                "§cPassword cannot be the same as your username.",
            )
            .to_string(),
        PasswordValidationError::TooWeak => lang
            .tr(
                "§c该密码过于简单，请换一个更安全的密码。",
                "§cThat password is too common. Please choose a stronger one.",
            )
            .to_string(),
    };
    prefixed(lang, &body)
}

pub fn invalid_username(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c用户名格式无效（仅支持 1~16 位字母、数字和下划线）。",
            "§cInvalid username (must be 1-16 ASCII letters, digits, or underscores).",
        ),
    )
}

pub fn kick_exact_case_mismatch(lang: ServerLanguage, existing_name: &str) -> ChatComponent {
    let text = if lang.is_en() {
        format!(
            "§cUsername case mismatch.\n§fPlease reconnect using the registered name §e{existing_name}§f."
        )
    } else {
        format!("§c用户名大小写不匹配。\n§f请使用已注册的用户名 §e{existing_name} §f重新加入服务器。")
    };
    ChatComponent::from_legacy_str(&text)
}

pub fn ip_registration_limit(lang: ServerLanguage, limit: usize) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cYour IP has reached the maximum number of registered accounts (§e{limit}§c).")
    } else {
        format!("§c当前 IP 已达到最大注册账号数限制（§e{limit}§c 个）。")
    };
    prefixed(lang, &body)
}

pub fn storage_capacity_reached(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c服务器注册账号数已达上限，请联系管理员。",
            "§cAccount storage capacity is full. Please contact an administrator.",
        ),
    )
}

pub fn locked_out(lang: ServerLanguage, remaining_secs: u64) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cToo many failed attempts. Please try again in §e{remaining_secs} §csecond(s).")
    } else {
        format!("§c密码错误次数过多，请在 §e{remaining_secs} §c秒后再试。")
    };
    prefixed(lang, &body)
}

pub fn kick_locked_out(lang: ServerLanguage, remaining_secs: u64) -> ChatComponent {
    let text = if lang.is_en() {
        format!(
            "§cToo many failed login attempts.\n§fPlease wait §e{remaining_secs} §fsecond(s) before reconnecting."
        )
    } else {
        format!("§c密码错误次数过多，账号已暂时锁定。\n§f请在 §e{remaining_secs} §f秒后重新连接。")
    };
    ChatComponent::from_legacy_str(&text)
}

pub fn kick_auth_timeout(lang: ServerLanguage) -> ChatComponent {
    ChatComponent::from_legacy_str(lang.tr(
        "§c登录验证超时。\n§f请重新连接服务器并及时完成登录或注册。",
        "§cAuthentication timed out.\n§fPlease reconnect and log in or register promptly.",
    ))
}

pub fn action_blocked(lang: ServerLanguage, registered: bool) -> ChatComponent {
    let body = if registered {
        lang.tr(
            "§c请先使用 §f/login <密码> §c登录后再操作。",
            "§cPlease log in with §f/login <password> §cbefore doing that.",
        )
    } else {
        lang.tr(
            "§c请先使用 §f/register <密码> <确认密码> §c注册后再操作。",
            "§cPlease register with §f/register <password> <confirm> §cbefore doing that.",
        )
    };
    prefixed(lang, body)
}

pub fn command_blocked(lang: ServerLanguage, registered: bool) -> ChatComponent {
    let body = if registered {
        lang.tr(
            "§c未登录前无法使用此指令，请先输入 §f/login <密码>§c。",
            "§cYou cannot use that command before logging in. Use §f/login <password>§c.",
        )
    } else {
        lang.tr(
            "§c未注册前无法使用此指令，请先输入 §f/register <密码> <确认密码>§c。",
            "§cYou cannot use that command before registering. Use §f/register <password> <confirm>§c.",
        )
    };
    prefixed(lang, body)
}

pub fn storage_locked(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c账号数据文件处于保护锁定状态，暂时无法修改，请联系管理员检查日志。",
            "§cAccount storage is locked to protect existing data. Please contact an administrator.",
        ),
    )
}

pub fn storage_locked_read(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c账号数据文件读取失败，当前处于保护锁定状态，暂时无法读取或验证账号，请联系管理员检查日志。",
            "§cAccount storage failed to load and is currently locked. Accounts cannot be read or verified until an administrator fixes the file.",
        ),
    )
}

pub fn cannot_logout_in_match(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c你当前正在对局中，请先退出对局后再使用 §f/logout§c。",
            "§cYou cannot log out while in an active match. Please leave the match first.",
        ),
    )
}

pub fn cannot_unregister_in_match(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c你当前正在对局中，请先退出对局后再注销账号。",
            "§cYou cannot unregister your account while in an active match. Please leave the match first.",
        ),
    )
}

pub fn cannot_logout_in_replay(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c观看回放期间无法使用 §f/logout§c，请先输入 §f/replay leave §c退出回放。",
            "§cYou cannot log out while watching a replay. Please run §f/replay leave §cfirst.",
        ),
    )
}

pub fn cannot_unregister_in_replay(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c观看回放期间无法注销账号，请先输入 §f/replay leave §c退出回放。",
            "§cYou cannot unregister your account while watching a replay. Please run §f/replay leave §cfirst.",
        ),
    )
}

pub fn logout_cooldown(lang: ServerLanguage, remaining_secs: u64) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cPlease wait §e{remaining_secs} §csecond(s) before logging out again.")
    } else {
        format!("§c操作过于频繁，请在 §e{remaining_secs} §c秒后再退出登录。")
    };
    prefixed(lang, &body)
}

pub fn player_only_command(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c该指令仅限在线玩家使用。",
            "§cThis command can only be used by an in-game player.",
        ),
    )
}

pub fn no_permission(lang: ServerLanguage) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cYou do not have permission to do that (requires §e{PERM_AUTH_ADMIN}§c).")
    } else {
        format!("§c你没有权限执行此操作（需要权限：§e{PERM_AUTH_ADMIN}§c）。")
    };
    prefixed(lang, &body)
}

pub fn auth_disabled(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§e当前服务器未启用密码登录验证。",
            "§ePassword authentication is currently disabled on this server.",
        ),
    )
}

pub fn internal_error(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c处理认证请求时发生内部错误，请稍后再试。",
            "§cAn internal error occurred while processing authentication. Please try again.",
        ),
    )
}

pub fn auth_busy(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c验证繁忙，请稍后再试。",
            "§cAuthentication service is busy, please try again shortly.",
        ),
    )
}

pub fn new_password_same_as_old(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§c新密码不能与旧密码相同。",
            "§cNew password cannot be the same as your current password.",
        ),
    )
}

// ---------------------------------------------------------------------------
// Admin command usage & responses (/auth ...)
// ---------------------------------------------------------------------------

pub fn admin_usage_lines(lang: ServerLanguage) -> Vec<ChatComponent> {
    if lang.is_en() {
        vec![
            prefixed(lang, "§fAdmin Commands:"),
            ChatComponent::from_legacy_str(
                "§7- §e/auth register <player> <password> §7Register an account for a player",
            ),
            ChatComponent::from_legacy_str(
                "§7- §e/auth changepassword <player> <newPassword> §7Reset a player's password",
            ),
            ChatComponent::from_legacy_str(
                "§7- §e/auth unregister <player> §7Delete a registered account",
            ),
            ChatComponent::from_legacy_str(
                "§7- §e/auth forcelogin <player> §7Force-authenticate an online player",
            ),
            ChatComponent::from_legacy_str(
                "§7- §e/auth info <player> §7Inspect account details",
            ),
            ChatComponent::from_legacy_str(
                "§7- §e/auth reload §7Reload config/auth.toml",
            ),
        ]
    } else {
        vec![
            prefixed(lang, "§f管理员指令用法："),
            ChatComponent::from_legacy_str(
                "§7- §e/auth register <玩家名> <密码> §7为指定玩家注册账号",
            ),
            ChatComponent::from_legacy_str(
                "§7- §e/auth changepassword <玩家名> <新密码> §7重置指定玩家密码",
            ),
            ChatComponent::from_legacy_str("§7- §e/auth unregister <玩家名> §7注销指定账号"),
            ChatComponent::from_legacy_str(
                "§7- §e/auth forcelogin <在线玩家> §7强制放行在线玩家通过登录验证",
            ),
            ChatComponent::from_legacy_str("§7- §e/auth info <玩家名> §7查看账号详细信息"),
            ChatComponent::from_legacy_str("§7- §e/auth reload §7热重载 config/auth.toml"),
        ]
    }
}

pub fn admin_player_not_found(lang: ServerLanguage, name: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cAccount or player not found: §e{name}")
    } else {
        format!("§c未找到账号或玩家：§e{name}")
    };
    prefixed(lang, &body)
}

pub fn admin_player_offline(lang: ServerLanguage, name: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cPlayer §e{name} §cis not currently online.")
    } else {
        format!("§c玩家 §e{name} §c当前不在线。")
    };
    prefixed(lang, &body)
}

pub fn admin_register_success(lang: ServerLanguage, username: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§aRegistered account for §e{username}§a.")
    } else {
        format!("§a已为玩家 §e{username} §a注册账号。")
    };
    prefixed(lang, &body)
}

pub fn admin_register_already_exists(
    lang: ServerLanguage,
    existing_username: &str,
) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cAccount §e{existing_username} §calready exists.")
    } else {
        format!("§c账号 §e{existing_username} §c已存在。")
    };
    prefixed(lang, &body)
}

pub fn admin_changepassword_success(lang: ServerLanguage, username: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§aUpdated password for §e{username}§a.")
    } else {
        format!("§a已重置玩家 §e{username} §a的密码。")
    };
    prefixed(lang, &body)
}

pub fn admin_password_changed_target_notice(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§e管理员已重置你的账号密码，请使用新密码重新登录。",
            "§eAn administrator has reset your password. Please log in again with your new password.",
        ),
    )
}

pub fn admin_unregister_success(lang: ServerLanguage, username: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§aUnregistered account §e{username}§a.")
    } else {
        format!("§a已注销账号 §e{username}§a。")
    };
    prefixed(lang, &body)
}

pub fn admin_forcelogin_success(lang: ServerLanguage, username: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§aForce-logged in player §e{username}§a.")
    } else {
        format!("§a已强制放行玩家 §e{username} §a通过登录验证。")
    };
    prefixed(lang, &body)
}

pub fn admin_forcelogin_already_authenticated(
    lang: ServerLanguage,
    username: &str,
) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§ePlayer §f{username} §eis already logged in.")
    } else {
        format!("§e玩家 §f{username} §e已经处于登录状态。")
    };
    prefixed(lang, &body)
}

pub fn admin_forcelogin_target_notice(lang: ServerLanguage) -> ChatComponent {
    prefixed(
        lang,
        lang.tr(
            "§a管理员已为你跳过登录验证。",
            "§aAn administrator has logged you in.",
        ),
    )
}

/// Formats a UNIX timestamp (seconds since 1970-01-01 00:00:00 UTC) into `YYYY-MM-DD HH:MM:SS UTC`
/// using Howard Hinnant's civil-from-days algorithm without external date-time crates.
fn format_unix_utc(unix_secs: u64) -> String {
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = i128::from(unix_secs / 86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

pub fn admin_info_lines(
    lang: ServerLanguage,
    account: &AuthAccount,
    online: bool,
    authenticated: bool,
    now_unix: u64,
) -> Vec<ChatComponent> {
    let reg_ip = if account.registered_ip.is_empty() {
        "-"
    } else {
        account.registered_ip.as_str()
    };
    let last_ip = if account.last_ip.is_empty() {
        "-"
    } else {
        account.last_ip.as_str()
    };

    let registered_str = if account.registered_at_unix == 0 {
        "-".to_string()
    } else {
        format_unix_utc(account.registered_at_unix)
    };
    let last_login_str = if account.last_login_at_unix == 0 {
        lang.tr("从未登录", "Never").to_string()
    } else {
        format_unix_utc(account.last_login_at_unix)
    };

    let session_remaining = account
        .session_ip
        .as_deref()
        .filter(|ip| !ip.is_empty() && now_unix < account.session_expires_at_unix)
        .map(|ip| (ip, account.session_expires_at_unix - now_unix));

    if lang.is_en() {
        let status = match (online, authenticated) {
            (true, true) => "§aOnline (Authenticated)",
            (true, false) => "§eOnline (Unauthenticated)",
            (false, _) => "§7Offline",
        };
        let session_str = match session_remaining {
            Some((ip, rem)) => format!("§aActive §7({ip}, {rem}s left)"),
            None => "§7None".to_string(),
        };
        vec![
            prefixed(lang, &format!("§fAccount Info: §e{}", account.username)),
            ChatComponent::from_legacy_str(&format!("§7- Status: {status}")),
            ChatComponent::from_legacy_str(&format!(
                "§7- Registered IP: §f{reg_ip} §7| Last IP: §f{last_ip}"
            )),
            ChatComponent::from_legacy_str(&format!(
                "§7- Registered At: §f{registered_str} §7| Last Login: §f{last_login_str}"
            )),
            ChatComponent::from_legacy_str(&format!("§7- Session: {session_str}")),
        ]
    } else {
        let status = match (online, authenticated) {
            (true, true) => "§a在线（已登录）",
            (true, false) => "§e在线（未登录）",
            (false, _) => "§7离线",
        };
        let session_str = match session_remaining {
            Some((ip, rem)) => format!("§a有效 §7({ip}，剩余 {rem} 秒)"),
            None => "§7无".to_string(),
        };
        vec![
            prefixed(lang, &format!("§f账号信息：§e{}", account.username)),
            ChatComponent::from_legacy_str(&format!("§7- 当前状态：{status}")),
            ChatComponent::from_legacy_str(&format!(
                "§7- 注册 IP：§f{reg_ip} §7| 最近登录 IP：§f{last_ip}"
            )),
            ChatComponent::from_legacy_str(&format!(
                "§7- 注册时间：§f{registered_str} §7| 最近登录：§f{last_login_str}"
            )),
            ChatComponent::from_legacy_str(&format!("§7- 免密会话：{session_str}")),
        ]
    }
}

pub fn admin_reload_success(lang: ServerLanguage, active: bool) -> ChatComponent {
    let body = if lang.is_en() {
        let state = if active { "active" } else { "inactive" };
        format!("§aReloaded auth.toml (authentication: §e{state}§a).")
    } else {
        let state = if active { "启用" } else { "未启用" };
        format!("§a已重新加载 auth.toml（当前验证状态：§e{state}§a）。")
    };
    prefixed(lang, &body)
}

pub fn admin_reload_missing_defaults(lang: ServerLanguage, active: bool) -> ChatComponent {
    let body = if lang.is_en() {
        let state = if active { "active" } else { "inactive" };
        format!("§eauth.toml not found; reset to default config (authentication: §f{state}§e).")
    } else {
        let state = if active { "启用" } else { "未启用" };
        format!("§e未找到 auth.toml，已恢复默认配置（当前验证状态：§f{state}§e）。")
    };
    prefixed(lang, &body)
}

pub fn admin_reload_failed(lang: ServerLanguage, err: &str) -> ChatComponent {
    let body = if lang.is_en() {
        format!("§cFailed to reload auth.toml: §f{err}")
    } else {
        format!("§c重新加载 auth.toml 失败：§f{err}")
    };
    prefixed(lang, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains_cjk(s: &str) -> bool {
        s.chars().any(|c| {
            matches!(
                c,
                '\u{3000}'..='\u{303F}'
                    | '\u{3400}'..='\u{4DBF}'
                    | '\u{4E00}'..='\u{9FFF}'
                    | '\u{F900}'..='\u{FAFF}'
                    | '\u{FF00}'..='\u{FFEF}'
            )
        })
    }

    fn assert_lang_text(lang: ServerLanguage, comp: &ChatComponent) -> String {
        let plain = comp.to_plain_text();
        assert!(!plain.is_empty());
        if lang.is_en() {
            assert!(
                !contains_cjk(&plain),
                "EN message must not contain CJK characters: {plain}"
            );
        }
        plain
    }

    #[test]
    fn format_unix_utc_handles_epoch_leap_days_and_recent_dates() {
        assert_eq!(format_unix_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_unix_utc(1_000), "1970-01-01 00:16:40 UTC");
        assert_eq!(format_unix_utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(format_unix_utc(1_709_210_096), "2024-02-29 12:34:56 UTC");
        assert_eq!(format_unix_utc(1_767_225_599), "2025-12-31 23:59:59 UTC");
    }

    #[test]
    fn bilingual_messages_render_cleanly_in_zh_and_en() {
        for lang in [ServerLanguage::Zh, ServerLanguage::En] {
            let pfx = prefix(lang);
            assert!(!pfx.is_empty());
            if lang.is_en() {
                assert!(!contains_cjk(pfx));
            }

            assert!(assert_lang_text(lang, &prompt_register_chat(lang)).contains("/register"));
            assert_lang_text(lang, &prompt_register_title(lang));
            assert!(assert_lang_text(lang, &prompt_register_subtitle(lang)).contains("/register"));
            assert!(assert_lang_text(lang, &prompt_register_actionbar(lang, 45)).contains("45"));

            assert!(assert_lang_text(lang, &prompt_login_chat(lang)).contains("/login"));
            assert_lang_text(lang, &prompt_login_title(lang));
            assert!(assert_lang_text(lang, &prompt_login_subtitle(lang)).contains("/login"));
            assert!(assert_lang_text(lang, &prompt_login_actionbar(lang, 30)).contains("30"));

            assert_lang_text(lang, &session_resumed(lang));
            assert_lang_text(lang, &register_success(lang));
            assert_lang_text(lang, &login_success(lang));
            assert_lang_text(lang, &password_changed(lang));
            assert_lang_text(lang, &logout_success(lang));
            assert_lang_text(lang, &unregister_success(lang));

            assert!(assert_lang_text(lang, &usage_register(lang)).contains("/register"));
            assert!(assert_lang_text(lang, &usage_register_extra_args(lang)).contains("/register"));
            assert!(assert_lang_text(lang, &usage_login(lang)).contains("/login"));
            assert!(assert_lang_text(lang, &usage_login_extra_args(lang)).contains("/login"));
            assert!(
                assert_lang_text(lang, &usage_changepassword(lang)).contains("/changepassword")
            );
            assert!(
                assert_lang_text(lang, &usage_changepassword_extra_args(lang))
                    .contains("/changepassword")
            );
            assert!(assert_lang_text(lang, &usage_logout(lang)).contains("/logout"));
            assert!(assert_lang_text(lang, &usage_unregister(lang)).contains("/unregister"));

            assert_lang_text(lang, &already_logged_in(lang));
            assert_lang_text(lang, &not_logged_in(lang));
            assert_lang_text(lang, &already_registered(lang));
            assert_lang_text(lang, &not_registered(lang));
            assert_lang_text(lang, &passwords_do_not_match(lang));
            assert_lang_text(lang, &wrong_password(lang));
            assert!(assert_lang_text(lang, &wrong_password_attempts(lang, 3)).contains('3'));
            let invalid_user = assert_lang_text(lang, &invalid_username(lang));
            assert!(invalid_user.contains("1~16") || invalid_user.contains("1-16"));
            assert!(assert_lang_text(lang, &kick_exact_case_mismatch(lang, "Steve"))
                .contains("Steve"));
            assert!(assert_lang_text(lang, &ip_registration_limit(lang, 3)).contains('3'));
            assert_lang_text(lang, &storage_capacity_reached(lang));
            assert!(assert_lang_text(lang, &locked_out(lang, 120)).contains("120"));
            assert!(assert_lang_text(lang, &kick_locked_out(lang, 120)).contains("120"));
            assert_lang_text(lang, &kick_auth_timeout(lang));
            assert!(assert_lang_text(lang, &action_blocked(lang, true)).contains("/login"));
            assert!(assert_lang_text(lang, &action_blocked(lang, false)).contains("/register"));
            assert!(assert_lang_text(lang, &command_blocked(lang, true)).contains("/login"));
            assert!(assert_lang_text(lang, &command_blocked(lang, false)).contains("/register"));
            assert_lang_text(lang, &storage_locked(lang));
            assert_lang_text(lang, &storage_locked_read(lang));
            assert_lang_text(lang, &cannot_logout_in_match(lang));
            assert_lang_text(lang, &cannot_unregister_in_match(lang));
            assert_lang_text(lang, &cannot_logout_in_replay(lang));
            assert_lang_text(lang, &cannot_unregister_in_replay(lang));
            assert!(assert_lang_text(lang, &logout_cooldown(lang, 9)).contains('9'));
            assert_lang_text(lang, &player_only_command(lang));
            assert!(assert_lang_text(lang, &no_permission(lang)).contains(PERM_AUTH_ADMIN));
            assert_lang_text(lang, &auth_disabled(lang));
            assert_lang_text(lang, &internal_error(lang));
            assert_lang_text(lang, &auth_busy(lang));
            assert_lang_text(lang, &new_password_same_as_old(lang));

            for err in [
                PasswordValidationError::TooShort { min: 6 },
                PasswordValidationError::TooLong { max: 64 },
                PasswordValidationError::Utf16TooLong { max_utf16: 120 },
                PasswordValidationError::ContainsWhitespace,
                PasswordValidationError::ContainsControlChar,
                PasswordValidationError::ContainsIllegalChar,
                PasswordValidationError::MatchesUsername,
                PasswordValidationError::TooWeak,
            ] {
                let text = assert_lang_text(lang, &password_validation_error(lang, &err));
                if matches!(err, PasswordValidationError::ContainsIllegalChar) {
                    assert!(text.contains('§'));
                }
                if matches!(err, PasswordValidationError::Utf16TooLong { .. }) {
                    assert!(text.contains("120"));
                }
            }

            let usage_lines = admin_usage_lines(lang);
            assert!(usage_lines.len() >= 7);
            for line in &usage_lines {
                assert_lang_text(lang, line);
            }
            assert!(assert_lang_text(lang, &admin_player_not_found(lang, "Ghost")).contains("Ghost"));
            assert!(assert_lang_text(lang, &admin_player_offline(lang, "Ghost")).contains("Ghost"));
            assert!(assert_lang_text(lang, &admin_register_success(lang, "Alice")).contains("Alice"));
            assert!(
                assert_lang_text(lang, &admin_register_already_exists(lang, "Alice"))
                    .contains("Alice")
            );
            assert!(
                assert_lang_text(lang, &admin_changepassword_success(lang, "Alice"))
                    .contains("Alice")
            );
            assert_lang_text(lang, &admin_password_changed_target_notice(lang));
            assert!(
                assert_lang_text(lang, &admin_unregister_success(lang, "Alice")).contains("Alice")
            );
            assert!(
                assert_lang_text(lang, &admin_forcelogin_success(lang, "Alice")).contains("Alice")
            );
            assert!(
                assert_lang_text(lang, &admin_forcelogin_already_authenticated(lang, "Alice"))
                    .contains("Alice")
            );
            assert_lang_text(lang, &admin_forcelogin_target_notice(lang));
            assert_lang_text(lang, &admin_reload_success(lang, true));
            assert_lang_text(lang, &admin_reload_success(lang, false));
            assert_lang_text(lang, &admin_reload_missing_defaults(lang, true));
            assert_lang_text(lang, &admin_reload_missing_defaults(lang, false));
            assert!(
                assert_lang_text(lang, &admin_reload_failed(lang, "bad toml")).contains("bad toml")
            );

            let acct = AuthAccount {
                username: "Steve".to_string(),
                password_hash: "h".to_string(),
                registered_ip: "127.0.0.1".to_string(),
                last_ip: "127.0.0.2".to_string(),
                registered_at_unix: 1_700_000_000,
                last_login_at_unix: 1_709_210_096,
                session_expires_at_unix: 1_709_210_596,
                session_ip: Some("127.0.0.2".to_string()),
            };
            let info = admin_info_lines(lang, &acct, true, true, 1_709_210_096);
            assert_eq!(info.len(), 5);
            for line in &info {
                assert_lang_text(lang, line);
            }
            assert!(info[0].to_plain_text().contains("Steve"));
            let time_line = info[3].to_plain_text();
            assert!(time_line.contains("2023-11-14 22:13:20 UTC"));
            assert!(time_line.contains("2024-02-29 12:34:56 UTC"));
            assert!(info[4].to_plain_text().contains("500"));

            // Admin-registered account that has never logged in (`last_login_at_unix == 0`).
            let never_logged = AuthAccount {
                last_login_at_unix: 0,
                session_ip: None,
                session_expires_at_unix: 0,
                ..acct
            };
            let never_info = admin_info_lines(lang, &never_logged, false, false, 1_709_210_096);
            for line in &never_info {
                assert_lang_text(lang, line);
            }
            let never_time_line = never_info[3].to_plain_text();
            if lang.is_en() {
                assert!(never_time_line.contains("Never"));
            } else {
                assert!(never_time_line.contains("从未登录"));
            }
        }
    }
}
