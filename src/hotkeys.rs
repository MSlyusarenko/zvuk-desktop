use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tao::event_loop::EventLoopProxy;

use crate::app::AppEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    PlayPause,
    NextTrack,
    PrevTrack,
    LikeTrack,
    ToggleWindow,
}

pub struct HotkeyController {
    manager: GlobalHotKeyManager,
    hk_play_pause: HotKey,
    hk_next: HotKey,
    hk_prev: HotKey,
    hk_like: HotKey,
    hk_toggle_win: HotKey,
    registered: bool,
}

impl HotkeyController {
    pub fn new(enabled: bool, proxy: EventLoopProxy<AppEvent>) -> Option<Self> {
        let manager = GlobalHotKeyManager::new().ok()?;
        let mods = Some(Modifiers::CONTROL | Modifiers::ALT);

        let hk_play_pause = HotKey::new(mods, Code::Space);
        let hk_next = HotKey::new(mods, Code::ArrowRight);
        let hk_prev = HotKey::new(mods, Code::ArrowLeft);
        let hk_like = HotKey::new(mods, Code::KeyL);
        let hk_toggle_win = HotKey::new(mods, Code::KeyZ);

        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = proxy.send_event(AppEvent::HotkeyPressed(event.id));
            }
        }));

        let mut ctrl = Self {
            manager,
            hk_play_pause,
            hk_next,
            hk_prev,
            hk_like,
            hk_toggle_win,
            registered: false,
        };
        ctrl.set_enabled(enabled);
        Some(ctrl)
    }

    pub fn set_enabled(&mut self, enable: bool) {
        if enable && !self.registered {
            // Register each hotkey individually so a conflict on one shortcut never disables the rest
            for hk in [
                self.hk_play_pause,
                self.hk_next,
                self.hk_prev,
                self.hk_like,
                self.hk_toggle_win,
            ] {
                let _ = self.manager.register(hk);
            }
            self.registered = true;
        } else if !enable && self.registered {
            for hk in [
                self.hk_play_pause,
                self.hk_next,
                self.hk_prev,
                self.hk_like,
                self.hk_toggle_win,
            ] {
                let _ = self.manager.unregister(hk);
            }
            self.registered = false;
        }
    }

    pub fn resolve(&self, hotkey_id: u32) -> Option<HotkeyAction> {
        if hotkey_id == self.hk_play_pause.id() {
            Some(HotkeyAction::PlayPause)
        } else if hotkey_id == self.hk_next.id() {
            Some(HotkeyAction::NextTrack)
        } else if hotkey_id == self.hk_prev.id() {
            Some(HotkeyAction::PrevTrack)
        } else if hotkey_id == self.hk_like.id() {
            Some(HotkeyAction::LikeTrack)
        } else if hotkey_id == self.hk_toggle_win.id() {
            Some(HotkeyAction::ToggleWindow)
        } else {
            None
        }
    }
}
