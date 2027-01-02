//! Measure Workbench tab destinations and observe detached title-bar drags.
//! Once the OS takes the mouse grab, the webview may never see mouseup.

use super::workbench_window::{editor_session, valid_id};
use serde::{Deserialize, Serialize};
use std::{
    num::NonZeroU32,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, WebviewWindow};

const EVENT: &str = "workbench:window-drag";
const INTERVAL: Duration = Duration::from_millis(16);
const TIMEOUT: Duration = Duration::from_secs(30);
const THRESHOLD: f64 = 6.0;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkbenchDragRequest {
    drag_id: NonZeroU32,
    session_id: Option<String>,
}

impl WorkbenchDragRequest {
    fn session<'a>(&'a self, label: &'a str) -> Result<&'a str, String> {
        let default =
            editor_session(label).ok_or("Only a detached Workbench editor can track its drag.")?;
        let id = self.session_id.as_deref().unwrap_or(default);
        if !valid_id(id) {
            return Err("Invalid Workbench session id.".into());
        }
        Ok(id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Move,
    Drop,
    Cancel,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowDrag<'a> {
    source_label: &'a str,
    session_id: &'a str,
    drag_id: NonZeroU32,
    x: f64,
    y: f64,
    phase: Phase,
}

#[derive(Serialize)]
pub struct TabDragTarget {
    label: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
}

#[derive(Clone, Copy, PartialEq)]
struct Point(f64, f64);

struct Viewport {
    origin: Point,
    scale: f64,
}

impl Viewport {
    fn read(window: &WebviewWindow) -> Option<Self> {
        if !window.is_visible().ok()? || window.is_minimized().ok()? {
            return None;
        }
        let scale = window.scale_factor().ok()?;
        // macOS overlays the native title bar. NSEvent reports global Cocoa
        // points measured from the bottom left of the primary screen.
        #[cfg(target_os = "macos")]
        {
            let origin = window.outer_position().ok()?.to_logical::<f64>(scale);
            let primary = window.primary_monitor().ok()??;
            let height = primary
                .size()
                .to_logical::<f64>(primary.scale_factor())
                .height;
            Some(Self {
                origin: Point(origin.x, origin.y - height),
                scale: 1.0,
            })
        }
        // Win32 uses physical pixels for both GetCursorPos and ClientToScreen.
        #[cfg(windows)]
        {
            let origin = window.inner_position().ok()?;
            Some(Self {
                origin: Point(origin.x.into(), origin.y.into()),
                scale,
            })
        }
        // GDK positions are already logical.
        #[cfg(target_os = "linux")]
        {
            let origin = window.inner_position().ok()?.to_logical::<f64>(scale);
            Some(Self {
                origin: Point(origin.x, origin.y),
                scale: 1.0,
            })
        }
    }

    fn relative(&self, Point(x, y): Point) -> Point {
        Point(
            (x - self.origin.0) / self.scale,
            (y - self.origin.1) / self.scale,
        )
    }

    // Bounds are in the source webview's CSS pixels. Once inside a target,
    // (clientX - x) * scale is its local CSS coordinate, including mixed DPI.
    fn target(&self, label: String, target: &Self, size: tauri::LogicalSize<f64>) -> TabDragTarget {
        let Point(x, y) = self.relative(target.origin);
        let scale = self.scale / target.scale;
        TabDragTarget {
            label,
            x,
            y,
            width: size.width / scale,
            height: size.height / scale,
            scale,
        }
    }
}

fn workbench_window(label: &str) -> bool {
    label == "main" || editor_session(label).is_some()
}

// AppKit's empty options include only this app's visible windows on the
// active Space. Resolve pointers through NSApplication, never dereference
// a raw Tauri window handle.
#[cfg(target_os = "macos")]
fn visible_windows() -> Option<Vec<*mut std::ffi::c_void>> {
    use objc2::{rc::Retained, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSWindow, NSWindowNumberListOptions};
    let mtm = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(mtm);
    let numbers = NSWindow::windowNumbersWithOptions(NSWindowNumberListOptions::empty(), mtm)?;
    Some(
        numbers
            .iter()
            .filter_map(|n| app.windowWithWindowNumber(n.integerValue()))
            .map(|window| Retained::as_ptr(&window).cast_mut().cast())
            .collect(),
    )
}

// Tauri has no portable stacking-order query. On Windows and X11 prefer the
// most recently focused eligible app window, including behind the caller.
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
pub struct WindowOrder(parking_lot::Mutex<Vec<String>>);

#[cfg(not(target_os = "macos"))]
impl WindowOrder {
    pub fn update(&self, label: &str, event: &tauri::WindowEvent) {
        use tauri::WindowEvent::{Destroyed, Focused};
        if !matches!(event, Focused(true) | Destroyed) || !workbench_window(label) {
            return;
        }
        let mut labels = self.0.lock();
        labels.retain(|id| id != label);
        if matches!(event, Focused(true)) {
            labels.insert(0, label.to_owned());
        }
    }
}

#[tauri::command]
pub fn workbench_tab_drag_targets(window: WebviewWindow) -> Result<Vec<TabDragTarget>, String> {
    if !workbench_window(window.label()) {
        return Err("Only Workbench windows can locate tab destinations.".into());
    }
    #[cfg(target_os = "linux")]
    if x11_display().is_none() {
        return Ok(Vec::new());
    }
    let Some(source) = Viewport::read(&window) else {
        return Ok(Vec::new());
    };
    #[cfg(target_os = "macos")]
    let order = visible_windows();
    #[cfg(not(target_os = "macos"))]
    let order = window.state::<WindowOrder>().0.lock().clone();
    let mut targets: Vec<_> = window
        .webview_windows()
        .into_iter()
        .filter(|(label, _)| label != window.label() && workbench_window(label))
        .filter_map(|(label, target)| {
            #[cfg(target_os = "macos")]
            let rank = match &order {
                Some(handles) => {
                    let handle = target.ns_window().ok()?;
                    handles.iter().position(|h| *h == handle)?
                }
                None => usize::MAX,
            };
            #[cfg(not(target_os = "macos"))]
            let rank = order
                .iter()
                .position(|id| *id == label)
                .unwrap_or(usize::MAX);
            let viewport = Viewport::read(&target)?;
            let size = target
                .inner_size()
                .ok()?
                .to_logical::<f64>(target.scale_factor().ok()?);
            Some((rank, source.target(label, &viewport, size)))
        })
        .collect();
    targets.sort_by_key(|(rank, _)| *rank);
    Ok(targets.into_iter().map(|(_, target)| target).collect())
}

#[cfg(target_os = "macos")]
fn pointer() -> Option<(Point, bool)> {
    use objc2_app_kit::NSEvent;
    let down = NSEvent::pressedMouseButtons() & 1 != 0;
    let pos = NSEvent::mouseLocation();
    Some((Point(pos.x, -pos.y), down))
}

#[cfg(windows)]
fn pointer() -> Option<(Point, bool)> {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON},
        },
    };
    let mut pos = POINT::default();
    // SAFETY: GetCursorPos writes to this stack POINT; the other calls take
    // scalar constants. GetAsyncKeyState uses the physical mouse button.
    unsafe {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
            VK_LBUTTON
        } else {
            VK_RBUTTON
        };
        let down = GetAsyncKeyState(primary.into()) < 0;
        (GetCursorPos(&mut pos) != 0).then_some((Point(pos.x.into(), pos.y.into()), down))
    }
}

