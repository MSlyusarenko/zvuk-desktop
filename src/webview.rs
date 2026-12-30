use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Profile2, ICoreWebView2Settings3, ICoreWebView2Settings4,
    ICoreWebView2Settings5, ICoreWebView2_13, ICoreWebView2_2,
    COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY, COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
    COREWEBVIEW2_PERMISSION_STATE_DENY,
};
use webview2_com::{
    ClearBrowsingDataCompletedHandler, GetCookiesCompletedHandler, NavigationCompletedEventHandler,
    PermissionRequestedEventHandler,
};
use windows::core::{Interface, PCWSTR, PWSTR};
use wry::{
    NewWindowResponse, Theme, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

use crate::app::AppEvent;
use crate::blocker;
use crate::config::AppConfig;
use crate::win32;

pub const ZVUK_HOME_URL: &str = "https://zvuk.com/";
const BRIDGE_JS_FN: &str = include_str!("../assets/bridge.js");

/// Additional Chromium/Edge flags tuned for low RAM footprint, 100 MB disk/media cache caps,
/// full Site Isolation (`SitePerProcess` preserved for Sber ID!), V8 256 MB size optimization,
/// 12 MB MSE audio buffer limit, and native Windows SMTC media keys.
const BROWSER_ARGS: &str = concat!(
    "--autoplay-policy=no-user-gesture-required ",
    "--disable-blink-features=AutomationControlled ",
    "--disk-cache-size=104857600 ",
    "--media-cache-size=104857600 ",
    "--mse-audio-buffer-size-limit-mb=12 ",
    "--js-flags=\"--optimize-for-size --max-old-space-size=256\" ",
    "--disable-background-timer-throttling ",
    "--disable-features=Translate,TranslateUI,AutofillServerCommunication,msSmartScreenProtection,IntensiveWakeUpThrottling,HardwareMediaKeyHandling ",
    "--enable-features=MediaSessionService"
);

pub struct ZvukWebView {
    pub inner: WebView,
    bridge_event_name: String,
}

impl ZvukWebView {
    pub fn build(
        window: &Window,
        web_context: &mut WebContext,
        config: &AppConfig,
        tracker_block_flag: Arc<AtomicBool>,
        proxy: EventLoopProxy<AppEvent>,
        devtools_enabled: bool,
    ) -> wry::Result<Self> {
        let token = win32::generate_session_bridge_token();
        let bridge_event_name = format!("__zvuk_evt_{token}");

        let init_script = format!(
            "{BRIDGE_JS_FN}({event:?}, {clean}, {eco}, {dev});",
            event = bridge_event_name,
            clean = if config.clean_promos { "true" } else { "false" },
            eco = if config.eco_animations { "true" } else { "false" },
            dev = if devtools_enabled { "true" } else { "false" },
        );

        let ipc_proxy = proxy.clone();

        let webview = WebViewBuilder::new_with_web_context(web_context)
            .with_url(ZVUK_HOME_URL)
            .with_background_color((18, 18, 20, 255))
            .with_devtools(devtools_enabled)
            .with_additional_browser_args(BROWSER_ARGS)
            .with_initialization_script(&init_script)
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(AppEvent::IpcMessage(req.into_body()));
            })
            .with_navigation_handler(|url| {
                if is_internal_or_auth_url(&url) {
                    true
                } else {
                    win32::open_external_url(&url);
                    false
                }
            })
            .with_new_window_req_handler(|url, _features| {
                if is_internal_or_auth_url(&url) {
                    NewWindowResponse::Allow
                } else {
                    win32::open_external_url(&url);
                    NewWindowResponse::Deny
                }
            })
            .build(window)?;

        let _ = webview.set_theme(Theme::Dark);

        let core_wv = webview.webview();
        let core_env = webview.environment();

        configure_webview2_com_settings(&core_wv, devtools_enabled);
        install_strict_permission_policy(&core_wv);
        install_sso_cookie_auto_purge(&core_wv);
        blocker::install_tracker_blocker(&core_wv, &core_env, tracker_block_flag);

        Ok(Self {
            inner: webview,
            bridge_event_name,
        })
    }

    pub fn exec_player_cmd(&self, cmd: &str) {
        let js = format!(
            "window.dispatchEvent(new CustomEvent({:?}, {{ detail: {{ op: 'exec', cmd: {:?} }} }}));",
            self.bridge_event_name, cmd
        );
        let _ = self.inner.evaluate_script(&js);
    }

    pub fn set_clean_promos(&self, enabled: bool) {
        let js = format!(
            "window.dispatchEvent(new CustomEvent({:?}, {{ detail: {{ op: 'clean_promos', value: {} }} }}));",
            self.bridge_event_name,
            if enabled { "true" } else { "false" }
        );
        let _ = self.inner.evaluate_script(&js);
    }

    pub fn set_eco_animations(&self, enabled: bool) {
        let js = format!(
            "window.dispatchEvent(new CustomEvent({:?}, {{ detail: {{ op: 'eco_animations', value: {} }} }}));",
            self.bridge_event_name,
            if enabled { "true" } else { "false" }
        );
        let _ = self.inner.evaluate_script(&js);
    }

    pub fn notify_focus_changed(&self) {
        let js = format!(
            "window.dispatchEvent(new CustomEvent({:?}, {{ detail: {{ op: 'focus' }} }}));",
            self.bridge_event_name
        );
        let _ = self.inner.evaluate_script(&js);
    }

    /// Completely wipes all cookies, LocalStorage, IndexedDB, and cached credentials,
    /// then reloads `https://zvuk.com/` as a fresh unauthenticated session.
    pub fn wipe_all_session_data(&self) {
        let core_wv = self.inner.webview();
        unsafe {
            if let Ok(wv2) = core_wv.cast::<ICoreWebView2_2>() {
                if let Ok(cm) = wv2.CookieManager() {
                    let _ = cm.DeleteAllCookies();
                }
            }
            if let Ok(wv13) = core_wv.cast::<ICoreWebView2_13>() {
                if let Ok(profile) = wv13.Profile() {
                    if let Ok(profile2) = profile.cast::<ICoreWebView2Profile2>() {
                        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(|_| Ok(())));
                        let _ = profile2.ClearBrowsingDataAll(&handler);
                    }
                }
            }
        }
        let _ = self.inner.evaluate_script(
            "try { localStorage.clear(); sessionStorage.clear(); } catch(_) {} window.location.replace('https://zvuk.com/');",
        );
    }
}

