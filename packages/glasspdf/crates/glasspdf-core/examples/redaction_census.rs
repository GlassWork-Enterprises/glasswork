//! What `redact` does to single-word redactions on real PDFs, measured
//! through the public API alone.
//!
//! For every distinct word of each PDF (split at whitespace, outer
//! punctuation trimmed, two characters or more), the first place `search`
//! finds it becomes one area: the union of the match's boxes, padded by
//! `PAD` points. That area is
//! redacted twice: with the default `refuse` policies (is it refused?) and
//! with `remove_whole_object` (what verdict does the output get?). Its
//! runs on Word, LibreOffice and Chromium exports are summarised in
//! docs/glasspdf-p2-extraction-readiness.md (Measured limits).
//!
//! ```sh
//! GLASSPDF_PDFIUM_LIB_DIR=/dir/holding/libpdfium \
//!   cargo run --release --example redaction_census -- a.pdf b.pdf
//! ```

use std::collections::{BTreeMap, BTreeSet};

use glasspdf_core::{PdfDocument, PdfVerificationStatus, RedactArea, RedactOp, StraddlePolicy};

/// Points each search box is padded by on every side.
const PAD: f32 = 1.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in std::env::args().skip(1) {
        let document = PdfDocument::open(std::fs::read(&path)?)?;
        let words: BTreeSet<String> = document
            .plain_text()?
            .split_whitespace()
            .map(|word| {
                word.trim_matches(|ch: char| !ch.is_alphanumeric())
                    .to_string()
            })
            .filter(|word| word.chars().count() >= 2)
            .collect();
        let (mut refused, mut accepted) = (0, 0);
        let mut verdicts = BTreeMap::<String, usize>::new();
        // Whole-object redactions whose render moved pixels outside the
        // areas and the removed objects: the content writer's collateral.
        let mut moved = 0;
        // Whole-object redactions an embedded font still drawing kept text
        // left glyphs of the removed characters in (raw_bytes not_run).
        let mut fonts_flagged = 0;
        for word in &words {
            let Some(hit) = document.search(word, 1)?.into_iter().next() else {
                continue;
            };
            // The whole match: a word can be one box per glyph.
            let Some([left, bottom, right, top]) = hit.bboxes.iter().copied().reduce(|a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            }) else {
                continue;
            };
            let area = RedactArea {
                page: hit.page_number as u32,
                rect: [left - PAD, bottom - PAD, right + PAD, top + PAD],
            };
            let refuse = RedactOp {
                areas: vec![area.clone()],
                fill: [0, 0, 0],
                text_policy: StraddlePolicy::Refuse,
                graphics_policy: StraddlePolicy::Refuse,
            };
            match document.redact(&refuse) {
                Ok(_) => accepted += 1,
                Err(_) => refused += 1,
            }
            let whole = RedactOp {
                text_policy: StraddlePolicy::RemoveWholeObject,
                graphics_policy: StraddlePolicy::RemoveWholeObject,
                ..refuse
            };
            match document.redact(&whole) {
                Ok((_, report)) => {
                    let checks = &report.verification;
                    let verdict = format!(
                        "{} (extraction {}, raw_bytes {}, render {})",
                        name(checks.status),
                        name(checks.extraction.status),
                        name(checks.raw_bytes.status),
                        name(checks.render.status)
                    );
                    *verdicts.entry(verdict).or_default() += 1;
                    if checks
                        .render
                        .findings
                        .iter()
                        .any(|finding| finding.contains("changed outside the areas"))
                    {
                        moved += 1;
                    }
                    if !checks.coverage.fonts_keeping_removed_glyphs.is_empty() {
                        fonts_flagged += 1;
                    }
                }
                Err(error) => {
                    *verdicts
                        .entry(format!("refused ({:?})", error.kind))
                        .or_default() += 1
                }
            }
        }
        println!(
            "{}",
            serde_json::json!({
                "file": path,
                "words": words.len(),
                "pad_points": PAD,
                "refuse_policy": {"accepted": accepted, "refused": refused},
                "remove_whole_object_verdicts": verdicts,
                "remove_whole_object_moved_pixels_elsewhere": moved,
                "remove_whole_object_fonts_keeping_removed_glyphs": fonts_flagged,
            })
        );
    }
    Ok(())
}

fn name(status: PdfVerificationStatus) -> &'static str {
    match status {
        PdfVerificationStatus::Passed => "passed",
        PdfVerificationStatus::Incomplete => "incomplete",
        PdfVerificationStatus::Failed => "failed",
    }
}
