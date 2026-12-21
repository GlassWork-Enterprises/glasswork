use crate::glass_docx_pdf::{DocxPdfExport, DocxPdfRequest};

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_export_pdf(request: DocxPdfRequest) -> Result<DocxPdfExport, String> {
    tauri::async_runtime::spawn_blocking(move || crate::glass_docx_pdf::export(request))
        .await
        .map_err(|error| format!("DOCX PDF export worker failed: {error}"))?
}
