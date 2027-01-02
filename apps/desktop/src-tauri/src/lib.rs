pub mod agent;
mod app_runtime;
mod artifact_export;
mod artifact_import;
mod artifact_source;
mod background_process;
pub mod calc;
pub mod chart_render;
mod chatgpt;
pub mod cli;
mod commands;
pub mod conversation;
mod crash_report;
#[cfg(feature = "eval-runner")]
pub mod desktop_eval;
mod document_conversion;
mod document_extract;
#[cfg(feature = "eval-runner")]
mod eval_budget;
mod git;
pub mod glass_docx;
mod glass_docx_pdf;
pub mod spending;
// Host adapter over the `glasspdf-core` crate: re-exports it, so call sites
// keep their paths, and owns every file the core never names (path facades,
// file revisions).
pub mod glass_pdf;
mod glass_sheet;
pub mod glass_slides;
mod glass_slides_oracle;
mod glass_slides_pdf;
mod glass_tabular;
mod gr;
pub mod headless;
mod identity;
mod image_preview;
mod keep_working;
mod llm;
mod loopback;
mod managed_programs;
pub mod mcp;
mod memory;
mod model_catalog;
mod ooxml;
mod openrouter;
#[cfg(test)]
mod p0_safety;
mod pdf_handles;
/// The one reader of "what ships" for the locks that scan Rust source.
#[cfg(test)]
#[path = "../tests/support/production_source.rs"]
pub(crate) mod production_source;
mod pty;
mod routines;
mod security;
pub mod sheet_core;
pub mod spreadsheet;
pub mod storage;
mod utils;
mod voice;

// Narrow format-engine API used by round-trip integration tests and agent tools.
pub use artifact_export::{export_artifact_mode_to_path, ArtifactModeExportRequest};
pub use artifact_import::{
    parse_spreadsheet_workbook_model, ImportedSpreadsheetModel, ImportedSpreadsheetSheet,
};

use tracing_subscriber::util::SubscriberInitExt;

pub fn run() {
    // Logging: stdout under `RUST_LOG`, plus a size-capped, redacted file in
    // the app log directory that crash reports quote, under its own filter
    // (`crash_report::subscriber`). The file attaches in setup, once Tauri
    // knows that directory.
    let log_file = crash_report::LogFile::default();
    let stdout_filter = std::env::var("RUST_LOG")
        .unwrap_or_else(|_| crash_report::DEFAULT_STDOUT_FILTER.to_string());
    crash_report::subscriber(&stdout_filter, std::io::stdout, &log_file).init();

    tracing::info!("Starting GlassWork...");

    #[cfg(target_os = "macos")]
    background_process::prewarm_login_shell_path();

    let mut context = tauri::generate_context!();
    if identity::DEVELOPMENT {
        for window in &mut context.config_mut().app.windows {
            window.title = identity::NAME.into();
            // On macOS 14+ give the development WebView its own persistent store.
            #[cfg(target_os = "macos")]
            {
                window.data_store_identifier = Some(*b"GlassWork-Dev-v1");
            }
        }
    }
    let builder = tauri::Builder::default()
        // Must be the first registered plugin: a second launch (e.g. a
        // glasswork:// URL opened on Windows/Linux) forwards its argv to the
        // running instance, and the deep-link feature re-emits any URLs in it
        // as `deep-link://new-url` events.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            use tauri::Manager;
            keep_working::bring_back(app);
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init());
    let builder = if identity::DEVELOPMENT {
        builder.append_invoke_initialization_script(
            "\nObject.defineProperty(window, '__GLASSWORK_DEV__', { value: true });",
        )
    } else {
        builder.plugin(tauri_plugin_updater::Builder::new().build())
    };
    let app = builder
        // Deep-link handler: glasswork:// URLs are emitted to the frontend as
        // `deep-link://new-url` events. Used for account sign-in callbacks and
        // browser source capture.
        .plugin(tauri_plugin_deep_link::init())
        .setup(move |app| {
            // Windows/Linux register deep-link schemes at runtime so glasswork://
            // URLs work in dev builds and AppImages (installers register macOS/msi
            // schemes at install time).
            #[cfg(any(windows, target_os = "linux"))]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                if let Err(error) = app.deep_link().register_all() {
                    tracing::warn!("Failed to register deep-link schemes: {error}");
                }
            }

            // Tauri panics when its setup callback returns Err. On macOS
            // that panic crosses an Objective-C callback and aborts, hiding
            // actionable failures such as opening a newer database.
            if let Err(error) = app_runtime::setup(app, &log_file) {
                app_runtime::show_startup_error(app, &error.to_string());
            }
            Ok(())
        })
        .on_window_event(app_runtime::on_window_event)
        .invoke_handler(invoke_handler())
        .build(context)
        .unwrap_or_else(|error| {
            tracing::error!("GlassWork failed to start: {}", error);
            eprintln!("GlassWork failed to start: {error}");
            std::process::exit(1);
        });
    app.run(app_runtime::on_run_event);
}

