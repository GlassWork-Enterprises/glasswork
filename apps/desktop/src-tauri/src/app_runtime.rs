use crate::{
    agent::live_runs::LIVE_RUNS_CHANGED_EVENT, commands, crash_report, git, headless, keep_working,
    llm, managed_programs, mcp, memory, pty, routines, security, storage, voice,
};
use tauri::{Emitter, Manager};

const STARTUP_ERROR_WINDOW: &str = "startup-error";

/// Frontend event carrying [`headless::chromium::ChromiumDownloadEvent`].
/// Named here so the Rust emitter and the TypeScript listener are one
/// grep apart.
pub const CHROMIUM_DOWNLOAD_EVENT: &str = "chromium:download";

/// Frontend event naming the thread whose running programs changed.
pub const PROGRAMS_CHANGED_EVENT: &str = "programs:changed";

/// What the quit confirmation says, for `active` live runs (at least one).
fn quit_during_run_message(active: usize) -> String {
    if active == 1 {
        "An agent run is in progress. Quitting stops it, and GlassWork records it as failed."
            .to_string()
    } else {
        format!(
            "{active} agent runs are in progress. Quitting stops them, and GlassWork records \
             them as failed."
        )
    }
}

/// With detached editors open, main can hide until a tab returns or the
/// last editor closes. Otherwise a close can quit GlassWork and end every live run:
/// the next launch sweeps each one to `failed/app_quit`. Ask once first, or
/// on macOS 14.6 and later hide the window and go on (`keep_working.rs`).
///
/// Quit in the Dock menu, logging out and restarting the Mac call
/// `[NSApp terminate:]`, and tao's app delegate implements no
/// `applicationShouldTerminate:`, so Tauri 2 cannot hold those. The same goes
/// for Cmd+Q where `keep_working.rs` does not put its own item in the menu.
pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    #[cfg(not(target_os = "macos"))]
    if let Some(order) = window.try_state::<commands::workbench_drag::WindowOrder>() {
        order.update(window.label(), event);
    }
    if matches!(event, tauri::WindowEvent::Destroyed) {
        return commands::workbench_window::on_destroyed(window);
    }
    if window.label() == "main" && matches!(event, tauri::WindowEvent::Focused(true)) {
        keep_working::main_shown(window.app_handle());
    }
    let tauri::WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() == STARTUP_ERROR_WINDOW {
        api.prevent_close();
        window.app_handle().exit(1);
        return;
    }
    if window.label() != "main" {
        return;
    }
    if commands::workbench_window::has_editor(window.app_handle()) {
        api.prevent_close();
        return keep_working::hide_while(
            window.app_handle(),
            commands::workbench_window::has_editor,
        );
    }
    let (decision, work) = keep_working::on_close(window.app_handle());
    if decision == keep_working::Decision::Leave {
        return;
    }
    api.prevent_close();
    match decision {
        keep_working::Decision::Hide => return keep_working::hide(window.app_handle()),
        keep_working::Decision::AskToKeepWorking => {
            return keep_working::ask_to_keep_working(window)
        }
        _ => {}
    }
    let closing = window.clone();
    window
        .dialog()
        .message(quit_during_run_message(work.runs()))
        .title("Quit GlassWork?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Quit".to_string(),
            "Keep Running".to_string(),
        ))
        .parent(window)
        .show(move |quit| {
            // `destroy`, not `close`: a second close would ask again.
            if quit {
                if let Err(error) = closing.destroy() {
                    tracing::warn!("Could not close the main window: {error}");
                }
            }
        });
}

/// Setup failures must not escape Tauri's native launch callback as a panic.
/// Replace the uninitialized work surface with a blank dialog owner that
/// never loads the frontend against partial storage or security state.
pub fn show_startup_error(app: &tauri::App, error: &str) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

    tracing::error!("GlassWork could not start: {error}");
    eprintln!("GlassWork could not start: {error}");
    let owner = tauri::WebviewWindowBuilder::new(
        app,
        STARTUP_ERROR_WINDOW,
        tauri::WebviewUrl::External("about:blank".parse().expect("valid blank page URL")),
    )
    .title("GlassWork could not start")
    .inner_size(480.0, 180.0)
    .resizable(false)
    .theme(Some(tauri::Theme::Dark))
    .build()
    .unwrap_or_else(|error| {
        tracing::error!("Could not show the startup error: {error}");
        std::process::exit(1);
    });
    for window in app.webview_windows().values() {
        if window.label() == STARTUP_ERROR_WINDOW {
            continue;
        }
        if let Err(error) = window.destroy() {
            tracing::error!("Could not destroy the startup window: {error}");
            std::process::exit(1);
        }
    }
    let handle = app.handle().clone();
    app.dialog()
        .message(error)
        .title("GlassWork could not start")
        .kind(MessageDialogKind::Error)
        .parent(&owner)
        .show(move |_| handle.exit(1));
}

