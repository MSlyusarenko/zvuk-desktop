use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Deserialize;
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Icon as WindowIcon, Theme as WindowTheme, Window, WindowBuilder};
use tray_icon::menu::MenuId;
use wry::{WebContext, WebViewExtWindows};

use crate::config::{AppConfig, AppPaths};
use crate::discord::DiscordPresence;
use crate::governor::ResourceGovernor;
use crate::hotkeys::{HotkeyAction, HotkeyController};
use crate::media::{OsMediaAction, SystemMediaIntegration};
use crate::taskbar::{TaskbarControls, ThumbAction};
use crate::tray::{TrayAction, TrayManager};
use crate::webview::ZvukWebView;
use crate::win32::{self, SingleInstanceGuard};

const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon_32.rgba");

#[derive(Debug, Clone)]
pub enum AppEvent {
    ActivateExistingWindow,
    TrayLeftClick,
    MenuClicked(MenuId),
    HotkeyPressed(u32),
    TaskbarCreated,
    ThumbBarClicked(ThumbAction),
    OsMediaAction(OsMediaAction),
    IpcMessage(String),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum IpcPayload {
    #[serde(rename = "playback")]
    Playback { playing: bool },
    #[serde(rename = "metadata")]
    Metadata {
        #[serde(default)]
        title: String,
        #[serde(default)]
        artist: String,
        #[serde(default)]
        album: String,
        #[serde(default)]
        artwork: String,
    },
    #[serde(other)]
    Other,
}

pub fn run(instance_guard: SingleInstanceGuard, start_minimized: bool, devtools_enabled: bool) {
    let paths = AppPaths::resolve();
    let mut config = AppConfig::load(&paths);

    let event_loop: EventLoop<AppEvent> = EventLoopBuilder::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let wake_proxy = proxy.clone();
    instance_guard.spawn_wakeup_listener(move || {
        let _ = wake_proxy.send_event(AppEvent::ActivateExistingWindow);
    });

    let win_icon = WindowIcon::from_rgba(ICON_32_RGBA.to_vec(), 32, 32).ok();

    let mut win_builder = WindowBuilder::new()
        .with_title("Звук")
        .with_min_inner_size(LogicalSize::new(480.0, 560.0))
        .with_theme(Some(WindowTheme::Dark))
        .with_window_icon(win_icon)
        .with_visible(false);

    win_builder = apply_saved_window_geometry(win_builder, &event_loop, &config);

    let window = match win_builder.build(&event_loop) {
        Ok(w) => w,
        Err(_) => return,
    };

    win32::apply_dark_titlebar(window.hwnd());

    let tracker_block_flag = Arc::new(AtomicBool::new(config.block_trackers));
    let mut web_context = WebContext::new(Some(paths.webview_data_dir.clone()));

    let webview = match ZvukWebView::build(
        &window,
        &mut web_context,
        &config,
        tracker_block_flag.clone(),
        proxy.clone(),
        devtools_enabled,
    ) {
        Ok(wv) => wv,
        Err(_) => {
            win32::prompt_missing_webview2_runtime();
            return;
        }
    };

    let mut governor =
        ResourceGovernor::new(&webview.inner.webview(), config.idle_low_memory_delay_secs);
    let mut taskbar = TaskbarControls::install(window.hwnd(), proxy.clone());
    let mut sys_media = SystemMediaIntegration::new(window.hwnd(), proxy.clone());
    let autostart_initial = win32::is_autostart_enabled();
    let mut tray = TrayManager::new(&config, autostart_initial, proxy.clone()).ok();
    let mut hotkeys = HotkeyController::new(config.hotkeys_enabled, proxy);
    let discord = DiscordPresence::spawn();

    if config.window.maximized {
        window.set_maximized(true);
    }

    if start_minimized {
        governor.on_window_visibility_changed(
            false,
            &webview.inner.controller(),
            &webview.inner.webview(),
        );
    } else {
        window.set_visible(true);
        window.set_focus();
        if let Some(ref mut tb) = taskbar {
            tb.ensure_buttons_added();
        }
    }

    let mut is_window_visible = !start_minimized;
    let mut current_playing = false;
    let mut current_title = String::new();
    let mut current_artist = String::new();
    let mut current_album = String::new();
    let mut current_artwork = String::new();

    event_loop.run(move |event, _, control_flow| {
        let _keep_guard = &instance_guard;
        let _keep_ctx = &web_context;

        governor.poll_timers(&webview.inner.webview());

        match event {
            Event::NewEvents(StartCause::Init)
            | Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {}

            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    save_current_geometry(&window, &mut config, &paths);
                    if config.close_to_tray {
                        hide_to_tray(&window, &webview, &mut governor, &mut is_window_visible);
                    } else {
                        discord.update(false, &config.discord_client_id, false, "", "", "", "");
                        *control_flow = ControlFlow::Exit;
                        return;
                    }
                }
                WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
                    let minimized = window.is_minimized();
                    if is_window_visible {
                        governor.on_window_visibility_changed(
                            !minimized,
                            &webview.inner.controller(),
                            &webview.inner.webview(),
                        );
                        if !minimized {
                            update_geometry_in_memory(&window, &mut config);
                        }
                    }
                }
                WindowEvent::Focused(focused) => {
                    governor.on_window_focus_changed(focused);
                    webview.notify_focus_changed();
                }
                _ => {}
            },

            Event::UserEvent(app_ev) => match app_ev {
                AppEvent::ActivateExistingWindow => {
                    show_from_tray(
                        &window,
                        &webview,
                        &mut governor,
                        &mut taskbar,
                        &mut is_window_visible,
                    );
                }
                AppEvent::TrayLeftClick => {
                    if is_window_visible && !window.is_minimized() {
                        save_current_geometry(&window, &mut config, &paths);
                        hide_to_tray(&window, &webview, &mut governor, &mut is_window_visible);
                    } else {
                        show_from_tray(
                            &window,
                            &webview,
                            &mut governor,
                            &mut taskbar,
                            &mut is_window_visible,
                        );
                    }
                }
                AppEvent::TaskbarCreated => {
                    if let Some(ref mut tb) = taskbar {
                        tb.on_taskbar_recreated();
                    }
                }
                AppEvent::ThumbBarClicked(action) => {
                    governor.prepare_for_playback(
                        &webview.inner.controller(),
                        &webview.inner.webview(),
                    );
                    match action {
                        ThumbAction::Prev => webview.exec_player_cmd("prev"),
                        ThumbAction::PlayPause => webview.exec_player_cmd("play_pause"),
                        ThumbAction::Next => webview.exec_player_cmd("next"),
                    }
                }
                AppEvent::OsMediaAction(action) => {
                    governor.prepare_for_playback(
                        &webview.inner.controller(),
                        &webview.inner.webview(),
                    );
                    match action {
                        OsMediaAction::Play => webview.exec_player_cmd("play"),
                        OsMediaAction::Pause => webview.exec_player_cmd("pause"),
                        OsMediaAction::Toggle => webview.exec_player_cmd("play_pause"),
                        OsMediaAction::Next => webview.exec_player_cmd("next"),
                        OsMediaAction::Prev => webview.exec_player_cmd("prev"),
                    }
                }
                AppEvent::HotkeyPressed(hk_id) => {
                    if let Some(ref hk_ctrl) = hotkeys {
                        if let Some(action) = hk_ctrl.resolve(hk_id) {
                            match action {
                                HotkeyAction::PlayPause => {
                                    governor.prepare_for_playback(
                                        &webview.inner.controller(),
                                        &webview.inner.webview(),
                                    );
                                    webview.exec_player_cmd("play_pause");
                                }
                                HotkeyAction::NextTrack => {
                                    governor.prepare_for_playback(
                                        &webview.inner.controller(),
                                        &webview.inner.webview(),
                                    );
                                    webview.exec_player_cmd("next");
                                }
                                HotkeyAction::PrevTrack => {
                                    governor.prepare_for_playback(
                                        &webview.inner.controller(),
                                        &webview.inner.webview(),
                                    );
                                    webview.exec_player_cmd("prev");
                                }
                                HotkeyAction::LikeTrack => {
                                    webview.exec_player_cmd("like");
                                }
                                HotkeyAction::ToggleWindow => {
                                    if is_window_visible && !window.is_minimized() {
                                        save_current_geometry(&window, &mut config, &paths);
                                        hide_to_tray(
                                            &window,
                                            &webview,
                                            &mut governor,
                                            &mut is_window_visible,
                                        );
                                    } else {
                                        show_from_tray(
                                            &window,
                                            &webview,
                                            &mut governor,
                                            &mut taskbar,
                                            &mut is_window_visible,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                AppEvent::MenuClicked(menu_id) => {
                    let action = tray.as_ref().and_then(|t| t.resolve_menu_action(&menu_id));
                    if let Some(act) = action {
                        match act {
                            TrayAction::ToggleWindow => {
                                if is_window_visible && !window.is_minimized() {
                                    save_current_geometry(&window, &mut config, &paths);
                                    hide_to_tray(
                                        &window,
                                        &webview,
                                        &mut governor,
                                        &mut is_window_visible,
                                    );
                                } else {
                                    show_from_tray(
                                        &window,
                                        &webview,
                                        &mut governor,
                                        &mut taskbar,
                                        &mut is_window_visible,
                                    );
                                }
                            }
                            TrayAction::PlayPause => {
                                governor.prepare_for_playback(
                                    &webview.inner.controller(),
                                    &webview.inner.webview(),
                                );
                                webview.exec_player_cmd("play_pause");
                            }
                            TrayAction::NextTrack => {
                                governor.prepare_for_playback(
                                    &webview.inner.controller(),
                                    &webview.inner.webview(),
                                );
                                webview.exec_player_cmd("next");
                            }
                            TrayAction::PrevTrack => {
                                governor.prepare_for_playback(
                                    &webview.inner.controller(),
                                    &webview.inner.webview(),
                                );
                                webview.exec_player_cmd("prev");
                            }
                            TrayAction::LikeTrack => {
                                webview.exec_player_cmd("like");
                            }
                            TrayAction::ReloadPage => {
                                let _ = webview.inner.evaluate_script("window.location.reload();");
                            }
                            TrayAction::ToggleAutostart => {
                                let next_state = !win32::is_autostart_enabled();
                                win32::set_autostart_enabled(next_state);
                                if let Some(ref t) = tray {
                                    t.set_autostart_checked(win32::is_autostart_enabled());
                                }
                            }
                            TrayAction::ToggleDiscordRpc => {
                                config.discord_rpc_enabled = !config.discord_rpc_enabled;
                                config.save(&paths);
                                discord.update(
                                    config.discord_rpc_enabled,
                                    &config.discord_client_id,
                                    current_playing,
                                    &current_title,
                                    &current_artist,
                                    &current_album,
                                    &current_artwork,
                                );
                            }
                            TrayAction::ToggleBlockTrackers => {
                                config.block_trackers = !config.block_trackers;
                                tracker_block_flag.store(config.block_trackers, Ordering::Relaxed);
                                config.save(&paths);
                            }
                            TrayAction::ToggleCleanPromos => {
                                config.clean_promos = !config.clean_promos;
                                webview.set_clean_promos(config.clean_promos);
                                config.save(&paths);
                            }
                            TrayAction::ToggleEcoAnimations => {
                                config.eco_animations = !config.eco_animations;
                                webview.set_eco_animations(config.eco_animations);
                                config.save(&paths);
                            }
                            TrayAction::ToggleHotkeys => {
                                config.hotkeys_enabled = !config.hotkeys_enabled;
                                if let Some(ref mut hk) = hotkeys {
                                    hk.set_enabled(config.hotkeys_enabled);
                                }
                                config.save(&paths);
                            }
                            TrayAction::ToggleCloseToTray => {
                                config.close_to_tray = !config.close_to_tray;
                                config.save(&paths);
                            }
                            TrayAction::CreateStartMenuShortcut => {
                                match win32::create_start_menu_shortcut() {
                                    Ok(p) => win32::show_info_dialog(
                                        "Zvuk Desktop",
                                        &format!(
                                            "Ярлык успешно добавлен в меню «Пуск»:\n{}",
                                            p.display()
                                        ),
                                    ),
                                    Err(err) => win32::show_info_dialog(
                                        "Zvuk Desktop — Ошибка",
                                        &format!("Не удалось создать ярлык: {err}"),
                                    ),
                                }
                            }
                            TrayAction::TrimMemoryNow => {
                                governor.manual_trim_now();
                            }
                            TrayAction::ClearDiskCache => {
                                let _ = paths.clear_runtime_caches();
                                governor.manual_trim_now();
                            }
                            TrayAction::OpenDataFolder => {
                                win32::open_folder_in_explorer(&paths.base_dir);
                            }
                            TrayAction::LogoutAndWipeSession => {
                                if win32::confirm_session_wipe_dialog() {
                                    webview.wipe_all_session_data();
                                    let _ = paths.clear_runtime_caches();
                                    current_playing = false;
                                    current_title.clear();
                                    current_artist.clear();
                                    current_album.clear();
                                    current_artwork.clear();
                                    window.set_title("Звук");
                                    if let Some(ref mut t) = tray {
                                        t.update_track_metadata("", "");
                                        t.update_playback_state(false);
                                    }
                                    if let Some(ref mut tb) = taskbar {
                                        tb.set_playing(false);
                                    }
                                    sys_media.update_metadata("Звук", "", "", "");
                                    sys_media.update_playback(false);
                                    discord.update(false, &config.discord_client_id, false, "", "", "", "");
                                }
                            }
                            TrayAction::Quit => {
                                discord.update(false, &config.discord_client_id, false, "", "", "", "");
                                save_current_geometry(&window, &mut config, &paths);
                                *control_flow = ControlFlow::Exit;
                                return;
                            }
                        }
                    }
                }
                AppEvent::IpcMessage(raw) => {
                    if let Ok(msg) = serde_json::from_str::<IpcPayload>(&raw) {
                        match msg {
                            IpcPayload::Playback { playing } => {
                                current_playing = playing;
                                governor
                                    .on_playback_state_changed(playing, &webview.inner.webview());
                                if let Some(ref mut t) = tray {
                                    t.update_playback_state(playing);
                                }
                                if let Some(ref mut tb) = taskbar {
                                    tb.set_playing(playing);
                                }
                                sys_media.update_playback(playing);
                                discord.update(
                                    config.discord_rpc_enabled,
                                    &config.discord_client_id,
                                    current_playing,
                                    &current_title,
                                    &current_artist,
                                    &current_album,
                                    &current_artwork,
                                );
                            }
                            IpcPayload::Metadata {
                                title,
                                artist,
                                album,
                                artwork,
                            } => {
                                current_title = title;
                                current_artist = artist;
                                current_album = album;
                                current_artwork = artwork;
                                governor.on_track_changed();
                                if let Some(ref mut t) = tray {
                                    t.update_track_metadata(&current_title, &current_artist);
                                }
                                sys_media.update_metadata(
                                    &current_title,
                                    &current_artist,
                                    &current_album,
                                    &current_artwork,
                                );
                                let win_title =
                                    match (current_artist.is_empty(), current_title.is_empty()) {
                                        (false, false) => {
                                            format!("{current_artist} — {current_title} • Звук")
                                        }
                                        (true, false) => format!("{current_title} • Звук"),
                                        _ => "Звук".to_string(),
                                    };
                                window.set_title(&win_title);
                                discord.update(
                                    config.discord_rpc_enabled,
                                    &config.discord_client_id,
                                    current_playing,
                                    &current_title,
                                    &current_artist,
                                    &current_album,
                                    &current_artwork,
                                );
                            }
                            IpcPayload::Other => {}
                        }
                    }
                }
            },

            _ => {}
        }

        *control_flow = match governor.next_deadline() {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::Wait,
        };
    });
}

fn show_from_tray(
    window: &Window,
    webview: &ZvukWebView,
    governor: &mut ResourceGovernor,
    taskbar: &mut Option<TaskbarControls>,
    is_visible: &mut bool,
) {
    governor.on_window_visibility_changed(
        true,
        &webview.inner.controller(),
        &webview.inner.webview(),
    );
    window.set_visible(true);
    if window.is_minimized() {
        window.set_minimized(false);
    }
    window.set_focus();
    win32::focus_window(window.hwnd(), false);
    if let Some(ref mut tb) = taskbar {
        tb.ensure_buttons_added();
    }
    *is_visible = true;
}

fn hide_to_tray(
    window: &Window,
    webview: &ZvukWebView,
    governor: &mut ResourceGovernor,
    is_visible: &mut bool,
) {
    window.set_visible(false);
    governor.on_window_visibility_changed(
        false,
        &webview.inner.controller(),
        &webview.inner.webview(),
    );
    *is_visible = false;
}

fn update_geometry_in_memory(window: &Window, config: &mut AppConfig) {
    config.window.maximized = window.is_maximized();
    if !config.window.maximized {
        let size = window.inner_size();
        if size.width >= 400 && size.height >= 400 {
            config.window.width = size.width;
            config.window.height = size.height;
        }
        if let Ok(pos) = window.outer_position() {
            config.window.x = Some(pos.x);
            config.window.y = Some(pos.y);
        }
    }
}

fn save_current_geometry(window: &Window, config: &mut AppConfig, paths: &AppPaths) {
    if !window.is_minimized() {
        update_geometry_in_memory(window, config);
        config.save(paths);
    }
}

fn apply_saved_window_geometry(
    mut builder: WindowBuilder,
    event_loop: &EventLoop<AppEvent>,
    config: &AppConfig,
) -> WindowBuilder {
    let w = config.window.width.clamp(480, 7680);
    let h = config.window.height.clamp(560, 4320);
    builder = builder.with_inner_size(PhysicalSize::new(w, h));

    if let (Some(x), Some(y)) = (config.window.x, config.window.y) {
        let center_x = x + (w as i32) / 2;
        let center_y = y + (h as i32) / 2;
        let on_any_monitor = event_loop.available_monitors().any(|m| {
            let mp = m.position();
            let ms = m.size();
            center_x >= mp.x
                && center_x < mp.x + (ms.width as i32)
                && center_y >= mp.y
                && center_y < mp.y + (ms.height as i32)
        });

        if on_any_monitor {
            return builder.with_position(PhysicalPosition::new(x, y));
        }
    }

    builder
}
