use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig,
};
use tao::event_loop::EventLoopProxy;
use windows::core::{w, Interface, GUID, PCWSTR};
use windows::Win32::Media::Audio::{
    eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};

use crate::app::AppEvent;
use crate::win32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsMediaAction {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
}

/// Owns native Windows 10/11 `SystemMediaTransportControls` (SMTC) so Bluetooth headphones (AVRCP),
/// wireless headsets, keyboard media keys, and Windows `Win + A` / Volume flyout controls work
/// reliably even when WebView2 ignores embedded media keys.
pub struct SystemMediaIntegration {
    controls: Option<MediaControls>,
    exe_icon_spec: Vec<u16>,
}

impl SystemMediaIntegration {
    pub fn new(hwnd_raw: isize, proxy: EventLoopProxy<AppEvent>) -> Self {
        let exe_icon_spec = std::env::current_exe()
            .ok()
            .map(|p| format!("{},0", p.display()))
            .map(|s| win32::to_wide(&s))
            .unwrap_or_else(|| win32::to_wide(""));

        let controls = if hwnd_raw != 0 {
            let config = PlatformConfig {
                dbus_name: "zvuk_desktop",
                display_name: "Звук",
                hwnd: Some(hwnd_raw as *mut core::ffi::c_void),
            };
            match MediaControls::new(config) {
                Ok(mut mc) => {
                    let event_proxy = proxy;
                    let _ = mc.attach(move |event: MediaControlEvent| {
                        let action = match event {
                            MediaControlEvent::Play => Some(OsMediaAction::Play),
                            MediaControlEvent::Pause | MediaControlEvent::Stop => {
                                Some(OsMediaAction::Pause)
                            }
                            MediaControlEvent::Toggle => Some(OsMediaAction::Toggle),
                            MediaControlEvent::Next => Some(OsMediaAction::Next),
                            MediaControlEvent::Previous => Some(OsMediaAction::Prev),
                            _ => None,
                        };
                        if let Some(act) = action {
                            let _ = event_proxy.send_event(AppEvent::OsMediaAction(act));
                        }
                    });

                    // Activate the SMTC session immediately so Bluetooth headphone Play button works
                    // right after startup even before first mouse interaction.
                    let _ = mc.set_metadata(MediaMetadata {
                        title: Some("Звук"),
                        artist: Some("Готов к воспроизведению"),
                        ..Default::default()
                    });
                    let _ = mc.set_playback(MediaPlayback::Paused { progress: None });
                    Some(mc)
                }
                Err(_) => None,
            }
        } else {
            None
        };

        let integration = Self {
            controls,
            exe_icon_spec,
        };
        integration.brand_volume_mixer_sessions();
        integration
    }

    pub fn update_playback(&mut self, playing: bool) {
        if let Some(ref mut mc) = self.controls {
            let state = if playing {
                MediaPlayback::Playing { progress: None }
            } else {
                MediaPlayback::Paused { progress: None }
            };
            let _ = mc.set_playback(state);
        }
        if playing {
            self.brand_volume_mixer_sessions();
        }
    }

    pub fn update_metadata(&mut self, title: &str, artist: &str, album: &str, artwork: &str) {
        if let Some(ref mut mc) = self.controls {
            let meta = MediaMetadata {
                title: if title.is_empty() { Some("Звук") } else { Some(title) },
                artist: if artist.is_empty() { None } else { Some(artist) },
                album: if album.is_empty() { None } else { Some(album) },
                cover_url: if artwork.starts_with("https://") {
                    Some(artwork)
                } else {
                    None
                },
                duration: None,
            };
            let _ = mc.set_metadata(meta);
        }
        self.brand_volume_mixer_sessions();
    }

    /// Rebrands WebView2's out-of-process `AudioService` WASAPI session across all active audio
    /// endpoints (Speakers, Bluetooth Headphones, USB DACs) so Windows Volume Mixer displays
    /// `"Звук"` with our custom green speaker icon instead of an unnamed Edge WebView2 process.
    pub fn brand_volume_mixer_sessions(&self) {
        let tree_pids = win32::collect_process_tree_pids(std::process::id());
        if tree_pids.is_empty() {
            return;
        }

        // Fixed event-context GUID identifying Zvuk Desktop WASAPI branding updates
        let ctx_guid = GUID::from_u128(0x5a76756b_4465_736b_746f_70417564696f);

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return;
            };
            let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
                return;
            };
            let Ok(dev_count) = collection.GetCount() else {
                return;
            };

            for d_idx in 0..dev_count {
                let Ok(device) = collection.Item(d_idx) else {
                    continue;
                };
                let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                    continue;
                };
                let Ok(ses_enum) = mgr.GetSessionEnumerator() else {
                    continue;
                };
                let Ok(ses_count) = ses_enum.GetCount() else {
                    continue;
                };

                for s_idx in 0..ses_count {
                    let Ok(ctrl) = ses_enum.GetSession(s_idx) else {
                        continue;
                    };
                    let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                        continue;
                    };
                    let Ok(pid) = ctrl2.GetProcessId() else {
                        continue;
                    };

                    if pid != 0 && tree_pids.contains(&pid) {
                        let _ = ctrl.SetDisplayName(w!("Звук"), &ctx_guid);
                        if self.exe_icon_spec.len() > 1 {
                            let _ = ctrl.SetIconPath(
                                PCWSTR(self.exe_icon_spec.as_ptr()),
                                &ctx_guid,
                            );
                        }
                    }
                }
            }
        }
    }
}
