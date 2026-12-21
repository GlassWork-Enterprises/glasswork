//! The `docx_edit` facade: one tool that EDITS an existing document into a
//! versioned copy or CREATES a new styled one, both through GlassDocx.
//!
//! The host's job is small and stays here: resolve paths, check the
//! sandbox, choose the `_vNN` destination, read and write bytes atomically,
//! supply the clock. Everything about the document — parsing, the
//! find/replace patches, typed operations, tracked changes, comments, the
//! surgical save and its verification — is one `DocxTransaction` applied by
//! the core, and the receipt it returns is the tool result. Nothing in this
//! file reports a check it did not compute.

use super::office_support::{
    non_empty_string, normalize_fields, parse_replacements, read_lenient_bool, FieldAliases,
    OfficeToolContext, COMMENT_FIELD_ALIASES, DOCX_FIELD_ALIASES,
};
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::glass_docx::{
    DocxAnchor, DocxCreateSpec, DocxDocument, DocxNewParagraph, DocxOperation, DocxPartKind,
    DocxRevision, DocxTransaction, BUILT_IN_STYLES,
};
use crate::ooxml::{RunReplacement as TextReplacement, RunReplacementEngine};
use crate::security::sandbox::{FileOperation, FileSandbox};
use crate::storage::artifact_versions::{next_available_versioned_path, refuse_source_overwrite};
use async_trait::async_trait;
use parking_lot::Mutex;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;

pub struct DocxEditTool {
    context: OfficeToolContext,
}

impl DocxEditTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            context: OfficeToolContext::new(sandbox, cwd),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DocxComment {
    pub(crate) text: String,
    pub(crate) author: Option<String>,
    /// Text of the paragraph to anchor to; the first body paragraph when
    /// absent.
    pub(crate) find: Option<String>,
}

#[async_trait]
impl Tool for DocxEditTool {
    fn name(&self) -> &str {
        "docx_edit"
    }

