//! Work goes on when the window closes, on macOS 14.6 and later.
//!
//! With work going on, closing the window hides it instead of ending the app.
//! It hides and is never destroyed, because the page in it still does part of
//! each run. The Dock icon says what goes on, and brings the window back.
//!
//! What happens is one table, [`decide`]. Where the feature does not apply,
//! on Windows, Linux and older macOS or with the switch in Settings off, every
//! answer in it is what GlassWork did before there was one.

use crate::agent::live_runs::RunCounts;
use crate::commands::agent::AgentState;
use crate::managed_programs::ProgramManager;
use crate::pty::PtyManager;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

#[cfg(target_os = "macos")]
#[path = "keep_working/macos.rs"]
mod platform;

/// Nothing here runs: [`KeepWorking::supported`] is false.
#[cfg(not(target_os = "macos"))]
mod platform {
    pub fn supported() -> bool {
        false
    }
    pub fn hold(_activity: super::Activity) {}
    pub fn set_dock_badge(_window: &tauri::WebviewWindow, _badge: Option<String>) {}
    pub fn let_hidden_page_run(_window: &tauri::WebviewWindow, _run: bool) {}
}

/// Frontend event: the hidden window is back, and this session waits for
/// approval.
const WAITING_SESSION_EVENT: &str = "keep-working:waiting-session";

const QUIT_ITEM: &str = "glasswork-quit";

/// How often the Dock icon catches up with the work.
const TICK: Duration = Duration::from_secs(1);

/// macOS animates a window out of full screen, says in no event Tauri passes
/// on when that is over, and leaves a black space when the window hides
/// before it.
const LEAVE_FULL_SCREEN: Duration = Duration::from_millis(1500);

/// What GlassWork is doing. The one answer to "is it working?".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Work {
    /// Live agent runs.
    runs: usize,
    /// Of those, the ones waiting for the user's approval.
    waiting: usize,
    /// Programs the Code agent left running.
    programs: usize,
    /// Terminals with a program in the foreground.
    terminals: usize,
}

impl Work {
    fn now(app: &AppHandle) -> Self {
        let agent = app.try_state::<Arc<AgentState>>();
        let programs = app.try_state::<Arc<ProgramManager>>();
        let terminals = app.try_state::<PtyManager>();
        let runs = agent.map_or_else(RunCounts::default, |agent| agent.live_runs.counts());
        Self {
            runs: runs.live,
            waiting: runs.waiting,
            programs: programs.map_or(0, |programs| programs.running_count()),
            terminals: terminals.map_or(0, |terminals| terminals.running_program_count()),
        }
    }

    fn any(self) -> bool {
        self.runs + self.programs + self.terminals > 0
    }

    pub fn runs(self) -> usize {
        self.runs
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaving {
    CloseWindow,
    /// Cmd+Q or Quit in the app menu.
    Quit,
    /// Restart to finish an update.
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Do it, with no question.
    Leave,
    /// The question GlassWork asked before there was this feature.
    AskAsBefore,
    AskToKeepWorking,
    Hide,
    AskToStopTheWork,
}

/// What `leaving` does. `available` is whether the feature applies here and
/// is on; `agreed` is whether the user once chose Keep Working.
pub fn decide(leaving: Leaving, available: bool, agreed: bool, work: Work) -> Decision {
    match leaving {
        Leaving::CloseWindow if !available && work.runs > 0 => Decision::AskAsBefore,
        _ if !available || !work.any() => Decision::Leave,
        Leaving::CloseWindow if agreed => Decision::Hide,
        Leaving::CloseWindow => Decision::AskToKeepWorking,
        Leaving::Quit | Leaving::Restart => Decision::AskToStopTheWork,
    }
}

/// What the app asks of macOS while work goes on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    None,
    /// Do not slow the app down.
    Running,
    /// Nor let the Mac go to sleep on its own.
    KeepingAwake,
}

/// The Dock icon and the power activity, as last set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Shown {
    badge: Option<String>,
    activity: Activity,
    cards_asked: u64,
}

