//! The four things only macOS can do for `keep_working.rs`. No decision is
//! made here: nothing in this file runs under a test.

use super::Activity;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{available, msg_send};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
use std::cell::RefCell;
use tauri::WebviewWindow;

thread_local! {
    /// The activity held now, on the main thread.
    static HELD: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
}

/// `backgroundThrottling` in tauri.conf.json, which keeps a hidden page
/// running, exists since macOS 14. Until WebKit 618.3, which came with macOS
/// 14.6, the page was suspended after eight minutes all the same
/// (https://bugs.webkit.org/show_bug.cgi?id=270609).
pub fn supported() -> bool {
    available!(macos = 14.6)
}

/// Hold `activity` in place of the one held before. Main thread only.
pub fn hold(activity: Activity) {
    let options = match activity {
        Activity::None => None,
        Activity::Running => Some(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep),
        Activity::KeepingAwake => Some(NSActivityOptions::UserInitiated),
    };
    let process = NSProcessInfo::processInfo();
    let next = options.map(|options| {
        let reason = NSString::from_str("GlassWork is working");
        process.beginActivityWithOptions_reason(options, &reason)
    });
    let ended = HELD.with(|held| held.replace(next));
    if let Some(ended) = ended {
        // SAFETY: `ended` is what beginActivityWithOptions:reason: returned.
        unsafe { process.endActivity(&ended) };
    }
}

pub fn set_dock_badge(window: &WebviewWindow, badge: Option<String>) {
    super::or_warn("set the Dock badge", window.set_badge_label(badge));
}

/// tauri.conf.json starts the page with `run` true. False puts back what
/// macOS does by default: suspend a page nobody has seen for some minutes.
pub fn let_hidden_page_run(window: &WebviewWindow, run: bool) {
    // WKInactiveSchedulingPolicy: Suspend is 0, Throttle 1, None 2.
    let policy: isize = if run { 2 } else { 0 };
    let set = window.with_webview(move |webview| {
        let view = webview.inner().cast::<AnyObject>();
        // SAFETY: `view` is the window's live WKWebView, on the main thread,
        // and the selector exists since macOS 14, which `supported` checks.
        unsafe {
            let configuration: Retained<AnyObject> = msg_send![&*view, configuration];
            let preferences: Retained<AnyObject> = msg_send![&*configuration, preferences];
            let () = msg_send![&*preferences, setInactiveSchedulingPolicy: policy];
        }
    });
    super::or_warn("change how a hidden page runs", set);
}
