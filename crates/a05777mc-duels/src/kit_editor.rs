//! Custom Kit Layout Editor (`window_id = 61` Mode Picker & `window_id = 62` 54-slot Click-to-Swap
//! Editor) with strict 36-slot bijection validation and atomic JSON persistence (`data/duels_kits.json`).

use crate::i18n;
use crate::kit::{
    identity_layout, is_valid_layout_bijection, split_kit_slots, DuelMode,
    CUSTOMIZABLE_SLOT_COUNT, ITEM_ARROW, ITEM_BLAZE_POWDER, ITEM_BOW, ITEM_DIAMOND_SWORD,
    ITEM_EMERALD, ITEM_GOLDEN_APPLE, ITEM_IRON_SWORD, ITEM_LAVA_BUCKET, ITEM_POTION, ITEM_REDSTONE,
    ITEM_STAINED_GLASS_PANE, ITEM_WOOL, POTION_SPLASH_HEALING_II,
};
use crate::runtime::DuelsRuntime;
use crate::stats::atomic_write_json;
use a05777mc_plugin::{InventoryClickEvent, ServerHandle, ServiceRegistry};
use a05777mc_types::{hide_flags, ChatComponent, ItemStack, ServerLanguage};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Chest GUI window ID for the Kit Editor mode picker (`27` slots).
pub const DUELS_KIT_PICKER_WINDOW_ID: u8 = 61;
/// Number of chest rows in the Kit Editor mode picker (`3` rows = `27` slots).
pub const DUELS_KIT_PICKER_ROWS: u8 = 3;

/// Chest GUI window ID for the 54-slot Kit Layout Editor (`6` rows).
pub const DUELS_KIT_EDITOR_WINDOW_ID: u8 = 62;
/// Number of chest rows in the Kit Layout Editor (`6` rows = `54` slots).
pub const DUELS_KIT_EDITOR_ROWS: u8 = 6;

/// Mode Picker GUI (`window_id = 61`) slot positions.
pub const KIT_PICKER_SLOT_START: usize = 10;
pub const KIT_PICKER_SLOT_BACK: usize = 22;

/// Kit Layout Editor GUI (`window_id = 62`) action bar slot positions (row 5).
pub const KIT_EDITOR_SLOT_RESET: usize = 48;
pub const KIT_EDITOR_SLOT_SAVE: usize = 49;
pub const KIT_EDITOR_SLOT_CANCEL: usize = 50;

/// Active editing session for a player inside `window_id = 62`.
#[derive(Clone, Debug)]
pub struct KitEditorSession {
    pub mode: DuelMode,
    pub permutation: [u8; CUSTOMIZABLE_SLOT_COUNT],
    pub selected_slot: Option<usize>,
}

/// On-disk JSON schema for `data/duels_kits.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DuelsKitsFile {
    #[serde(default = "default_kits_version")]
    pub version: u32,
    #[serde(default)]
    pub layouts: HashMap<Uuid, HashMap<DuelMode, Vec<u8>>>,
}

const fn default_kits_version() -> u32 {
    1
}

/// Thread-safe persistent storage for player custom Duels kit slot permutations.
pub struct KitLayoutStorage {
    path: RwLock<PathBuf>,
    data: RwLock<DuelsKitsFile>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
}