impl Shown {
    fn of(window_hidden: bool, work: Work, cards_asked: u64) -> Self {
        let badge = window_hidden.then(|| {
            if work.waiting > 0 {
                work.waiting.to_string()
            } else if work.any() {
                "•".to_string()
            } else {
                "✓".to_string()
            }
        });
        let badge = match (crate::identity::DEVELOPMENT, badge) {
            (true, Some(status)) => Some(format!("DEV {status}")),
            (true, None) => Some("DEV".into()),
            (false, status) => status,
        };
        let activity = if work.runs > work.waiting {
            Activity::KeepingAwake
        } else if work.any() {
            Activity::Running
        } else {
            Activity::None
        };
        Self {
            badge,
            activity,
            cards_asked,
        }
    }
}

pub struct KeepWorking {
    /// macOS 14.6 or later: before it a hidden page stops after some minutes.
    supported: bool,
    /// The switch in Settings > General.
    enabled: AtomicBool,
    /// The user once chose Keep Working.
    agreed: AtomicBool,
    /// A question is on screen.
    asking: AtomicBool,
    agent: Arc<AgentState>,
    changed: tokio::sync::Notify,
}

/// Holds [`KeepWorking::asking`] until the question is gone, answered or not.
struct Question(Arc<KeepWorking>);

impl Drop for Question {
    fn drop(&mut self) {
        self.0.asking.store(false, Ordering::Release);
    }
}

impl KeepWorking {
    pub fn supported(&self) -> bool {
        self.supported
    }

    fn available(&self) -> bool {
        self.supported && self.enabled.load(Ordering::Acquire)
    }

    fn window_hidden(&self) -> bool {
        self.agent.live_runs.window_hidden()
    }

    fn set_window_hidden(&self, hidden: bool) {
        self.agent.live_runs.set_window_hidden(hidden);
        self.changed.notify_one();
    }

    /// None while an earlier question is still on screen.
    fn begin_question(self: &Arc<Self>) -> Option<Question> {
        (!self.asking.swap(true, Ordering::AcqRel)).then(|| Question(self.clone()))
    }
}

fn state(app: &AppHandle) -> Option<Arc<KeepWorking>> {
    app.try_state::<Arc<KeepWorking>>()
        .map(|state| state.inner().clone())
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

/// Log and go on: each of these is one step whose failure leaves the window
/// or the app as it was.
fn or_warn(what: &str, result: tauri::Result<()>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!("Could not {what}: {error}");
            false
        }
    }
}

/// Called at the end of setup. `enabled` is the switch as saved.
pub fn install(app: &tauri::App, agent: Arc<AgentState>, enabled: bool) {
    let keep = Arc::new(KeepWorking {
        supported: platform::supported(),
        enabled: AtomicBool::new(enabled),
        agreed: AtomicBool::new(crate::storage::settings::keep_working_agreed()),
        asking: AtomicBool::new(false),
        agent,
        changed: tokio::sync::Notify::new(),
    });
    app.manage(keep.clone());
    // Show the identity even on older Macs without background activity support.
    if crate::identity::DEVELOPMENT {
        if let Some(window) = main_window(app.handle()) {
            platform::set_dock_badge(&window, Shown::of(false, Work::default(), 0).badge);
        }
    }
    if !keep.supported {
        return;
    }
    if !enabled {
        if let Some(window) = main_window(app.handle()) {
            platform::let_hidden_page_run(&window, false);
        }
    }
    if !or_warn("ask before Cmd+Q", ask_before_quitting(app)) {
        tracing::warn!("Cmd+Q quits without a question");
    }
    tauri::async_runtime::spawn(watch(app.handle().clone(), keep));
}

/// The switch in Settings > General was saved.
pub fn set_enabled(app: &AppHandle, enabled: bool) {
    let Some(keep) = state(app) else { return };
    if keep.enabled.swap(enabled, Ordering::AcqRel) == enabled || !keep.supported {
        return;
    }
    if let Some(window) = main_window(app) {
        platform::let_hidden_page_run(&window, enabled);
    }
    keep.changed.notify_one();
}

/// What closing the main window does now.
pub fn on_close(app: &AppHandle) -> (Decision, Work) {
    let work = Work::now(app);
    let keep = state(app);
    let available = keep.as_ref().is_some_and(|keep| keep.available());
    let agreed = keep.is_some_and(|keep| keep.agreed.load(Ordering::Acquire));
    let decision = decide(Leaving::CloseWindow, available, agreed, work);
    (decision, work)
}