pub fn setup(
    app: &mut tauri::App,
    log_file: &crash_report::LogFile,
) -> Result<(), Box<dyn std::error::Error>> {
    // First, so a panic anywhere after this leaves a report, and the rest of
    // setup is in the log that report quotes. A failure costs only crash
    // reports, never the launch.
    match app.path().app_log_dir() {
        Ok(log_dir) => match crash_report::CrashReporter::start(
            log_dir,
            &app.package_info().version.to_string(),
            dirs::home_dir(),
            log_file,
        ) {
            Ok(reporter) => {
                reporter.install_panic_hook();
                app.manage(reporter);
            }
            Err(error) => tracing::warn!("Crash reports are off for this session: {error}"),
        },
        Err(error) => tracing::warn!("Crash reports are off: no app log directory: {error}"),
    }

    // Hand the GlassPDF core, which owns the PDFium binding, GlassWork's
    // library locations before any PDF opens: the bundled layout when Tauri
    // reports a resource directory, the exe-relative and environment
    // locations either way.
    crate::document_extract::configure_pdfium(app.path().resource_dir().ok());

    app.manage(commands::workbench_window::PendingReturns::default());
    #[cfg(not(target_os = "macos"))]
    app.manage(commands::workbench_drag::WindowOrder::default());

    // Initialize PTY manager
    app.manage(pty::PtyManager::default());

    // Initialize LLM manager
    let llm_manager = llm::LlmManager::new();
    app.manage(std::sync::Arc::new(parking_lot::Mutex::new(llm_manager)));
    app.manage(std::sync::Arc::new(
        commands::local_models::LocalModelPullState::default(),
    ));

    tauri::async_runtime::block_on(storage::init(app.handle()))
        .map_err(|error| std::io::Error::other(format!("Failed to initialize storage: {error}")))?;

    // Initialize Trust manager
    let mut trust_manager = security::TrustManager::new();
    trust_manager
        .hydrate_policies_from_storage()
        .map_err(|error| {
            std::io::Error::other(format!("Failed to hydrate trust policies: {error}"))
        })?;
    app.manage(std::sync::Arc::new(parking_lot::Mutex::new(trust_manager)));

    // Initialize File sandbox
    let sandbox = security::FileSandbox::new();
    app.manage(std::sync::Arc::new(parking_lot::Mutex::new(sandbox)));

    // Initialize Memory manager
    let memory_manager = memory::MemoryManager::new();
    app.manage(std::sync::Arc::new(parking_lot::Mutex::new(memory_manager)));

    // MCP connector manager: enabled servers connect lazily on first use.
    app.manage(std::sync::Arc::new(mcp::ConnectorManager::new()));

    let app_data_dir = app.path().app_data_dir()?;
    app.manage(llm::native_embeddings::NativeEmbeddingManager::new(
        app_data_dir.clone(),
        native_embedding_runtime_dir(app.path().resource_dir().ok()),
    ));
    app.manage(std::sync::Arc::new(voice::VoiceManager::new(app_data_dir)));

    // Routines scheduler: fires `routines:due` events; the frontend runs
    // due routines through the normal Workroom path. Gated on the same flag
    // that decides whether the Routines UI ships, because a scheduler running
    // behind a hidden dialog is unattended automation nobody can stop.
    if routines::ROUTINES_ENABLED {
        routines::spawn_scheduler(app.handle().clone());
    } else {
        tracing::info!(
            "Routines scheduler not started: the Routines UI does not ship in this build"
        );
    }

    // Chart rendering and PDF printing need a pinned Chromium, downloaded
    // once per machine after the user allows it. This channel carries the
    // question (`consentNeeded`) and the download's progress; without it the
    // only place either surfaces is a tool result an agent reads. The
    // frontend turns these into toasts.
    let download_handle = app.handle().clone();
    headless::chromium::observe_downloads(Box::new(move |event| {
        if let Err(error) = download_handle.emit(CHROMIUM_DOWNLOAD_EVENT, &event) {
            tracing::warn!("Could not emit {CHROMIUM_DOWNLOAD_EVENT}: {error}");
        }
    }));

    // A crash or force-kill skips the headless worker's exit hook, so the
    // browser and profile a crashed session left behind are reaped here —
    // off the setup thread, because a browser that ignores SIGTERM is given
    // a grace period before it is killed.
    tauri::async_runtime::spawn_blocking(headless::sweep_orphaned_sessions);

    // Programs the Code agent leaves running. Opening it takes back what a
    // crashed session left alive; the frontend then offers to stop those.
    let programs_handle = app.handle().clone();
    let programs = managed_programs::ProgramManager::open(
        app.path().app_data_dir()?.join("running-programs.json"),
        Box::new(move |thread_id| {
            let changed = serde_json::json!({ "threadId": thread_id });
            if let Err(error) = programs_handle.emit(PROGRAMS_CHANGED_EVENT, changed) {
                tracing::warn!("Could not emit {PROGRAMS_CHANGED_EVENT}: {error}");
            }
        }),
    );
    app.manage(programs.clone());

    // Run copies are git worktrees plus a branch inside the USER's repository,
    // and nothing durable records one — the owner is in-memory frontend state.
    // A reload or crash therefore leaks both, permanently, with no UI able to
    // find them. Anything still present at startup belongs to a run that can
    // no longer be driven, so it is safe to reap; the sweep never forces, so a
    // copy holding real work survives it. Off the setup path: this shells out
    // to git once per project and nothing at boot depends on the result.
    // A copy a left-over program still runs in is kept until a later launch.
    tauri::async_runtime::spawn(async move {
        let projects = match storage::projects::list_projects() {
            Ok(projects) => projects,
            Err(error) => {
                tracing::warn!("Could not list projects for the run-copy sweep: {error}");
                return;
            }
        };
        for project in projects {
            git::worktree_sweep_orphaned_run_copies(&project.working_directory, |copy| {
                programs.runs_inside(copy)
            })
            .await;
        }
    });

    // Initialize Agent state
    let agent_state = std::sync::Arc::new(commands::agent::AgentState::new());
    let page = app.handle().clone();
    agent_state.live_runs.announce_with(move |number| {
        let changed = serde_json::json!({ "number": number });
        if let Err(error) = page.emit(LIVE_RUNS_CHANGED_EVENT, changed) {
            tracing::warn!("Could not tell the page that live runs changed: {error}");
        }
    });
    app.manage(agent_state.clone());

    // Settings that cannot be read leave closing and quitting as they were.
    let keep_working =
        tauri::async_runtime::block_on(storage::settings::get_settings(app.handle()))
            .is_ok_and(|settings| settings.keep_working_when_closed);
    keep_working::install(app, agent_state, keep_working);

    tracing::info!("GlassWork initialized successfully");
    Ok(())
}

