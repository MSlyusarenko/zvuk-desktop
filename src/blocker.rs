use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Environment, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
};
use webview2_com::WebResourceRequestedEventHandler;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Com::IStream;

use crate::win32::to_wide;

/// Targeted wildcard filters for heavy analytics, DOM recorders (Yandex Webvisor),
/// ad pixels, and telemetry scripts.
///
/// Crucial performance design: We register ONLY these domains with WebView2's
/// `AddWebResourceRequestedFilter` rather than `*`, so 99% of normal `zvuk.com` API,
/// UI, and FLAC audio stream requests NEVER cross the COM/IPC boundary into Rust.
const TRACKER_URL_FILTERS: &[&str] = &[
    "*://mc.yandex.ru/*",
    "*://mc.yandex.md/*",
    "*://an.yandex.ru/*",
    "*://*.tns-counter.ru/*",
    "*://top-fwz1.mail.ru/*",
    "*://*.mail.ru/counter*",
    "*://*.vk.com/rtrg*",
    "*://api.mindbox.ru/*",
    "*://*.mindbox.ru/*",
    "*://*.google-analytics.com/*",
    "*://*.googletagmanager.com/*",
    "*://*.doubleclick.net/*",
    "*://*.appsflyer.com/*",
    "*://*.adjust.com/*",
    "*://*.sentry.io/*",
    "*://*.uxfeedback.ru/*",
    "*://report.zvuk.com/*",
];

pub fn install_tracker_blocker(
    webview: &ICoreWebView2,
    env: &ICoreWebView2Environment,
    enabled_flag: Arc<AtomicBool>,
) {
    unsafe {
        for pattern in TRACKER_URL_FILTERS {
            let wide_pattern = to_wide(pattern);
            let _ = webview.AddWebResourceRequestedFilter(
                PCWSTR(wide_pattern.as_ptr()),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            );
        }

        let env_clone = env.clone();
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
            if !enabled_flag.load(Ordering::Relaxed) {
                return Ok(());
            }
            let Some(args) = args else {
                return Ok(());
            };

            let no_stream: Option<&IStream> = None;
            if let Ok(resp) = env_clone.CreateWebResourceResponse(
                no_stream,
                204,
                w!("No Content"),
                w!("Access-Control-Allow-Origin: https://zvuk.com\r\nCache-Control: no-store"),
            ) {
                let _ = args.SetResponse(&resp);
            }
            Ok(())
        }));

        let mut token = 0i64;
        let _ = webview.add_WebResourceRequested(&handler, &mut token);
    }
}