/// Ask, once per machine, whether to go on with the window closed.
pub fn ask_to_keep_working(window: &tauri::Window) {
    let app = window.app_handle().clone();
    let Some(keep) = state(&app) else { return };
    let Some(question) = keep.begin_question() else {
        return;
    };
    window
        .dialog()
        .message(
            "Keep working with the window closed? GlassWork stays in the Dock. Click its icon \
             to open the window again.",
        )
        .title("GlassWork is still working.")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Keep Working".to_string(),
            "Quit".to_string(),
        ))
        .parent(window)
        .show(move |keep_working| {
            drop(question);
            if !keep_working {
                if let Some(window) = main_window(&app) {
                    // `destroy`, not `close`: a second close would ask again.
                    or_warn("close the main window", window.destroy());
                }
                return;
            }
            keep.agreed.store(true, Ordering::Release);
            if let Err(error) = crate::storage::settings::remember_keep_working_agreed() {
                tracing::warn!("Could not remember Keep Working, so it is asked again: {error}");
            }
            hide(&app);
        });
}

/// Hide the main window, out of full screen first.
pub fn hide(app: &AppHandle) {
    hide_while(app, |_| true);
}

/// A detached editor can return its tab during the full-screen animation.
/// Recheck before hiding so the last visible window cannot disappear.
pub fn hide_while(app: &AppHandle, still_needed: fn(&AppHandle) -> bool) {
    let Some(window) = main_window(app) else {
        return;
    };
    if !window.is_fullscreen().unwrap_or(false) {
        hide_now(app, &window);
        return;
    }
    if !or_warn("leave full screen", window.set_fullscreen(false)) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(LEAVE_FULL_SCREEN).await;
        // Back in full screen: the user went on in the window.
        if !window.is_fullscreen().unwrap_or(true) && still_needed(&app) {
            hide_now(&app, &window);
        }
    });
}

fn hide_now(app: &AppHandle, window: &WebviewWindow) {
    if let Some(keep) = state(app) {
        if or_warn("hide the window", window.hide()) {
            keep.set_window_hidden(true);
        }
    }
}

/// Closing a detached editor should bring back an explicitly hidden main
/// window, without disturbing a minimized window or another app.
pub fn main_hidden(app: &AppHandle) -> bool {
    state(app).is_some_and(|keep| keep.window_hidden())
}

/// A detached editor can show main directly on every platform, including
/// those where the macOS Dock watcher never runs. Resume approval clocks.
pub fn main_shown(app: &AppHandle) {
    if let Some(keep) = state(app).filter(|keep| keep.window_hidden()) {
        keep.set_window_hidden(false);
    }
}

