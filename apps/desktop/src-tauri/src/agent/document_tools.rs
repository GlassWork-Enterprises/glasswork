use super::evidence::EvidenceRecord;
use super::tools::{Tool, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::security::sandbox::{FileOperation, FileSandbox};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::sync::Arc;

/// Default budget for one document_read result, in chars (~25k tokens —
/// the peer-standard tool-response cap). Callers page with maxChars +
/// re-reads rather than swallowing whole documents into context.
const DEFAULT_MAX_CHARS: usize = 100_000;
/// Hard ceiling for an explicit maxChars override (~100k tokens). Above
/// this, extraction belongs in the python tool writing to a file.
const MAX_CHARS_CAP: usize = 400_000;
/// Unmappable objects listed per slide in a slides inspection;
/// `unmappableCount` gives the full number.
const SLIDES_UNMAPPABLE_PER_SLIDE: usize = 64;
/// Rows and columns of a table's cells listed in a slides inspection, and
/// characters of each cell's text; `rowCount` and `columnCount` give the
/// full grid.
const SLIDES_TABLE_ROWS: usize = 32;
const SLIDES_TABLE_COLUMNS: usize = 16;
const SLIDES_TABLE_CELL_CHARS: usize = 200;

/// A table as the model reads it: its cell text by zero-based row and
/// column, the indices `set_table_cell_text` takes, `null` for a cell
/// merged into another.
fn slides_table_inspection(table: &crate::glass_slides::SlideTable) -> serde_json::Value {
    serde_json::json!({
        "rowCount": table.rows.len(),
        "columnCount": table.columns.len(),
        "truncated": table.rows.len() > SLIDES_TABLE_ROWS || table.columns.len() > SLIDES_TABLE_COLUMNS,
        "cells": table.rows.iter().take(SLIDES_TABLE_ROWS).map(|row| {
            row.cells
                .iter()
                .take(SLIDES_TABLE_COLUMNS)
                .map(|cell| {
                    (!cell.merged)
                        .then(|| cell.text().chars().take(SLIDES_TABLE_CELL_CHARS).collect::<String>())
                })
                .collect::<Vec<_>>()
        }).collect::<Vec<_>>(),
    })
}

/// Members of one group listed in a slides inspection, at every depth, and
/// characters of each member's text; `memberCount` gives the full number.
const SLIDES_GROUP_MEMBERS: usize = 32;
const SLIDES_GROUP_MEMBER_CHARS: usize = 200;

/// A group's members at every depth, each nested group before its own.
fn slides_group_members(
    group: &crate::glass_slides::SlideShape,
) -> Vec<&crate::glass_slides::SlideShape> {
    group
        .members
        .iter()
        .flat_map(|member| std::iter::once(member).chain(slides_group_members(member)))
        .collect()
}

/// A group as the model reads it: its members, read-only, with their kind,
/// text and box on the slide. Anchors and operations reach the group, never
/// a member.
fn slides_group_inspection(group: &crate::glass_slides::SlideShape) -> serde_json::Value {
    let members = slides_group_members(group);
    serde_json::json!({
        "memberCount": members.len(),
        "truncated": members.len() > SLIDES_GROUP_MEMBERS,
        "members": members.iter().take(SLIDES_GROUP_MEMBERS).map(|member| serde_json::json!({
            "name": member.name, "kind": member.kind, "opaque_kind": member.opaque_kind,
            "text": member.text().chars().take(SLIDES_GROUP_MEMBER_CHARS).collect::<String>(),
            "rect": member.rect,
        })).collect::<Vec<_>>(),
    })
}

/// Categories of a chart's table listed in a slides inspection, with each
/// series' values for them; `categoryCount` gives the full number. The
/// core's own bounds cap the series and each label's length.
const SLIDES_CHART_CATEGORIES: usize = 64;

/// A chart as the model reads it: its data table, the one
/// `update_chart_data` replaces whole, so a cut table says so.
fn slides_chart_inspection(chart: &crate::glass_slides::SlidesChartSpec) -> serde_json::Value {
    serde_json::json!({
        "kind": chart.kind, "title": chart.title, "number_format": chart.number_format,
        "categoryCount": chart.categories.len(),
        "truncated": chart.categories.len() > SLIDES_CHART_CATEGORIES,
        "categories": chart.categories.iter().take(SLIDES_CHART_CATEGORIES).collect::<Vec<_>>(),
        "series": chart.series.iter().map(|series| serde_json::json!({
            "name": series.name,
            "values": series.values.iter().take(SLIDES_CHART_CATEGORIES).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// Comment threads listed per slide in a slides inspection, replies listed
/// per thread, and characters of each comment's or reply's text;
/// `commentCount` and `replyCount` give the full numbers, and
/// `textTruncated` marks a cut text.
const SLIDES_COMMENTS_PER_SLIDE: usize = 16;
const SLIDES_COMMENT_REPLIES: usize = 8;
const SLIDES_COMMENT_CHARS: usize = 500;

/// A slide's review comments as the model reads them: read-only threads
/// with their author, date, state, the object a modern comment is attached
/// to, and their replies. No tool writes comments.
fn slides_comments_inspection(comments: &[crate::glass_slides::SlideComment]) -> serde_json::Value {
    let text = |text: &str| text.chars().take(SLIDES_COMMENT_CHARS).collect::<String>();
    let cut = |text: &str| text.chars().nth(SLIDES_COMMENT_CHARS).is_some();
    serde_json::json!(comments
        .iter()
        .take(SLIDES_COMMENTS_PER_SLIDE)
        .map(|comment| serde_json::json!({
            "id": comment.id, "format": comment.format, "author": comment.author,
            "created": comment.created, "status": comment.status, "anchor": comment.anchor,
            "text": text(&comment.text), "textTruncated": cut(&comment.text),
            "replyCount": comment.replies.len(),
            "replies": comment.replies.iter().take(SLIDES_COMMENT_REPLIES).map(|reply| serde_json::json!({
                "id": reply.id, "author": reply.author, "created": reply.created,
                "text": text(&reply.text), "textTruncated": cut(&reply.text),
            })).collect::<Vec<_>>(),
        }))
        .collect::<Vec<_>>())
}

/// Every object on a slide the engine cannot preview, a group's members
/// included, each with the slide object an anchor reaches it through: itself,
/// or the group holding it.
fn slides_unmappable(
    slide: &crate::glass_slides::Slide,
) -> Vec<(
    &crate::glass_slides::SlideShape,
    &crate::glass_slides::SlideShape,
)> {
    slide
        .shapes
        .iter()
        .flat_map(|shape| {
            std::iter::once(shape)
                .chain(slides_group_members(shape))
                .map(move |object| (shape, object))
        })
        .filter(|(_, object)| object.opaque_kind.is_some())
        .collect()
}

/// Compact JSON bytes one page of a slides inspection fills, deck fields
/// and listing together. The history projection keeps a nested object only
/// whole, inside its 24 KiB preview budget (`result_projection`) beside the
/// deck text clipped to 4 KiB, so a bigger `slides` object would reach the
/// model as an omission marker. A page always lists at least one object, so
/// one past the budget (a comment-heavy slide, a 32 x 16 table) still makes
/// progress, as an oversized page.
const SLIDES_PAGE_BUDGET_BYTES: usize = 16 * 1024;

/// Where a slides inspection page starts: the 1-based `page` (the first
/// slide it lists) and the zero-based `shapeOffset` on that slide. Every
/// continuation carries the `revision` the first page returned, so a deck
/// that changed between pages is refused instead of listed as a splice.
struct SlidesPage {
    page: usize,
    shape_offset: usize,
    revision: Option<crate::glass_slides::SlidesRevision>,
}

impl SlidesPage {
    fn parse(input: &serde_json::Value) -> Result<Self, String> {
        let index = |key: &str, default: u64| match input.get(key) {
            None | Some(serde_json::Value::Null) => Ok(default),
            Some(value) => value
                .as_u64()
                .ok_or_else(|| format!("'{key}' must be a non-negative integer")),
        };
        let page = index("page", 1)?;
        if page == 0 {
            return Err("'page' is 1-based: the first slide is page 1".into());
        }
        let shape_offset = index("shapeOffset", 0)?;
        let revision = match input.get("revision") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(serde_json::from_value(value.clone()).map_err(|error| {
                format!("'revision' must be the slides.revision a page returned: {error}")
            })?),
        };
        if (page > 1 || shape_offset > 0) && revision.is_none() {
            return Err(
                "A continuation page needs 'revision': pass slides.revision from the \
                        page that returned nextPage and nextShapeOffset"
                    .into(),
            );
        }
        Ok(Self {
            page: page as usize,
            shape_offset: shape_offset as usize,
            revision,
        })
    }
}

fn compact_len(value: &serde_json::Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

/// One slide as the model reads it, with its shapes from `shape_offset` on
/// left for the page to fill. `number` is the slide's 1-based position. A
/// slide continued from an earlier page (`shape_offset` past 0) lists only
/// its place and remaining shapes: the page that began it has the rest.
fn slides_slide_entry(
    slide: &crate::glass_slides::Slide,
    number: usize,
    shape_offset: usize,
) -> serde_json::Value {
    if shape_offset > 0 {
        return serde_json::json!({
            "number": number, "part": slide.part,
            "shapeCount": slide.shapes.len(), "shapeOffset": shape_offset,
            "shapes": [],
        });
    }
    serde_json::json!({
        "number": number,
        "part": slide.part, "title": slide.title, "layout_part": slide.layout_part,
        "notes_part": slide.notes_part, "notes": slide.notes.chars().take(2000).collect::<String>(),
        "notes_editable": slide.notes_editable,
        "commentCount": slide.comments.len(),
        "comments": slides_comments_inspection(&slide.comments),
        "shapeCount": slide.shapes.len(), "shapeOffset": shape_offset,
        // Every object the engine cannot preview or edit, on any page and
        // inside groups, anchored on the group that holds them.
        "unmappableCount": slides_unmappable(slide).len(),
        "unmappable": slides_unmappable(slide).into_iter().take(SLIDES_UNMAPPABLE_PER_SLIDE).map(|(owner, object)| serde_json::json!({
            "anchor": owner.anchor, "kind": object.opaque_kind, "name": object.name, "rect": object.rect,
            "group": (!std::ptr::eq(owner, object)).then_some(&owner.name),
        })).collect::<Vec<_>>(),
        "shapes": [],
    })
}

fn slides_shape_entry(shape: &crate::glass_slides::SlideShape) -> serde_json::Value {
    serde_json::json!({
        "anchor": shape.anchor, "name": shape.name, "kind": shape.kind,
        "opaque_kind": shape.opaque_kind,
        "text": shape.text().chars().take(2000).collect::<String>(),
        "table": shape.table.as_ref().map(slides_table_inspection),
        "group": (shape.kind == "group").then(|| slides_group_inspection(shape)),
        "chart": shape.chart.as_ref().map(slides_chart_inspection),
        "rect": shape.rect, "geometry_source": shape.geometry_source,
        "geometry_editable": shape.geometry_editable,
        "placeholder": shape.placeholder,
        "editable_text": shape.editable_text, "warnings": shape.warnings,
    })
}

/// One page of the deck's inspection: slides and their shapes in order
/// from `page`/`shapeOffset` until the next object would pass
/// `SLIDES_PAGE_BUDGET_BYTES`. `complete` is true on the page that lists the
/// last object; otherwise `nextPage` and `nextShapeOffset` say where the
/// next page starts, with this page's `revision`. Only the first page has
/// the deck fields (capabilities, limits, layouts, macros, warnings and
/// assertion results), so a later page neither repeats nor re-evaluates them.
fn slides_inspection_page(
    document: &crate::glass_slides::SlidesDocument,
    request: &SlidesPage,
) -> Result<serde_json::Value, String> {
    let descriptor = document.descriptor();
    if let Some(revision) = &request.revision {
        if revision != &descriptor.revision {
            return Err(format!(
                "The deck changed since that page was read: its revision is now {} bytes, \
                 content_hash {}. Inspect it again from page 1 without 'revision'.",
                descriptor.revision.byte_size, descriptor.revision.content_hash
            ));
        }
    }
    let count = descriptor.slides.len();
    let first = request.page - 1;
    if first >= count.max(1) {
        return Err(format!(
            "'page' {} is past the deck's {count} slides",
            request.page
        ));
    }
    let first_shapes = descriptor
        .slides
        .get(first)
        .map_or(0, |slide| slide.shapes.len());
    if request.shape_offset > first_shapes {
        return Err(format!(
            "'shapeOffset' {} is past slide {}'s {first_shapes} objects",
            request.shape_offset, request.page
        ));
    }
    let mut inspection = serde_json::json!({
        "revision": descriptor.revision, "slideCount": count,
        "page": request.page, "shapeOffset": request.shape_offset,
        "complete": false, "nextPage": null, "nextShapeOffset": null,
        "slides": [],
    });
    if request.page == 1 && request.shape_offset == 0 {
        let deck = serde_json::json!({
            "capabilities": descriptor.capabilities, "limits": descriptor.limits,
            "width": descriptor.width, "height": descriptor.height,
            "warnings": descriptor.warnings,
            "has_macros": descriptor.has_macros, "macros": descriptor.macros,
            // Every layout part set_layout and insert_slide can bind, with
            // the placeholder slots each has.
            "layouts": descriptor.layouts,
            // Every stored deck assertion, evaluated against this revision
            // (at most `max_assertions`, each listing at most
            // `max_assertion_subjects`, failing first, with exact counts).
            // Up to 50 x 50 subjects can pass the page budget; the history
            // projection (`result_projection`) then keeps a handle
            // `result_slice` pages. A deck-scoped `text_fits` lays out each
            // text object once, as `render` does.
            "assertions": document.evaluate_assertions(),
        });
        for (key, value) in deck.as_object().into_iter().flatten() {
            inspection[key] = value.clone();
        }
    }
    let mut used = compact_len(&inspection);
    let mut listed = Vec::new();
    let mut next = None;
    'slides: for (index, slide) in descriptor.slides.iter().enumerate().skip(first) {
        let start = if index == first {
            request.shape_offset
        } else {
            0
        };
        let mut entry = slides_slide_entry(slide, index + 1, start);
        let entry_bytes = compact_len(&entry) + 1;
        if !listed.is_empty() && used + entry_bytes > SLIDES_PAGE_BUDGET_BYTES {
            next = Some((index, start));
            break;
        }
        used += entry_bytes;
        let mut shapes = Vec::new();
        for (shape_index, shape) in slide.shapes.iter().enumerate().skip(start) {
            let shape_entry = slides_shape_entry(shape);
            let shape_bytes = compact_len(&shape_entry) + 1;
            let listed_any = !listed.is_empty() || !shapes.is_empty();
            if listed_any && used + shape_bytes > SLIDES_PAGE_BUDGET_BYTES {
                next = Some((index, shape_index));
                // A slide none of whose remaining shapes fit starts the
                // next page instead.
                if !shapes.is_empty() {
                    entry["shapes"] = serde_json::Value::Array(shapes);
                    listed.push(entry);
                }
                break 'slides;
            }
            used += shape_bytes;
            shapes.push(shape_entry);
        }
        entry["shapes"] = serde_json::Value::Array(shapes);
        listed.push(entry);
    }
    inspection["slides"] = serde_json::Value::Array(listed);
    inspection["complete"] = serde_json::json!(next.is_none());
    inspection["nextPage"] = serde_json::json!(next.map(|(index, _)| index + 1));
    inspection["nextShapeOffset"] = serde_json::json!(next.map(|(_, offset)| offset));
    Ok(inspection)
}

pub struct DocumentReadTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
    /// GlassPDF's hooks for a PDF's table detection and text walk: the
    /// run's Stop once `stopped_by` binds it.
    pdf_hooks: Arc<dyn crate::glass_pdf::PdfHooks>,
}

impl DocumentReadTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd: cwd,
            pdf_hooks: crate::glass_pdf::hooks_for(None),
        }
    }

    /// Stop a PDF's page walks when `run_stop` (the run's cancel flag) is
    /// raised.
    pub fn stopped_by(mut self, run_stop: Option<&Arc<std::sync::atomic::AtomicBool>>) -> Self {
        self.pdf_hooks = crate::glass_pdf::hooks_for(run_stop);
        self
    }
}

#[async_trait]
impl Tool for DocumentReadTool {
    fn name(&self) -> &str {
        "document_read"
    }

    fn description(&self) -> &str {
        "Extract readable text from a local PDF, DOCX, PPTX, spreadsheet, image, or plain text file. Audio files are not supported. Use this before summarizing or citing Office/PDF content."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the document or artifact to extract."
                },
                "maxChars": {
                    "type": "integer",
                    "description": "Maximum extracted characters to return. Default 100000, cap 400000."
                },
                "focus": {
                    "type": "string",
                    "description": "Optional question or topic used to select the most relevant citeable passage"
                },
                "page": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Slides decks only: the 1-based slide an inspection page starts at (nextPage). Default 1."
                },
                "shapeOffset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Slides decks only: the zero-based object on that slide the page starts at (nextShapeOffset). Default 0."
                },
                "revision": {
                    "type": "object",
                    "description": "Slides decks only: the slides.revision a page returned; required on every later page.",
                    "properties": {"byte_size": {"type": "integer"}, "content_hash": {"type": "string"}},
                    "required": ["byte_size", "content_hash"]
                }
            },
            "required": ["path"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Read-only. May invoke local extraction/OCR helpers for supported formats."
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing path",
            markers: &["Missing 'path' parameter"],
            recovery_hint: "Call document_read with an object like {\"path\":\"/absolute/path/to/report.docx\"}.",
            preserve_original: false,
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let raw_path = match input.get("path").and_then(|value| value.as_str()) {
            Some(path) => path,
            None => return ToolResult::error("Missing 'path' parameter"),
        };
        let max_chars = input
            .get("maxChars")
            .or_else(|| input.get("max_chars"))
            .and_then(|value| value.as_u64())
            .map(|value| (value as usize).clamp(1, MAX_CHARS_CAP))
            .unwrap_or(DEFAULT_MAX_CHARS);

        let fs = crate::security::sandbox::SandboxedFs::new(
            self.sandbox.clone(),
            self.default_cwd.clone(),
        );
        let resolved = match fs.authorize(raw_path, FileOperation::Read) {
            Ok(path) => path,
            Err(error) => return ToolResult::error(error),
        };
        // One probe before the image attachment and any format's extractor,
        // so a macOS privacy block reads once, the same for every kind. A
        // missing file keeps each reader's own answer.
        if resolved.exists() {
            if let Err(error) = std::fs::File::open(&resolved) {
                return ToolResult::error(format!(
                    "Could not open {}: {}",
                    resolved.display(),
                    crate::utils::describe_read_error(&error)
                ));
            }
        }

        // For image files, attach the original image alongside the OCR text
        // so a vision-capable model can inspect it directly.
        let image_attachment = super::tools::image_media_type(&resolved).map(|media_type| {
            super::tools::read_image_content(
                &resolved,
                media_type,
                super::tools::IMAGE_ATTACHMENT_CAP_BYTES,
            )
        });

        let path_text = resolved.to_string_lossy().to_string();
        let lower_path = path_text.to_ascii_lowercase();
        // This is the same GlassPDF capability the reader calls. It is
        // surfaced through inspect rather than inventing a second agent tool
        // for a Workbench control; ambiguous and scanned pages remain empty.
        let pdf_tables = lower_path.ends_with(".pdf").then(|| {
            crate::glass_pdf::table_candidates(&path_text, &self.pdf_hooks).unwrap_or_default()
        });
        let mut slides_inspection = None;
        let (parsed, docx_inspection) = if lower_path.ends_with(".pdf") {
            (
                crate::glass_pdf::inspect_text(&path_text, &self.pdf_hooks).await,
                None,
            )
        } else if lower_path.ends_with(".docx") || lower_path.ends_with(".docm") {
            match tokio::fs::read(&resolved).await {
                Ok(bytes) => match crate::glass_docx::DocxDocument::open(bytes) {
                    Ok(document) => {
                        let descriptor = document.descriptor();
                        let pages = descriptor.structure.explicit_page_break_count + 1;
                        let table_candidates = document.table_candidates();
                        let inspection = serde_json::json!({
                            "format": descriptor.format,
                            "revision": document.revision(),
                            "capabilities": descriptor.capabilities,
                            "structure": descriptor.structure,
                            "anchorCount": descriptor.paragraphs.len(),
                            "anchorsTruncated": descriptor.paragraphs.len() > 2_000,
                            "anchors": descriptor.paragraphs.iter().take(2_000).map(|paragraph| {
                                serde_json::json!({
                                    "anchor": paragraph.anchor,
                                    "text": paragraph.text.chars().take(800).collect::<String>(),
                                    "partKind": paragraph.part_kind,
                                    "styleId": paragraph.style_id,
                                    "inTable": paragraph.in_table,
                                    "commentIds": paragraph.comment_ids,
                                    // A tracked paragraph mark: its merge is
                                    // refused under paragraph scope, so the
                                    // model must be able to see it here.
                                    "markChange": paragraph.mark_change,
                                    // A text box Word saved twice lists each
                                    // line twice; this names the copy edits
                                    // address (choice) and its twin.
                                    "alternate": paragraph.alternate,
                                    // The runs a run_start/run_end range indexes: the
                                    // only honest source for one, since text-less
                                    // link and revision runs count too.
                                    "runCount": paragraph.runs.len(),
                                    "runsTruncated": paragraph.runs.len() > 64,
                                    "runs": paragraph.runs.iter().take(64).map(|run| {
                                        crate::glass_docx::DocxRun {
                                            text: run.text.chars().take(800).collect(),
                                            ..run.clone()
                                        }
                                    }).collect::<Vec<_>>(),
                                })
                            }).collect::<Vec<_>>(),
                            "tablesTruncated": descriptor.tables.len() > 2_000,
                            "tables": descriptor.tables.iter().take(2_000).collect::<Vec<_>>(),
                            "tableCandidates": table_candidates,
                            "imagesTruncated": descriptor.images.len() > 2_000,
                            "images": descriptor.images.iter().take(2_000).collect::<Vec<_>>(),
                            "linksTruncated": descriptor.links.len() > 2_000,
                            "links": descriptor.links.iter().take(2_000).collect::<Vec<_>>(),
                            "commentsTruncated": descriptor.comments.len() > 2_000,
                            "comments": descriptor.comments.iter().take(2_000).collect::<Vec<_>>(),
                            "tracked_changes": descriptor.tracked_changes.iter().take(2_000).collect::<Vec<_>>(),
                            "review_warnings": descriptor.review_warnings,
                        });
                        (
                            Ok(crate::document_extract::parsed_document_from_text(
                                document.plain_text(),
                                "glass_docx",
                                pages,
                                None,
                            )),
                            Some(inspection),
                        )
                    }
                    Err(error) => (Err(error), None),
                },
                Err(error) => (
                    Err(format!(
                        "Could not read DOCX source: {}",
                        crate::utils::describe_read_error(&error)
                    )),
                    None,
                ),
            }
        } else if [".pptx", ".pptm", ".potx"]
            .iter()
            .any(|extension| lower_path.ends_with(extension))
        {
            match tokio::fs::read(&resolved)
                .await
                .map_err(|error| crate::utils::describe_read_error(&error))
                .and_then(|bytes| {
                    crate::glass_slides::SlidesDocument::open(bytes)
                        .map_err(|error| error.to_string())
                }) {
                Ok(document) => {
                    let descriptor = document.descriptor();
                    slides_inspection = match SlidesPage::parse(&input)
                        .and_then(|page| slides_inspection_page(&document, &page))
                    {
                        Ok(inspection) => Some(inspection),
                        Err(error) => return ToolResult::error(error),
                    };
                    (
                        document
                            .plain_text()
                            .map_err(|error| error.to_string())
                            .map(|text| {
                                crate::document_extract::parsed_document_from_text(
                                    text,
                                    "glass_slides",
                                    descriptor.slides.len(),
                                    None,
                                )
                            }),
                        None,
                    )
                }
                Err(error) => (Err(error), None),
            }
        } else {
            (
                crate::document_extract::parse_local_document(&path_text).await,
                None,
            )
        };
        match parsed {
            Ok(parsed) => {
                let char_count = parsed.text.chars().count();
                let truncated = char_count > max_chars;
                let returned_text = if truncated {
                    parsed.text.chars().take(max_chars).collect::<String>()
                } else {
                    parsed.text
                };
                let mut body = serde_json::json!({
                    "path": path_text,
                    "sourceType": crate::document_extract::infer_source_type(&path_text),
                    "charCount": char_count,
                    "truncated": truncated,
                    "telemetry": parsed.telemetry,
                    "ocrConfidence": parsed.ocr_confidence,
                    "text": returned_text,
                });
                if let Some(inspection) = slides_inspection {
                    body["slides"] = inspection;
                }
                if let Some(inspection) = docx_inspection {
                    body["docx"] = inspection;
                }
                if let Some(tables) = pdf_tables {
                    body["pdfTables"] = serde_json::json!(tables);
                }
                let images = match image_attachment {
                    Some(Ok(attachment)) => {
                        body["imageAttachment"] =
                            serde_json::json!("Original image attached — inspect it directly.");
                        body["imageByteSize"] = serde_json::json!(attachment.byte_size);
                        body["imageDimensions"] = serde_json::json!(attachment.dimensions);
                        body["imageDimensionsNote"] =
                            serde_json::json!(attachment.dimensions_note());
                        Some(vec![attachment.image])
                    }
                    Some(Err(note)) => {
                        body["imageAttachment"] =
                            serde_json::json!(format!("Image not attached: {note}"));
                        None
                    }
                    None => None,
                };
                ToolResult::ok(body).with_images(images)
            }
            // OCR on an image can fail (no tesseract, or no text in the
            // image); the attached image is still useful, so return it.
            Err(error) => match image_attachment {
                Some(Ok(attachment)) => {
                    let body = serde_json::json!({
                        "path": path_text,
                        "sourceType": "image",
                        "text": "",
                        "imageByteSize": attachment.byte_size,
                        "imageDimensions": attachment.dimensions,
                        "imageDimensionsNote": attachment.dimensions_note(),
                        "extractionNote": format!(
                            "Text extraction failed ({error}); the original image is attached — inspect it directly."
                        ),
                    });
                    ToolResult::ok(body).with_images(Some(vec![attachment.image]))
                }
                _ => ToolResult::error(error),
            },
        }
    }

    fn evidence_from_result(
        &self,
        input: &serde_json::Value,
        result: &ToolResult,
    ) -> Vec<EvidenceRecord> {
        let Some(output) = result.output.as_deref() else {
            return Vec::new();
        };
        let Ok(body) = serde_json::from_str::<serde_json::Value>(output) else {
            return Vec::new();
        };
        let Some(text) = body.get("text").and_then(serde_json::Value::as_str) else {
            return Vec::new();
        };
        let Some(location) = body.get("path").and_then(serde_json::Value::as_str) else {
            return Vec::new();
        };
        let title = std::path::Path::new(location)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(location);
        let source_type = body
            .get("sourceType")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("document");
        let mut evidence = EvidenceRecord::captured(
            "document",
            title,
            location,
            text,
            input.get("focus").and_then(serde_json::Value::as_str),
            serde_json::json!({
                "path": location,
                "documentType": source_type,
                "charCount": body.get("charCount"),
                "truncated": body.get("truncated"),
            }),
        );
        if let Some(record) = evidence.as_mut() {
            apply_slides_anchor(
                record,
                body.get("slides"),
                input.get("focus").and_then(serde_json::Value::as_str),
            );
            apply_docx_anchor(
                record,
                body.get("docx"),
                input.get("focus").and_then(serde_json::Value::as_str),
            );
        }
        evidence.into_iter().collect()
    }
}

