#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod blocker;
mod config;
mod discord;
mod governor;
mod hotkeys;
mod media;
mod taskbar;
mod tray;
mod webview;
mod win32;

/// Scrubs any `WEBVIEW2_*` or remote-debugging environment variables inherited from
/// a parent process before WebView2 initializes. This prevents local credential-stealer
/// scripts from injecting `--remote-debugging-port` or hijacking the browser binary path.
fn sanitize_process_environment() {
    let suspicious_keys: Vec<std::ffi::OsString> = std::env::vars_os()
        .filter_map(|(k, _)| {
            let upper = k.to_string_lossy().to_ascii_uppercase();
            if upper.starts_with("WEBVIEW2_") || upper.contains("REMOTE_DEBUGGING") {
                Some(k)
            } else {
                None
            }
        })
        .collect();

    for key in suspicious_keys {
        std::env::remove_var(key);
    }
}

fn main() {
    sanitize_process_environment();
    win32::set_app_user_model_id();

    let Some(guard) = win32::SingleInstanceGuard::acquire_or_signal_existing() else {
        // Another instance is already running; signaled it to restore its window.
        return;
    };

    let mut start_minimized = false;
    #[allow(unused_mut)]
    let mut devtools_enabled = cfg!(debug_assertions);

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--minimized" | "--tray" => start_minimized = true,
            #[cfg(debug_assertions)]
            "--devtools" | "--debug" => devtools_enabled = true,
            _ => {}
        }
    }

    app::run(guard, start_minimized, devtools_enabled);
}
