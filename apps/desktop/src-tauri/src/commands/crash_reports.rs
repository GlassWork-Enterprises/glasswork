//! IPC over the local crash reports (`crate::crash_report`): list, read,
//! reveal and delete them, and write one for a frontend error. Nothing here
//! uploads anything; the user attaches a report to a GitHub issue themselves.

use crate::crash_report::{CrashReportSummary, CrashReporter, FrontendCrashReport};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

fn reporter(app: &AppHandle) -> Result<Arc<CrashReporter>, String> {
    app.try_state::<Arc<CrashReporter>>()
        .map(|state| state.inner().clone())
        .ok_or_else(|| {
            "Crash reports are off for this session: GlassWork could not open its log folder \
             at startup."
                .to_string()
        })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReportListing {
    /// Newest first.
    pub reports: Vec<CrashReportSummary>,
    /// The report explaining why the previous session quit unexpectedly, while
    /// it still exists. `None` after a clean exit.
    pub last_session_report: Option<String>,
    /// The reports folder, home shown as `~`.
    pub directory: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReportRequest {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReportRevealRequest {
    /// The report to select; `None` opens the folder.
    pub name: Option<String>,
}

#[tauri::command]
pub async fn crash_report_list(app: AppHandle) -> Result<CrashReportListing, String> {
    let reporter = reporter(&app)?;
    let reports = reporter
        .list()
        .map_err(|error| format!("Could not list crash reports: {error}"))?;
    let last_session_report = reporter
        .last_session_report()
        .filter(|name| reports.iter().any(|report| report.name == *name))
        .map(str::to_string);
    Ok(CrashReportListing {
        reports,
        last_session_report,
        directory: reporter.display_reports_dir(),
    })
}

/// One report's text, as written: already redacted, home as `~`.
#[tauri::command]
pub async fn crash_report_read(
    app: AppHandle,
    request: CrashReportRequest,
) -> Result<String, String> {
    reporter(&app)?.read(&request.name)
}

/// Show a report in Finder or Explorer, or the reports folder.
#[tauri::command]
pub async fn crash_report_reveal(
    app: AppHandle,
    request: CrashReportRevealRequest,
) -> Result<(), String> {
    let reporter = reporter(&app)?;
    let path = match request.name.as_deref() {
        Some(name) => reporter.report_path(name)?,
        None => reporter.reports_dir(),
    };
    crate::artifact_export::reveal(app, path.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn crash_report_delete(
    app: AppHandle,
    request: CrashReportRequest,
) -> Result<(), String> {
    reporter(&app)?.delete(&request.name)
}

/// Write a report for a frontend error, returning its file name.
#[tauri::command]
pub async fn crash_report_record_frontend(
    app: AppHandle,
    request: FrontendCrashReport,
) -> Result<String, String> {
    reporter(&app)?
        .record_frontend(&request)
        .map_err(|error| format!("Could not write a crash report: {error}"))
}
