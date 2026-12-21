//! User-requested conversion composes the peer substrates in the host.
//! The PDF handle names the displayed revision; GlassDocx remains the only
//! DOCX writer. No agent permissions or hidden format routing live here.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::glass_docx::{
    DocxAlignment, DocxBreakKind, DocxCreateSpec, DocxDocument, DocxImageSizeTwips, DocxImageSpec,
    DocxLineSpacing, DocxNewParagraph, DocxOperation, DocxOrientation, DocxPageMargins,
    DocxPageSetup, DocxPageSize, DocxParagraphFormat, DocxSpacing, DocxTransaction,
};
use crate::glass_pdf::{self, PdfDocument, PdfFileRevision};
use crate::pdf_handles::{PdfHandleError, PdfHandleRegistry};
use crate::storage::artifact_versions::{
    next_available_versioned_path, publish_artifact_with_validation, ArtifactPublication,
};

const MAX_SOURCE_BYTES: u64 = 64 << 20;
const MAX_TEXT_PAGES: usize = 500;
const MAX_IMAGE_PAGES: usize = 50;
const MAX_TEXT_BYTES: usize = 4 << 20;
const MAX_IMAGE_BYTES: usize = 8 << 20;
const MAX_TOTAL_IMAGE_BYTES: usize = 32 << 20;
const IMAGE_DPI: f32 = 150.0;
const MAX_IMAGE_WIDTH: u32 = 2000;
const MAX_IMAGE_PIXELS: f32 = 8_000_000.0;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PdfToDocxMode {
    EditableText,
    PageImages,
}

#[derive(Debug, Serialize)]
pub struct PdfToDocxResult {
    pub path: String,
    pub source_path: String,
    pub page_count: usize,
    pub warnings: Vec<String>,
    pub fidelity: String,
}

fn failed(message: impl Into<String>) -> PdfHandleError {
    PdfHandleError::failed(message.into())
}

fn unchanged(path: &Path, revision: &PdfFileRevision) -> Result<(), PdfHandleError> {
    if !path.is_file() {
        return Err(PdfHandleError::Missing);
    }
    if glass_pdf::file_revision(path)? != *revision {
        return Err(PdfHandleError::Changed);
    }
    Ok(())
}

pub(crate) fn pdf_to_docx(
    registry: &PdfHandleRegistry,
    pdf_id: &str,
    expected: &PdfFileRevision,
    mode: PdfToDocxMode,
) -> Result<PdfToDocxResult, PdfHandleError> {
    let target = registry.resolve(pdf_id)?;
    if target.revision != *expected {
        return Err(PdfHandleError::Changed);
    }
    if expected.byte_size > MAX_SOURCE_BYTES {
        return Err(failed(
            "PDF to Word conversion supports source files up to 64 MiB.",
        ));
    }
    unchanged(&target.path, expected)?;
    let document = match target.unlocked {
        Some(document) => document,
        None => {
            // Own the exact bytes throughout conversion, so an external rewrite
            // cannot produce a mixture of old and new pages.
            let mut bytes = Vec::new();
            std::fs::File::open(&target.path)
                .and_then(|file| file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes))
                .map_err(|error| failed(format!("Could not read PDF: {error}")))?;
            if bytes.len() as u64 > MAX_SOURCE_BYTES {
                return Err(PdfHandleError::Changed);
            }
            Arc::new(PdfDocument::open(bytes)?)
        }
    };
    let revision = document.revision()?;
    if revision.content_hash != expected.content_hash || revision.byte_size != expected.byte_size {
        return Err(PdfHandleError::Changed);
    }
    let permissions = document.permissions().ok_or_else(|| {
        failed("This PDF's extraction permissions cannot be read. Conversion is unavailable.")
    })?;
    if !permissions.extract {
        return Err(failed(
            "This PDF does not permit copying or extracting content.",
        ));
    }
    if mode == PdfToDocxMode::PageImages && !permissions.print {
        return Err(failed(
            "This PDF does not permit printing. Page-image conversion is unavailable.",
        ));
    }
    let page_count = document.page_count();
    let max_pages = match mode {
        PdfToDocxMode::EditableText => MAX_TEXT_PAGES,
        PdfToDocxMode::PageImages => MAX_IMAGE_PAGES,
    };
    if page_count == 0 || page_count > max_pages {
        return Err(failed(format!(
            "This conversion mode supports 1–{max_pages} PDF pages; this file has {page_count}."
        )));
    }
    let (docx, mut warnings, fidelity) = match mode {
        PdfToDocxMode::EditableText => editable_document(&document)?,
        PdfToDocxMode::PageImages => page_image_document(&document)?,
    };
    if permissions.encrypted {
        warnings
            .push("The Word copy is not password-protected. The original PDF is unchanged.".into());
    }
    // Publication is atomic, never overwrites another document, and checks the
    // source again after conversion, immediately before each candidate commit.
    // The copy takes the PDF's mode, not an older `.docx` sibling's.
    let source = target.path;
    let (path, ()) = publish_artifact_with_validation(
        &next_available_versioned_path(&source.with_extension("docx")),
        ArtifactPublication::NewVersion,
        Some(&source),
        |staging| std::fs::write(staging, docx.source_bytes()).map_err(|error| error.to_string()),
        |_| unchanged(&source, expected).map_err(|error| error.to_string()),
    )
    .map_err(failed)?;
    Ok(PdfToDocxResult {
        path: path.to_string_lossy().into_owned(),
        source_path: source.to_string_lossy().into_owned(),
        page_count,
        warnings,
        fidelity,
    })
}

