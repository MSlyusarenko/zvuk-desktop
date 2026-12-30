use tao::event_loop::EventLoopProxy;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::app::AppEvent;
use crate::config::AppConfig;

const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon_32.rgba");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleWindow,
    PlayPause,
    NextTrack,
    PrevTrack,
    LikeTrack,
    ReloadPage,
    ToggleAutostart,
    ToggleDiscordRpc,
    ToggleBlockTrackers,
    ToggleCleanPromos,
    ToggleEcoAnimations,
    ToggleHotkeys,
    ToggleCloseToTray,
    CreateStartMenuShortcut,
    TrimMemoryNow,
    ClearDiskCache,
    OpenDataFolder,
    LogoutAndWipeSession,
    Quit,
}

pub struct TrayManager {
    tray: TrayIcon,
    now_playing_item: MenuItem,
    play_pause_item: MenuItem,
    next_id: MenuId,
    prev_id: MenuId,
    like_id: MenuId,
    toggle_win_id: MenuId,
    reload_id: MenuId,
    autostart_item: CheckMenuItem,
    discord_item: CheckMenuItem,
    block_trackers_item: CheckMenuItem,
    clean_promos_item: CheckMenuItem,
    eco_animations_item: CheckMenuItem,
    hotkeys_item: CheckMenuItem,
    close_to_tray_item: CheckMenuItem,
    shortcut_id: MenuId,
    trim_ram_id: MenuId,
    clear_cache_id: MenuId,
    open_folder_id: MenuId,
    logout_wipe_id: MenuId,
    quit_id: MenuId,
    current_track_label: String,
    is_playing: bool,
}

impl TrayManager {
    pub fn new(
        config: &AppConfig,
        autostart_active: bool,
        proxy: EventLoopProxy<AppEvent>,
    ) -> Result<Self, String> {
        let icon = Icon::from_rgba(ICON_32_RGBA.to_vec(), 32, 32)
            .map_err(|e| format!("Tray icon error: {e}"))?;

        let menu = Menu::new();

        let now_playing_item = MenuItem::new("🎵 Звук — Ожидание трека", false, None);
        let play_pause_item = MenuItem::new("▶ Воспроизвести", true, None);
        let next_item = MenuItem::new("⏭ Следующий трек", true, None);
        let prev_item = MenuItem::new("⏮ Предыдущий трек", true, None);
        let like_item = MenuItem::new("♥ Лайк текущему треку", true, None);

        let toggle_win_item = MenuItem::new("Показать / Скрыть окно", true, None);
        let reload_item = MenuItem::new("Обновить страницу", true, None);

        let autostart_item = CheckMenuItem::new(
            "Запускать с Windows (в трее)",
            true,
            autostart_active,
            None,
        );
        let discord_item = CheckMenuItem::new(
            "Статус в Discord (Rich Presence)",
            true,
            config.discord_rpc_enabled,
            None,
        );
        let block_trackers_item = CheckMenuItem::new(
            "Блокировать трекеры и Вебвизор",
            true,
            config.block_trackers,
            None,
        );
        let eco_animations_item = CheckMenuItem::new(
            "Экономия нагрузки на анимациях волны",
            true,
            config.eco_animations,
            None,
        );
        let clean_promos_item = CheckMenuItem::new(
            "Скрывать промо-баннеры приложения",
            true,
            config.clean_promos,
            None,
        );
        let hotkeys_item = CheckMenuItem::new(
            "Глобальные хоткеи (Ctrl+Alt+...)",
            true,
            config.hotkeys_enabled,
            None,
        );
        let close_to_tray_item = CheckMenuItem::new(
            "Сворачивать в трей при закрытии",
            true,
            config.close_to_tray,
            None,
        );

        let shortcut_item = MenuItem::new("Создать ярлык в меню «Пуск»", true, None);
        let trim_ram_item = MenuItem::new("Освободить неактивную ОЗУ", true, None);
        let clear_cache_item = MenuItem::new("Очистить дисковый кэш (сохранив вход)", true, None);
        let open_folder_item = MenuItem::new("Открыть папку настроек", true, None);
        let logout_wipe_item = MenuItem::new("Выйти и стереть данные сессии…", true, None);
        let quit_item = MenuItem::new("Выход", true, None);

        let sep1 = PredefinedMenuItem::separator();
        let sep2 = PredefinedMenuItem::separator();
        let sep3 = PredefinedMenuItem::separator();
        let sep4 = PredefinedMenuItem::separator();
        let sep5 = PredefinedMenuItem::separator();

        let _ = menu.append_items(&[
            &now_playing_item,
            &sep1,
            &play_pause_item,
            &next_item,
            &prev_item,
            &like_item,
            &sep2,
            &toggle_win_item,
            &reload_item,
            &sep3,
            &autostart_item,
            &discord_item,
            &block_trackers_item,
            &eco_animations_item,
            &clean_promos_item,
            &hotkeys_item,
            &close_to_tray_item,
            &sep4,
            &shortcut_item,
            &trim_ram_item,
            &clear_cache_item,
            &open_folder_item,
            &logout_wipe_item,
            &sep5,
            &quit_item,
        ]);

        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("Zvuk Desktop")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| format!("Failed to build tray icon: {e}"))?;

