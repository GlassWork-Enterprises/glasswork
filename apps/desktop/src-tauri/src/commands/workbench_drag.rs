//! Observe only the native title-bar drag armed by a detached editor.
//! Once the OS takes the mouse grab, the webview may never see mouseup.

use super::workbench_window::editor_session;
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
    session_id: &'a str,
    drag_id: NonZeroU32,
    x: f64,
    y: f64,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq)]
struct Point(f64, f64);

struct Viewport {
    origin: Point,
    scale: f64,
}

impl Viewport {
    fn main(main: &WebviewWindow) -> Option<Self> {
        if !main.is_visible().ok()? || main.is_minimized().ok()? {
            return None;
        }
        let scale = main.scale_factor().ok()?;
        // macOS overlays the native title bar. NSEvent reports global Cocoa
        // points measured from the bottom left of the primary screen.
        #[cfg(target_os = "macos")]
        {
            let origin = main.outer_position().ok()?.to_logical::<f64>(scale);
            let primary = main.primary_monitor().ok()??;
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
            let origin = main.inner_position().ok()?;
            Some(Self {
                origin: Point(origin.x.into(), origin.y.into()),
                scale,
            })
        }
        // GDK positions are already logical.
        #[cfg(target_os = "linux")]
        {
            let origin = main.inner_position().ok()?.to_logical::<f64>(scale);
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
fn pointer() -> Option<(Point, bool)> {
    use gdk::prelude::*;
    let display = gdk::Display::default()?;
    // Wayland deliberately withholds global positions. Keep the explicit
    // Return to Workbench action there instead of inferring a drop.
    if !display.backend().is_x11() {
        return None;
    }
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
    let session_id = editor_session(window.label())
        .ok_or("Only a detached Workbench editor can track its drag.")?;
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    // Capture synchronously before Tauri's native start_dragging runs.
    let Some((press, true)) = pointer() else {
        return Ok(());
    };
    let Some(main) = window.get_webview_window("main") else {
        return Ok(());
    };
    let Some(view) = Viewport::main(&main) else {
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
                    match Viewport::main(&main) {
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
    fn drag_contract_identifies_the_caller_and_gesture() {
        assert!(serde_json::from_str::<WorkbenchDragRequest>(r#"{"dragId":0}"#).is_err());
        assert!(serde_json::from_str::<WorkbenchDragRequest>(
            r#"{"dragId":1,"sessionId":"other"}"#
        )
        .is_err());
        let request: WorkbenchDragRequest = serde_json::from_str(r#"{"dragId":1}"#).unwrap();
        let ui =
            std::fs::read_to_string("../src/components/layout/workbenchWindowDrag.ts").unwrap();
        assert!(ui.contains(&format!("'{EVENT}'")));
        for phase in [Phase::Move, Phase::Drop, Phase::Cancel] {
            let event = WindowDrag {
                session_id: "sheet",
                drag_id: request.drag_id,
                x: 3.5,
                y: 1.0,
                phase,
            };
            let wire = serde_json::to_value(event).unwrap();
            assert_eq!(wire["sessionId"], "sheet");
            assert_eq!(wire["dragId"], 1);
            for key in wire.as_object().unwrap().keys() {
                assert!(ui.contains(&format!("{key}:")));
            }
            assert!(ui.contains(&format!("'{}'", wire["phase"].as_str().unwrap())));
        }
    }
}