    fn description(&self) -> &str {
        "The editor for .docx/.docm files. Two jobs, one tool. EDIT an existing document: give \
         'path' and the changes — 'replacements' (exact find/replace, matching across split \
         formatting runs, every occurrence unless 'occurrence' targets one), typed 'edits' \
         addressed by the anchors inspect returns — whole paragraphs, or a run range within \
         one (set_paragraph_text, insert_paragraph with a style, insert_table, delete_paragraph, \
         add_comment), REVIEW of existing tracked changes (accept_changes / reject_changes \
         with scope null for the whole document or a paragraph anchor, and by_author to \
         resolve one reviewer's changes), 'appendParagraphs', \
         'comments', optional 'trackChanges' and 'author'; the output is a versioned _vNN \
         sibling and the source is never rewritten. CREATE a new document: give 'outputPath' \
         with no 'path', plus 'title' and 'paragraphs' (strings, or {text, style} with Title, \
         Subtitle, Heading1-3, ListBullet, ListNumber, Quote, Normal) — a real styled Word \
         document, not a plain text dump. Every write is one all-or-nothing transaction: only \
         the parts an edit touched are rewritten, every other part is copied byte for byte, and \
         the saved file is reopened and checked, and a receipt comes back only when every \
         check passed; read the receipt's steps[].warnings, preservation and changes before \
         describing the result. Reads go through inspect."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Source DOCX/DOCM to edit. Omit to create a new document at outputPath." },
                "outputPath": { "type": "string", "description": "Output DOCX. Required when creating; defaults to the next _vNN sibling of path when editing." },
                "title": { "type": "string", "description": "Create only: the document title (a Title-styled first paragraph and the core title)." },
                "paragraphs": {
                    "type": "array",
                    "items": { "anyOf": [ { "type": "string" }, { "type": "object", "properties": { "text": { "type": "string" }, "style": { "type": "string" } }, "required": ["text"] } ] },
                    "description": "Create only: body paragraphs in order. A string is Normal; {text, style} names one of Title, Subtitle, Heading1, Heading2, Heading3, ListBullet, ListNumber, Quote, Normal."
                },
                "replacements": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "find": { "type": "string" },
                            "replace": { "type": "string" },
                            "occurrence": { "type": "integer", "minimum": 1, "description": "1-based match index counted in the order inspect returns the text (comments precede the body; footnote/endnote matches count but cannot be edited); replace only that match. Omit to replace every occurrence." }
                        },
                        "required": ["find", "replace"]
                    },
                    "description": "Edit only: exact text replacements. Short, unique find strings keep formatting; matching works across split runs."
                },
                "edits": {
                    "type": "array",
                    "items": { "type": "object" },
                    "description": "Typed operations applied in order after replacements or after creating the initial document, each tagged by 'op': {op:'set_paragraph_text', anchor, text} | {op:'insert_paragraph', after?: anchor, text, style?} (after omitted = end of body; style must exist in the document) | {op:'insert_table', after?: anchor, table:{rows:string[][], header_rows?:number, column_widths_twips?:number[]}} (native rectangular table, 1–2000 rows, 1–63 columns, at most 20000 cells; after omitted appends, otherwise a top-level body paragraph; with trackChanges every row and cell is an insertion; repeat leading header_rows on each page) | {op:'delete_paragraph', anchor} | {op:'replace_text_range', anchor, start:number, end:number, expected_text:string, text:string} | {op:'add_comment_text_range', anchor, start:number, end:number, expected_text:string, text:string} (exact nonempty half-open Unicode scalar positions in the paragraph runs' concatenated text, not UTF-8 bytes or UTF-16 units; requires baseRevision, paragraph_id, and exact expected_text; omit anchor run_start/run_end; safe boundary runs split while formatting/outside content survive; fields/media/existing revisions and cross-container selections refuse) | {op:'reply_comment', parent_id:string, text:string} (reply to an inspected comment thread) | {op:'set_comment_resolved', comment_id:string, resolved:boolean} (resolve or reopen the complete thread) | {op:'add_comment', anchor, text} | {op:'delete_comment', comment_id:string} (exact id from inspect's docx.comments; removes that comment and all linked range/reference marks; native thread leaves are supported, parents with replies or unsupported metadata refuse without saving) | {op:'resolve_change', identity:{revision:{byte_size:number,content_hash:string},part:string,members:[{start:number,id:string|null,kind:string}]}, action:'accept'|'reject'} (copy the complete identity from inspect's docx.tracked_changes; requires baseRevision; targets one exact revision or grouped move, including structural and nested changes, and refuses any unselected collateral, except that rejecting a tracked note's reference also removes the note's own text inserted by that author; resolve before other edits to the same part) | {op:'accept_changes', scope: anchor|null, by_author: string|null} | {op:'reject_changes', scope: anchor|null, by_author: string|null}. accept_changes/reject_changes resolve EXISTING tracked changes: scope null = every part of the document (body, headers, footers, notes, comment text), a paragraph anchor = that paragraph only (a run range is refused); by_author null = every author, otherwise the exact w:author as inspect's runs[].change.author shows it. A deletion whose content holds a comment reference, a numbering change on reject, a cell insertion/merge on reject, a cell deletion on accept, a partly-selected move, and a paragraph-mark merge under paragraph scope are refused by name — nothing is written and the error lists every refusal. Read receipt.steps[].changes: resolved counts by kind, remaining (read back after the step), removed_with_content (changes the filter skipped that went with dropped content), merged_paragraphs, removed_rows; a review that matches nothing writes no file and the error lists the authors present. inspect's docx.anchors[].markChange shows a tracked paragraph mark (only a whole-document review merges it). An anchor is {kind:'docx', part, paragraph_id, text, run_start?, run_end?} exactly as inspect's docx.anchors[].anchor carries it. Adding run_start/run_end (a half-open range into that paragraph's docx.anchors[].runs — take the indices from inspect, never count them from prose) narrows set_paragraph_text to those runs, leaving the rest of the paragraph and its formatting in place, and narrows add_comment to wrap exactly those runs; docx.links[].anchor is already such a range and is usable as-is. delete_paragraph and insert_paragraph take whole-paragraph anchors and refuse a range; an untracked delete_paragraph takes a footnoted paragraph's note with it and refuses one anchoring a comment, a tracked one keeps reference runs outside the deletion. set_paragraph_text refuses by name a range inside an existing tracked change, a field or a content control, across a hyperlink boundary, or on a run holding a page break or symbol; add_comment may wrap runs inside an insertion or deletion. When the reopened file fails a check nothing is written and the error names the check. Paragraph ids are content-derived, so after a run-level edit take the paragraph's next anchor from receipt.steps[].anchor; a later edit may address a paragraph an earlier edit inserted by its text."
                },
                "appendParagraphs": {
                    "type": "array",
                    "items": { "anyOf": [ { "type": "string" }, { "type": "object", "properties": { "text": { "type": "string" }, "style": { "type": "string" } }, "required": ["text"] } ] },
                    "description": "Edit only: paragraphs added at the end of the body; a string is Normal, {text, style} names a style the document defines."
                },
                "trackChanges": { "type": "boolean", "description": "Edit only: record replacements, edits and appended paragraphs as Word tracked changes by 'author' instead of applying them silently." },
                "author": { "type": "string", "description": "Name recorded on tracked changes and comments (and as creator when creating). Defaults to GlassWork." },
                "baseRevision": { "type": "object", "properties": { "byte_size": { "type": "integer" }, "content_hash": { "type": "string" } }, "description": "Edit only: the revision inspect reported (docx.revision). The edit is refused if the file changed since, so a stale plan never lands on a moved document." },
                "comments": {
                    "type": "array",
                    "items": { "anyOf": [ { "type": "string" }, { "type": "object", "properties": { "text": { "type": "string" }, "author": { "type": "string" }, "find": { "type": "string", "description": "Text of the paragraph to attach the comment to; the first body paragraph when omitted." } }, "required": ["text"] } ] },
                    "description": "Comments to attach, each to the first paragraph containing its 'find' text."
                }
            }
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        let mut intent =
            ToolIntent::new(ToolCategory::Write).touching_arg(input, "path", FileOperation::Read);
        let declared_output = input
            .get("outputPath")
            .or_else(|| input.get("output_path"))
            .and_then(|value| value.as_str());
        match declared_output {
            Some(output) => intent = intent.touching(output, FileOperation::Write),
            None => {
                // No explicit output: the edit lands on a versioned sibling
                // of the source, so declare the source as a write too.
                intent = intent.touching_arg(input, "path", FileOperation::Write);
            }
        }
        intent
    }

    fn side_effects(&self) -> &str {
        "Writes a DOCX file, defaulting to a versioned sibling for edits; never rewrites the source."
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing or invalid parameters",
            markers: &["Missing '", "example call:", "Example call:"],
            recovery_hint: "Call docx_edit with an object like {\"path\":\"report.docx\",\"replacements\":[{\"find\":\"Q1 2025\",\"replace\":\"Q2 2025\"}]} to edit, or {\"outputPath\":\"report.docx\",\"title\":\"Q2 Report\",\"paragraphs\":[{\"text\":\"Summary\",\"style\":\"Heading1\"},\"Revenue grew 12%.\"]} to create.",
            preserve_original: true,
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let parsed = match parse_docx_edit_input(&input) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let source = parsed
            .path
            .as_deref()
            .map(|value| self.context.resolve(value));
        let output = match (parsed.output_path.as_deref(), source.as_ref()) {
            (Some(path), _) => self.context.resolve(path),
            (None, Some(source)) => next_available_versioned_path(source),
            // parse_docx_edit_input guarantees 'path' or 'outputPath'.
            (None, None) => {
                return ToolResult::error(docx_teach(&[
                    "Missing 'outputPath' for new DOCX creation".to_string(),
                ]))
            }
        };
        if let Some(source) = source.as_deref() {
            if let Err(error) = self.context.check(source, FileOperation::Read) {
                return ToolResult::error(error);
            }
        }
        if let Err(error) = self.context.check(&output, FileOperation::Write) {
            return ToolResult::error(error);
        }

        let result = match source.as_deref() {
            Some(source) => tokio::task::spawn_blocking({
                let source = source.to_path_buf();
                let output = output.clone();
                move || edit_docx_request(&source, &output, &parsed)
            })
            .await
            .unwrap_or_else(|error| Err(format!("docx_edit worker failed: {error}"))),
            None => create_docx_request(&output, &parsed),
        };
        match result {
            Ok(value) => ToolResult::ok(value),
            Err(error) => ToolResult::error(error),
        }
    }
}

