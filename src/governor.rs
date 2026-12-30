use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2_19,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
};
use windows::core::Interface;

use crate::win32;

const POST_HIDE_FAST_TRIM_DELAY: Duration = Duration::from_secs(2);
const POST_HIDE_SECOND_TRIM_DELAY: Duration = Duration::from_secs(10);
const POST_TRACK_SWITCH_TRIM_DELAY: Duration = Duration::from_secs(6);
const POST_UNFOCUS_WORKING_SET_TRIM_DELAY: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    /// Window is visible on screen: full 60/165 FPS UI, `MemoryUsageTargetLevel::Normal`.
    Active,
    /// Window is hidden to tray while music IS playing:
    /// - GPU compositor surfaces unloaded (`SetIsVisible(false)`)
    /// - `MemoryUsageTargetLevel::Low` purges Blink decoded RGBA covers, Skia GPU caches, and V8 old heap
    /// - CPU priority remains `Normal` (no `EcoQoS` throttling) so FLAC never crackles in heavy games!
    TrayPlaying,
    /// Window is hidden to tray and music is PAUSED for `idle_delay`:
    /// - Adds Windows 11 `EcoQoS` (`Efficiency Mode`) across all WebView2 child processes.
    TrayIdle,
}

pub struct ResourceGovernor {
    mode: PowerMode,
    window_visible: bool,
    window_focused: bool,
    audio_playing: bool,
    idle_delay: Duration,
    browser_pid: u32,
    pending_trim_at: Option<Instant>,
    pending_second_trim_at: Option<Instant>,
    pending_idle_at: Option<Instant>,
}

impl ResourceGovernor {
    pub fn new(webview: &ICoreWebView2, idle_delay_secs: u64) -> Self {
        let mut pid = 0u32;
        unsafe {
            let _ = webview.BrowserProcessId(&mut pid);
        }
        Self {
            mode: PowerMode::Active,
            window_visible: true,
            window_focused: true,
            audio_playing: false,
            idle_delay: Duration::from_secs(idle_delay_secs.max(10)),
            browser_pid: pid,
            pending_trim_at: None,
            pending_second_trim_at: None,
            pending_idle_at: None,
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        [
            self.pending_trim_at,
            self.pending_second_trim_at,
            self.pending_idle_at,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Lifts `EcoQoS` right before resuming playback from tray so audio threads run at full priority.
    pub fn prepare_for_playback(
        &mut self,
        _controller: &ICoreWebView2Controller,
        _webview: &ICoreWebView2,
    ) {
        self.pending_idle_at = None;
        if self.mode == PowerMode::TrayIdle {
            win32::set_process_tree_eco_qos(self.effective_root_pid(), false);
            self.mode = if self.window_visible {
                PowerMode::Active
            } else {
                PowerMode::TrayPlaying
            };
        }
    }

    pub fn on_window_visibility_changed(
        &mut self,
        visible: bool,
        controller: &ICoreWebView2Controller,
        webview: &ICoreWebView2,
    ) {
        if self.window_visible == visible {
            return;
        }
        self.window_visible = visible;
        let root_pid = self.effective_root_pid();

        if visible {
            self.pending_trim_at = None;
            self.pending_second_trim_at = None;
            self.pending_idle_at = None;
            if self.mode == PowerMode::TrayIdle {
                win32::set_process_tree_eco_qos(root_pid, false);
            }
            Self::set_memory_target_low(webview, false);
            unsafe {
                let _ = controller.SetIsVisible(true);
            }
            self.mode = PowerMode::Active;
        } else {
            // 1. Unload GPU compositor layers immediately
            unsafe {
                let _ = controller.SetIsVisible(false);
            }
            // 2. Immediately signal Chromium `MEMORY_PRESSURE_LEVEL_CRITICAL` via `Low` target:
            // purges Skia GPU caches, Blink decoded album covers, and triggers V8 compacting GC
            // WITHOUT throttling audio threads!
            Self::set_memory_target_low(webview, true);

            self.mode = PowerMode::TrayPlaying;
            let now = Instant::now();
            self.pending_trim_at = Some(now + POST_HIDE_FAST_TRIM_DELAY);
            self.pending_second_trim_at = Some(now + POST_HIDE_SECOND_TRIM_DELAY);
            if !self.audio_playing {
                self.pending_idle_at = Some(now + self.idle_delay);
            } else {
                self.pending_idle_at = None;
            }
        }
    }

    pub fn on_window_focus_changed(&mut self, focused: bool) {
        if self.window_focused == focused {
            return;
        }
        self.window_focused = focused;
        if focused {
            if self.window_visible {
                self.pending_trim_at = None;
            }
        } else if self.window_visible {
            self.pending_trim_at = Some(Instant::now() + POST_UNFOCUS_WORKING_SET_TRIM_DELAY);
        }
    }

    /// Reclaims discarded HLS segments from the previous song whenever tracks switch while hidden in tray.
    pub fn on_track_changed(&mut self) {
        if !self.window_visible {
            self.pending_trim_at = Some(Instant::now() + POST_TRACK_SWITCH_TRIM_DELAY);
        }
    }

    pub fn on_playback_state_changed(&mut self, playing: bool, _webview: &ICoreWebView2) {
        if self.audio_playing == playing {
            return;
        }
        self.audio_playing = playing;

        if self.window_visible {
            return;
        }

        let root_pid = self.effective_root_pid();
        if playing {
            self.pending_idle_at = None;
            if self.mode == PowerMode::TrayIdle {
                win32::set_process_tree_eco_qos(root_pid, false);
                self.mode = PowerMode::TrayPlaying;
            }
        } else {
            self.pending_idle_at = Some(Instant::now() + self.idle_delay);
        }
    }

    pub fn poll_timers(&mut self, webview: &ICoreWebView2) {
        if self.browser_pid == 0 {
            unsafe {
                let _ = webview.BrowserProcessId(&mut self.browser_pid);
            }
        }
        let root_pid = self.effective_root_pid();
        let now = Instant::now();

        if let Some(trim_at) = self.pending_trim_at {
            if now >= trim_at {
                self.pending_trim_at = None;
                if !self.window_visible || !self.window_focused {
                    win32::trim_process_tree_working_set(root_pid);
                }
            }
        }

        if let Some(trim2_at) = self.pending_second_trim_at {
            if now >= trim2_at {
                self.pending_second_trim_at = None;
                if !self.window_visible {
                    win32::trim_process_tree_working_set(root_pid);
                }
            }
        }

        if let Some(idle_at) = self.pending_idle_at {
            if now >= idle_at {
                self.pending_idle_at = None;
                if !self.window_visible && !self.audio_playing && self.mode != PowerMode::TrayIdle {
                    Self::set_memory_target_low(webview, true);
                    win32::set_process_tree_eco_qos(root_pid, true);
                    win32::trim_process_tree_working_set(root_pid);
                    self.mode = PowerMode::TrayIdle;
                }
            }
        }
    }

    pub fn manual_trim_now(&self) {
        win32::trim_process_tree_working_set(self.effective_root_pid());
    }

    fn effective_root_pid(&self) -> u32 {
        // Using our own host PID captures both `zvuk-desktop.exe` and the entire `msedgewebview2.exe` child tree!
        std::process::id()
    }

    fn set_memory_target_low(webview: &ICoreWebView2, low: bool) {
        if let Ok(wv19) = webview.cast::<ICoreWebView2_19>() {
            let level = if low {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            unsafe {
                let _ = wv19.SetMemoryUsageTargetLevel(level);
            }
        }
    }
}