        let tray_proxy = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = tray_proxy.send_event(AppEvent::TrayLeftClick);
            }
        }));

        let menu_proxy = std::sync::Mutex::new(proxy);
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if let Ok(p) = menu_proxy.lock() {
                let _ = p.send_event(AppEvent::MenuClicked(event.id));
            }
        })));

        Ok(Self {
            tray,
            next_id: next_item.id().clone(),
            prev_id: prev_item.id().clone(),
            like_id: like_item.id().clone(),
            toggle_win_id: toggle_win_item.id().clone(),
            reload_id: reload_item.id().clone(),
            shortcut_id: shortcut_item.id().clone(),
            trim_ram_id: trim_ram_item.id().clone(),
            clear_cache_id: clear_cache_item.id().clone(),
            open_folder_id: open_folder_item.id().clone(),
            logout_wipe_id: logout_wipe_item.id().clone(),
            quit_id: quit_item.id().clone(),
            now_playing_item,
            play_pause_item,
            autostart_item,
            discord_item,
            block_trackers_item,
            clean_promos_item,
            eco_animations_item,
            hotkeys_item,
            close_to_tray_item,
            current_track_label: String::new(),
            is_playing: false,
        })
    }

    pub fn set_autostart_checked(&self, checked: bool) {
        self.autostart_item.set_checked(checked);
    }

    pub fn resolve_menu_action(&self, id: &MenuId) -> Option<TrayAction> {
        if *id == *self.play_pause_item.id() {
            Some(TrayAction::PlayPause)
        } else if *id == self.next_id {
            Some(TrayAction::NextTrack)
        } else if *id == self.prev_id {
            Some(TrayAction::PrevTrack)
        } else if *id == self.like_id {
            Some(TrayAction::LikeTrack)
        } else if *id == self.toggle_win_id {
            Some(TrayAction::ToggleWindow)
        } else if *id == self.reload_id {
            Some(TrayAction::ReloadPage)
        } else if *id == *self.autostart_item.id() {
            Some(TrayAction::ToggleAutostart)
        } else if *id == *self.discord_item.id() {
            Some(TrayAction::ToggleDiscordRpc)
        } else if *id == *self.block_trackers_item.id() {
            Some(TrayAction::ToggleBlockTrackers)
        } else if *id == *self.clean_promos_item.id() {
            Some(TrayAction::ToggleCleanPromos)
        } else if *id == *self.eco_animations_item.id() {
            Some(TrayAction::ToggleEcoAnimations)
        } else if *id == *self.hotkeys_item.id() {
            Some(TrayAction::ToggleHotkeys)
        } else if *id == *self.close_to_tray_item.id() {
            Some(TrayAction::ToggleCloseToTray)
        } else if *id == self.shortcut_id {
            Some(TrayAction::CreateStartMenuShortcut)
        } else if *id == self.trim_ram_id {
            Some(TrayAction::TrimMemoryNow)
        } else if *id == self.clear_cache_id {
            Some(TrayAction::ClearDiskCache)
        } else if *id == self.open_folder_id {
            Some(TrayAction::OpenDataFolder)
        } else if *id == self.logout_wipe_id {
            Some(TrayAction::LogoutAndWipeSession)
        } else if *id == self.quit_id {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }

    pub fn update_playback_state(&mut self, playing: bool) {
        self.is_playing = playing;
        self.play_pause_item.set_text(if playing {
            "⏸ Пауза"
        } else {
            "▶ Воспроизвести"
        });
        self.refresh_labels();
    }

    pub fn update_track_metadata(&mut self, title: &str, artist: &str) {
        let formatted = match (artist.is_empty(), title.is_empty()) {
            (false, false) => format!("{artist} — {title}"),
            (true, false) => title.to_string(),
            (false, true) => artist.to_string(),
            (true, true) => String::new(),
        };
        self.current_track_label = formatted;
        self.refresh_labels();
    }

    fn refresh_labels(&self) {
        if self.current_track_label.is_empty() {
            let status = if self.is_playing {
                "🎵 Звук — Воспроизведение"
            } else {
                "🎵 Звук — Пауза"
            };
            self.now_playing_item.set_text(status);
            let _ = self.tray.set_tooltip(Some("Zvuk Desktop"));
        } else {
            let prefix = if self.is_playing { "▶" } else { "⏸" };
            let short = truncate_chars(&self.current_track_label, 52);
            self.now_playing_item.set_text(format!("{prefix} {short}"));
            let tooltip = truncate_chars(
                &format!("Zvuk Desktop\n{prefix} {}", self.current_track_label),
                120,
            );
            let _ = self.tray.set_tooltip(Some(&tooltip));
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_long_cyrillic_titles_cleanly() {
        assert_eq!(truncate_chars("Короткий трек", 20), "Короткий трек");
        assert_eq!(
            truncate_chars("Очень длинное название композиции", 13),
            "Очень длинное…"
        );
    }
}