pub(crate) const DOCX_EDIT_EXAMPLE: &str =
    r#"{"path":"report.docx","replacements":[{"find":"Q1 2025","replace":"Q2 2025"}]}"#;
pub(crate) const DOCX_CREATE_EXAMPLE: &str = r#"{"outputPath":"report.docx","title":"Q2 Report","paragraphs":[{"text":"Summary","style":"Heading1"},"Revenue grew 12%."]}"#;

fn docx_teach(problems: &[String]) -> String {
    format!(
        "{}. Valid example call: {DOCX_EDIT_EXAMPLE} (edit; 'outputPath' defaults to a \
         versioned _vNN sibling) or {DOCX_CREATE_EXAMPLE} (create)",
        problems.join("; ")
    )
}

/// Validated input for one docx_edit call.
#[derive(Debug)]
pub(crate) struct DocxEditInput {
    pub(crate) path: Option<String>,
    pub(crate) output_path: Option<String>,
    pub(crate) title: String,
    pub(crate) paragraphs: Vec<DocxNewParagraph>,
    pub(crate) replacements: Vec<TextReplacement>,
    pub(crate) edits: Vec<DocxOperation>,
    pub(crate) append_paragraphs: Vec<DocxNewParagraph>,
    pub(crate) comments: Vec<DocxComment>,
    pub(crate) track_changes: bool,
    pub(crate) author: Option<String>,
    pub(crate) base_revision: Option<DocxRevision>,
}