#[cfg(target_os = "linux")]
fn x11_display() -> Option<gdk::Display> {
    use gdk::prelude::*;
    // Wayland deliberately withholds global positions. Keep the explicit
    // Return to Workbench action there instead of inferring a drop.
    gdk::Display::default().filter(|display| display.backend().is_x11())
}

#[cfg(target_os = "linux")]
fn pointer() -> Option<(Point, bool)> {
    use gdk::prelude::*;
    let display = x11_display()?;
    let pointer = display.default_seat()?.pointer()?;
    let root = display.default_screen().root_window()?;
    let (_, x, y, state) = root.device_position_double(&pointer);
    Some((Point(x, y), state.contains(gdk::ModifierType::BUTTON1_MASK)))
}

struct Motion {
    start: Point,
    last: Option<Point>,
}

impl Motion {
    // No timer or pause in movement can imply a release. A quick gesture
    // may cross the threshold between the press and the very first sample.
    fn sample(&mut self, point: Point, down: bool) -> Option<Phase> {
        let moved = self.last.is_some()
            || (point.0 - self.start.0).hypot(point.1 - self.start.1) >= THRESHOLD;
        if !down {
            return Some(if moved { Phase::Drop } else { Phase::Cancel });
        }
        if !moved || self.last == Some(point) {
            return None;
        }
        self.last = Some(point);
        Some(Phase::Move)
    }
}