/// One production IPC registry, shared by the normal app and isolated UI evals.
pub(crate) fn invoke_handler(
) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        // Session commands
        commands::sessions::create_session,
        commands::sessions::list_sessions,
        commands::sessions::delete_session,
        commands::sessions::update_session,
        commands::conversation::conversation_ensure_thread,
        commands::conversation::conversation_select_thread,
        commands::conversation::conversation_list_threads,
        commands::conversation::conversation_list_threads_for_projects,
        commands::conversation::conversation_rename_thread,
        commands::conversation::conversation_set_thread_mode,
        commands::conversation::conversation_pin_thread,
        commands::conversation::conversation_reorder_thread,
        commands::conversation::conversation_delete_thread,
        commands::conversation::conversation_fork_thread,
        commands::conversation::conversation_load_transcript,
        commands::conversation::conversation_append_user_message,
        commands::conversation::conversation_start_run,
        commands::conversation::conversation_finalize_run,
        commands::conversation::conversation_append_run_event,
        commands::conversation::conversation_load_run_trace,
        commands::conversation::conversation_list_thread_runs,
        commands::conversation::conversation_list_tool_calls,
        commands::conversation::conversation_build_context,
        commands::conversation::conversation_list_outputs,
        commands::conversation::conversation_save_docx_draft,
        commands::conversation::conversation_export_workbook,
        commands::conversation::conversation_list_citations,
        commands::conversation::conversation_resolve_message_anchors,
        commands::conversation::conversation_inspect_citation,
        commands::glass_pdf::glass_pdf_open,
        commands::document_conversion::document_convert_pdf_to_docx,
        commands::glass_docx_pdf::glass_docx_export_pdf,
        commands::glass_pdf::glass_pdf_render_page,
        commands::glass_pdf::glass_pdf_page_content,
        commands::glass_pdf::glass_pdf_search,
        commands::glass_pdf::glass_pdf_file_status,
        commands::attachments::attachment_store_put,
        commands::chart_export::chart_export_png,
        commands::headless::chromium_allow_download,
        commands::attachments::attachment_store_read,
        commands::attachments::attachment_clipboard_image,
        commands::spreadsheet_clipboard::spreadsheet_clipboard_generation,
        commands::spreadsheet_clipboard::spreadsheet_clipboard_write,
        commands::spreadsheet_clipboard::spreadsheet_clipboard_read,
        commands::glass_pdf::glass_pdf_resolve_anchor,
        commands::glass_pdf::glass_pdf_open_external,
        commands::glass_pdf::glass_pdf_close,
        commands::glass_pdf::glass_pdf_apply_edits,
        commands::glass_pdf::glass_pdf_form_fields,
        commands::glass_pdf::glass_pdf_annotations,
        commands::glass_pdf::glass_pdf_undo_edit,
        commands::glass_pdf::glass_pdf_redo_edit,
        commands::glass_docx::glass_docx_open,
        commands::glass_docx::glass_docx_read_source,
        commands::glass_docx::glass_docx_save_as,
        commands::glass_docx::glass_docx_word_snapshot,
        commands::glass_docx::glass_docx_search,
        commands::glass_docx::glass_docx_file_status,
        commands::glass_docx::glass_docx_resolve_anchor,
        commands::glass_docx::glass_docx_open_external,
        commands::glass_docx::glass_docx_apply,
        commands::glass_docx::glass_docx_insert_image,
        commands::glass_docx::glass_docx_replace_image,
        commands::glass_docx::glass_docx_set_header_footer_image,
        commands::glass_docx::glass_docx_undo,
        commands::glass_docx::glass_docx_redo,
        commands::glass_slides::glass_slides_open,
        commands::glass_slides::glass_slides_render,
        commands::glass_slides::glass_slides_resolve_anchor,
        commands::glass_slides::glass_slides_file_status,
        commands::glass_slides::glass_slides_open_external,
        commands::glass_slides::glass_slides_apply,
        commands::glass_slides::glass_slides_insert_image,
        commands::glass_slides::glass_slides_undo,
        commands::glass_slides::glass_slides_redo,
        commands::glass_slides::glass_slides_check_assertions,
        commands::glass_slides::glass_slides_layout_oracle,
        commands::glass_slides::glass_slides_export_pdf,
        commands::table_capture::document_table_list,
        commands::table_capture::document_table_export,
        // PTY commands
        commands::pty::pty_write,
        commands::pty::pty_resize,
        commands::pty::pty_reconnect,
        commands::pty::pty_ack,
        commands::pty::pty_detach,
        // LLM commands
        commands::llm::llm_provider_catalog,
        commands::llm::llm_check_api_key,
        commands::llm::llm_known_supports_vision,
        commands::llm::llm_model_context_length,
        commands::local_models::local_model_catalog,
        commands::local_models::local_model_pull,
        commands::local_models::local_model_pull_cancel,
        commands::local_models::local_model_runtime_status,
        commands::native_embeddings::native_embedding_status,
        commands::native_embeddings::native_embedding_install,
        commands::native_embeddings::native_embedding_install_cancel,
        // Settings commands
        commands::settings::get_settings,
        commands::settings::update_settings,
        commands::settings::has_api_key,
        commands::settings::set_api_key,
        commands::settings::delete_api_key,
        commands::settings::db_compact_stats,
        commands::settings::db_compact,
        commands::settings::open_third_party_licenses,
        commands::keep_working::keep_working_supported,
        commands::keep_working::keep_working_now,
        commands::unsent::unsent_save,
        commands::unsent::unsent_take,
        // Local crash reports (Settings -> Feedback -> Crash reports)
        commands::crash_reports::crash_report_list,
        commands::crash_reports::crash_report_read,
        commands::crash_reports::crash_report_reveal,
        commands::crash_reports::crash_report_delete,
        commands::crash_reports::crash_report_record_frontend,
        // Artifact mode host commands
        commands::artifact_modes::artifact_export_open,
        commands::artifact_modes::artifact_export_reveal,
        commands::artifact_modes::artifact_mode_export,
        commands::artifact_modes::artifact_mode_export_cancel,
        commands::artifact_modes::artifact_mode_create,
        commands::artifact_modes::artifact_mode_import,
        commands::artifact_modes::workbook_recover_copy,
        commands::image_preview::workbench_image_read,
        commands::spreadsheet_preview::workbench_spreadsheet_preview,
        commands::artifact_modes::artifact_mode_import_cancel,
        commands::artifact_modes::artifact_mode_open_source,
        commands::artifact_modes::artifact_mode_resolve_source,
        commands::workbench::workbench_append_command,
        commands::workbench::workbench_delete_session,
        commands::workbench::workbench_list_sessions,
        commands::workbench::workbench_upsert_session,
        commands::workbench_window::workbench_open_window,
        commands::workbench_drag::workbench_tab_drag_targets,
        commands::workbench_drag::workbench_track_window_drag,
        commands::workbench_window::workbench_close_window,
        commands::artifact_modes::spreadsheet_grid_data_edge,
        commands::artifact_modes::spreadsheet_grid_fetch_range,
        commands::artifact_modes::spreadsheet_apply_operations,
        commands::artifact_modes::spreadsheet_add_sheet,
        commands::artifact_modes::spreadsheet_transfer_sheet,
        commands::artifact_modes::spreadsheet_transfer_targets,
        commands::artifact_modes::spreadsheet_save_state,
        commands::artifact_modes::spreadsheet_undo,
        commands::artifact_modes::spreadsheet_redo,
        commands::artifact_modes::spreadsheet_can_undo,
        commands::artifact_modes::spreadsheet_change_batches_list,
        commands::artifact_modes::spreadsheet_charts_list,
        commands::artifact_modes::spreadsheet_revert_batch,
        commands::artifact_modes::spreadsheet_session_warm,
        commands::artifact_modes::spreadsheet_checks_list,
        commands::artifact_modes::spreadsheet_sql_run,
        commands::artifact_modes::spreadsheet_script_run,
        // Agent commands
        commands::agent::agent_start,
        commands::general_chat::general_chat_start,
        commands::agent::agent_approve,
        commands::agent::agent_live_runs,
        commands::agent::agent_stop,
        // Programs the Code agent left running
        commands::programs::programs_list,
        commands::programs::programs_left_over,
        commands::programs::program_output,
        commands::programs::program_stop,
        commands::programs::program_dismiss,
        commands::agent::agent_runtime_queue_message,
        commands::agent::agent_runtime_queue_remove,
        commands::agent::agent_runtime_steer_now,
        commands::artifact_versions::artifact_version_list,
        commands::artifact_versions::artifact_version_latest_for_runs,
        commands::work_tree::work_tree_load,
        // Project commands
        commands::projects::create_project,
        commands::projects::default_project_root,
        commands::projects::project_discover_files,
        commands::projects::list_projects,
        commands::projects::update_project,
        commands::projects::delete_project,
        commands::projects::reorder_projects,
        commands::projects::ensure_scratchpad_project,
        // Git commands
        commands::git::git_is_repo,
        commands::git::git_file_diff,
        commands::run_copy::run_copy_reviews,
        commands::git::git_worktree_run_copy_file_diff,
        commands::git::git_worktree_prepare_run_copy,
        commands::git::git_worktree_cleanup_run_copy,
        // The person's ChatGPT plan (Settings -> Models)
        commands::chatgpt::chatgpt_status,
        commands::chatgpt::chatgpt_sign_in,
        commands::chatgpt::chatgpt_cancel_sign_in,
        commands::chatgpt::chatgpt_sign_out,
        commands::chatgpt::chatgpt_models,
        // Connect OpenRouter (Settings -> Models)
        commands::openrouter::openrouter_connect,
        commands::openrouter::openrouter_cancel_connect,
        // GlassWork account and the model catalog
        commands::cloud::cloud_save_token,
        commands::cloud::router_catalog_fetch,
        commands::cloud::cloud_sign_out,
        commands::cloud::cloud_get_account,
        // Grounded Research commands
        commands::gr_jobs::gr_get_snapshot,
        commands::gr::gr_get_source_policy,
        commands::gr::gr_source_policy_is_saved,
        commands::gr::gr_save_source_policy,
        commands::gr_jobs::gr_start_ingestion,
        commands::gr_jobs::gr_cancel_ingestion,
        commands::gr_jobs::gr_list_ingestion_jobs,
        commands::gr::gr_add_text_source,
        commands::gr::gr_add_local_source,
        commands::gr_project_documents::gr_sync_project_documents,
        commands::gr::gr_add_url_source,
        commands::gr::gr_delete_source,
        commands::gr::gr_delete_sources,
        commands::gr::gr_open_source,
        commands::gr::gr_analyze,
        commands::gr::gr_save_page,
        commands::gr::gr_generate_artifact,
        // Workroom + trusted sources
        commands::workroom::workroom_tools_for_product,
        commands::workroom::workroom_read_text_file,
        // MCP connectors (Settings -> Connectors)
        commands::mcp::mcp_servers_list,
        commands::mcp::mcp_server_upsert,
        commands::mcp::mcp_server_delete,
        commands::mcp::mcp_server_connect,
        commands::mcp::mcp_server_disconnect,
        // Routines (recurring agent runs)
        commands::routines::routines_list,
        commands::routines::routine_upsert,
        commands::routines::routine_delete,
        commands::routines::routine_run_now,
        commands::routines::routine_runs_list,
        commands::routines::routine_run_update,
        commands::trusted_sources::trusted_sources_list,
        commands::trusted_sources::trusted_sources_add,
        commands::trusted_sources::trusted_sources_remove,
        commands::trusted_sources::trusted_sources_get_mode,
        commands::trusted_sources::trusted_sources_set_mode,
        // Packaged-app smoke IPC (CI only; inert without GLASSWORK_SMOKE_IPC=1)
        commands::smoke::smoke_ipc_requested,
        commands::smoke::smoke_ipc_write_marker,
        // Native pickers + path metadata
        commands::native_dialog::native_open_file_or_folder_dialog,
        commands::native_dialog::path_kinds,
        commands::context_ledger::context_ledger_recent_for_project,
        commands::context_ledger::context_ledger_recent_for_session,
        // Project memory (cross-surface carryover)
        commands::project_memory::project_memory_recent_tasks,
        // Local voice input + read-aloud
        commands::voice::voice_status,
        commands::voice::voice_model_install,
        commands::voice::voice_model_install_cancel,
        commands::voice::voice_record_start,
        commands::voice::voice_record_stop,
        commands::voice::voice_record_cancel,
        commands::voice::voice_speak,
        commands::voice::voice_speak_stop,
    ]
}

#[cfg(test)]
mod test_process;
