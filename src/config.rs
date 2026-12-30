use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::win32;

/// Verified public Discord Application ID ("Music") supporting `"type": 2` ("Listening to Звук")
/// and external HTTPS album cover artwork via Discord Media Proxy.
pub const DEFAULT_DISCORD_CLIENT_ID: &str = "677226551607033903";
const LEGACY_PLACEHOLDER_DISCORD_ID: &str = "1323384928174837841";

/// Threshold (5 GiB): if `%LOCALAPPDATA%` drive has less free space than this,
/// we automatically prefer a portable `./data` folder next to the executable
/// so we never fill up a tight `C:` drive.
const LOW_DISK_THRESHOLD_BYTES: u64 = 5 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowBounds {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl Default for WindowBounds {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: 1280,
            height: 840,
            maximized: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub window: WindowBounds,
    /// Hide window to system tray on pressing the X button instead of exiting.
    pub close_to_tray: bool,
    /// Block analytics, Yandex.Metrika / Webvisor, and ad trackers at COM network layer.
    pub block_trackers: bool,
    /// Inject subtle CSS cleanup to hide "Download mobile app" promo banners.
    pub clean_promos: bool,
    /// Cap heavy JS/WebGL canvas loops ("Сила Звука" wave) and pause CSS animations when unfocused.
    pub eco_animations: bool,
    /// Enable global hotkeys (`Ctrl+Alt+Space`, `Ctrl+Alt+Left/Right`, `Ctrl+Alt+L`, `Ctrl+Alt+Z`).
    pub hotkeys_enabled: bool,
    /// Broadcast current playing track to local Discord client via Named Pipe IPC.
    pub discord_rpc_enabled: bool,
    /// Discord Application Client ID for Rich Presence.
    pub discord_client_id: String,
    /// Seconds of audio pause while hidden in tray before entering `TrayIdle` (`MemoryUsageTargetLevel::Low` + `EcoQoS`).
    pub idle_low_memory_delay_secs: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            window: WindowBounds::default(),
            close_to_tray: true,
            block_trackers: true,
            clean_promos: true,
            eco_animations: true,
            hotkeys_enabled: true,
            discord_rpc_enabled: true,
            discord_client_id: DEFAULT_DISCORD_CLIENT_ID.to_string(),
            idle_low_memory_delay_secs: 30,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub base_dir: PathBuf,
    pub webview_data_dir: PathBuf,
    pub config_file: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));

        let portable_dir = exe_dir.join("data");
        let portable_flag = exe_dir.join("portable.flag");

        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| exe_dir.clone());

        let local_drive_low = win32::get_free_disk_bytes(&local_app_data)
            .map(|free| free < LOW_DISK_THRESHOLD_BYTES)
            .unwrap_or(false);

        let prefer_portable =
            portable_dir.exists() || portable_flag.exists() || local_drive_low;

        let base_dir = if prefer_portable && Self::can_write_dir(&portable_dir) {
            portable_dir
        } else {
            let dir = local_app_data.join("ZvukDesktop");
            let _ = fs::create_dir_all(&dir);
            dir
        };

        // Harden NTFS DACL permissions so only the current Windows user, SYSTEM, and Administrators
        // can read or modify the profile directory (crucial when stored on a non-system drive like E:\).
        win32::lock_directory_acl_to_current_user(&base_dir);

        let webview_data_dir = base_dir.join("webview2");
        let _ = fs::create_dir_all(&webview_data_dir);
        let config_file = base_dir.join("config.json");

        Self {
            base_dir,
            webview_data_dir,
            config_file,
        }
    }

    fn can_write_dir(dir: &Path) -> bool {
        if fs::create_dir_all(dir).is_err() {
            return false;
        }
        let probe = dir.join(".write_probe");
        match fs::write(&probe, b"ok") {
            Ok(()) => {
                let _ = fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    /// Clears WebView2 HTTP/code/GPU caches while keeping Cookies and Local Storage intact.
    pub fn clear_runtime_caches(&self) -> usize {
        let default_profile = self.webview_data_dir.join("EBWebView").join("Default");
        let cache_dirs = [
            default_profile.join("Cache"),
            default_profile.join("Code Cache"),
            default_profile.join("GPUCache"),
            default_profile.join("DawnGraphiteCache"),
            default_profile.join("DawnWebGPUCache"),
            self.webview_data_dir.join("EBWebView").join("GrShaderCache"),
            self.webview_data_dir.join("EBWebView").join("ShaderCache"),
        ];

        let mut removed_files = 0usize;
        for dir in &cache_dirs {
            removed_files += remove_dir_contents_best_effort(dir);
        }
        removed_files
    }
}

fn remove_dir_contents_best_effort(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count += remove_dir_contents_best_effort(&path);
            let _ = fs::remove_dir(&path);
        } else if fs::remove_file(&path).is_ok() {
            count += 1;
        }
    }
    count
}

impl AppConfig {
    pub fn load(paths: &AppPaths) -> Self {
        match fs::read_to_string(&paths.config_file) {
            Ok(raw) => {
                let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
                // Auto-migrate old placeholder Discord Client ID to the verified working ID
                if cfg.discord_client_id.trim().is_empty()
                    || cfg.discord_client_id.trim() == LEGACY_PLACEHOLDER_DISCORD_ID
                {
                    cfg.discord_client_id = DEFAULT_DISCORD_CLIENT_ID.to_string();
                    cfg.save(paths);
                }
                cfg
            }
            Err(_) => {
                let cfg = Self::default();
                cfg.save(paths);
                cfg
            }
        }
    }

    pub fn save(&self, paths: &AppPaths) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&paths.config_file, json);
        }
    }
}
