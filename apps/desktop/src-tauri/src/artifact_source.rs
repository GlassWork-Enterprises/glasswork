use serde::{Deserialize, Serialize};
use std::fs;
use tauri::{AppHandle, Manager};

use crate::spreadsheet::export::safe_filename;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactSourceReference {
    pub provenance_state: String,
    #[serde(default)]
    pub connector_id: Option<String>,
    #[serde(default)]
    pub source_type: Option<String>,
    #[serde(default)]
    pub external_id: Option<String>,
    #[serde(default)]
    pub source_version_hash: Option<String>,
    pub title: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub anchor_kind: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub row: Option<String>,
    #[serde(default)]
    pub column: Option<String>,
    #[serde(default)]
    pub xbrl_fact_id: Option<String>,
    #[serde(default)]
    pub excerpt: Option<String>,
    #[serde(default)]
    pub retrieved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeResolveSourceResponse {
    pub provenance_state: String,
    pub can_open: bool,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeOpenSourceResponse {
    pub status: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer_path: Option<String>,
}

pub(crate) fn resolve(source: ArtifactSourceReference) -> ArtifactModeResolveSourceResponse {
    let connector = source
        .connector_id
        .clone()
        .unwrap_or_else(|| "unknown connector".to_string());
    let anchor_summary = anchor_summary(&source);
    match source.provenance_state.as_str() {
        "exact_source" if source.uri.is_some() => ArtifactModeResolveSourceResponse {
            provenance_state: source.provenance_state,
            can_open: true,
            label: source.title,
            uri: source.uri,
            message: format!("{connector} supplied a durable source anchor for this value."),
            anchor_summary,
        },
        "provider_derived" => ArtifactModeResolveSourceResponse {
            provenance_state: source.provenance_state,
            can_open: false,
            label: source.title,
            uri: source.uri,
            message: format!(
                "{connector} returned a provider-derived metric; the underlying filing reference was not exposed by this connector response."
            ),
            anchor_summary,
        },
        "user_entered" => ArtifactModeResolveSourceResponse {
            provenance_state: source.provenance_state,
            can_open: false,
            label: source.title,
            uri: source.uri,
            message: "This value was entered by a user, so no external source anchor is available."
                .to_string(),
            anchor_summary,
        },
        _ => ArtifactModeResolveSourceResponse {
            provenance_state: source.provenance_state,
            can_open: false,
            label: source.title,
            uri: source.uri,
            message: "No exact source anchor is available for this document value.".to_string(),
            anchor_summary,
        },
    }
}

pub(crate) fn open(
    app: AppHandle,
    source: ArtifactSourceReference,
) -> Result<ArtifactModeOpenSourceResponse, String> {
    let resolved = resolve(source.clone());
    if !resolved.can_open {
        return Ok(ArtifactModeOpenSourceResponse {
            status: "unavailable".to_string(),
            message: resolved.message,
            open_uri: None,
            viewer_path: None,
        });
    }
    let uri = resolved.uri.clone().unwrap_or_default();
    if uri.starts_with("http://") || uri.starts_with("https://") || uri.starts_with("file://") {
        return Ok(ArtifactModeOpenSourceResponse {
            status: "external_uri".to_string(),
            message: "Open this source URI with the system browser.".to_string(),
            open_uri: Some(uri),
            viewer_path: None,
        });
    }

    let viewer_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Failed to locate app data directory: {error}"))?
        .join("artifacts")
        .join("source-viewer");
    fs::create_dir_all(&viewer_dir)
        .map_err(|error| format!("Failed to create {}: {error}", viewer_dir.display()))?;
    let path = viewer_dir.join(format!(
        "{}.html",
        safe_filename(&source.title, "source-reference")
    ));
    fs::write(&path, viewer_html(&source, &resolved))
        .map_err(|error| format!("Failed to write source viewer: {error}"))?;
    let path = path.to_string_lossy().into_owned();
    Ok(ArtifactModeOpenSourceResponse {
        status: "viewer_file".to_string(),
        message: "Opened exact source reference in a local GlassWork source viewer.".to_string(),
        open_uri: Some(path.clone()),
        viewer_path: Some(path),
    })
}

fn anchor_summary(source: &ArtifactSourceReference) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(kind) = source.anchor_kind.as_deref() {
        parts.push(kind.to_string());
    }
    if let Some(page) = source.page {
        parts.push(format!("page {page}"));
    }
    if let Some(table) = source.table.as_deref() {
        parts.push(format!("table {table}"));
    }
    if let Some(row) = source.row.as_deref() {
        parts.push(format!("row {row}"));
    }
    if let Some(column) = source.column.as_deref() {
        parts.push(format!("column {column}"));
    }
    if let Some(fact) = source.xbrl_fact_id.as_deref() {
        parts.push(format!("fact {fact}"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn viewer_html(
    source: &ArtifactSourceReference,
    resolved: &ArtifactModeResolveSourceResponse,
) -> String {
    let excerpt = source.excerpt.as_deref().unwrap_or("No excerpt supplied.");
    let anchor = resolved
        .anchor_summary
        .as_deref()
        .unwrap_or("No anchor details supplied.");
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>{title}</title><style>
body{{font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;background:#0d1428;color:#d9e3f7;margin:0;padding:32px;line-height:1.5}}
main{{max-width:860px;margin:0 auto;border:1px solid rgba(148,178,235,.24);border-radius:8px;background:rgba(10,16,32,.78);padding:24px}}
.meta{{color:#a3b3d4;font-size:13px;margin:6px 0}}
.excerpt{{margin-top:18px;border-left:3px solid #7ee787;background:rgba(126,231,135,.08);padding:14px 16px;color:#d9e3f7}}
code{{color:#7ad2f5}}
</style></head><body><main><h1>{title}</h1><div class="meta">{message}</div><div class="meta">URI: <code>{uri}</code></div><div class="meta">Anchor: {anchor}</div><div class="meta">Connector: {connector}</div><div class="excerpt">{excerpt}</div></main></body></html>"#,
        title = escape(&source.title),
        message = escape(&resolved.message),
        uri = escape(source.uri.as_deref().unwrap_or("n/a")),
        anchor = escape(anchor),
        connector = escape(source.connector_id.as_deref().unwrap_or("unknown")),
        excerpt = escape(excerpt),
    )
}

fn escape(value: &str) -> String {
    crate::ooxml::escape_xml(value)
}
