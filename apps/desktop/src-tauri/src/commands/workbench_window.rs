//! A detached editor has a stable window id even when its tabs move. Only main
//! can open one. Only the editor itself can finish closing after its edits
//! have settled. Neither command accepts a window label or a webview URL.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use tauri::{utils::config::WindowConfig, AppHandle, Emitter, Manager, WebviewWindowBuilder};

const PREFIX: &str = "workbench-";
const CLOSED: &str = "workbench:window-closed";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkbenchDetachRequest {
    session_id: String,
    window_id: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReturnGroup {
    tab_ids: Vec<String>,
    active_tab_id: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkbenchCloseRequest {
    return_to_workbench: bool,
    tab_index: Option<usize>,
    group: Option<ReturnGroup>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EditorClosed<'a> {
    // The original wire name identifies the window suffix. Main owns the
    // current set of tabs, which can change after the editor opens.
    session_id: &'a str,
    return_to_workbench: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tab_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<ReturnGroup>,
}

// destroy() queues an OS event. Remember only explicit returns until that
// event arrives, so a window closed before its page loads defaults to close.
#[derive(Default)]
pub struct PendingReturns(Mutex<HashMap<String, WorkbenchCloseRequest>>);

impl PendingReturns {
    fn record(&self, session_id: &str, request: WorkbenchCloseRequest) -> Result<(), String> {
        if let Some(group) = &request.group {
            let mut ids = HashSet::new();
            if !request.return_to_workbench
                || request.tab_index.is_none()
                || !group
                    .tab_ids
                    .iter()
                    .all(|id| valid_id(id) && ids.insert(id))
                || !ids.contains(&group.active_tab_id)
            {
                return Err("Invalid Workbench tab group or drop position.".into());
            }
        }
        if request.return_to_workbench {
            self.0.lock().insert(session_id.to_owned(), request);
        }
        Ok(())
    }

    fn finish<'a>(&self, session_id: &'a str) -> EditorClosed<'a> {
        let pending = self.0.lock().remove(session_id).unwrap_or_default();
        EditorClosed {
            session_id,
            return_to_workbench: pending.return_to_workbench,
            tab_index: pending.tab_index,
            group: pending.group,
        }
    }
}