impl KitLayoutStorage {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: RwLock::new(path),
            data: RwLock::new(DuelsKitsFile {
                version: 1,
                layouts: HashMap::new(),
            }),
            save_lock: Mutex::new(()),
            save_seq: AtomicU64::new(0),
        }
    }

    pub fn set_path(&self, path: PathBuf) {
        *self.path.write() = path;
    }

    pub fn path(&self) -> PathBuf {
        self.path.read().clone()
    }

    /// Loads persisted kit permutations from disk, discarding any corrupted non-bijection entries.
    pub fn load(&self) -> anyhow::Result<()> {
        let path = self.path();
        if !path.is_file() {
            return Ok(());
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut parsed: DuelsKitsFile = serde_json::from_str(&raw)?;
        for mode_map in parsed.layouts.values_mut() {
            mode_map.retain(|_, vec| {
                if let Ok(arr) = <[u8; CUSTOMIZABLE_SLOT_COUNT]>::try_from(vec.as_slice()) {
                    is_valid_layout_bijection(&arr)
                } else {
                    false
                }
            });
        }
        *self.data.write() = parsed;
        Ok(())
    }

    /// Atomically persists kit layouts to disk via a unique temp file + `rename`.
    pub fn save(&self) -> anyhow::Result<()> {
        let _guard = self.save_lock.lock();
        let path = self.path();
        let snapshot = self.data.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&path, &snapshot, seq)
    }

    /// Returns the player's validated 36-slot permutation for `mode`, if saved and valid.
    pub fn get_layout(
        &self,
        uuid: Uuid,
        mode: DuelMode,
    ) -> Option<[u8; CUSTOMIZABLE_SLOT_COUNT]> {
        let guard = self.data.read();
        let vec = guard.layouts.get(&uuid)?.get(&mode)?;
        let arr = <[u8; CUSTOMIZABLE_SLOT_COUNT]>::try_from(vec.as_slice()).ok()?;
        is_valid_layout_bijection(&arr).then_some(arr)
    }

    /// Validates `permutation` as a strict 36-slot bijection and persists it atomically.
    pub fn set_layout(
        &self,
        uuid: Uuid,
        mode: DuelMode,
        permutation: [u8; CUSTOMIZABLE_SLOT_COUNT],
    ) -> anyhow::Result<()> {
        if !is_valid_layout_bijection(&permutation) {
            anyhow::bail!("invalid kit layout permutation: must be a strict 0..36 bijection");
        }
        {
            let mut guard = self.data.write();
            let entry = guard.layouts.entry(uuid).or_default();
            if permutation == identity_layout() {
                entry.remove(&mode);
            } else {
                entry.insert(mode, permutation.to_vec());
            }
        }
        self.save()
    }
}

/// Maps a slot in the Kit Mode Picker (`window_id = 61`) to a [`DuelMode`].
pub const fn kit_picker_mode_for_slot(slot: i16) -> Option<DuelMode> {
    match slot {
        10 => Some(DuelMode::Classic),
        11 => Some(DuelMode::NoDebuff),
        12 => Some(DuelMode::BuildUHC),
        13 => Some(DuelMode::Boxing),
        14 => Some(DuelMode::Bow),
        15 => Some(DuelMode::Op),
        16 => Some(DuelMode::Combo),
        _ => None,
    }
}

fn mode_picker_icon(mode: DuelMode) -> ItemStack {
    match mode {
        DuelMode::Classic => ItemStack::new(ITEM_IRON_SWORD, 1, 0),
        DuelMode::NoDebuff => ItemStack::new(ITEM_POTION, 1, POTION_SPLASH_HEALING_II),
        DuelMode::BuildUHC => ItemStack::new(ITEM_LAVA_BUCKET, 1, 0),
        DuelMode::Boxing => ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0),
        DuelMode::Bow => ItemStack::new(ITEM_BOW, 1, 0),
        DuelMode::Op => ItemStack::new(ITEM_GOLDEN_APPLE, 1, 1),
        DuelMode::Combo => ItemStack::new(ITEM_BLAZE_POWDER, 1, 0),
    }
}

