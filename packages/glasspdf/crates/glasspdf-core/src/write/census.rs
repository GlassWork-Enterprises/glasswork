use super::*;

// ---------------------------------------------------------------------------
// Census
// ---------------------------------------------------------------------------

/// How much selectable text a saved PDF carries, page by page — the export
/// gate for anything that printed or typeset a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TextCensus {
    pub pages: u32,
    /// Non-whitespace characters across every page: the sum of
    /// `per_page_chars`.
    pub chars: usize,
    /// Non-whitespace characters on each page, in page order.
    pub per_page_chars: Vec<usize>,
}

impl TextCensus {
    /// 1-based numbers of the pages with no selectable character: image
    /// pages, blank pages, or text drawn as outlines.
    pub fn pages_without_text(&self) -> Vec<u32> {
        (1..)
            .zip(&self.per_page_chars)
            .filter(|(_, chars)| **chars == 0)
            .map(|(page_number, _)| page_number)
            .collect()
    }
}

impl PdfDocument {
    /// Count pages and extractable characters, page by page. The walk
    /// honours the handle's cancellation.
    pub fn text_census(&self) -> Result<TextCensus, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let mut per_page_chars = Vec::with_capacity(self.page_count());
        for page in pdfium::each_page(self.inner(), self.hooks().as_ref()) {
            let page = page?;
            let text = page.text().map_err(|error| {
                PdfError::backend(format!(
                    "Could not read text on page {}: {error}",
                    per_page_chars.len() + 1
                ))
            })?;
            per_page_chars.push(
                pdfium::all_text(&text)
                    .chars()
                    .filter(|ch| !ch.is_whitespace())
                    .count(),
            );
        }
        Ok(TextCensus {
            pages: per_page_chars.len() as u32,
            chars: per_page_chars.iter().sum(),
            per_page_chars,
        })
    }
}