impl EditorClosed<'_> {
    fn show_main(&self, main_hidden: bool, other_editors: bool) -> bool {
        self.return_to_workbench || (main_hidden && !other_editors)
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(super) fn editor_session(label: &str) -> Option<&str> {
    label.strip_prefix(PREFIX).filter(|id| valid_id(id))
}

fn editor_label(caller: &str, request: &WorkbenchDetachRequest) -> Result<String, String> {
    if caller != "main" {
        return Err("Only the main window can move a Workbench tab.".into());
    }
    let window_id = request.window_id.as_deref().unwrap_or(&request.session_id);
    if !valid_id(&request.session_id) || !valid_id(window_id) {
        return Err("Invalid Workbench session or window id.".into());
    }
    Ok(format!("{PREFIX}{window_id}"))
}

pub fn has_editor(app: &AppHandle) -> bool {
    app.webview_windows()
        .keys()
        .any(|label| editor_session(label).is_some())
}

fn show_window(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    window.show()?;
    window.unminimize()?;
    window.set_focus()
}

#[tauri::command]
pub async fn workbench_open_window(
    window: tauri::Window,
    request: WorkbenchDetachRequest,
) -> Result<(), String> {
    let label = editor_label(window.label(), &request)?;
    let app = window.app_handle();
    let session = crate::storage::workbench::get_session(&request.session_id)
        .map_err(|error| format!("Could not load Workbench session: {error}"))?
        .ok_or("The Workbench session no longer exists.")?;
    if let Some(editor) = app.get_webview_window(&label) {
        return show_window(&editor)
            .map_err(|error| format!("Could not focus Workbench window: {error}"));
    }

    // Use the running build's platform chrome, app URL and data store,
    // including the isolated development identity.
    let mut config = app
        .config()
        .app
        .windows
        .iter()
        .find(|entry| entry.label == "main")
        .cloned()
        .ok_or("Missing main window configuration.")?;
    config.label = label;
    if let Some(title) = session["title"].as_str() {
        config.title = format!("{title} — {}", config.title);
    }
    place_editor(&window, &mut config);
    WebviewWindowBuilder::from_config(app, &config)
        .and_then(|builder| builder.prevent_overflow().build())
        .map(|_| ())
        .map_err(|error| format!("Could not open Workbench window: {error}"))
}

#[tauri::command]
pub async fn workbench_close_window(
    window: tauri::Window,
    request: WorkbenchCloseRequest,
    returns: tauri::State<'_, PendingReturns>,
) -> Result<(), String> {
    let id = editor_session(window.label())
        .ok_or("Only a detached Workbench editor can close itself.")?;
    returns.record(id, request)?;
    window.destroy().map_err(|error| {
        returns.0.lock().remove(id);
        format!("Could not close Workbench window: {error}")
    })
}

/// Notify the tab strip only on actual destruction. Close requests can be vetoed
/// by an editor with pending changes. On app shutdown the main window can
/// disappear first, leaving no owner for the other editors.
pub fn on_destroyed(window: &tauri::Window) {
    let app = window.app_handle();
    if window.label() == "main" {
        for (label, editor) in app.webview_windows() {
            if editor_session(&label).is_some() {
                if let Err(error) = editor.destroy() {
                    tracing::warn!("Could not close Workbench window: {error}");
                }
            }
        }
    } else if let Some(id) = editor_session(window.label()) {
        let closed = app.state::<PendingReturns>().finish(id);
        let Some(main) = app.get_webview_window("main") else {
            return;
        };
        if closed.show_main(crate::keep_working::main_hidden(app), has_editor(app)) {
            if let Err(error) = show_window(&main) {
                tracing::warn!("Could not show the main window: {error}");
            }
        }
        if let Err(error) = app.emit_to("main", CLOSED, closed) {
            tracing::warn!("Could not notify Workbench of window close: {error}");
        }
    }
}

// Tao reports macOS cursor coordinates at the primary screen's scale,
// whereas CGDisplayBounds and GTK monitor_at_point take logical points.
// Windows uses physical pixels for both GetCursorPos and MonitorFromPoint.
fn place_editor(window: &tauri::Window, config: &mut WindowConfig) {
    let Ok(cursor) = window.cursor_position() else {
        return;
    };
    #[cfg(target_os = "macos")]
    let cursor = cursor.to_logical::<f64>(
        window
            .primary_monitor()
            .ok()
            .flatten()
            .map_or(1.0, |m| m.scale_factor()),
    );
    #[cfg(target_os = "linux")]
    let cursor = cursor.to_logical::<f64>(window.scale_factor().unwrap_or(1.0));
    let Some(monitor) = window
        .monitor_from_point(cursor.x, cursor.y)
        .ok()
        .flatten()
        .or_else(|| window.current_monitor().ok().flatten())
    else {
        return;
    };
    let scale = monitor.scale_factor();
    #[cfg(windows)]
    let cursor = cursor.to_logical::<f64>(scale);
    let area = monitor.work_area();
    let origin = area.position.to_logical::<f64>(scale);
    let size = area.size.to_logical::<f64>(scale);
    if size.width == 0.0 || size.height == 0.0 {
        return;
    }
    // Keep part of the other window visible and the title bar under the drop.
    let (x, width) = fit_axis(
        cursor.x - 160.0,
        origin.x,
        size.width,
        config.width,
        config.min_width,
    );
    let (y, height) = fit_axis(
        cursor.y - 24.0,
        origin.y,
        size.height,
        config.height,
        config.min_height,
    );
    config.x = Some(x);
    config.y = Some(y);
    config.width = width;
    config.height = height;
    config.min_width = config.min_width.map(|min| min.min(width));
    config.min_height = config.min_height.map(|min| min.min(height));
}

fn fit_axis(
    start: f64,
    origin: f64,
    available: f64,
    preferred: f64,
    min: Option<f64>,
) -> (f64, f64) {
    let size = (available * 0.86)
        .max(min.unwrap_or_default())
        .min(preferred)
        .min(available);
    (start.clamp(origin, origin + (available - size)), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_return_restores_a_tab_and_only_once() {
        let request: WorkbenchCloseRequest =
            serde_json::from_str(r#"{"returnToWorkbench":true}"#).unwrap();
        assert!(request.return_to_workbench);
        assert!(serde_json::from_str::<WorkbenchCloseRequest>(
            r#"{"sessionId":"other","returnToWorkbench":true}"#
        )
        .is_err());

        let pending = PendingReturns::default();
        pending.record("deck", request).unwrap();
        let close = pending.finish("sheet");
        assert_eq!(
            serde_json::to_value(&close).unwrap(),
            serde_json::json!({"sessionId": "sheet", "returnToWorkbench": false})
        );
        assert!(!close.show_main(false, false));
        assert!(!close.show_main(true, true));
        assert!(close.show_main(true, false));

        let returned = pending.finish("deck");
        assert_eq!(
            serde_json::to_value(&returned).unwrap(),
            serde_json::json!({"sessionId": "deck", "returnToWorkbench": true})
        );
        assert!(returned.show_main(false, true));
        assert!(returned.show_main(true, true));
        assert!(!pending.finish("deck").return_to_workbench);
    }

    #[test]
    fn a_drop_slot_is_delivered_once_and_only_for_explicit_returns() {
        let pending = PendingReturns::default();
        for returning in [true, false] {
            let request = serde_json::json!({"returnToWorkbench": returning, "tabIndex": 0});
            pending
                .record("sheet", serde_json::from_value(request).unwrap())
                .unwrap();
            let closed = serde_json::to_value(pending.finish("sheet")).unwrap();
            assert_eq!(closed["returnToWorkbench"], returning);
            assert_eq!(
                closed.get("tabIndex"),
                returning.then_some(&serde_json::json!(0))
            );
            assert_eq!(pending.finish("sheet").tab_index, None);
        }
    }

    #[test]
    fn group_returns_preserve_order_and_selection_for_one_destruction() {
        let pending = PendingReturns::default();
        let group = serde_json::json!({"tabIds": ["sheet", "deck"], "activeTabId": "deck"});
        let request = serde_json::json!({"returnToWorkbench": true, "tabIndex": 0, "group": group});
        pending
            .record("editor", serde_json::from_value(request).unwrap())
            .unwrap();
        assert_eq!(
            serde_json::to_value(pending.finish("editor")).unwrap(),
            serde_json::json!({
                "sessionId": "editor", "returnToWorkbench": true, "tabIndex": 0, "group": group
            })
        );
        assert_eq!(
            serde_json::to_value(pending.finish("editor")).unwrap(),
            serde_json::json!({"sessionId": "editor", "returnToWorkbench": false})
        );
    }

    #[test]
    fn invalid_group_drops_are_rejected_before_destroying_the_editor() {
        let pending = PendingReturns::default();
        for (returning, slot, ids) in [
            (false, Some(0), vec!["sheet", "deck"]),
            (true, None, vec!["sheet", "deck"]),
            (true, Some(0), vec!["sheet", "sheet"]),
            (true, Some(0), vec!["sheet", "../deck"]),
            (true, Some(0), vec!["deck"]),
            (true, Some(0), vec![]),
        ] {
            let request = serde_json::json!({"returnToWorkbench": returning, "tabIndex": slot,
                "group": {"tabIds": ids, "activeTabId": "sheet"}});
            assert!(pending
                .record("editor", serde_json::from_value(request).unwrap())
                .is_err());
            assert!(!pending.finish("editor").return_to_workbench);
        }
    }

    #[test]
    fn only_main_can_move_tabs_and_session_ids_cannot_change_the_window_target() {
        let request: WorkbenchDetachRequest =
            serde_json::from_str(r#"{"sessionId":"artifact_spreadsheet_abc-123"}"#).unwrap();
        let session = request.session_id.as_str();
        let label = editor_label("main", &request).unwrap();
        assert_eq!(label, format!("workbench-{session}"));
        assert_eq!(editor_session(&label), Some(session));
        assert_eq!(editor_session("main"), None);
        assert_eq!(editor_session("startup-error"), None);
        for caller in ["startup-error", "workbench-sheet"] {
            assert!(editor_label(caller, &request).is_err());
        }
        let mut grouped: WorkbenchDetachRequest =
            serde_json::from_str(r#"{"sessionId":"sheet","windowId":"group-1"}"#).unwrap();
        assert_eq!(editor_label("main", &grouped).unwrap(), "workbench-group-1");
        for invalid in ["", " ", "a/b", "main?x", "#file", "../main", "workbench-*"] {
            grouped.window_id = Some(invalid.into());
            assert!(editor_label("main", &grouped).is_err());
            grouped.window_id = Some("group-1".into());
            grouped.session_id = invalid.into();
            assert!(editor_label("main", &grouped).is_err());
            grouped.session_id = "sheet".into();
        }
        assert!(serde_json::from_str::<WorkbenchDetachRequest>(
            r#"{"sessionId":"x","url":"https://example.com"}"#
        )
        .is_err());
    }

    #[test]
    fn window_stays_on_the_drop_monitor_including_negative_origins() {
        let place = |x, width| fit_axis(x, -1600.0, width, 1200.0, Some(800.0));
        assert_eq!(place(-2000.0, 1600.0), (-1600.0, 1200.0));
        assert_eq!(place(-1420.0, 1600.0), (-1420.0, 1200.0));
        assert_eq!(place(-1.0, 1600.0), (-1200.0, 1200.0));
        assert_eq!(place(-1.0, 900.0), (-1500.0, 800.0));
        assert_eq!(place(-1.0, 740.0), (-1600.0, 740.0));
    }

    #[test]
    fn window_labels_events_and_capabilities_match_the_frontend() {
        let platform = std::fs::read_to_string("../src/lib/platform.ts").unwrap();
        let service = std::fs::read_to_string("../src/lib/services/workbenchWindow.ts").unwrap();
        assert!(platform.contains(&format!("WORKBENCH_WINDOW_PREFIX = '{PREFIX}'")));
        assert!(service.contains(&format!("'{CLOSED}'")));
        let ipc = std::fs::read_to_string("../src/lib/ipc/artifacts.ts").unwrap();
        let close = ipc
            .split_once("interface WorkbenchCloseRequest {")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        for field in [
            "returnToWorkbench: boolean",
            "tabIndex?: number",
            "group?:",
            "tabIds: string[]",
            "activeTabId: string",
        ] {
            assert!(
                close.contains(field),
                "missing {field} in WorkbenchCloseRequest"
            );
        }
        let capabilities: serde_json::Value =
            serde_json::from_str(include_str!("../../capabilities/workbench.json")).unwrap();
        assert_eq!(
            capabilities["windows"],
            serde_json::json!([format!("{PREFIX}*")])
        );
        for permission in capabilities["permissions"].as_array().unwrap() {
            let permission = permission.as_str().unwrap();
            assert!(!permission.starts_with("process:") && !permission.starts_with("updater:"));
            assert!(!permission.contains("allow-create") && !permission.contains("allow-destroy"));
        }
    }
}