fn render_kit_editor_items(
    mode: DuelMode,
    permutation: &[u8; CUSTOMIZABLE_SLOT_COUNT],
    selected_slot: Option<usize>,
    lang: ServerLanguage,
) -> Vec<(usize, ItemStack)> {
    let (armor, canonical_inv) = split_kit_slots(mode, lang);
    let mut items = Vec::with_capacity(54);

    // Rows 0..=2 (slots 0..=26) -> main inv (9..=35); Row 3 (slots 27..=35) -> hotbar (36..=44)
    for (gui_slot, &src_idx) in permutation.iter().enumerate() {
        let is_selected = selected_slot == Some(gui_slot);
        let src_item = canonical_inv
            .get(usize::from(src_idx))
            .and_then(|opt| opt.as_ref());

        if let Some(base) = src_item {
            let mut display_item = base.clone();
            if is_selected {
                let mut lore = display_item.lore();
                lore.push(String::new());
                lore.push(
                    lang.tr(
                        "§a§l▶ 已选中！点击另一格交换位置",
                        "§a§l▶ SELECTED! Click another slot to swap",
                    )
                    .to_string(),
                );
                let base_name = display_item
                    .display_name()
                    .unwrap_or_else(|| format!("§fSlot {}", gui_slot + 1));
                display_item = display_item.with_display(
                    format!(
                        "{}{}",
                        lang.tr("§a§l[已选] §r", "§a§l[SELECTED] §r"),
                        base_name
                    ),
                    lore,
                );
            }
            items.push((gui_slot, display_item));
        } else if is_selected {
            items.push((
                gui_slot,
                ItemStack::new(ITEM_STAINED_GLASS_PANE, 1, 5)
                    .with_display(
                        lang.tr("§a§l已选中空槽位", "§a§lSelected Empty Slot"),
                        [lang
                            .tr("§7点击另一格交换物品位置", "§7Click another slot to move an item here")
                            .to_string()],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
        }
    }

    // Row 4 (slots 36..=44): Armor preview (36..=39) + Gray Glass Pane divider (40..=44)
    for (idx, piece) in armor.into_iter().enumerate() {
        let slot = 36 + idx;
        if let Some(mut armor_item) = piece {
            let mut lore = armor_item.lore();
            lore.push(String::new());
            lore.push(
                lang.tr("§8护甲预览（固定穿戴）", "§8Armor Preview (Auto-Equipped)")
                    .to_string(),
            );
            armor_item = armor_item.with_lore(lore);
            items.push((slot, armor_item));
        } else {
            items.push((
                slot,
                ItemStack::new(ITEM_STAINED_GLASS_PANE, 1, 7)
                    .with_display(
                        lang.tr("§7无护甲", "§7No Armor"),
                        [lang
                            .tr("§8该模式无穿戴护甲", "§8This mode uses no armor")
                            .to_string()],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ));
        }
    }
    for slot in 40..=44 {
        items.push((
            slot,
            ItemStack::new(ITEM_STAINED_GLASS_PANE, 1, 7)
                .with_display(
                    lang.tr("§8▲ 上方第4行为快捷栏", "§8▲ Row 4 Above Is Your Hotbar"),
                    [lang
                        .tr("§7左键点击两格即可互换位置", "§7Click any two slots above to swap")
                        .to_string()],
                )
                .with_hide_flags(hide_flags::ALL),
        ));
    }

    // Row 5 (slots 45..=53): Reset (48), Save (49), Cancel (50)
    items.push((
        KIT_EDITOR_SLOT_RESET,
        ItemStack::new(ITEM_REDSTONE, 1, 0)
            .with_display(
                lang.tr("§e§l恢复默认布局", "§e§lReset to Default"),
                [lang
                    .tr("§7重置为官方默认物品排列", "§7Restore the default slot order")
                    .to_string()],
            )
            .with_hide_flags(hide_flags::ALL),
    ));
    items.push((
        KIT_EDITOR_SLOT_SAVE,
        ItemStack::new(ITEM_EMERALD, 1, 0)
            .with_display(
                lang.tr("§a§l保存装备布局", "§a§lSave Layout"),
                [lang
                    .tr("§7保存并在下次该模式对局自动生效", "§7Save and apply automatically in future duels")
                    .to_string()],
            )
            .with_hide_flags(hide_flags::ALL),
    ));
    items.push((
        KIT_EDITOR_SLOT_CANCEL,
        ItemStack::new(ITEM_WOOL, 1, 14)
            .with_display(
                lang.tr("§c§l取消编辑", "§c§lCancel"),
                [lang
                    .tr("§7放弃本次修改并关闭菜单", "§7Discard changes and close")
                    .to_string()],
            )
            .with_hide_flags(hide_flags::ALL),
    ));

    items
}

impl DuelsRuntime {
    fn can_open_kit_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let lang = server.language();
        if server.get_player(uuid).is_none() {
            return false;
        }
        if let Some(services) = self.attached_services() {
            if Self::is_auth_locked(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_auth_locked(lang));
                return false;
            }
            if Self::is_in_bedwars(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_in_bedwars(lang));
                return false;
            }
            if Self::is_in_skywars(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_in_skywars(lang));
                return false;
            }
            if Self::is_watching_replay(&services, uuid) {
                let _ = server.send_message(uuid, i18n::err_watching_replay(lang));
                return false;
            }
        }
        if self.is_in_any_duel(uuid) {
            let _ = server.send_message(uuid, i18n::err_already_in_duel(lang));
            return false;
        }
        true
    }

    /// Opens the 27-slot Kit Editor Mode Picker Chest GUI (`window_id = 61`) for `uuid`.
    pub fn open_kit_picker_gui(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        if !self.can_open_kit_gui(server, uuid) {
            return false;
        }
        let lang = server.language();
        let mut items = Vec::with_capacity(8);

        for (idx, mode) in DuelMode::ALL.iter().copied().enumerate() {
            let slot = KIT_PICKER_SLOT_START + idx;
            let has_custom = self.kit_storage.get_layout(uuid, mode).is_some();
            let status_line = if has_custom {
                lang.tr("§a已自定义布局", "§aCustom layout saved")
            } else {
                lang.tr("§7当前：默认布局", "§7Current: Default layout")
            };
            let item = mode_picker_icon(mode)
                .with_display(
                    format!("§e§l{}", mode.display_name(lang)),
                    [
                        status_line.to_string(),
                        String::new(),
                        lang.tr("§e点击编辑装备布局", "§eClick to edit kit layout")
                            .to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL);
            items.push((slot, item));
        }

        items.push((
            KIT_PICKER_SLOT_BACK,
            ItemStack::new(ITEM_ARROW, 1, 0)
                .with_display(
                    lang.tr("§e返回模式选择", "§eBack to Mode Selector"),
                    [lang
                        .tr("§7返回决斗模式选择菜单", "§7Return to Duels Mode Selector")
                        .to_string()],
                )
                .with_hide_flags(hide_flags::ALL),
        ));

        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8装备布局编辑器 · 选择模式",
            "§8Kit Layout Editor • Pick Mode",
        ));
        if server.open_chest_gui(
            uuid,
            DUELS_KIT_PICKER_WINDOW_ID,
            title,
            DUELS_KIT_PICKER_ROWS,
            items,
        ) {
            self.open_kit_editors.write().remove(&uuid);
            self.open_kit_pickers.write().insert(uuid);
            true
        } else {
            false
        }
    }

    /// Opens the 54-slot Kit Layout Editor Chest GUI (`window_id = 62`) for `(uuid, mode)`.
    pub fn open_kit_editor_gui(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        mode: DuelMode,
    ) -> bool {
        if !self.can_open_kit_gui(server, uuid) {
            return false;
        }
        let lang = server.language();
        let permutation = self
            .kit_storage
            .get_layout(uuid, mode)
            .unwrap_or_else(identity_layout);
        let items = render_kit_editor_items(mode, &permutation, None, lang);
        let title_str = if lang.is_en() {
            format!("§8Kit Editor • {}", mode.short_name())
        } else {
            format!("§8装备布局 · {}", mode.short_name())
        };
        if server.open_chest_gui(
            uuid,
            DUELS_KIT_EDITOR_WINDOW_ID,
            ChatComponent::from_legacy_str(&title_str),
            DUELS_KIT_EDITOR_ROWS,
            items,
        ) {
            self.open_kit_pickers.write().remove(&uuid);
            self.open_kit_editors.write().insert(
                uuid,
                KitEditorSession {
                    mode,
                    permutation,
                    selected_slot: None,
                },
            );
            true
        } else {
            false
        }
    }

    /// Handles clicks inside the Kit Editor Mode Picker (`window_id == 61`).
    pub fn on_kit_picker_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != DUELS_KIT_PICKER_WINDOW_ID {
            return;
        }
        ev.cancelled = true;

        let lang = server.language();
        if Self::is_auth_locked(services, ev.uuid) {
            self.open_kit_pickers.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, ev.uuid) {
            self.open_kit_pickers.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, ev.uuid) {
            self.open_kit_pickers.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, ev.uuid) {
            self.open_kit_pickers.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_watching_replay(lang));
            return;
        }
        if self.is_in_duel_or_spectating(ev.uuid) {
            self.open_kit_pickers.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_already_in_duel(lang));
            return;
        }
        if !self.open_kit_pickers.read().contains(&ev.uuid) {
            return;
        }
        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
            return;
        }

        if ev.slot == KIT_PICKER_SLOT_BACK as i16 {
            self.open_kit_pickers.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
            self.open_selector_gui(server, ev.uuid);
            return;
        }

        let Some(mode) = kit_picker_mode_for_slot(ev.slot) else {
            return;
        };
        self.open_kit_pickers.write().remove(&ev.uuid);
        server.close_window(ev.uuid, DUELS_KIT_PICKER_WINDOW_ID);
        self.open_kit_editor_gui(server, ev.uuid, mode);
    }

    /// Handles clicks inside the 54-slot Kit Layout Editor (`window_id == 62`).
    pub fn on_kit_editor_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != DUELS_KIT_EDITOR_WINDOW_ID {
            return;
        }
        // Always cancel clicks in window 62 so players can NEVER steal or dupe kit items!
        ev.cancelled = true;

        let lang = server.language();
        if Self::is_auth_locked(services, ev.uuid) {
            self.open_kit_editors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, ev.uuid) {
            self.open_kit_editors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, ev.uuid) {
            self.open_kit_editors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, ev.uuid) {
            self.open_kit_editors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_watching_replay(lang));
            return;
        }
        if self.is_in_duel_or_spectating(ev.uuid) {
            self.open_kit_editors.write().remove(&ev.uuid);
            server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_already_in_duel(lang));
            return;
        }
        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
            return;
        }

        if ev.slot < 0 || ev.slot >= 54 {
            return;
        }
        let slot = ev.slot as usize;

        // 1. Click-to-Swap inside customizable inventory slots `0..=35`
        if slot < CUSTOMIZABLE_SLOT_COUNT {
            let updated = {
                let mut guard = self.open_kit_editors.write();
                let Some(session) = guard.get_mut(&ev.uuid) else {
                    return;
                };
                match session.selected_slot {
                    None => {
                        session.selected_slot = Some(slot);
                    }
                    Some(prev) if prev == slot => {
                        session.selected_slot = None;
                    }
                    Some(prev) => {
                        session.permutation.swap(prev, slot);
                        session.selected_slot = None;
                    }
                }
                (session.mode, session.permutation, session.selected_slot)
            };
            let items = render_kit_editor_items(updated.0, &updated.1, updated.2, lang);
            server.update_chest_gui(
                ev.uuid,
                DUELS_KIT_EDITOR_WINDOW_ID,
                DUELS_KIT_EDITOR_ROWS,
                items,
            );
            return;
        }

        // 2. Action bar buttons (Reset / Save / Cancel)
        match slot {
            KIT_EDITOR_SLOT_RESET => {
                let updated = {
                    let mut guard = self.open_kit_editors.write();
                    let Some(session) = guard.get_mut(&ev.uuid) else {
                        return;
                    };
                    session.permutation = identity_layout();
                    session.selected_slot = None;
                    (session.mode, session.permutation)
                };
                let items = render_kit_editor_items(updated.0, &updated.1, None, lang);
                server.update_chest_gui(
                    ev.uuid,
                    DUELS_KIT_EDITOR_WINDOW_ID,
                    DUELS_KIT_EDITOR_ROWS,
                    items,
                );
                let _ = server.send_message(
                    ev.uuid,
                    i18n::msg(
                        lang,
                        "§e已重置为默认装备布局（点击绿宝石保存）。",
                        "§eReset layout to default (click Emerald to save).",
                    ),
                );
            }
            KIT_EDITOR_SLOT_SAVE => {
                let session = {
                    let mut guard = self.open_kit_editors.write();
                    guard.remove(&ev.uuid)
                };
                let Some(session) = session else {
                    return;
                };
                server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
                if !is_valid_layout_bijection(&session.permutation) {
                    let _ = server.send_message(
                        ev.uuid,
                        i18n::msg(
                            lang,
                            "§c装备布局校验失败，未保存。",
                            "§cInvalid kit layout; changes were not saved.",
                        ),
                    );
                    return;
                }
                match self
                    .kit_storage
                    .set_layout(ev.uuid, session.mode, session.permutation)
                {
                    Ok(()) => {
                        let mode_name = session.mode.display_name(lang);
                        let _ = server.send_message(
                            ev.uuid,
                            i18n::msg(
                                lang,
                                format!("§a已保存 §e{mode_name} §a装备布局！"),
                                format!("§aSaved your §e{mode_name} §akit layout!"),
                            ),
                        );
                    }
                    Err(err) => {
                        tracing::warn!("Failed to persist duels kit layout: {err}");
                        let _ = server.send_message(
                            ev.uuid,
                            i18n::msg(
                                lang,
                                "§c保存装备布局失败，请稍后重试。",
                                "§cFailed to save kit layout; please try again.",
                            ),
                        );
                    }
                }
            }
            KIT_EDITOR_SLOT_CANCEL => {
                if self.open_kit_editors.write().remove(&ev.uuid).is_none() {
                    return;
                }
                server.close_window(ev.uuid, DUELS_KIT_EDITOR_WINDOW_ID);
                let _ = server.send_message(
                    ev.uuid,
                    i18n::msg(
                        lang,
                        "§7已取消装备布局编辑。",
                        "§7Cancelled kit layout editing.",
                    ),
                );
            }
            _ => {}
        }
    }
}