// Only one primary-button gesture can own the mouse at a time.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub fn workbench_track_window_drag(
    window: tauri::Window,
    request: WorkbenchDragRequest,
) -> Result<(), String> {
    let session_id = request.session(window.label())?;
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    // Capture synchronously before Tauri's native start_dragging runs.
    let Some((press, true)) = pointer() else {
        return Ok(());
    };
    let Some(main) = window.get_webview_window("main") else {
        return Ok(());
    };
    let Some(view) = Viewport::read(&main) else {
        return Ok(());
    };
    let start = view.relative(press);
    let mut motion = Motion { start, last: None };
    let deadline = Instant::now() + TIMEOUT;
    let session_id = session_id.to_owned();
    let mut tick = move || {
        let current = || {
            GENERATION.load(Ordering::Relaxed) == generation
                && Instant::now() < deadline
                && window.get_webview_window(window.label()).is_some()
        };
        let sample = current().then(pointer).flatten();
        let (point, phase) = match sample {
            Some((cursor, down)) => {
                let point = view.relative(cursor);
                let Some(phase) = motion.sample(point, down) else {
                    return true;
                };
                if phase == Phase::Drop {
                    // Recheck visibility and geometry on release. Native drag
                    // loops can delay the main window's response to queries.
                    match Viewport::read(&main) {
                        Some(view) if current() => (view.relative(cursor), phase),
                        _ => (point, Phase::Cancel),
                    }
                } else {
                    (point, phase)
                }
            }
            None => (motion.last.unwrap_or(start), Phase::Cancel),
        };
        let event = WindowDrag {
            source_label: window.label(),
            session_id: &session_id,
            drag_id: request.drag_id,
            x: point.0,
            y: point.1,
            phase,
        };
        main.emit_to("main", EVENT, event).is_ok() && phase == Phase::Move
    };
    // AppKit and Win32 can hold the UI thread inside the native move loop.
    // Sample directly there, without synchronous window calls until release.
    #[cfg(not(target_os = "linux"))]
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(INTERVAL).await;
            if !tick() {
                break;
            }
        }
    });
    // GDK requires the GTK main thread for every sample.
    #[cfg(target_os = "linux")]
    gdk::glib::timeout_add_local(INTERVAL, move || tick().into());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_click_and_release_have_distinct_outcomes() {
        let start = Point(2.0, 4.0);
        let mut motion = Motion { start, last: None };
        let close = Point(3.0, 4.0);
        let far = Point(-45.0, 2.0);
        assert_eq!(motion.sample(close, true), None);
        assert_eq!(motion.sample(close, false), Some(Phase::Cancel));
        assert_eq!(motion.sample(far, false), Some(Phase::Drop));
        assert_eq!(motion.sample(far, true), Some(Phase::Move));
        assert_eq!(motion.sample(far, true), None);
        assert_eq!(motion.sample(close, false), Some(Phase::Drop));
    }

    #[test]
    fn coordinates_are_relative_to_main_across_negative_and_scaled_displays() {
        let windows = Viewport {
            origin: Point(-1920.0, 150.0),
            scale: 1.5,
        };
        let mac = Viewport {
            origin: Point(-1280.0, 100.0 - 1080.0),
            scale: 1.0,
        };
        let Point(x, y) = windows.relative(Point(-1770.0, 180.0));
        assert_eq!((x, y), (100.0, 20.0));
        assert!(mac.relative(Point(-1180.0, -960.0)) == Point(x, y));
    }

    #[test]
    fn target_bounds_and_pointer_coordinates_follow_both_scales() {
        let source = Viewport {
            origin: Point(-900.0, 100.0),
            scale: 1.5,
        };
        let destination = Viewport {
            origin: Point(0.0, -50.0),
            scale: 2.0,
        };
        let target = source.target(
            "workbench-group".into(),
            &destination,
            tauri::LogicalSize::new(900.0, 600.0),
        );
        assert_eq!((target.x, target.y), (600.0, -100.0));
        assert_eq!((target.width, target.height), (1200.0, 800.0));
        assert_eq!((700.0 - target.x) * target.scale, 75.0);
        assert_eq!((-80.0 - target.y) * target.scale, 15.0);
        assert!(workbench_window("main"));
        assert!(workbench_window("workbench-group"));
        assert!(!workbench_window("startup-error"));
        assert!(!workbench_window("workbench-"));

        let bridge = std::fs::read_to_string("../src/lib/tauri.ts").unwrap();
        let declaration = bridge
            .split_once("workbenchTabDragTargets:")
            .unwrap()
            .1
            .split_once("'workbench_tab_drag_targets'")
            .unwrap()
            .0;
        let wire = serde_json::to_value(target).unwrap();
        for (field, value) in wire.as_object().unwrap() {
            let kind = if value.is_string() {
                "string"
            } else {
                "number"
            };
            assert!(declaration.contains(&format!("{field}: {kind}")));
        }
    }

    #[test]
    fn drag_contract_identifies_the_caller_and_gesture() {
        assert!(serde_json::from_str::<WorkbenchDragRequest>(r#"{"dragId":0}"#).is_err());
        assert!(serde_json::from_str::<WorkbenchDragRequest>(
            r#"{"dragId":1,"sourceLabel":"other"}"#
        )
        .is_err());
        let request: WorkbenchDragRequest = serde_json::from_str(r#"{"dragId":1}"#).unwrap();
        assert_eq!(request.session("workbench-sheet").unwrap(), "sheet");
        let mut request: WorkbenchDragRequest =
            serde_json::from_str(r#"{"dragId":1,"sessionId":"sheet"}"#).unwrap();
        assert_eq!(request.session("workbench-group").unwrap(), "sheet");
        assert!(request.session("main").is_err());
        assert!(request.session("workbench-*").is_err());
        request.session_id = Some("../sheet".into());
        assert!(request.session("workbench-group").is_err());
        let ui =
            std::fs::read_to_string("../src/components/layout/workbenchWindowDrag.ts").unwrap();
        assert!(ui.contains(&format!("'{EVENT}'")));
        for phase in [Phase::Move, Phase::Drop, Phase::Cancel] {
            let event = WindowDrag {
                source_label: "workbench-group",
                session_id: "sheet",
                drag_id: request.drag_id,
                x: 3.5,
                y: 1.0,
                phase,
            };
            let wire = serde_json::to_value(event).unwrap();
            assert_eq!(wire["sourceLabel"], "workbench-group");
            assert_eq!(wire["sessionId"], "sheet");
            assert_eq!(wire["dragId"], 1);
            for key in wire.as_object().unwrap().keys() {
                assert!(ui.contains(&format!("{key}:")));
            }
            assert!(ui.contains(&format!("'{}'", wire["phase"].as_str().unwrap())));
        }
    }
}