fn native_embedding_runtime_dir(root: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    // Direct development executables have no bundle resource directory.
    // The optional runtime must never make application setup fail.
    #[cfg(debug_assertions)]
    let development = Some(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../resources/llama/aarch64-apple-darwin"),
    );
    #[cfg(not(debug_assertions))]
    let development = None;
    resolve_native_embedding_runtime_dir(root, development)
}

fn resolve_native_embedding_runtime_dir(
    root: Option<std::path::PathBuf>,
    development: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    // macOS.files copies the directory intact, preserving dylib aliases.
    root.map(|root| root.join("resources/llama/aarch64-apple-darwin"))
        .into_iter()
        .chain(development)
        .find(|path| path.join("llama-server").is_file())
}

pub fn on_run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    if matches!(event, tauri::RunEvent::Exit) {
        if let Some(programs) = app.try_state::<std::sync::Arc<managed_programs::ProgramManager>>()
        {
            programs.shutdown();
        }
        if let Some(manager) = app.try_state::<llm::native_embeddings::NativeEmbeddingManager>() {
            manager.shutdown();
        }
        // A clean exit, a relaunch for an update included: the next launch
        // has no unexpected quit to report.
        if let Some(reporter) = app.try_state::<std::sync::Arc<crash_report::CrashReporter>>() {
            reporter.end_session();
        }
    }
    // A click on the Dock icon, or a glasswork:// link.
    #[cfg(target_os = "macos")]
    if matches!(
        event,
        tauri::RunEvent::Reopen { .. } | tauri::RunEvent::Opened { .. }
    ) {
        keep_working::bring_back(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_runtime_location_handles_unbundled_and_missing_resources() {
        assert_eq!(resolve_native_embedding_runtime_dir(None, None), None);
        let dir = tempfile::tempdir().unwrap();
        let development = dir.path().join("development");
        std::fs::create_dir(&development).unwrap();
        assert_eq!(
            resolve_native_embedding_runtime_dir(None, Some(development.clone())),
            None
        );
        std::fs::write(development.join("llama-server"), b"stub").unwrap();
        assert_eq!(
            resolve_native_embedding_runtime_dir(None, Some(development.clone())),
            Some(development.clone())
        );
        let bundled = dir.path().join("resources/llama/aarch64-apple-darwin");
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::write(bundled.join("llama-server"), b"stub").unwrap();
        assert_eq!(
            resolve_native_embedding_runtime_dir(Some(dir.path().into()), Some(development)),
            Some(bundled)
        );
    }
}