/// Pure input validation for docx_edit. Folds aliases onto canonical
/// fields, reports EVERY problem at once (a model should not discover
/// missing fields one retry at a time), and shows worked example calls.
/// `pub(crate)` so the loop's circuit-breaker tests can exercise the real
/// error text.
pub(crate) fn parse_docx_edit_input(input: &serde_json::Value) -> Result<DocxEditInput, String> {
    let mut input = input.clone();
    normalize_fields(&mut input, DOCX_FIELD_ALIASES);
    let mut problems = Vec::new();
    let path = non_empty_string(&input, "path");
    let output_path = non_empty_string(&input, "outputPath");
    if path.is_none() && output_path.is_none() {
        problems.push(
            "Missing 'path' (source DOCX to edit) or 'outputPath' (destination for a new DOCX)"
                .to_string(),
        );
    }
    let replacements = parse_replacements(&input, &mut problems);
    let track_changes = read_lenient_bool(&input, "trackChanges").unwrap_or(false);
    // Tracked-change markup rewrites whole `w:t` nodes and cannot count
    // matches the way occurrence targeting promises; refusing the
    // combination is honest, silently degrading is not.
    if track_changes
        && replacements
            .iter()
            .any(|replacement| replacement.occurrence.is_some())
    {
        problems.push(
            "'occurrence' targeting is not supported with 'trackChanges'; drop one of the two"
                .to_string(),
        );
    }
    let comments = parse_docx_comments(&input, &mut problems);
    let paragraphs = parse_paragraph_list(input.get("paragraphs"), "paragraphs", &mut problems);
    let append_paragraphs = parse_paragraph_list(
        input.get("appendParagraphs"),
        "appendParagraphs",
        &mut problems,
    );
    if let Some(edits) = input.get_mut("edits") {
        normalize_edit_anchors(edits);
    }
    let edits = match input.get("edits") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(value) => match serde_json::from_value::<Vec<DocxOperation>>(value.clone()) {
            Ok(edits) => edits,
            Err(error) => {
                problems.push(format!(
                    "Invalid 'edits' (each item is {{op: set_paragraph_text | insert_paragraph | \
                     insert_table | delete_paragraph | add_comment | accept_changes | reject_changes, ...}}): \
                     {error}"
                ));
                Vec::new()
            }
        },
    };
    let base_revision = match input.get("baseRevision") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => match serde_json::from_value::<DocxRevision>(value.clone()) {
            Ok(revision) => Some(revision),
            Err(error) => {
                problems.push(format!(
                    "Invalid 'baseRevision' (expected {{byte_size, content_hash}} from inspect): \
                     {error}"
                ));
                None
            }
        },
    };
    // Edits ignore 'paragraphs' (it only seeds new documents); silently
    // dropping the content would report success without writing it.
    if path.is_some() && !paragraphs.is_empty() {
        problems.push(
            "'paragraphs' only applies when creating a new DOCX (no 'path'); use \
             'appendParagraphs' to add paragraphs to an existing document"
                .to_string(),
        );
    }
    if path.is_none() {
        for (field, present) in [
            ("replacements", !replacements.is_empty()),
            ("appendParagraphs", !append_paragraphs.is_empty()),
            ("comments", !comments.is_empty()),
            ("baseRevision", base_revision.is_some()),
        ] {
            if present {
                problems.push(format!(
                    "'{field}' edits an existing document and needs 'path'; a new document takes \
                     'title', 'paragraphs', and typed 'edits'"
                ));
            }
        }
        for paragraph in &paragraphs {
            if let Some(style) = paragraph.style.as_deref() {
                if !BUILT_IN_STYLES.contains(&style) {
                    problems.push(format!(
                        "Unknown style {style:?} in 'paragraphs'; a new document offers {}",
                        BUILT_IN_STYLES.join(", ")
                    ));
                }
            }
        }
    }
    let author = non_empty_string(&input, "author")
        .or_else(|| comments.iter().find_map(|comment| comment.author.clone()));
    if let Some(author) = author.as_deref() {
        if comments
            .iter()
            .filter_map(|comment| comment.author.as_deref())
            .any(|comment_author| comment_author != author)
        {
            problems.push(
                "comments name different authors; docx_edit records one author per call — pass \
                 'author' at the top level and split calls to attribute comments separately"
                    .to_string(),
            );
        }
    }
    if !problems.is_empty() {
        return Err(docx_teach(&problems));
    }
    Ok(DocxEditInput {
        path,
        output_path,
        title: non_empty_string(&input, "title").unwrap_or_else(|| "Document".to_string()),
        paragraphs,
        replacements,
        edits,
        append_paragraphs,
        comments,
        track_changes,
        author,
        base_revision,
    })
}

/// Anchor keys as a model copies them from inspect's camelCase neighbours
/// (`runStart`, `paragraphId`); the core's wire is snake_case and refuses
/// unknown fields, so the fold happens here. `normalize_fields` is
/// shallow on purpose — this walks into each edit's `anchor` and `after`.
const ANCHOR_FIELD_ALIASES: FieldAliases = &[
    ("paragraph_id", &["paragraphId"]),
    ("run_start", &["runStart"]),
    ("run_end", &["runEnd"]),
];
const REVIEW_FIELD_ALIASES: FieldAliases = &[("by_author", &["byAuthor"])];

