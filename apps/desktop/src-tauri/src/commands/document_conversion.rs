use serde::Deserialize;

use crate::document_conversion::{pdf_to_docx, PdfToDocxMode, PdfToDocxResult};
use crate::glass_pdf::PdfFileRevision;
use crate::pdf_handles::{registry, PdfHandleError};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PdfToDocxRequest {
    pub pdf_id: String,
    pub expected_revision: PdfFileRevision,
    pub mode: PdfToDocxMode,
}

#[tauri::command]
pub async fn document_convert_pdf_to_docx(
    request: PdfToDocxRequest,
) -> Result<PdfToDocxResult, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || {
        pdf_to_docx(
            registry(),
            &request.pdf_id,
            &request.expected_revision,
            request.mode,
        )
    })
    .await
    .map_err(|error| {
        PdfHandleError::failed(format!("PDF to Word conversion worker failed: {error}"))
    })?
}