fn apply_slides_anchor(
    evidence: &mut EvidenceRecord,
    inspection: Option<&serde_json::Value>,
    focus: Option<&str>,
) {
    let Some(slides) = inspection
        .and_then(|value| value.get("slides"))
        .and_then(serde_json::Value::as_array)
    else {
        return;
    };
    let focus = focus.unwrap_or("").to_lowercase();
    let excerpt = evidence.excerpt.to_lowercase();
    // A bounded inspection may omit the cited object. Never attach a guessed
    // first object when the passage cannot be tied to its actual source text.
    for slide in slides {
        for shape in slide
            .get("shapes")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(text) = shape.get("text").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let text = text.to_lowercase();
            if text.is_empty()
                || !((!focus.is_empty() && text.contains(&focus))
                    || (!excerpt.is_empty() && text.contains(&excerpt)))
            {
                continue;
            }
            let Some(anchor) = shape.get("anchor") else {
                continue;
            };
            let (Some(part), Some(shape_id)) = (
                anchor.get("part").and_then(serde_json::Value::as_str),
                anchor.get("shape_id").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            // A page can start past slide 1: the label is the slide's own
            // position, never its place in this page's listing.
            let Some(number) = slide.get("number").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            evidence.anchor_kind = Some("slides".into());
            evidence.anchor_label = Some(format!("Slide {number} object"));
            if let Some(metadata) = evidence.metadata.as_object_mut() {
                metadata.insert(
                    "documentPart".into(),
                    serde_json::Value::String(part.into()),
                );
                metadata.insert("shapeId".into(), serde_json::Value::String(shape_id.into()));
            }
            return;
        }
    }
}