/// The user asks for GlassWork: a click on the Dock icon, a second launch, a
/// `glasswork://` link. Does nothing while the window can be seen.
pub fn bring_back(app: &AppHandle) {
    let (Some(keep), Some(window)) = (state(app), main_window(app)) else {
        return;
    };
    let reachable =
        || window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(false);
    let was_hidden = keep.window_hidden();
    if !was_hidden && (!keep.supported || reachable()) {
        return;
    }
    or_warn("show the window", window.show());
    or_warn("focus the window", window.set_focus());
    keep.set_window_hidden(false);
    if let Some(session_id) = keep.agent.live_runs.first_waiting() {
        let waiting = WaitingSession { session_id };
        or_warn(
            "open the waiting thread",
            app.emit(WAITING_SESSION_EVENT, waiting),
        );
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WaitingSession {
    session_id: String,
}

/// Call `then(true)` when the app may quit or restart: at once when nothing
/// would be lost, else when the user says so.
pub fn may_leave(app: &AppHandle, leaving: Leaving, then: impl FnOnce(bool) + Send + 'static) {
    let work = Work::now(app);
    let keep = state(app).filter(|keep| keep.available());
    let Some(keep) = keep.filter(|_| decide(leaving, true, true, work) != Decision::Leave) else {
        then(true);
        return;
    };
    let Some(question) = keep.begin_question() else {
        then(false);
        return;
    };
    let leave = match leaving {
        Leaving::Restart => "Restart",
        Leaving::Quit | Leaving::CloseWindow => "Quit",
    };
    let mut dialog = app
        .dialog()
        .message(what_stops(work))
        .title("Quit and stop the work?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            leave.to_string(),
            "Keep Working".to_string(),
        ));
    // On a hidden or minimized window the question would be out of sight.
    if let Some(window) = main_window(app).filter(|window| {
        window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
    }) {
        dialog = dialog.parent(&window);
    }
    dialog.show(move |stop| {
        drop(question);
        then(stop);
    });
}

/// What ends with the app, for the question before quitting.
fn what_stops(work: Work) -> String {
    let count = |number: usize, one: &str| match number {
        1 => format!("1 {one}"),
        _ => format!("{number} {one}s"),
    };
    let mut parts = Vec::new();
    if work.runs > 0 {
        parts.push(count(work.runs, "agent run"));
    }
    if work.programs + work.terminals > 0 {
        parts.push(count(work.programs + work.terminals, "running program"));
    }
    let mut message = format!("This stops {}.", parts.join(" and "));
    if work.runs > 0 {
        message.push_str(" GlassWork records a stopped run as failed.");
    }
    message
}

/// Where the app menu's own Quit is, given the text of each predefined item
/// in it (None for any other item).
fn quit_position(items: &[Option<String>]) -> Option<usize> {
    items.iter().rposition(|text| {
        text.as_deref()
            .is_some_and(|text| text == "Quit" || text.starts_with("Quit "))
    })
}

/// Put our own Quit in the place of the default app menu's, whose action ends
/// the app without telling it. Every other item stays the one macOS knows:
/// without the Edit menu's own items, copy and paste stop working.
fn ask_before_quitting(app: &tauri::App) -> tauri::Result<()> {
    let app_menu = match app.menu() {
        Some(menu) => menu.items()?.into_iter().next(),
        None => None,
    };
    let Some(app_menu) = app_menu.as_ref().and_then(|item| item.as_submenu()) else {
        tracing::warn!("The app has no app menu");
        return Ok(());
    };
    let mut texts = Vec::new();
    for item in app_menu.items()? {
        texts.push(match item.as_predefined_menuitem() {
            Some(item) => Some(item.text()?),
            None => None,
        });
    }
    let Some(position) = quit_position(&texts) else {
        tracing::warn!("The app menu has no Quit");
        return Ok(());
    };
    let quit = tauri::menu::MenuItem::with_id(
        app,
        QUIT_ITEM,
        format!("Quit {}", app.package_info().name),
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    // In this order, so that a failure at any step leaves a Quit that works.
    app.on_menu_event(|app, event| {
        if event.id().as_ref() == QUIT_ITEM {
            let handle = app.clone();
            may_leave(app, Leaving::Quit, move |quit| {
                if quit {
                    handle.exit(0);
                }
            });
        }
    });
    app_menu.insert(&quit, position)?;
    app_menu.remove_at(position + 1)?;
    Ok(())
}

/// Keep the Dock icon and the power activity in step with the work. One task
/// sets both, so an older state never lands after a newer one.
async fn watch(app: AppHandle, keep: Arc<KeepWorking>) {
    let mut shown = Shown::default();
    loop {
        let _ = tokio::time::timeout(TICK, keep.changed.notified()).await;
        let Some(window) = main_window(&app) else {
            continue;
        };
        if keep.window_hidden() && window.is_visible().unwrap_or(false) {
            // Something else showed it.
            keep.set_window_hidden(false);
        }
        let work = if keep.available() {
            Work::now(&app)
        } else {
            Work::default()
        };
        let hidden = keep.window_hidden();
        let next = Shown::of(hidden, work, keep.agent.live_runs.cards_asked());
        if next.badge != shown.badge {
            platform::set_dock_badge(&window, next.badge.clone());
        }
        if next.activity != shown.activity {
            let activity = next.activity;
            or_warn(
                "hold the power activity",
                app.run_on_main_thread(move || platform::hold(activity)),
            );
        }
        if hidden && next.cards_asked > shown.cards_asked {
            or_warn(
                "ask for attention",
                window.request_user_attention(Some(tauri::UserAttentionType::Informational)),
            );
        }
        shown = next;
    }
}

#[cfg(test)]
#[path = "keep_working_tests.rs"]
mod tests;