fn normalize_edit_anchors(edits: &mut serde_json::Value) {
    let Some(items) = edits.as_array_mut() else {
        return;
    };
    for item in items {
        for key in ["anchor", "after", "scope"] {
            if let Some(anchor) = item.get_mut(key) {
                normalize_fields(anchor, ANCHOR_FIELD_ALIASES);
            }
        }
        let is_review = item
            .get("op")
            .and_then(|op| op.as_str())
            .is_some_and(|op| op == "accept_changes" || op == "reject_changes");
        if is_review {
            normalize_fields(item, REVIEW_FIELD_ALIASES);
        }
    }
}

/// `["text", {"text": "...", "style": "Heading1"}]` → paragraphs.
fn parse_paragraph_list(
    value: Option<&serde_json::Value>,
    field: &str,
    problems: &mut Vec<String>,
) -> Vec<DocxNewParagraph> {
    let Some(value) = value else {
        return Vec::new();
    };
    if value.is_null() {
        return Vec::new();
    }
    // A bare string is one paragraph per non-empty line — the shape a
    // model reaches for when it folds 'content' onto the field.
    if let Some(text) = value.as_str() {
        return text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| DocxNewParagraph {
                text: line.to_string(),
                style: None,
            })
            .collect();
    }
    let Some(items) = value.as_array() else {
        problems.push(format!(
            "Invalid '{field}' (must be an array of strings or {{\"text\",\"style\"?}} objects)"
        ));
        return Vec::new();
    };
    let mut paragraphs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        if let Some(text) = item.as_str() {
            paragraphs.push(DocxNewParagraph {
                text: text.to_string(),
                style: None,
            });
            continue;
        }
        match item.get("text").and_then(|value| value.as_str()) {
            Some(text) => paragraphs.push(DocxNewParagraph {
                text: text.to_string(),
                style: item
                    .get("style")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|style| !style.is_empty())
                    .map(str::to_string),
            }),
            None => problems.push(format!("{field}[{index}] must be a string or carry 'text'")),
        }
    }
    paragraphs
}

fn parse_docx_comments(input: &serde_json::Value, problems: &mut Vec<String>) -> Vec<DocxComment> {
    let Some(value) = input.get("comments") else {
        return Vec::new();
    };
    if value.is_null() {
        return Vec::new();
    }
    let Some(items) = value.as_array() else {
        problems.push(
            "Invalid 'comments' (must be an array of {\"text\",\"author\"?,\"find\"?} objects)"
                .to_string(),
        );
        return Vec::new();
    };
    let mut comments = Vec::new();
    for (index, item) in items.iter().enumerate() {
        // A bare string is unambiguous: the comment text itself.
        if let Some(text) = item.as_str().map(str::trim).filter(|text| !text.is_empty()) {
            comments.push(DocxComment {
                text: text.to_string(),
                author: None,
                find: None,
            });
            continue;
        }
        let mut item = item.clone();
        normalize_fields(&mut item, COMMENT_FIELD_ALIASES);
        match item
            .get("text")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            Some(text) => comments.push(DocxComment {
                text: text.to_string(),
                author: item
                    .get("author")
                    .and_then(|value| value.as_str())
                    .map(str::to_string),
                find: item
                    .get("find")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|find| !find.is_empty())
                    .map(str::to_string),
            }),
            None => problems.push(format!("comments[{index}] is missing non-empty 'text'")),
        }
    }
    comments
}

fn create_docx_request(output: &Path, input: &DocxEditInput) -> Result<serde_json::Value, String> {
    let spec = DocxCreateSpec {
        title: Some(input.title.clone()),
        creator: Some(
            input
                .author
                .clone()
                .unwrap_or_else(|| "GlassWork".to_string()),
        ),
        created: Some(crate::utils::now_iso()),
        paragraphs: input.paragraphs.clone(),
        ..Default::default()
    };
    let initial = DocxDocument::create(&spec)?;
    let (document, receipt) = if input.edits.is_empty() {
        (initial, None)
    } else {
        let (document, receipt) = initial.apply(&DocxTransaction {
            base_revision: Some(initial.revision().clone()),
            track_changes: input.track_changes,
            author: input.author.clone(),
            date: Some(crate::utils::now_iso()),
            edits: input.edits.clone(),
        })?;
        if !receipt.verification.passed {
            return Err(format!(
                "The new document failed verification: {}",
                receipt.verification.checks_failed.join("; ")
            ));
        }
        (document, Some(receipt))
    };
    crate::utils::write_file_atomically(output, document.source_bytes())?;
    // The reopen is the verification: `create` already parsed the bytes it
    // built through the reader, and the structure below comes from that.
    let descriptor = document.descriptor();
    let mut styles_used = descriptor
        .paragraphs
        .iter()
        .map(|paragraph| {
            paragraph
                .style_id
                .clone()
                .unwrap_or_else(|| "Normal".to_string())
        })
        .collect::<Vec<_>>();
    styles_used.sort();
    styles_used.dedup();
    Ok(serde_json::json!({
        "path": output.to_string_lossy(),
        "format": descriptor.format,
        "paragraphsWritten": descriptor.structure.paragraph_count,
        "receipt": receipt,
        "stylesUsed": styles_used,
        "revision": document.revision(),
        "verification": {
            "reopened": true,
            "structure": descriptor.structure,
            "charCount": document.plain_text().chars().count(),
        },
        "capabilities": {
            "styles": BUILT_IN_STYLES,
            "tables": true,
            "images": false,
            "headersFooters": false,
            "note": "A styled text document (Calibri body, Calibri Light headings, bullet and numbered lists). Native tables are authored with insert_table in edits; images and headers/footers are not authored here.",
        }
    }))
}