fn apply_docx_anchor(
    evidence: &mut EvidenceRecord,
    inspection: Option<&serde_json::Value>,
    focus: Option<&str>,
) {
    let Some(anchors) = inspection
        .and_then(|value| value.get("anchors"))
        .and_then(serde_json::Value::as_array)
    else {
        return;
    };
    let focus = focus.unwrap_or("").to_lowercase();
    let excerpt = evidence.excerpt.to_lowercase();
    let selected = anchors
        .iter()
        .find(|item| {
            item.get("text")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| {
                    let text = text.to_lowercase();
                    (!excerpt.is_empty() && text.contains(&excerpt))
                        || (!focus.is_empty() && text.contains(&focus))
                })
        })
        .or_else(|| anchors.first());
    let Some(anchor) = selected.and_then(|item| item.get("anchor")) else {
        return;
    };
    let Some(part) = anchor.get("part").and_then(serde_json::Value::as_str) else {
        return;
    };
    evidence.anchor_kind = Some("docx".to_string());
    evidence.anchor_label = Some(
        anchor
            .get("bookmark")
            .and_then(serde_json::Value::as_str)
            .map(|bookmark| format!("Bookmark {bookmark}"))
            .unwrap_or_else(|| "Document paragraph".to_string()),
    );
    if let Some(metadata) = evidence.metadata.as_object_mut() {
        metadata.insert(
            "documentPart".to_string(),
            serde_json::Value::String(part.to_string()),
        );
        for (source, destination) in [
            ("paragraph_id", "paragraphId"),
            ("run_start", "runStart"),
            ("run_end", "runEnd"),
            ("bookmark", "bookmark"),
        ] {
            if let Some(value) = anchor.get(source).filter(|value| !value.is_null()) {
                metadata.insert(destination.to_string(), value.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A raised run Stop ends a PDF read through the Workroom extraction:
    /// no text, no Poppler/Tesseract fallback. Unraised, the same read
    /// returns the text.
    #[tokio::test]
    async fn document_read_of_a_pdf_ends_at_a_raised_run_stop() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/pdf/generated/long.pdf");
        std::fs::copy(&fixture, dir.path().join("long.pdf")).unwrap();
        if let Err(error) = crate::glass_pdf::PdfDocument::open(std::fs::read(&fixture).unwrap()) {
            assert!(error.is_backend_unavailable(), "{error}");
            eprintln!("Skipping document read run-stop: PDFium unavailable: {error}");
            return;
        }
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(dir.path().to_path_buf());
        let sandbox = Arc::new(Mutex::new(sandbox));
        let cwd = Some(dir.path().to_string_lossy().into_owned());
        for raised in [true, false] {
            let flag = Arc::new(std::sync::atomic::AtomicBool::new(raised));
            let result = DocumentReadTool::with_cwd(sandbox.clone(), cwd.clone())
                .stopped_by(Some(&flag))
                .execute(serde_json::json!({ "path": "long.pdf" }))
                .await;
            let error = result.error.clone().unwrap_or_default();
            if raised {
                assert!(!result.success, "the read ran past a raised Stop");
                assert!(error.contains("stopped"), "{error}");
                assert!(!error.contains("did not serve it either"), "{error}");
            } else {
                assert!(result.success, "{error}");
            }
        }
    }

    #[tokio::test]
    async fn document_read_attaches_image_bytes_and_explicit_pixel_metadata() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(23, 11))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        for (name, bytes, dimensions) in [
            (
                "fixture.png",
                encoded.into_inner(),
                serde_json::json!({"widthPx":23,"heightPx":11}),
            ),
            (
                "broken.png",
                b"\x89PNG\r\n\x1a\n".to_vec(),
                serde_json::Value::Null,
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, &bytes).unwrap();
            let result = tool.execute(serde_json::json!({"path":path})).await;
            assert!(result.success, "{:?}", result.error);
            let body: serde_json::Value =
                serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
            assert_eq!(body["imageByteSize"], bytes.len());
            assert_eq!(body["imageDimensions"], dimensions);
            let note = body["imageDimensionsNote"].as_str().unwrap();
            if dimensions.is_null() {
                assert!(note.contains("unavailable"));
            } else {
                assert!(note.contains("EXIF orientation is not applied"));
            }
            let images = result.images.unwrap();
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].media_type, "image/png");
            assert_eq!(
                images[0].data,
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            );
        }
    }

    #[tokio::test]
    async fn slides_inspection_says_which_boxes_a_placeholder_inherits() {
        // report.pptx slide 2's title has no transform; the master's title
        // box applies, and set_geometry would give it its own.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        std::fs::write(&path, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = tool.execute(serde_json::json!({"path": path})).await;
        assert!(result.success, "{:?}", result.error);
        let body: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let slides = &body["slides"]["slides"];
        assert_eq!(slides[0]["shapes"][0]["geometry_source"], "explicit");
        let title = &slides[1]["shapes"][0];
        assert_eq!(title["name"], "Title 1");
        assert_eq!(title["geometry_source"], "master");
        assert_eq!(title["geometry_editable"], true);
        assert_eq!(title["rect"]["x"], 36.0);
        assert_eq!(title["rect"]["width"], 648.0);
    }

    /// The inspection evaluates every stored assertion: report.pptx with a
    /// deck-wide has_title passes, and a linked-figure assertion is stale.
    #[tokio::test]
    async fn slides_inspection_evaluates_every_stored_assertion() {
        use crate::glass_slides::{
            SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionScope, SlidesDocument,
            SlidesOperation, SlidesTransaction,
        };
        let source =
            SlidesDocument::open(include_bytes!("../../fixtures/slides/report.pptx").to_vec())
                .unwrap();
        let edits = [
            ("titled", SlidesAssertionPredicate::HasTitle {}),
            ("linked", SlidesAssertionPredicate::LinkedFigureResolves {}),
        ]
        .into_iter()
        .map(|(id, predicate)| SlidesOperation::AddAssertion {
            assertion: SlidesAssertion {
                id: id.into(),
                scope: SlidesAssertionScope::Deck {},
                predicate,
            },
        })
        .collect();
        let (document, _) = source
            .apply(&SlidesTransaction {
                base_revision: source.revision().clone(),
                actor: None,
                edits,
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("asserted.pptx");
        std::fs::write(&path, document.source_bytes()).unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = tool.execute(serde_json::json!({"path": path})).await;
        assert!(result.success, "{:?}", result.error);
        let body: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let assertions = &body["slides"]["assertions"];
        assert_eq!(assertions[0]["assertion"]["id"], "titled");
        assert_eq!(assertions[0]["status"], "pass");
        assert_eq!(assertions[1]["status"], "stale");
    }

    #[tokio::test]
    async fn slides_inspection_lists_unmappable_objects_and_macro_wiring() {
        // report.pptx: every object previews (slide 2's table is read into
        // its cells), and its vbaProject.bin is referenced by nothing.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        std::fs::write(&path, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = tool.execute(serde_json::json!({"path": path})).await;
        assert!(result.success, "{:?}", result.error);
        let body: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let slides = &body["slides"];
        assert_eq!(slides["slides"][0]["unmappableCount"], 0);
        assert_eq!(slides["slides"][0]["unmappable"], serde_json::json!([]));
        assert_eq!(slides["slides"][1]["unmappableCount"], 0);
        let table = &slides["slides"][1]["shapes"][1];
        assert_eq!(table["kind"], "table");
        assert_eq!(table["opaque_kind"], serde_json::Value::Null);
        assert_eq!(
            table["table"],
            serde_json::json!({
                "rowCount": 2, "columnCount": 2, "truncated": false,
                "cells": [["Metric", "Value"], ["Revenue", "120"]],
            })
        );
        assert_eq!(
            slides["slides"][1]["shapes"][0]["table"],
            serde_json::Value::Null
        );
        assert_eq!(slides["has_macros"], false);
        assert_eq!(
            slides["macros"]["vba_parts"],
            serde_json::json!(["ppt/vbaProject.bin"])
        );
        assert!(slides["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning
                .as_str()
                .unwrap()
                .contains("the presentation does not reference it")));
    }

    /// A table's cells reach the model by row and column, `null` where a
    /// merge covers the cell, cut to the listed rows, columns and characters.
    #[test]
    fn slides_table_inspection_lists_cells_by_row_with_merges_and_caps() {
        let document = crate::glass_slides::SlidesDocument::open(
            include_bytes!("../../fixtures/slides/report.pptx").to_vec(),
        )
        .unwrap();
        let mut table = document.descriptor().slides[1].shapes[1]
            .table
            .clone()
            .unwrap();
        let mut cell = table.rows[0].cells[0].clone();
        cell.paragraphs[0].runs[0].text = "x".repeat(SLIDES_TABLE_CELL_CHARS + 1);
        let mut merged = cell.clone();
        merged.merged = true;
        let mut row = table.rows[0].clone();
        row.cells = vec![cell; SLIDES_TABLE_COLUMNS + 1];
        row.cells[1] = merged;
        table.columns = vec![10.0; SLIDES_TABLE_COLUMNS + 1];
        table.rows = vec![row; SLIDES_TABLE_ROWS + 1];
        let listed = slides_table_inspection(&table);
        assert_eq!(listed["rowCount"], SLIDES_TABLE_ROWS + 1);
        assert_eq!(listed["columnCount"], SLIDES_TABLE_COLUMNS + 1);
        assert_eq!(listed["truncated"], true);
        let cells = listed["cells"].as_array().unwrap();
        assert_eq!(cells.len(), SLIDES_TABLE_ROWS);
        assert_eq!(cells[0].as_array().unwrap().len(), SLIDES_TABLE_COLUMNS);
        assert_eq!(
            cells[0][0].as_str().unwrap().chars().count(),
            SLIDES_TABLE_CELL_CHARS
        );
        assert_eq!(cells[0][1], serde_json::Value::Null);
    }

    /// Comment threads reach the model read-only, cut to the listed threads,
    /// replies and characters, with the full counts beside them.
    #[test]
    fn slides_comments_inspection_lists_threads_with_caps() {
        use crate::glass_slides::{
            SlideComment, SlideCommentFormat, SlideCommentReply, SlideCommentStatus, SlidesAnchor,
        };
        let reply = SlideCommentReply {
            id: "{AAAA0002-0000-4000-8000-000000000000}".into(),
            author: None,
            created: None,
            text: "y".repeat(SLIDES_COMMENT_CHARS + 1),
        };
        let comment = SlideComment {
            id: "{AAAA0001-0000-4000-8000-000000000000}".into(),
            format: SlideCommentFormat::Modern,
            author: Some("Ada Reviewer".into()),
            created: Some("2026-09-28T10:15:30.000".into()),
            text: "x".repeat(SLIDES_COMMENT_CHARS + 1),
            anchor: Some(SlidesAnchor {
                part: "ppt/slides/slide1.xml".into(),
                shape_id: "4".into(),
            }),
            status: Some(SlideCommentStatus::Resolved),
            replies: vec![reply; SLIDES_COMMENT_REPLIES + 1],
        };
        let listed =
            slides_comments_inspection(&vec![comment.clone(); SLIDES_COMMENTS_PER_SLIDE + 1]);
        let listed = listed.as_array().unwrap();
        assert_eq!(listed.len(), SLIDES_COMMENTS_PER_SLIDE);
        let first = &listed[0];
        assert_eq!(first["format"], "modern");
        assert_eq!(first["status"], "resolved");
        assert_eq!(first["anchor"]["shape_id"], "4");
        assert_eq!(
            first["text"].as_str().unwrap().chars().count(),
            SLIDES_COMMENT_CHARS
        );
        assert_eq!(first["textTruncated"], true);
        assert_eq!(first["replyCount"], SLIDES_COMMENT_REPLIES + 1);
        let replies = first["replies"].as_array().unwrap();
        assert_eq!(replies.len(), SLIDES_COMMENT_REPLIES);
        assert_eq!(replies[0]["author"], serde_json::Value::Null);
        assert_eq!(
            replies[0]["text"].as_str().unwrap().chars().count(),
            SLIDES_COMMENT_CHARS
        );
        assert_eq!(replies[0]["textTruncated"], true);
        // Text of exactly the cap is whole, and says so.
        let whole = SlideComment {
            text: "x".repeat(SLIDES_COMMENT_CHARS),
            ..comment
        };
        let listed = slides_comments_inspection(&[whole]);
        assert_eq!(listed[0]["textTruncated"], false);
    }

    #[tokio::test]
    async fn slides_inspection_pages_a_crowded_slide_and_lists_all_its_unmappable_objects() {
        // Slide 2 gains 32 plain boxes, then 70 connectors: the connectors
        // outnumber the unmappable list cap, and the slide needs pages.
        use std::io::Read as _;
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pptx");
        std::fs::write(&report, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let mut slide = String::new();
        zip::ZipArchive::new(std::fs::File::open(&report).unwrap())
            .unwrap()
            .by_name("ppt/slides/slide2.xml")
            .unwrap()
            .read_to_string(&mut slide)
            .unwrap();
        let xfrm = r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="457200"/></a:xfrm>"#;
        let boxes = (100..132).map(|id| format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Box {id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{xfrm}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:sp>"#
        ));
        let connectors = (200..270).map(|id| format!(
            r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="{id}" name="Connector {id}"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr>{xfrm}<a:prstGeom prst="line"><a:avLst/></a:prstGeom></p:spPr></p:cxnSp>"#
        ));
        let objects: String = boxes.chain(connectors).collect();
        let path = dir.path().join("crowded.pptx");
        crate::ooxml::rewrite_zip_with_replacements(
            &report,
            &path,
            [(
                "ppt/slides/slide2.xml".to_string(),
                slide
                    .replace("</p:spTree>", &format!("{objects}</p:spTree>"))
                    .into_bytes(),
            )]
            .into(),
        )
        .unwrap();
        let pages = slides_pages(&path).await;
        let slide = pages
            .iter()
            .flat_map(|page| page["slides"]["slides"].as_array().unwrap())
            .find(|listed| listed["number"] == 2)
            .unwrap();
        assert_eq!(slide["shapeOffset"], 0);
        // Title, table and text box, then the added 102 objects.
        assert_eq!(slide["shapeCount"], 105);
        // The slide does not fit one page: it continues through
        // shapeOffset, every object listed once, in order.
        assert!(pages.len() > 1, "one page held all 105 objects");
        let document =
            crate::glass_slides::SlidesDocument::open(std::fs::read(&path).unwrap()).unwrap();
        let expected: Vec<_> = document.descriptor().slides[1]
            .shapes
            .iter()
            .map(|shape| serde_json::json!(shape.anchor))
            .collect();
        let listed: Vec<_> = pages
            .iter()
            .flat_map(|page| page["slides"]["slides"].as_array().unwrap().clone())
            .filter(|listed| listed["number"] == 2)
            .flat_map(|listed| {
                assert_eq!(listed["shapeCount"], 105);
                listed["shapes"].as_array().unwrap().clone()
            })
            .map(|shape| shape["anchor"].clone())
            .collect();
        assert_eq!(listed, expected);
        let continued = pages
            .iter()
            .find(|page| page["slides"]["shapeOffset"].as_u64() > Some(0))
            .expect("a page continuing slide 2");
        assert_eq!(continued["slides"]["page"], 2);
        assert_eq!(continued["slides"]["slides"][0]["number"], 2);
        // The page that began the slide lists its unmappable objects; a
        // continuation lists only the remaining shapes.
        assert!(continued["slides"]["slides"][0].get("unmappable").is_none());
        assert_eq!(slide["unmappableCount"], 70);
        let unmappable = slide["unmappable"].as_array().unwrap();
        assert_eq!(unmappable.len(), SLIDES_UNMAPPABLE_PER_SLIDE);
        // The first connector is the 36th object.
        assert_eq!(unmappable[0]["name"], "Connector 200");
        assert_eq!(unmappable[0]["kind"], "connector");
        assert_eq!(
            unmappable[0]["anchor"],
            serde_json::json!({"part": "ppt/slides/slide2.xml", "shape_id": "200"})
        );
        assert_eq!(unmappable[63]["name"], "Connector 263");
    }

    /// A chart's data table reaches the model on the chart, cut past
    /// `SLIDES_CHART_CATEGORIES` categories with the full count, and the
    /// shapes drawing it are neither listed nor unmappable.
    #[tokio::test]
    async fn slides_inspection_lists_a_charts_table_with_a_category_cap() {
        use crate::glass_slides::{
            SlideRect, SlidesChartKind, SlidesChartSeries, SlidesChartSpec, SlidesDocument,
            SlidesOperation, SlidesTransaction,
        };
        let count = SLIDES_CHART_CATEGORIES + 6;
        let chart = SlidesChartSpec {
            kind: SlidesChartKind::Line,
            title: Some("Daily revenue".into()),
            categories: (1..=count).map(|day| format!("Day {day}")).collect(),
            series: vec![SlidesChartSeries {
                name: "Revenue".into(),
                values: (0..count).map(|day| day as f64 * 1.5).collect(),
            }],
            number_format: Some("$#,##0.0".into()),
        };
        let source =
            SlidesDocument::open(include_bytes!("../../fixtures/slides/report.pptx").to_vec())
                .unwrap();
        let (charted, receipt) = source
            .apply(&SlidesTransaction {
                base_revision: source.revision().clone(),
                actor: None,
                edits: vec![SlidesOperation::InsertChart {
                    part: "ppt/slides/slide1.xml".into(),
                    rect: SlideRect {
                        x: 60.0,
                        y: 150.0,
                        width: 420.0,
                        height: 230.0,
                        rotation: 0.0,
                    },
                    chart,
                }],
            })
            .unwrap();
        assert!(receipt.verification.passed);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("charted.pptx");
        std::fs::write(&path, charted.source_bytes()).unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = tool.execute(serde_json::json!({"path": path})).await;
        assert!(result.success, "{:?}", result.error);
        let body: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let slide = &body["slides"]["slides"][0];
        let shape = slide["shapes"].as_array().unwrap().last().unwrap();
        assert_eq!(
            (&shape["name"], &shape["kind"]),
            (&"Chart 6".into(), &"chart".into())
        );
        let listed = &shape["chart"];
        assert_eq!(listed["kind"], "line");
        assert_eq!(listed["number_format"], "$#,##0.0");
        assert_eq!(listed["categoryCount"], count);
        assert_eq!(listed["truncated"], true);
        assert_eq!(
            listed["categories"].as_array().unwrap().len(),
            SLIDES_CHART_CATEGORIES
        );
        assert_eq!(listed["categories"][0], "Day 1");
        let values = listed["series"][0]["values"].as_array().unwrap();
        assert_eq!(values.len(), SLIDES_CHART_CATEGORIES);
        assert_eq!(values[3], 4.5);
        assert_eq!(shape["group"], serde_json::Value::Null);
        assert_eq!(slide["unmappableCount"], 0);
    }

    /// A group's members reach the model read-only, nested ones included,
    /// and a retained member is listed as unmappable on the group's anchor.
    #[tokio::test]
    async fn slides_inspection_lists_group_members_and_retained_members_on_the_group() {
        use std::io::Read as _;
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pptx");
        std::fs::write(&report, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let mut slide = String::new();
        zip::ZipArchive::new(std::fs::File::open(&report).unwrap())
            .unwrap()
            .by_name("ppt/slides/slide2.xml")
            .unwrap()
            .read_to_string(&mut slide)
            .unwrap();
        let space = r#"<a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/><a:chOff x="0" y="0"/><a:chExt cx="914400" cy="914400"/>"#;
        let label = r#"<p:sp><p:nvSpPr><p:cNvPr id="42" name="Label"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="228600"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>North</a:t></a:r></a:p></p:txBody></p:sp>"#;
        let connector = r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="44" name="Link"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="0"/></a:xfrm><a:prstGeom prst="line"><a:avLst/></a:prstGeom></p:spPr></p:cxnSp>"#;
        let group = format!(
            r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="40" name="Map"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm>{space}</a:xfrm></p:grpSpPr>{label}<p:grpSp><p:nvGrpSpPr><p:cNvPr id="43" name="Inner"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm>{space}</a:xfrm></p:grpSpPr>{connector}</p:grpSp></p:grpSp>"#
        );
        // A second group, one member past the list, the first member's text
        // past the character cut.
        let long_text = "x".repeat(SLIDES_GROUP_MEMBER_CHARS + 50);
        let crowd_members: String = (0..=SLIDES_GROUP_MEMBERS)
            .map(|index| {
                let text = if index == 0 { long_text.as_str() } else { "y" };
                format!(
                    r#"<p:sp><p:nvSpPr><p:cNvPr id="{}" name="Seat {index}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="228600"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#,
                    100 + index
                )
            })
            .collect();
        let crowd = format!(
            r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="99" name="Crowd"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm>{space}</a:xfrm></p:grpSpPr>{crowd_members}</p:grpSp>"#
        );
        let path = dir.path().join("grouped.pptx");
        crate::ooxml::rewrite_zip_with_replacements(
            &report,
            &path,
            [(
                "ppt/slides/slide2.xml".to_string(),
                slide
                    .replace("</p:spTree>", &format!("{group}{crowd}</p:spTree>"))
                    .into_bytes(),
            )]
            .into(),
        )
        .unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = tool.execute(serde_json::json!({"path": path})).await;
        assert!(result.success, "{:?}", result.error);
        let body: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let slide = &body["slides"]["slides"][1];
        let map = &slide["shapes"][3];
        assert_eq!(
            (&map["name"], &map["kind"]),
            (&"Map".into(), &"group".into())
        );
        assert_eq!(map["group"]["memberCount"], 3);
        assert_eq!(map["group"]["truncated"], false);
        let members = map["group"]["members"].as_array().unwrap();
        let listed: Vec<_> = members
            .iter()
            .map(|member| {
                (
                    member["name"].as_str().unwrap(),
                    member["kind"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("Label", "text"),
                ("Inner", "group"),
                ("Link", "retained_opaque")
            ]
        );
        assert_eq!(members[0]["text"], "North");
        assert_eq!(slide["unmappableCount"], 1);
        assert_eq!(
            slide["unmappable"][0],
            serde_json::json!({
                "anchor": {"part": "ppt/slides/slide2.xml", "shape_id": "40"},
                "kind": "connector", "name": "Link", "group": "Map",
                "rect": {"x": 0.0, "y": 0.0, "width": 72.0, "height": 0.0, "rotation": 0.0},
            })
        );
        assert_eq!(slide["shapes"][0]["group"], serde_json::Value::Null);
        // Past the list, the count still says how many there are.
        let crowd = &slide["shapes"][4]["group"];
        assert_eq!(crowd["memberCount"], SLIDES_GROUP_MEMBERS + 1);
        assert_eq!(crowd["truncated"], true);
        let seats = crowd["members"].as_array().unwrap();
        assert_eq!(seats.len(), SLIDES_GROUP_MEMBERS);
        assert_eq!(
            seats.last().unwrap()["name"],
            format!("Seat {}", SLIDES_GROUP_MEMBERS - 1)
        );
        assert_eq!(
            seats[0]["text"],
            long_text[..SLIDES_GROUP_MEMBER_CHARS].to_owned()
        );
    }

    #[test]
    fn document_results_preserve_the_extracted_snapshot_and_type() {
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = ToolResult::ok(serde_json::json!({
            "path": "/tmp/quarterly-report.pdf",
            "sourceType": "pdf",
            "charCount": 71,
            "truncated": false,
            "text": "The introduction is generic. Operating income was $42 million in Q2."
        }));

        let evidence = tool.evidence_from_result(
            &serde_json::json!({ "focus": "Q2 operating income" }),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].source_type, "document");
        assert_eq!(evidence[0].metadata["documentType"], "pdf");
        assert!(evidence[0].passage_text.contains("introduction is generic"));
        assert!(evidence[0].excerpt.contains("$42 million"));
    }

    #[test]
    fn slides_evidence_uses_matching_object_and_never_guesses_a_missing_anchor() {
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = ToolResult::ok(serde_json::json!({
            "path": "/tmp/report.pptx", "sourceType": "slides", "text": "Revenue increased to $42 million.",
            "slides": { "slides": [{ "number": 2, "shapes": [
                {"anchor": {"part": "ppt/slides/slide2.xml", "shape_id": "4"}, "text": "Revenue increased to $42 million."}
            ]}]}
        }));
        let evidence =
            tool.evidence_from_result(&serde_json::json!({"focus":"Revenue increased"}), &result);
        assert_eq!(evidence[0].anchor_kind.as_deref(), Some("slides"));
        assert_eq!(evidence[0].anchor_label.as_deref(), Some("Slide 2 object"));
        assert_eq!(evidence[0].metadata["shapeId"], "4");
        assert_eq!(
            evidence[0].metadata["documentPart"],
            "ppt/slides/slide2.xml"
        );
        let mut record = evidence[0].clone();
        record.anchor_kind = None;
        record.excerpt = "Absent text".into();
        apply_slides_anchor(
            &mut record,
            Some(&serde_json::json!({"slides": [{"shapes": []}]})),
            Some("Absent"),
        );
        assert!(record.anchor_kind.is_none());
    }

    #[test]
    fn docx_document_results_publish_stable_structural_evidence() {
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = ToolResult::ok(serde_json::json!({
            "path": "/tmp/quarterly-report.docx",
            "sourceType": "doc",
            "charCount": 70,
            "truncated": false,
            "text": "Introductory language.\n\nCash generation remained strong in the quarter.",
            "docx": {
                "anchors": [{
                    "anchor": {
                        "kind": "docx",
                        "part": "word/document.xml",
                        "paragraph_id": "AAAA0003",
                        "run_start": 0,
                        "run_end": 1,
                        "bookmark": "cash-flow"
                    },
                    "text": "Cash generation remained strong in the quarter."
                }]
            }
        }));

        let evidence = tool.evidence_from_result(
            &serde_json::json!({ "focus": "Cash generation remained strong" }),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].anchor_kind.as_deref(), Some("docx"));
        assert_eq!(evidence[0].metadata["documentPart"], "word/document.xml");
        assert_eq!(evidence[0].metadata["paragraphId"], "AAAA0003");
        assert_eq!(evidence[0].metadata["runStart"], 0);
        assert_eq!(evidence[0].metadata["runEnd"], 1);
        assert_eq!(evidence[0].metadata["bookmark"], "cash-flow");
    }
    /// Every page of a slides inspection of `path`, following `nextPage` and
    /// `nextShapeOffset` with the first page's revision. Each page's `slides`
    /// object keeps within the page budget unless it lists a single object,
    /// and reaches the model whole through the history projection.
    async fn slides_pages(path: &std::path::Path) -> Vec<serde_json::Value> {
        use crate::agent::result_projection::{needs_projection, project};
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let mut pages = Vec::new();
        let mut request = serde_json::json!({"path": path});
        loop {
            let result = tool.execute(request).await;
            assert!(result.success, "{:?}", result.error);
            let output = result.output.as_deref().unwrap();
            let body: serde_json::Value = serde_json::from_str(output).unwrap();
            let slides = &body["slides"];
            let objects: usize = slides["slides"]
                .as_array()
                .unwrap()
                .iter()
                .map(|slide| slide["shapes"].as_array().unwrap().len().max(1))
                .sum();
            assert!(
                compact_len(slides) <= SLIDES_PAGE_BUDGET_BYTES || objects == 1,
                "page {} is {} bytes",
                slides["page"],
                compact_len(slides)
            );
            let seen = if needs_projection(output) {
                let projected: serde_json::Value =
                    serde_json::from_str(&project(output, Some("handle"))).unwrap();
                projected["preview"]["slides"].clone()
            } else {
                slides.clone()
            };
            assert_eq!(&seen, slides, "the projection cut page {}", slides["page"]);
            let next = serde_json::json!({
                "path": path, "page": slides["nextPage"],
                "shapeOffset": slides["nextShapeOffset"], "revision": slides["revision"],
            });
            let complete = slides["complete"] == true;
            pages.push(body);
            if complete {
                assert!(next["page"].is_null() && next["shapeOffset"].is_null());
                return pages;
            }
            assert!(pages.len() < 200, "paging stopped advancing");
            request = next;
        }
    }

    /// A 70-slide deck, past `create`'s 32: slides titled `Title 01` to
    /// `Title 32`, then 38 copies of slide 1 after slide 32.
    fn seventy_slide_deck() -> crate::glass_slides::SlidesDocument {
        use crate::glass_slides::{
            SlidesCreateSlide, SlidesDocument, SlidesOperation, SlidesTransaction,
        };
        let slides: Vec<_> = (1..=32)
            .map(|number| SlidesCreateSlide {
                title: format!("Title {number:02}"),
                bullets: vec![format!("Point {number:02}")],
                notes: Vec::new(),
            })
            .collect();
        let created = SlidesDocument::create(&slides).unwrap();
        let edits = (0..38)
            .map(|_| SlidesOperation::DuplicateSlide {
                part: "ppt/slides/slide1.xml".into(),
                after: Some("ppt/slides/slide32.xml".into()),
            })
            .collect();
        let (deck, _) = created
            .apply(&SlidesTransaction {
                base_revision: created.revision().clone(),
                actor: None,
                edits,
            })
            .unwrap();
        assert_eq!(deck.descriptor().slides.len(), 70);
        deck
    }

    #[tokio::test]
    async fn slides_inspection_lists_a_seventy_slide_deck_across_pages() {
        let deck = seventy_slide_deck();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seventy.pptx");
        std::fs::write(&path, deck.source_bytes()).unwrap();
        let pages = slides_pages(&path).await;
        assert!(pages.len() > 1, "one page held all 70 slides");
        // Every slide once, in order, with every one of its shapes.
        let listed: Vec<_> = pages
            .iter()
            .flat_map(|page| page["slides"]["slides"].as_array().unwrap().clone())
            .collect();
        let descriptor = deck.descriptor();
        assert_eq!(listed.len(), 70);
        for (index, (listed, slide)) in listed.iter().zip(&descriptor.slides).enumerate() {
            assert_eq!(listed["number"], index + 1);
            assert_eq!(listed["part"], slide.part);
            let anchors: Vec<_> = listed["shapes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|shape| shape["anchor"].clone())
                .collect();
            let expected: Vec<_> = slide
                .shapes
                .iter()
                .map(|shape| serde_json::json!(shape.anchor))
                .collect();
            assert_eq!(anchors, expected, "slide {}", index + 1);
        }
        // Only the last page is complete; only the first has deck fields.
        let (last, earlier) = pages.split_last().unwrap();
        assert_eq!(last["slides"]["complete"], true);
        assert!(earlier
            .iter()
            .all(|page| page["slides"]["complete"] == false));
        assert_eq!(pages[0]["slides"]["layouts"].as_array().unwrap().len(), 11);
        assert!(pages[1]["slides"].get("layouts").is_none());
        assert!(pages[1]["slides"].get("assertions").is_none());
        assert!(pages
            .iter()
            .all(|page| page["slides"]["revision"] == pages[0]["slides"]["revision"]));
    }

    /// A continuation is bound to the revision its first page read, and
    /// cursors past the deck are refused rather than read as empty pages.
    #[tokio::test]
    async fn slides_inspection_refuses_unbound_stale_and_out_of_range_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        std::fs::write(&path, bytes).unwrap();
        let revision = crate::glass_slides::SlidesRevision::of(bytes);
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let refusal = |request: serde_json::Value| {
            let tool = &tool;
            async move {
                let result = tool.execute(request).await;
                assert!(!result.success, "{:?}", result.output);
                result.error.unwrap()
            }
        };
        let unbound = refusal(serde_json::json!({"path": path, "page": 2})).await;
        assert!(unbound.contains("needs 'revision'"), "{unbound}");
        let offset = refusal(serde_json::json!({"path": path, "shapeOffset": 1})).await;
        assert!(offset.contains("needs 'revision'"), "{offset}");
        let stale = crate::glass_slides::SlidesRevision::of(b"an earlier deck");
        let changed =
            refusal(serde_json::json!({"path": path, "page": 2, "revision": stale})).await;
        assert!(changed.contains("deck changed"), "{changed}");
        let past =
            refusal(serde_json::json!({"path": path, "page": 3, "revision": revision})).await;
        assert!(past.contains("past the deck's 2 slides"), "{past}");
        let shapes =
            refusal(serde_json::json!({"path": path, "shapeOffset": 99, "revision": revision}))
                .await;
        assert!(shapes.contains("past slide 1's"), "{shapes}");
        let zero = refusal(serde_json::json!({"path": path, "page": 0})).await;
        assert!(zero.contains("1-based"), "{zero}");
        // The bound revision reads the page.
        let bound = tool
            .execute(serde_json::json!({"path": path, "page": 2, "revision": revision}))
            .await;
        assert!(bound.success, "{:?}", bound.error);
        let body: serde_json::Value =
            serde_json::from_str(bound.output.as_deref().unwrap()).unwrap();
        assert_eq!(body["slides"]["slides"][0]["number"], 2);
    }

    #[tokio::test]
    async fn slides_inspection_lists_every_layout_with_its_placeholder_slots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        std::fs::write(&path, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let result = tool.execute(serde_json::json!({"path": path})).await;
        assert!(result.success, "{:?}", result.error);
        let body: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let layouts = body["slides"]["layouts"].as_array().unwrap();
        assert_eq!(layouts.len(), 11);
        let title_only = layouts
            .iter()
            .find(|layout| layout["part"] == "ppt/slideLayouts/slideLayout6.xml")
            .unwrap();
        assert_eq!(title_only["name"], "Title Only");
        assert_eq!(
            title_only["placeholders"],
            serde_json::json!(["title:0", "dt:10", "ftr:11", "sldNum:12"])
        );
        // Each slide's layout_part is one of them.
        for slide in body["slides"]["slides"].as_array().unwrap() {
            assert!(layouts
                .iter()
                .any(|layout| layout["part"] == slide["layout_part"]));
        }
    }

    /// A cited passage on a page that starts past slide 1 is labelled with
    /// the slide's own number, not its place in that page's listing.
    #[tokio::test]
    async fn slides_evidence_labels_a_later_pages_slide_by_its_number() {
        let deck = seventy_slide_deck();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seventy.pptx");
        std::fs::write(&path, deck.source_bytes()).unwrap();
        let tool = DocumentReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let input = serde_json::json!({
            "path": path, "page": 5, "revision": deck.revision(), "focus": "Title 05",
        });
        let result = tool.execute(input.clone()).await;
        assert!(result.success, "{:?}", result.error);
        let evidence = tool.evidence_from_result(&input, &result);
        assert_eq!(evidence[0].anchor_label.as_deref(), Some("Slide 5 object"));
        assert_eq!(
            evidence[0].metadata["documentPart"],
            "ppt/slides/slide5.xml"
        );
    }
}