fn apply(
    document: DocxDocument,
    edits: Vec<DocxOperation>,
) -> Result<DocxDocument, PdfHandleError> {
    let transaction = DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: false,
        author: None,
        date: None,
        edits,
    };
    let (edited, receipt) = document.apply(&transaction).map_err(failed)?;
    if !receipt.verification.passed {
        return Err(failed(format!(
            "Word conversion verification failed: {:?}",
            receipt.verification.checks_failed
        )));
    }
    Ok(edited)
}

type Converted = (DocxDocument, Vec<String>, String);

fn editable_document(pdf: &PdfDocument) -> Result<Converted, PdfHandleError> {
    let mut paragraphs = Vec::new();
    let mut page_starts = Vec::new();
    let mut empty_pages = 0;
    let mut text_bytes = 0;
    let mut replaced_chars = 0;
    for page in 1..=pdf.page_count() {
        page_starts.push(paragraphs.len());
        let text = pdf.text_layer(page)?.text;
        text_bytes += text.len();
        if text_bytes > MAX_TEXT_BYTES {
            return Err(failed(
                "Editable conversion supports up to 4 MiB of extracted text.",
            ));
        }
        if text.trim().is_empty() {
            empty_pages += 1;
            paragraphs.push(DocxNewParagraph {
                text: format!("[PDF page {page}: no selectable text. Choose Preserve appearance to retain this page.]"),
                style: None,
            });
        } else {
            // PDF text order is retained, with each extracted line editable.
            // Invalid XML controls cannot be represented in a DOCX text node.
            for line in text.lines() {
                let text = line.chars().map(|character| {
                    if matches!(character, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}') {
                        character
                    } else {
                        replaced_chars += 1;
                        '\u{fffd}'
                    }
                }).collect();
                paragraphs.push(DocxNewParagraph { text, style: None });
            }
        }
    }
    if empty_pages == pdf.page_count() {
        return Err(failed("This PDF has no selectable text. Choose Preserve appearance; editable conversion does not perform OCR."));
    }
    let mut docx = DocxDocument::create(&DocxCreateSpec {
        paragraphs,
        ..Default::default()
    })
    .map_err(failed)?;
    let edits = page_starts
        .into_iter()
        .skip(1)
        .map(|index| DocxOperation::InsertBreak {
            anchor: docx.descriptor().paragraphs[index].anchor.clone(),
            offset: 0,
            // docx-preview recognizes explicit run breaks, while direct
            // paragraph pageBreakBefore is currently absent from its layout.
            // Word and GlassDocx therefore use the same page boundaries.
            kind: DocxBreakKind::Page,
        })
        .collect::<Vec<_>>();
    if !edits.is_empty() {
        docx = apply(docx, edits)?;
    }
    let mut warnings = vec![
        "Only selectable text is converted, in the PDF's extraction order. Fonts, layout, tables, images, links, forms and annotations are not recreated; no OCR is performed. Text may reflow onto additional Word pages.".into(),
    ];
    if empty_pages > 0 {
        warnings.push(format!("{empty_pages} of {} PDF pages have no selectable text. Each is represented by a labeled placeholder; choose Preserve appearance to retain those pages.", pdf.page_count()));
    }
    if replaced_chars > 0 {
        warnings.push(format!(
            "{replaced_chars} control characters that Word cannot store were replaced with �."
        ));
    }
    Ok((docx, warnings, "editable_text".into()))
}