/// Everything an edit call asks for, compiled to one core transaction.
fn edit_docx_request(
    source: &Path,
    output: &Path,
    input: &DocxEditInput,
) -> Result<serde_json::Value, String> {
    edit_docx(
        source,
        input.output_path.as_ref().map(|_| output),
        &input.replacements,
        &input.edits,
        &input.append_paragraphs,
        &input.comments,
        input.track_changes,
        input.author.as_deref(),
        input.base_revision.as_ref(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn edit_docx(
    source: &Path,
    output: Option<&Path>,
    replacements: &[TextReplacement],
    edits: &[DocxOperation],
    append_paragraphs: &[DocxNewParagraph],
    comments: &[DocxComment],
    track_changes: bool,
    author: Option<&str>,
    base_revision: Option<&DocxRevision>,
) -> Result<serde_json::Value, String> {
    if let Some(output) = output {
        refuse_source_overwrite(source, output)?;
    }
    let source_bytes =
        std::fs::read(source).map_err(|error| format!("Could not read DOCX source: {error}"))?;
    let source_hash = format!("{:x}", Sha256::digest(&source_bytes));
    let document = DocxDocument::open(source_bytes)?;
    let descriptor = document.descriptor();

    // Replacements become part patches. Occurrence indices must mean what
    // the model derived from READING: inspect joins DOCX parts
    // alphabetically by name (comments before the body; footnotes and
    // endnotes included), so count matches in that same order. Footnote and
    // endnote parts are count-only — the editor cannot edit them, but
    // skipping them would silently shift every index after them.
    let mut operations = Vec::new();
    let mut replacement_engine = RunReplacementEngine::new(replacements, "w:p", "w:t");
    let mut parts = document.semantic_parts()?;
    parts.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, xml) in parts {
        if let Some(kind) = count_only_docx_part(&name) {
            replacement_engine.count_only_part(&xml, kind);
            continue;
        }
        let updated = if track_changes && name == "word/document.xml" {
            replacement_engine.replace_docx_tracked_part(&xml, next_change_id(&xml))?
        } else {
            replacement_engine.replace_part(&xml)
        };
        if updated != xml {
            operations.push(DocxOperation::PatchPart {
                part: name,
                xml: updated,
            });
        }
    }
    // An occurrence miss must fail BEFORE writing: silently dropping a
    // targeted replacement while applying the rest would report success on
    // work that did not happen. The actual match count in the error is the
    // teaching payload — the model can re-aim without another read.
    let replacement_summary = replacement_engine.finish("docx_edit")?;
    let replacements_applied = replacement_summary.replacements_applied;
    let cross_run_matches = replacement_summary.cross_run_matches;
    let tracked_cross_run_finds = replacement_summary.tracked_cross_run_finds;

    operations.extend(edits.iter().cloned());
    operations.extend(
        append_paragraphs
            .iter()
            .map(|paragraph| DocxOperation::InsertParagraph {
                after: None,
                text: paragraph.text.clone(),
                style: paragraph.style.clone(),
            }),
    );
    let first_body_anchor = descriptor
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.part_kind == DocxPartKind::MainDocument)
        .map(|paragraph| paragraph.anchor.clone());
    for comment in comments {
        let anchor = match comment.find.as_deref() {
            Some(find) => DocxAnchor {
                kind: "docx".to_string(),
                text_version: None,
                revision: None,
                part: "word/document.xml".to_string(),
                paragraph_id: None,
                run_start: None,
                run_end: None,
                bookmark: None,
                text: Some(find.to_string()),
            },
            None => first_body_anchor.clone().ok_or_else(|| {
                "the document has no body paragraph to attach a comment to".to_string()
            })?,
        };
        operations.push(DocxOperation::AddComment {
            anchor,
            text: comment.text.clone(),
        });
    }

    // A no-op edit must not write. A versioned copy with zero applied
    // changes gets recorded as a real deliverable (transcript chip,
    // artifact version) and then deleted by the model as garbage, leaving
    // a ghost chip whose Open click can only fail (the _v05 incident).
    // Fail before writing so the model corrects its 'find' text instead.
    if operations.is_empty() {
        let mut message = if replacements.is_empty() {
            "No changes requested (no 'replacements', 'edits', 'appendParagraphs', or \
             'comments'); refusing to write an unchanged copy of the document"
                .to_string()
        } else {
            let finds: Vec<&str> = replacements
                .iter()
                .map(|replacement| replacement.find.as_str())
                .collect();
            format!(
                "No file was written: none of the 'find' strings matched the document text \
                 ({finds:?}). Read the document to check the exact wording and retry."
            )
        };
        if !tracked_cross_run_finds.is_empty() {
            message = format!(
                "{message} Find text split across formatting runs was NOT applied as tracked \
                 changes: {tracked_cross_run_finds:?}; re-run without trackChanges to apply \
                 those replacements."
            );
        }
        return Err(message);
    }

    let transaction = DocxTransaction {
        base_revision: base_revision.cloned(),
        track_changes,
        author: author.map(str::to_string),
        date: Some(crate::utils::now_iso()),
        edits: operations,
    };
    let edits_applied = edits.len();
    let (written, receipt) = document.apply(&transaction)?;
    // Ordered most-specific first. The engine's no-op gate also fails
    // `verification.passed`, so the generic reopen-failure message below
    // would otherwise swallow this one — and this is the message that tells
    // an agent why its filter matched nothing.
    if receipt.output_revision == receipt.base_revision {
        let remaining: usize = receipt
            .steps
            .iter()
            .filter_map(|step| step.changes.as_ref())
            .map(|changes| changes.remaining)
            .sum();
        let mut authors: Vec<&str> = descriptor
            .paragraphs
            .iter()
            .flat_map(|paragraph| {
                paragraph
                    .runs
                    .iter()
                    .filter_map(|run| run.change.as_ref())
                    .chain(paragraph.mark_change.iter())
            })
            .filter_map(|change| change.author.as_deref())
            .collect();
        authors.sort_unstable();
        authors.dedup();
        return Err(format!(
            "Nothing was written: the edits changed nothing — accept_changes/reject_changes \
             matched no tracked change. {remaining} tracked change(s) remain; authors present: \
             {authors:?} (by_author must match one exactly, case included, or be null). Take \
             the name from inspect's runs[].change.author or anchors[].markChange.author."
        ));
    }
    // The reader facade's rule, applied here too: bytes whose reopen
    // check failed are not a deliverable. The no-op case is handled above
    // with its own diagnosis; anything reaching here is a real check
    // failure.
    if !receipt.verification.passed {
        return Err(format!(
            "Nothing was written: the edits applied but the reopened document failed {} \
             check(s): {}",
            receipt.verification.checks_failed.len(),
            receipt.verification.checks_failed.join("; ")
        ));
    }
    let output = match output {
        Some(output) => {
            refuse_source_overwrite(source, output)?;
            crate::utils::write_file_atomically(output, written.source_bytes())?;
            output.to_path_buf()
        }
        None => {
            crate::storage::artifact_versions::write_next_version(source, written.source_bytes())?
        }
    };
    let source_unchanged = std::fs::read(source)
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)) == source_hash)
        .unwrap_or(false);

    let mut limitations = "Tracked-change replacements operate on contiguous w:t runs; typed \
                           edits track a whole paragraph, or exactly the run range the anchor \
                           names (each replaced run becomes its own deletion). accept_changes / \
                           reject_changes resolve existing changes by document, paragraph or \
                           author; a set_paragraph_text range inside an unresolved change is \
                           refused."
        .to_string();
    if !tracked_cross_run_finds.is_empty() {
        limitations = format!(
            "Tracked changes were NOT applied for find text split across multiple runs: \
             {tracked_cross_run_finds:?}. Those replacements were skipped; re-run without \
             trackChanges to apply them. {limitations}"
        );
    }
    let mut result = serde_json::json!({
        "sourcePath": source.to_string_lossy(),
        "path": output.to_string_lossy(),
        "sourceUnchanged": source_unchanged,
        "replacementsApplied": replacements_applied,
        "editsApplied": edits_applied,
        "paragraphsAppended": append_paragraphs.len(),
        "commentsAdded": comments.len(),
        "trackedChangesRequested": track_changes,
        "revision": written.revision(),
        "receipt": receipt,
        "charCount": written.plain_text().chars().count(),
        "limitations": limitations
    });
    if cross_run_matches > 0 {
        result["crossRunMatches"] = serde_json::json!(cross_run_matches);
    }
    Ok(result)
}