fn configure_webview2_com_settings(core_wv: &ICoreWebView2, devtools_enabled: bool) {
    unsafe {
        let Ok(settings) = core_wv.Settings() else {
            return;
        };
        let _ = settings.SetIsStatusBarEnabled(false);
        let _ = settings.SetIsZoomControlEnabled(false);
        let _ = settings.SetAreDevToolsEnabled(devtools_enabled);

        if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
            let _ = s3.SetAreBrowserAcceleratorKeysEnabled(devtools_enabled);
        }
        if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = s4.SetIsGeneralAutofillEnabled(false);
            // Security: Never store Sber ID / VK ID passwords in WebView2's Login Data SQLite DB
            let _ = s4.SetIsPasswordAutosaveEnabled(false);
        }
        if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
            let _ = s5.SetIsPinchZoomEnabled(false);
        }
    }
}

/// Strict Default-Deny permission policy:
/// ONLY `Autoplay` and DRM/EME (`OtherPermission`) on `https://*.zvuk.com` are allowed.
/// Clipboard-read, notifications, camera, mic, geolocation, local files, etc. are always DENIED.
fn install_strict_permission_policy(core_wv: &ICoreWebView2) {
    unsafe {
        let handler = PermissionRequestedEventHandler::create(Box::new(|_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut kind = Default::default();
            let mut uri_pwstr = PWSTR::null();
            let _ = args.PermissionKind(&mut kind);
            let _ = args.Uri(&mut uri_pwstr);
            let uri = take_pwstr(uri_pwstr);

            let is_zvuk = is_strict_zvuk_https_url(&uri);
            let state = if is_zvuk && kind == COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY {
                COREWEBVIEW2_PERMISSION_STATE_ALLOW
            } else if is_zvuk && kind == COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION {
                COREWEBVIEW2_PERMISSION_STATE_DEFAULT
            } else {
                COREWEBVIEW2_PERMISSION_STATE_DENY
            };
            let _ = args.SetState(state);
            Ok(())
        }));
        let mut token = 0i64;
        let _ = core_wv.add_PermissionRequested(&handler, &mut token);
    }
}