fn page_image_document(pdf: &PdfDocument) -> Result<Converted, PdfHandleError> {
    let mut docx = DocxDocument::create(&DocxCreateSpec::default()).map_err(failed)?;
    let mut total_image_bytes = 0;
    let pages = pdf.pages()?;
    for (index, page) in pages.iter().enumerate() {
        let width = page.width_points;
        let height = page.height_points;
        if !width.is_finite()
            || !height.is_finite()
            || !(72.0..=1584.0).contains(&width)
            || !(72.0..=1584.0).contains(&height)
        {
            return Err(failed(format!(
                "PDF page {} is outside Word's supported 1–22 inch page sizes.",
                page.page_number
            )));
        }
        let width_twips = (width * 20.0).round() as u32;
        let height_twips = (height * 20.0).round() as u32;
        if index > 0 {
            // A typed section break preserves each page's own paper size.
            docx = apply(
                docx,
                vec![DocxOperation::InsertParagraph {
                    after: None,
                    text: String::new(),
                    style: None,
                }],
            )?;
            let anchor = docx.descriptor().paragraphs.last().unwrap().anchor.clone();
            docx = apply(
                docx,
                vec![DocxOperation::InsertBreak {
                    anchor,
                    offset: 0,
                    kind: DocxBreakKind::SectionNextPage,
                }],
            )?;
            let anchor = docx.descriptor().paragraphs.last().unwrap().anchor.clone();
            docx = apply(docx, vec![DocxOperation::DeleteParagraph { anchor }])?;
        }
        docx = apply(
            docx,
            vec![DocxOperation::SetPageSetup {
                setup: DocxPageSetup {
                    size: Some(DocxPageSize {
                        width_twips,
                        height_twips,
                    }),
                    orientation: Some(if width > height {
                        DocxOrientation::Landscape
                    } else {
                        DocxOrientation::Portrait
                    }),
                    margins: Some(DocxPageMargins {
                        top_twips: 0,
                        right_twips: 0,
                        bottom_twips: 0,
                        left_twips: 0,
                    }),
                },
                section: Some(index),
            }],
        )?;
        let target_width = (width * IMAGE_DPI / 72.0)
            .min(MAX_IMAGE_WIDTH as f32)
            .min((MAX_IMAGE_PIXELS * width / height).sqrt())
            .floor() as u32;
        let bytes = pdf.render_page(page.page_number, target_width)?;
        total_image_bytes += bytes.len();
        if bytes.len() > MAX_IMAGE_BYTES || total_image_bytes > MAX_TOTAL_IMAGE_BYTES {
            return Err(failed("Page images exceed the conversion image budget (8 MiB per page, 32 MiB total). Convert a smaller PDF."));
        }
        let image = DocxImageSpec::fitted(bytes, format!("PDF page {}", page.page_number))
            .map_err(failed)?;
        docx = apply(
            docx,
            vec![DocxOperation::InsertImage {
                after: None,
                before: None,
                image,
            }],
        )?;
        let inspection = docx.image_placements().map_err(failed)?;
        let placement_index = inspection.placements.len() - 1;
        let anchor = inspection.placements[placement_index].anchor.clone();
        // Inline drawings need a small baseline/section-break allowance to
        // avoid an extra blank page in Word. Scale uniformly, never crop.
        let scale = f64::from(height_twips - 160) / f64::from(height_twips);
        let image_width = (f64::from(width_twips) * scale).round() as u32;
        let image_height = height_twips - 160;
        docx = apply(
            docx,
            vec![
                DocxOperation::SetImageProperties {
                    anchor: anchor.clone(),
                    placement_index,
                    size_twips: Some(DocxImageSizeTwips {
                        width_twips: image_width,
                        height_twips: image_height,
                    }),
                    alt_text: None,
                    offset_twips: None,
                },
                DocxOperation::FormatParagraph {
                    anchor,
                    format: DocxParagraphFormat {
                        alignment: Some(DocxAlignment::Center),
                        spacing: Some(DocxSpacing {
                            before_twips: Some(0),
                            after_twips: Some(0),
                            line: Some(DocxLineSpacing::Multiple { lines_x100: 100 }),
                        }),
                        ..Default::default()
                    },
                },
            ],
        )?;
    }
    let images = docx.image_placements().map_err(failed)?;
    let edits = docx
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.text.is_empty())
        .filter(|paragraph| {
            // Drawing paragraphs have no text too; only section separators get
            // the one-twip line. Applying this to a picture would clip the image.
            !images
                .placements
                .iter()
                .any(|image| image.anchor == paragraph.anchor)
        })
        .map(|paragraph| DocxOperation::FormatParagraph {
            anchor: paragraph.anchor.clone(),
            format: DocxParagraphFormat {
                spacing: Some(DocxSpacing {
                    before_twips: Some(0),
                    after_twips: Some(0),
                    line: Some(DocxLineSpacing::Exact { twips: 1 }),
                }),
                ..Default::default()
            },
        })
        .collect::<Vec<_>>();
    if !edits.is_empty() {
        docx = apply(docx, edits)?;
    }
    Ok((docx, vec![
        "Each PDF page becomes a noneditable image, rendered at up to 150 dpi. Original page sizes and rotation are retained, with a small inset to fit Word's page layout. Links, annotations and form controls are flattened to their visible appearance.".into(),
    ], "page_images".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_pdf::PdfPassword;
    use std::io::Read;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/pdf/generated")
                .join(name),
        )
        .unwrap()
    }

    // Small real PDF fixture, with independent sizes, text and rotation.
    fn test_pdf(pages: &[(u32, u32, u32, &str)]) -> Vec<u8> {
        let mut objects = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            Vec::new(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        ];
        let mut kids = Vec::new();
        for &(width, height, rotation, text) in pages {
            let id = objects.len() + 1;
            kids.push(format!("{id} 0 R"));
            objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Rotate {rotation} /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", id + 1).into_bytes());
            let stream = format!("0.9 0.95 1 rg 0 0 {width} {height} re f 0 0 0 rg BT /F1 12 Tf 20 40 Td ({text}) Tj ET");
            objects.push(
                format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                )
                .into_bytes(),
            );
        }
        objects[1] = format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>",
            pages.len(),
            kids.join(" ")
        )
        .into_bytes();
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            bytes.extend_from_slice(object);
            bytes.extend_from_slice(b"\nendobj\n");
        }
        let xref = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        bytes
    }

    fn registry() -> PdfHandleRegistry {
        PdfHandleRegistry::new(8 << 20, 128 << 20)
    }

    #[test]
    fn editable_copy_retains_text_page_order_empty_pages_and_existing_siblings() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.pdf");
        let bytes = test_pdf(&[
            (300, 400, 0, "First page"),
            (500, 300, 0, ""),
            (300, 400, 0, "Third page"),
        ]);
        std::fs::write(&source, &bytes).unwrap();
        let sibling = source.with_extension("docx");
        std::fs::write(&sibling, b"existing Word file").unwrap();
        let registry = registry();
        let (id, opened) = registry.open(&source, None).unwrap();
        let converted = pdf_to_docx(
            &registry,
            &id,
            &opened.revision,
            PdfToDocxMode::EditableText,
        )
        .unwrap();
        assert_eq!(converted.page_count, 3);
        assert!(converted
            .warnings
            .iter()
            .any(|warning| warning.contains("1 of 3")));
        let docx = DocxDocument::open(std::fs::read(&converted.path).unwrap()).unwrap();
        let texts: Vec<_> = docx
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.text.as_str())
            .collect();
        assert_eq!(texts.len(), 3);
        assert_eq!(texts[0], "First page");
        assert!(texts[1].contains("PDF page 2: no selectable text"));
        assert_eq!(texts[2], "\nThird page");
        assert_eq!(
            docx.descriptor()
                .paragraphs
                .iter()
                .map(|paragraph| paragraph.explicit_page_breaks)
                .sum::<usize>(),
            2
        );
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read(&sibling).unwrap(), b"existing Word file");
        let second = pdf_to_docx(
            &registry,
            &id,
            &opened.revision,
            PdfToDocxMode::EditableText,
        )
        .unwrap();
        assert_ne!(converted.path, second.path);
        if let Some(path) = std::env::var_os("GLASSWORK_CONVERSION_TEST_OUTPUT") {
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                Path::new(&path).join("editable-pages.docx"),
                docx.source_bytes(),
            )
            .unwrap();
            std::fs::write(Path::new(&path).join("editable-pages.pdf"), bytes).unwrap();
        }
    }

    /// The Word copy is a version of the PDF, so it takes the PDF's mode: a
    /// private (0600) PDF never gains a world-readable copy, whether or not
    /// an older `.docx` sibling (whose mode is irrelevant) exists.
    #[cfg(unix)]
    #[test]
    fn the_word_copy_takes_the_pdf_mode() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("private.pdf");
        std::fs::write(&source, test_pdf(&[(300, 400, 0, "Private page")])).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600)).unwrap();
        let registry = registry();
        let (id, opened) = registry.open(&source, None).unwrap();
        let convert = || {
            pdf_to_docx(
                &registry,
                &id,
                &opened.revision,
                PdfToDocxMode::EditableText,
            )
            .unwrap()
        };
        let alone = convert();
        assert_eq!(mode(Path::new(&alone.path)), 0o600, "{}", alone.path);
        let sibling = source.with_extension("docx");
        std::fs::write(&sibling, b"older Word file").unwrap();
        std::fs::set_permissions(&sibling, std::fs::Permissions::from_mode(0o644)).unwrap();
        let beside = convert();
        assert_eq!(mode(Path::new(&beside.path)), 0o600, "{}", beside.path);
    }

    #[test]
    fn image_copy_retains_each_render_and_mixed_rotated_page_geometry() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("mixed.pdf");
        std::fs::write(
            &source,
            test_pdf(&[(300, 400, 0, "Portrait"), (300, 500, 90, "Rotated")]),
        )
        .unwrap();
        let registry = registry();
        let (id, opened) = registry.open(&source, None).unwrap();
        let converted =
            pdf_to_docx(&registry, &id, &opened.revision, PdfToDocxMode::PageImages).unwrap();
        let docx = DocxDocument::open(std::fs::read(&converted.path).unwrap()).unwrap();
        let sections = docx.sections().unwrap();
        assert_eq!(sections.len(), 2);
        for (section, page) in sections.iter().zip(&opened.pages) {
            let size = section.page.size.unwrap();
            assert_eq!(size.width_twips, (page.width_points * 20.0).round() as u32);
            assert_eq!(
                size.height_twips,
                (page.height_points * 20.0).round() as u32
            );
        }
        let images = docx.image_placements().unwrap();
        assert_eq!(images.placements.len(), 2);
        let pdf = PdfDocument::open(std::fs::read(&source).unwrap()).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx.source_bytes())).unwrap();
        let media: Vec<_> = zip
            .file_names()
            .map(|name| name.unwrap().into_owned())
            .filter(|name| name.starts_with("word/media/"))
            .collect();
        assert_eq!(media.len(), 2);
        for (index, part) in media.iter().enumerate() {
            let mut bytes = Vec::new();
            zip.by_name(part).unwrap().read_to_end(&mut bytes).unwrap();
            let expected = pdf
                .render_page(
                    index + 1,
                    (opened.pages[index].width_points * IMAGE_DPI / 72.0).floor() as u32,
                )
                .unwrap();
            assert_eq!(bytes, expected, "embedded raster is the full source page");
        }
        // The parent process can request independent rendering of this exact
        // fixture without checking generated files into the repository.
        if let Some(path) = std::env::var_os("GLASSWORK_CONVERSION_TEST_OUTPUT") {
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                Path::new(&path).join("mixed-pages.docx"),
                docx.source_bytes(),
            )
            .unwrap();
            std::fs::copy(&source, Path::new(&path).join("mixed-pages.pdf")).unwrap();
        }
    }

    #[test]
    fn scans_refuse_editable_mode_but_convert_as_page_images() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("scan.pdf");
        std::fs::write(&source, fixture("image-only.pdf")).unwrap();
        let registry = registry();
        let (id, opened) = registry.open(&source, None).unwrap();
        let error = pdf_to_docx(
            &registry,
            &id,
            &opened.revision,
            PdfToDocxMode::EditableText,
        )
        .unwrap_err();
        assert!(error.to_string().contains("no selectable text"));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        assert!(pdf_to_docx(&registry, &id, &opened.revision, PdfToDocxMode::PageImages).is_ok());
    }

    #[test]
    fn stale_handle_revision_and_same_size_mtime_rewrite_refuse_without_output() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("memo.pdf");
        let bytes = test_pdf(&[(300, 400, 0, "First page")]);
        std::fs::write(&source, &bytes).unwrap();
        let registry = registry();
        let (id, opened) = registry.open(&source, None).unwrap();
        let mut wrong = opened.revision.clone();
        wrong.content_hash = "wrong".into();
        assert!(matches!(
            pdf_to_docx(&registry, &id, &wrong, PdfToDocxMode::EditableText),
            Err(PdfHandleError::Changed)
        ));
        let modified = std::fs::metadata(&source).unwrap().modified().unwrap();
        let rewritten = String::from_utf8(bytes)
            .unwrap()
            .replace("First page", "Other page");
        std::fs::write(&source, rewritten).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert!(matches!(
            pdf_to_docx(
                &registry,
                &id,
                &opened.revision,
                PdfToDocxMode::EditableText
            ),
            Err(PdfHandleError::Changed)
        ));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn conversion_uses_unlocked_handle_and_obeys_extraction_and_print_permissions() {
        let directory = tempfile::tempdir().unwrap();
        let registry = registry();
        for (name, password, mode, succeeds) in [
            (
                "encrypted-user.pdf",
                Some("glasspdf"),
                PdfToDocxMode::EditableText,
                true,
            ),
            (
                "encrypted-r3-assemble-only.pdf",
                None,
                PdfToDocxMode::EditableText,
                false,
            ),
            (
                "encrypted-owner-only.pdf",
                None,
                PdfToDocxMode::PageImages,
                false,
            ),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, fixture(name)).unwrap();
            let (id, opened) = registry
                .open(
                    &path,
                    password.map(|value| PdfPassword::new(value.into()).unwrap()),
                )
                .unwrap();
            let result = pdf_to_docx(&registry, &id, &opened.revision, mode);
            assert_eq!(result.is_ok(), succeeds, "{name}: {result:?}");
            if let Ok(result) = result {
                assert!(result
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("not password-protected")));
            }
        }
    }

    #[test]
    fn request_rejects_unknown_mode_and_image_page_budget_before_publication() {
        use crate::commands::document_conversion::PdfToDocxRequest;
        assert!(serde_json::from_value::<PdfToDocxRequest>(serde_json::json!({
            "pdf_id": "pdf_test", "expected_revision": {"byte_size": 1,"modified_millis": 1,"content_hash": "x"}, "mode": "guess"
        })).is_err());
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("long.pdf");
        std::fs::write(
            &source,
            test_pdf(&vec![(300, 400, 0, "Page"); MAX_IMAGE_PAGES + 1]),
        )
        .unwrap();
        let registry = registry();
        let (id, opened) = registry.open(&source, None).unwrap();
        let error =
            pdf_to_docx(&registry, &id, &opened.revision, PdfToDocxMode::PageImages).unwrap_err();
        assert!(error.to_string().contains("1–50"));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