/// DOCX parts the occurrence walk counts but the editor cannot edit.
/// Returns the part kind for the teaching error, or `None` for editable
/// parts.
fn count_only_docx_part(name: &str) -> Option<&'static str> {
    if name.starts_with("word/footnotes") {
        Some("a footnote")
    } else if name.starts_with("word/endnotes") {
        Some("an endnote")
    } else {
        None
    }
}

/// First revision id free in a part, so tracked replacements never reuse an
/// id Word already assigned.
fn next_change_id(xml: &str) -> usize {
    Regex::new(r#"\bw:id="(\d+)""#)
        .ok()
        .and_then(|regex| {
            regex
                .captures_iter(xml)
                .filter_map(|captures| captures.get(1)?.as_str().parse::<usize>().ok())
                .max()
        })
        .unwrap_or(0)
        + 1
}

/// Test seam: a plain document with a title and Normal paragraphs.
#[cfg(test)]
pub(crate) fn create_docx(
    path: &Path,
    title: &str,
    paragraphs: &[String],
) -> Result<serde_json::Value, String> {
    let input = DocxEditInput {
        path: None,
        output_path: Some(path.to_string_lossy().into_owned()),
        title: title.to_string(),
        paragraphs: paragraphs
            .iter()
            .map(|text| DocxNewParagraph {
                text: text.clone(),
                style: None,
            })
            .collect(),
        replacements: Vec::new(),
        edits: Vec::new(),
        append_paragraphs: Vec::new(),
        comments: Vec::new(),
        track_changes: false,
        author: None,
        base_revision: None,
    };
    create_docx_request(path, &input)
}

#[cfg(test)]
mod source_preservation_tests {
    use super::*;

    const SOURCE: &[u8] = include_bytes!("../../fixtures/docx/report.docx");
    const ORIGINAL_TEXT: &str = "GlassDocx conformance report";
    const UPDATED_TEXT: &str = "Source-safe edited report";

    fn tool(root: &Path) -> DocxEditTool {
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(root.to_path_buf());
        DocxEditTool::with_cwd(Arc::new(Mutex::new(sandbox)), None)
    }

    fn inputs(source: &Path, output: &Path) -> [serde_json::Value; 2] {
        [
            serde_json::json!({"path":source,"outputPath":output,"replacements":[{"find":ORIGINAL_TEXT,"replace":UPDATED_TEXT}]}),
            serde_json::json!({"path":source,"outputPath":output,"edits":[{"op":"insert_paragraph","text":UPDATED_TEXT}]}),
        ]
    }

    async fn assert_alias_refused(root: &Path, source: &Path, alias: &Path) {
        let tool = tool(root);
        for input in inputs(source, alias) {
            let result = tool.execute(input).await;
            assert!(!result.success, "{result:?}");
            assert!(
                result
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("overwrite the source"),
                "{result:?}"
            );
            assert_eq!(std::fs::read(source).unwrap(), SOURCE);
        }
        // The host writer must enforce this too when called without the tool.
        let error = edit_docx(
            source,
            Some(alias),
            &[],
            &[DocxOperation::InsertParagraph {
                after: None,
                text: UPDATED_TEXT.into(),
                style: None,
            }],
            &[],
            &[],
            false,
            None,
            None,
        )
        .unwrap_err();
        assert!(error.contains("overwrite the source"), "{error}");
        assert_eq!(std::fs::read(source).unwrap(), SOURCE);
    }

    #[tokio::test]
    async fn docx_source_identity_refuses_existing_and_parent_directory_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.docx");
        std::fs::write(&source, SOURCE).unwrap();
        let nested = dir.path().join("existing");
        std::fs::create_dir(&nested).unwrap();
        assert_alias_refused(dir.path(), &source, &source).await;
        assert_alias_refused(dir.path(), &source, &nested.join("../source.docx")).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn docx_source_identity_refuses_symlink_parent_and_symlink_parent_dotdot() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("child")).unwrap();
        let source = real.join("source.docx");
        std::fs::write(&source, SOURCE).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        assert_alias_refused(dir.path(), &source, &alias.join("source.docx")).await;
        let child_alias = dir.path().join("child-alias");
        std::os::unix::fs::symlink(real.join("child"), &child_alias).unwrap();
        let mixed = child_alias.join("../source.docx");
        assert_eq!(
            std::fs::canonicalize(&mixed).unwrap(),
            std::fs::canonicalize(&source).unwrap()
        );
        assert_ne!(
            std::fs::canonicalize(dir.path())
                .unwrap()
                .join("source.docx"),
            std::fs::canonicalize(&source).unwrap(),
            "fixture must expose premature lexical normalization"
        );
        assert_alias_refused(dir.path(), &source, &mixed).await;
    }

    #[tokio::test]
    async fn docx_source_identity_allows_verified_versions_in_new_directories() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.docx");
        std::fs::write(&source, SOURCE).unwrap();
        let tool = tool(dir.path());
        for (index, input) in inputs(&source, Path::new("unused")).into_iter().enumerate() {
            let output = dir.path().join(format!("new-{index}/nested/version.docx"));
            assert!(!output.parent().unwrap().exists());
            let mut input = input;
            input["outputPath"] = serde_json::json!(output);
            let result = tool.execute(input).await;
            assert!(result.success, "{result:?}");
            let value: serde_json::Value =
                serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
            assert_eq!(value["sourceUnchanged"], true);
            let written =
                DocxDocument::open(std::fs::read(value["path"].as_str().unwrap()).unwrap())
                    .unwrap();
            assert!(written.plain_text().contains(UPDATED_TEXT));
            assert_eq!(std::fs::read(&source).unwrap(), SOURCE);
        }
    }
}