/// Whenever top-level navigation settles on `https://zvuk.com/...`, automatically purge any
/// residual SSO provider cookies (`*.sber.ru`, `*.sberid.ru`, `*.sberbank.ru`, `*.vk.com`)
/// so only `zvuk.com`'s own music session cookie remains stored on disk.
fn install_sso_cookie_auto_purge(core_wv: &ICoreWebView2) {
    unsafe {
        let wv_clone = core_wv.clone();
        let handler = NavigationCompletedEventHandler::create(Box::new(move |_sender, _args| {
            let mut src_pwstr = PWSTR::null();
            if wv_clone.Source(&mut src_pwstr).is_ok() {
                let current_url = take_pwstr(src_pwstr);
                if is_strict_zvuk_https_url(&current_url) {
                    purge_third_party_sso_cookies(&wv_clone);
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        let _ = core_wv.add_NavigationCompleted(&handler, &mut token);
    }
}

fn purge_third_party_sso_cookies(core_wv: &ICoreWebView2) {
    unsafe {
        let Ok(wv2) = core_wv.cast::<ICoreWebView2_2>() else {
            return;
        };
        let Ok(cm) = wv2.CookieManager() else {
            return;
        };
        let cm_for_cb = cm.clone();
        let cb = GetCookiesCompletedHandler::create(Box::new(move |result, list| {
            if result.is_err() {
                return Ok(());
            }
            let Some(list) = list else {
                return Ok(());
            };
            let mut count = 0u32;
            if list.Count(&mut count).is_err() {
                return Ok(());
            }
            for idx in 0..count {
                if let Ok(cookie) = list.GetValueAtIndex(idx) {
                    let mut dom_pwstr = PWSTR::null();
                    if cookie.Domain(&mut dom_pwstr).is_ok() {
                        let domain = take_pwstr(dom_pwstr)
                            .trim_start_matches('.')
                            .to_ascii_lowercase();
                        if is_transient_sso_cookie_domain(&domain) {
                            let _ = cm_for_cb.DeleteCookie(&cookie);
                        }
                    }
                }
            }
            Ok(())
        }));
        let _ = cm.GetCookies(PCWSTR::null(), &cb);
    }
}

fn is_transient_sso_cookie_domain(domain: &str) -> bool {
    const SSO_DOMAINS: &[&str] = &[
        "sber.ru",
        "sberid.ru",
        "sberbank.ru",
        "sberdevices.ru",
        "vk.com",
        "vk.ru",
        "yoomoney.ru",
    ];
    SSO_DOMAINS
        .iter()
        .any(|d| domain == *d || domain.ends_with(&format!(".{d}")))
}

fn take_pwstr(pwstr: PWSTR) -> String {
    if pwstr.is_null() {
        return String::new();
    }
    unsafe {
        let s = pwstr.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        s
    }
}

fn is_strict_zvuk_https_url(url: &str) -> bool {
    let Some(host) = extract_https_host(url) else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "zvuk.com" || h.ends_with(".zvuk.com")
}

/// Strictly HTTPS-only (`https://`) whitelist for Zvuk and its SSO/payment providers.
/// Plain `http://` is completely rejected to prevent protocol-downgrade attacks.
fn is_internal_or_auth_url(url: &str) -> bool {
    if url == "about:blank" || url.starts_with("blob:https://") {
        return true;
    }

    let Some(host) = extract_https_host(url) else {
        return false;
    };
    let h = host.to_ascii_lowercase();

    const ALLOWED_SUFFIXES: &[&str] = &[
        "zvuk.com",
        "sberzvuk.com",
        "zvuk.ru",
        "sber.ru",
        "sberid.ru",
        "sberbank.ru",
        "sberdevices.ru",
        "id.vk.com",
        "id.vk.ru",
        "oauth.vk.com",
        "login.vk.com",
        "yoomoney.ru",
    ];

    ALLOWED_SUFFIXES
        .iter()
        .any(|domain| h == *domain || h.ends_with(&format!(".{domain}")))
}

fn extract_https_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = host_port.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_https_zvuk_and_sber_sso_domains() {
        assert!(is_internal_or_auth_url("https://zvuk.com/"));
        assert!(is_internal_or_auth_url("https://profile.zvuk.com/login"));
        assert!(is_internal_or_auth_url("https://id.sber.ru/CSAFront/index.do"));
        assert!(is_internal_or_auth_url(
            "https://online.sberbank.ru/CSAFront/oidc/authorize.do"
        ));
        assert!(is_internal_or_auth_url("https://id.vk.com/auth?app_id=123"));
        assert!(is_internal_or_auth_url("about:blank"));
    }

    #[test]
    fn rejects_plain_http_external_and_spoofed_domains() {
        assert!(!is_internal_or_auth_url("http://zvuk.com/"));
        assert!(!is_internal_or_auth_url("http://id.sber.ru/"));
        assert!(!is_internal_or_auth_url("https://t.me/zvuk_on"));
        assert!(!is_internal_or_auth_url("https://vk.com/zvuk_on"));
        assert!(!is_internal_or_auth_url("https://evilzvuk.com/phish"));
        assert!(!is_internal_or_auth_url("https://zvuk.com.evil.org/"));
    }

    #[test]
    fn identifies_transient_sso_cookie_domains() {
        assert!(is_transient_sso_cookie_domain("id.sber.ru"));
        assert!(is_transient_sso_cookie_domain("sberbank.ru"));
        assert!(is_transient_sso_cookie_domain("id.vk.com"));
        assert!(!is_transient_sso_cookie_domain("zvuk.com"));
        assert!(!is_transient_sso_cookie_domain("api.zvuk.com"));
    }
}
