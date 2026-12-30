pub(crate) use super::artifact_verify_tool::inspect_pptx_package;
use super::office_support::{
    non_empty_string, normalize_fields, parse_replacements, string_list, OfficeToolContext,
    PPTX_FIELD_ALIASES, SLIDE_FIELD_ALIASES,
};
use super::tool_gate::{AdmittedCall, PublicationRefusalCheck};
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::ooxml::{
    self, zip_names, zip_text, RunReplacement as TextReplacement, RunReplacementEngine,
};
use crate::security::sandbox::{FileOperation, FileSandbox};
use crate::storage::artifact_versions::{
    next_available_versioned_path, refuse_source_overwrite, write_next_version_with,
};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

pub struct PptxEditTool {
    context: OfficeToolContext,
    publications: Arc<PublicationRefusalCheck>,
}

impl PptxEditTool {
    pub fn with_cwd(
        sandbox: Arc<Mutex<FileSandbox>>,
        cwd: Option<String>,
        publications: Arc<PublicationRefusalCheck>,
    ) -> Self {
        Self {
            context: OfficeToolContext::new(sandbox, cwd),
            publications,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SlideSpec {
    pub(crate) title: String,
    pub(crate) bullets: Vec<String>,
    pub(crate) notes: Vec<String>,
}

#[async_trait]
impl Tool for PptxEditTool {
    fn name(&self) -> &str {
        "pptx_edit"
    }

    // The operation list here is hand-kept; the slides contract lock
    // (every_wire_operation_is_in_agent_schema_skill_registry_and_typescript)
    // fails until it names each core operation.
    fn description(&self) -> &str {
        "GlassSlides: create simple decks or edit retained PPTX/PPTM/POTX packages. Output keeps the source's format extension; new decks are .pptx. Typed edits require baseRevision from inspect: set_text, set_font_size, set_geometry, delete_shape, set_notes, replace_notes_text, set_layout, reset_placeholders, delete_slide, move_slide, insert_slide, duplicate_slide, insert_text_box, insert_shape, set_z_order, set_text_format, set_table_cell_text, insert_table_row, insert_table_column, insert_table, insert_chart, update_chart_data, add_assertion, remove_assertion. Pictures come only from the user through the Workbench. Charts are drawn as grouped shapes from a data table kept in the deck, not native PowerPoint charts, so PowerPoint's Edit Data is unavailable; update_chart_data replaces the table and redraws. add_assertion stores a deck invariant (text fits, safe margin, typefaces or text colours within a list, titles present) that every later receipt re-checks for the slides it touched; a result is pass or fail only when computed, else stale. set_notes adds notes to a slide without them; replace_notes_text edits notes holding links or fields. Font-size and set_text_format changes preserve runs, hyperlinks and fields. Exact replacements preserve existing runs; occurrence is 1-based. Writes a verified versioned copy with an edit receipt and untouched-package preservation evidence. Unsupported interiors stay opaque."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        // Bounds come from the core so the schema cannot drift from what it refuses.
        let limits = crate::glass_slides::RESOURCE_LIMITS;
        let typed = typed_edit_schema();
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Source PPTX to edit. One of 'path' or 'outputPath' is required." },
                "outputPath": { "type": "string", "description": "Output path with the source's extension (.pptx, .pptm or .potx; .pptx for new decks). Defaults to next _vNN when path is provided." },
                "slides": {
                    "type": "array",
                    "maxItems": limits.max_created_slides,
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "bullets": { "type": "array", "items": { "type": "string" } },
                            "notes": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["title"]
                    }
                },
                "baseRevision": typed.base_revision,
                "edits": typed.edits,
                "replacements": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "find": { "type": "string" },
                            "replace": { "type": "string" },
                            "occurrence": { "type": "integer", "minimum": 1, "description": "1-based match index in deck order (slides in the order document_read returns them); replace only that match. Omit to replace every occurrence." }
                        },
                        "required": ["find", "replace"]
                    }
                }
            },
            "definitions": typed.definitions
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
                // No explicit output: the edit lands on the next free
                // versioned sibling of the source. Declare that file, the
                // name an approval covers (`PublicationRefusalCheck`).
                if let Some(source) = input.get("path").and_then(|value| value.as_str()) {
                    let output = next_available_versioned_path(&self.context.resolve(source));
                    intent = intent.touching(output.to_string_lossy(), FileOperation::Write);
                }
            }
        }
        intent
    }

    fn side_effects(&self) -> &str {
        "Writes a PPTX file, defaulting to a versioned sibling for edits. Existing package media, themes, masters, layouts, notes, and charts are preserved unless a changed part replaces them."
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing or invalid parameters",
            markers: &["Missing '", "example call:", "Example call:"],
            recovery_hint: "Call pptx_edit with an object like {\"path\":\"deck.pptx\",\"replacements\":[{\"find\":\"Q1 2025\",\"replace\":\"Q2 2025\"}]} to edit, or {\"outputPath\":\"deck.pptx\",\"slides\":[{\"title\":\"Roadmap\",\"bullets\":[\"Ship v2\"]}]} to create.",
            preserve_original: true,
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let parsed = match parse_pptx_edit_input(&input) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let admitted = AdmittedCall::of(self, &input);
        let refuse = |candidate: &Path| self.publications.check(&admitted, candidate);
        let source = parsed
            .path
            .as_deref()
            .map(|value| self.context.resolve(value));
        let output = match (parsed.output_path.as_deref(), source.as_ref()) {
            (Some(path), _) => self.context.resolve(path),
            (None, Some(source)) => next_available_versioned_path(source),
            // parse_pptx_edit_input guarantees 'path' or 'outputPath'.
            (None, None) => {
                return ToolResult::error(pptx_teach(&[
                    "Missing 'outputPath' for new PPTX creation".to_string(),
                ]))
            }
        };
        if source.as_ref() == Some(&output) {
            return ToolResult::error(format!(
                "Refusing to overwrite the source PPTX in place; omit 'outputPath' to write \
                 a versioned _vNN sibling. Valid example call: {PPTX_EDIT_EXAMPLE}"
            ));
        }
        if let Some(source) = source.as_deref() {
            if let Err(error) = self.context.check(source, FileOperation::Read) {
                return ToolResult::error(error);
            }
        }
        if let Err(error) = self.context.check(&output, FileOperation::Write) {
            return ToolResult::error(error);
        }

        let result = if let Some(source) = source.as_deref() {
            if let Some(transaction) = &parsed.transaction {
                edit_pptx_transaction(
                    source,
                    parsed.output_path.as_ref().map(|_| output.as_path()),
                    transaction,
                    &refuse,
                )
            } else if parsed.output_path.is_none() {
                edit_pptx_default(source, &parsed.replacements, &refuse)
            } else {
                edit_pptx(source, &output, &parsed.replacements)
            }
        } else {
            create_pptx(&output, &parsed.slides)
        };
        match result {
            Ok(value) => ToolResult::ok(value),
            Err(error) => ToolResult::error(error),
        }
    }
}

fn parse_slides(input: &serde_json::Value, problems: &mut Vec<String>) -> Vec<SlideSpec> {
    let Some(value) = input.get("slides") else {
        return Vec::new();
    };
    if value.is_null() {
        return Vec::new();
    }
    let Some(items) = value.as_array() else {
        problems.push(
            "Invalid 'slides' (must be an array of {\"title\",\"bullets\"?,\"notes\"?} objects)"
                .to_string(),
        );
        return Vec::new();
    };
    let mut slides = Vec::new();
    for (index, item) in items.iter().enumerate() {
        // A bare string is unambiguous: a slide with that title.
        if let Some(title) = item.as_str().map(str::trim).filter(|text| !text.is_empty()) {
            slides.push(SlideSpec {
                title: title.to_string(),
                bullets: Vec::new(),
                notes: Vec::new(),
            });
            continue;
        }
        let mut item = item.clone();
        normalize_fields(&mut item, SLIDE_FIELD_ALIASES);
        let Some(title) = item
            .get("title")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            problems.push(format!("slides[{index}] is missing non-empty 'title'"));
            continue;
        };
        slides.push(SlideSpec {
            title: title.to_string(),
            bullets: string_list(
                item.get("bullets"),
                &format!("slides[{index}].bullets"),
                problems,
            ),
            notes: string_list(
                item.get("notes"),
                &format!("slides[{index}].notes"),
                problems,
            ),
        });
    }
    slides
}

/// The core operation pptx_edit never offers: a picture's bytes come from a
/// file the user picks in the Workbench, never from a tool call.
const HOST_ONLY_OPERATION: &str = "insert_image";

/// pptx_edit's typed-edit fields, generated from the core's
/// `SlidesTransaction`: `edits` whole but for [`HOST_ONLY_OPERATION`], and
/// `baseRevision` inlined under the tool's own description. `definitions`
/// holds every type they reference, and no other.
struct TypedEditSchema {
    edits: serde_json::Value,
    base_revision: serde_json::Value,
    definitions: serde_json::Map<String, serde_json::Value>,
}

fn typed_edit_schema() -> TypedEditSchema {
    use crate::glass_slides::SlidesTransaction;
    let mut transaction = serde_json::to_value(schemars::schema_for!(SlidesTransaction))
        .expect("a generated schema serializes");
    let mut definitions = match transaction["definitions"].take() {
        serde_json::Value::Object(definitions) => definitions,
        other => panic!("SlidesTransaction's schema has no definitions: {other}"),
    };
    let operations = definitions["SlidesOperation"]["oneOf"]
        .as_array_mut()
        .expect("SlidesOperation is a tagged union");
    let before = operations.len();
    operations.retain(|branch| branch["properties"]["op"]["enum"][0] != HOST_ONLY_OPERATION);
    assert_eq!(
        operations.len() + 1,
        before,
        "{HOST_ONLY_OPERATION} is a core operation"
    );
    let edits = transaction["properties"]["edits"].take();
    let mut base_revision = definitions["PackageRevision"].clone();
    base_revision["description"] =
        "Required with typed edits: the exact slides.revision inspect returned.".into();
    let mut reachable = BTreeSet::new();
    let mut pending = vec![edits.clone()];
    while let Some(schema) = pending.pop() {
        for name in referenced_definitions(&schema) {
            if reachable.insert(name.clone()) {
                pending.push(definitions[&name].clone());
            }
        }
    }
    definitions.retain(|name, _| reachable.contains(name));
    TypedEditSchema {
        edits,
        base_revision,
        definitions,
    }
}

/// The definition names `schema` references directly.
fn referenced_definitions(schema: &serde_json::Value) -> Vec<String> {
    match schema {
        serde_json::Value::Object(object) => object
            .iter()
            .flat_map(|(key, value)| match (key.as_str(), value.as_str()) {
                ("$ref", Some(target)) => target
                    .strip_prefix("#/definitions/")
                    .map(|name| vec![name.to_owned()])
                    .unwrap_or_default(),
                _ => referenced_definitions(value),
            })
            .collect(),
        serde_json::Value::Array(items) => items.iter().flat_map(referenced_definitions).collect(),
        _ => Vec::new(),
    }
}

/// The typed operations pptx_edit offers, as its schema names them.
pub(crate) fn pptx_edit_operations() -> Vec<String> {
    typed_edit_schema().definitions["SlidesOperation"]["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|branch| branch["properties"]["op"]["enum"][0].as_str())
        .map(str::to_owned)
        .collect()
}

/// Why pptx_edit refuses `insert_image`, a core operation only a host
/// builds: its bytes come from a file the user picks, never a tool call.
const PPTX_IMAGE_REFUSAL: &str = "insert_image is not a pptx_edit operation: a picture's bytes never travel through a tool call. Ask the user to add the picture with Insert > Picture in the Workbench's GlassSlides view; you can then move it with set_geometry or restack it with set_z_order";

pub(crate) const PPTX_EDIT_EXAMPLE: &str =
    r#"{"path":"deck.pptx","replacements":[{"find":"Q1 2025","replace":"Q2 2025"}]}"#;
pub(crate) const PPTX_CREATE_EXAMPLE: &str =
    r#"{"outputPath":"deck.pptx","slides":[{"title":"Roadmap","bullets":["Ship v2"]}]}"#;

fn pptx_teach(problems: &[String]) -> String {
    format!(
        "{}. Valid example call: {PPTX_EDIT_EXAMPLE} (edit; 'outputPath' defaults to a \
         versioned _vNN sibling) or {PPTX_CREATE_EXAMPLE} (create)",
        problems.join("; ")
    )
}

/// Validated input for one pptx_edit call.
#[derive(Debug)]
pub(crate) struct PptxEditInput {
    pub(crate) path: Option<String>,
    pub(crate) output_path: Option<String>,
    pub(crate) slides: Vec<SlideSpec>,
    pub(crate) replacements: Vec<TextReplacement>,
    pub(crate) transaction: Option<crate::glass_slides::SlidesTransaction>,
}

/// Pure input validation for pptx_edit; same contract as
/// `parse_docx_edit_input`.
pub(crate) fn parse_pptx_edit_input(input: &serde_json::Value) -> Result<PptxEditInput, String> {
    let mut input = input.clone();
    normalize_fields(&mut input, PPTX_FIELD_ALIASES);
    let mut problems = Vec::new();
    let path = non_empty_string(&input, "path");
    let output_path = non_empty_string(&input, "outputPath");
    if path.is_none() && output_path.is_none() {
        problems.push(
            "Missing 'path' (source PPTX to edit) or 'outputPath' (destination for a new PPTX)"
                .to_string(),
        );
    }
    let replacements = parse_replacements(&input, &mut problems);
    if input
        .get("edits")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|edits| edits.iter().any(|edit| edit["op"] == HOST_ONLY_OPERATION))
    {
        return Err(pptx_teach(&[PPTX_IMAGE_REFUSAL.to_owned()]));
    }
    let transaction = input.get("edits").map(|edits| {
        serde_json::from_value::<crate::glass_slides::SlidesTransaction>(serde_json::json!({
            "base_revision": input.get("baseRevision").or_else(|| input.get("base_revision")),
            "actor": "GlassWork", "edits": edits,
        })).map_err(|error| format!("Invalid GlassSlides transaction: {error}. Supply baseRevision from inspect and typed edits"))
    }).transpose()?;
    if transaction.is_some() && (path.is_none() || !replacements.is_empty()) {
        problems.push(
            "Typed 'edits' require a source path and cannot be combined with 'replacements'".into(),
        );
    }
    let slides = parse_slides(&input, &mut problems);
    // Edits ignore 'slides' (only creation reads it; existing decks gain
    // slides through insert_slide edits); silently dropping the content
    // would report success without writing it.
    if path.is_some() && !slides.is_empty() {
        problems.push(format!(
            "'slides' only applies when creating a new PPTX (no 'path'). To add slides to an \
             existing deck use typed insert_slide or duplicate_slide 'edits'; to edit it, use \
             typed 'edits' ({}) with 'baseRevision' from inspect, or exact 'replacements'",
            pptx_edit_operations().join(", ")
        ));
    }
    if !problems.is_empty() {
        return Err(pptx_teach(&problems));
    }
    Ok(PptxEditInput {
        path,
        output_path,
        slides,
        replacements,
        transaction,
    })
}

fn edit_pptx_default(
    source: &Path,
    replacements: &[TextReplacement],
    refuse: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<serde_json::Value, String> {
    let (output, mut result) = write_next_version_with(
        source,
        |staging| edit_pptx(source, staging, replacements),
        refuse,
    )?;
    result["path"] = serde_json::json!(output.to_string_lossy());
    Ok(result)
}

/// Host byte budget for one admitted transaction: the retained cost of the
/// new document plus its receipt metadata must fit before anything commits
/// or is written. Twice the engine's source cap, so any deck the engine
/// admits still has headroom; a refusal surfaces as a typed session error
/// with no document, history, event, or file trace.
const PPTX_EDIT_BYTE_BUDGET: u64 = 2 * crate::glass_slides::MAX_SOURCE_BYTES as u64;

fn edit_pptx_transaction(
    source: &Path,
    explicit_output: Option<&Path>,
    transaction: &crate::glass_slides::SlidesTransaction,
    refuse: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<serde_json::Value, String> {
    edit_pptx_transaction_with_budget(
        source,
        explicit_output,
        transaction,
        PPTX_EDIT_BYTE_BUDGET,
        refuse,
    )
}

fn edit_pptx_transaction_with_budget(
    source: &Path,
    explicit_output: Option<&Path>,
    transaction: &crate::glass_slides::SlidesTransaction,
    byte_budget: u64,
    refuse: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<serde_json::Value, String> {
    if let Some(output) = explicit_output {
        refuse_source_overwrite(source, output)?;
    }
    let document = crate::glass_slides::SlidesDocument::open(
        std::fs::read(source).map_err(|error| error.to_string())?,
    )?;
    // The session owns revision guards, history, undo/redo, and the event
    // journal; `apply_if` admits the candidate only while the host's byte
    // budget holds — atomically, before the document, history, or events
    // change, and before anything is written below.
    let mut session = crate::glass_slides::EditSession::new(
        document,
        crate::glass_slides::EditSessionLimits::default(),
    )
    .map_err(|error| error.to_string())?;
    let receipt = session
        .apply_if(transaction, |document, receipt| {
            use crate::glass_slides::{SessionDocument as _, SessionReceipt as _};
            let cost = document.byte_len().saturating_add(receipt.metadata_bytes()) as u64;
            if cost <= byte_budget {
                Ok(())
            } else {
                Err(crate::glass_slides::EditSessionError::new(
                    crate::glass_slides::EditSessionErrorCode::ResourceLimit,
                    format!("pptx_edit byte budget exceeded: {cost} > {byte_budget}"),
                ))
            }
        })
        .map_err(|error| error.to_string())?;
    let written = session.document().map_err(|error| error.to_string())?;
    // A default version keeps the source's extension.
    ooxml::refuse_presentation_extension_mismatch(written, explicit_output.unwrap_or(source))?;
    let output = if let Some(output) = explicit_output {
        refuse_source_overwrite(source, output)?;
        crate::utils::write_file_atomically(output, written.source_bytes())?;
        output.to_path_buf()
    } else {
        write_next_version_with(
            source,
            |staging| {
                std::fs::write(staging, written.source_bytes()).map_err(|error| error.to_string())
            },
            refuse,
        )?
        .0
    };
    Ok(
        serde_json::json!({"sourcePath": source.to_string_lossy(), "path": output.to_string_lossy(), "slideCount": written.descriptor().slides.len(), "transaction": transaction, "receipt": receipt}),
    )
}

pub(crate) fn edit_pptx(
    source: &Path,
    output: &Path,
    replacements: &[TextReplacement],
) -> Result<serde_json::Value, String> {
    refuse_source_overwrite(source, output)?;
    let source_bytes = std::fs::read(source).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&source_bytes))
        .map_err(|error| error.to_string())?;
    let document = crate::glass_slides::SlidesDocument::open(source_bytes.clone())?;
    let slide_parts = document
        .descriptor()
        .slides
        .iter()
        .map(|slide| slide.part.clone())
        .collect::<Vec<_>>();
    let mut replacement_parts = BTreeMap::new();
    let mut replacement_engine = RunReplacementEngine::new(replacements, "a:p", "a:t");
    for part in slide_parts {
        let xml = zip_text(&mut archive, &part)?;
        let xml = replacement_engine.replace_part_text_only(&xml);
        replacement_parts.insert(part, xml.into_bytes());
    }
    // Same write-blocking contract as edit_docx: occurrence misses first
    // (count-bearing teaching), then the zero-applied no-op guard.
    let replacement_summary = replacement_engine.finish("pptx_edit")?;
    let replacements_applied = replacement_summary.replacements_applied;
    let cross_run_matches = replacement_summary.cross_run_matches;
    if replacements_applied == 0 {
        return Err(if replacements.is_empty() {
            "No changes requested (no 'replacements'); refusing to write an unchanged copy \
             of the deck"
                .to_string()
        } else {
            let finds: Vec<&str> = replacements
                .iter()
                .map(|replacement| replacement.find.as_str())
                .collect();
            format!(
                "No file was written: none of the 'find' strings matched any slide text \
                 ({finds:?}). Read the deck to check the exact wording and retry."
            )
        });
    }
    let (written, receipt) = document.apply_text_parts(replacement_parts)?;
    // `output` is a staging sibling for default versions; it carries the
    // final name's extension.
    ooxml::refuse_presentation_extension_mismatch(&written, output)?;
    refuse_source_overwrite(source, output)?;
    crate::utils::write_file_atomically(output, written.source_bytes())?;
    let slide_count = count_zip_parts(output, "ppt/slides/slide", ".xml").unwrap_or(0);
    let mut result = serde_json::json!({
        "sourcePath": source.to_string_lossy(),
        "path": output.to_string_lossy(),
        "slideCount": slide_count,
        "receipt": receipt,
        "replacementsApplied": replacements_applied,
        "package": inspect_pptx_package(output).unwrap_or_else(|error| serde_json::json!({ "error": error })),
        "limitations": "Exact replacements operate on slide XML text. Theme, master, media, charts, and speaker-note parts are preserved when present but rich authoring still needs a deeper PPTX layout layer."
    });
    if cross_run_matches > 0 {
        result["crossRunMatches"] = serde_json::json!(cross_run_matches);
    }
    Ok(result)
}

pub(crate) fn create_pptx(path: &Path, slides: &[SlideSpec]) -> Result<serde_json::Value, String> {
    let slide_texts: Vec<ooxml::SlideText> = slides
        .iter()
        .map(|slide| ooxml::SlideText {
            title: &slide.title,
            bullets: &slide.bullets,
            notes: &slide.notes,
        })
        .collect();
    ooxml::write_template_pptx(path, &slide_texts)?;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "slideCount": slides.len(),
        "package": inspect_pptx_package(path).unwrap_or_else(|error| serde_json::json!({ "error": error })),
        "verification": { "package": "reopened", "visualFidelity": "unverified_in_powerpoint" }
    }))
}

pub(crate) fn count_zip_parts(path: &Path, prefix: &str, suffix: &str) -> Result<usize, String> {
    let mut archive =
        zip::ZipArchive::new(std::fs::File::open(path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    Ok(zip_names(&mut archive)?
        .iter()
        .filter(|name| name.starts_with(prefix) && name.ends_with(suffix))
        .count())
}

#[cfg(test)]
mod glassslides_tests {
    use super::*;

    fn schema() -> serde_json::Value {
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let publications = Arc::new(PublicationRefusalCheck::new(
            Default::default(),
            String::new(),
            Default::default(),
            sandbox.clone(),
        ));
        PptxEditTool::with_cwd(sandbox, None, publications).parameters_schema()
    }

    /// `op`'s branch of the generated edit item.
    fn edit_branch<'a>(schema: &'a serde_json::Value, op: &str) -> &'a serde_json::Value {
        variant(&schema["definitions"]["SlidesOperation"], "op", op)
    }

    /// The branch of a tagged union whose `key` is `tag`.
    fn variant<'a>(union: &'a serde_json::Value, key: &str, tag: &str) -> &'a serde_json::Value {
        union["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|branch| branch["properties"][key]["enum"][0] == tag)
            .unwrap_or_else(|| panic!("no {key} {tag}"))
    }

    /// `op`'s field `field`, through the reference an optional or named
    /// type makes to its definition.
    fn edit_field<'a>(
        schema: &'a serde_json::Value,
        op: &str,
        field: &str,
    ) -> &'a serde_json::Value {
        let property = &edit_branch(schema, op)["properties"][field];
        let reference = property["$ref"].as_str().or_else(|| {
            property["anyOf"]
                .as_array()?
                .iter()
                .find_map(|branch| branch["$ref"].as_str())
        });
        match reference {
            Some(reference) => {
                &schema["definitions"][reference.strip_prefix("#/definitions/").unwrap()]
            }
            None => property,
        }
    }

    /// A string enum's values, whether schemars writes them as one `enum`
    /// or, when its variants carry doc comments, one `oneOf` branch each.
    fn enum_values(schema: &serde_json::Value) -> Vec<serde_json::Value> {
        match schema["enum"].as_array() {
            Some(values) => values.clone(),
            None => schema["oneOf"]
                .as_array()
                .expect("a string enum")
                .iter()
                .flat_map(|branch| branch["enum"].as_array().unwrap().clone())
                .collect(),
        }
    }

    fn keys(value: &serde_json::Value) -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    }

    /// pptx_edit's typed edits are the core's generated schema less the
    /// host-only operation, so an operation's fields and bounds reach the
    /// model with no hand edit (only the description's operation list is
    /// hand-kept, under the slides contract lock). Every definition is
    /// referenced and every reference resolves.
    #[test]
    fn typed_edits_are_the_generated_core_schema() {
        use crate::glass_slides::{SlidesOperation, SlidesTransaction};
        let schema = schema();
        let transaction = serde_json::to_value(schemars::schema_for!(SlidesTransaction)).unwrap();
        assert_eq!(
            schema["properties"]["edits"],
            transaction["properties"]["edits"]
        );
        assert_eq!(
            schema["properties"]["edits"]["items"]["$ref"],
            "#/definitions/SlidesOperation"
        );
        let core = serde_json::to_value(schemars::schema_for!(SlidesOperation)).unwrap();
        let mut offered = core["oneOf"].as_array().unwrap().clone();
        offered.retain(|branch| branch["properties"]["op"]["enum"][0] != HOST_ONLY_OPERATION);
        assert_eq!(offered.len() + 1, core["oneOf"].as_array().unwrap().len());
        let definitions = schema["definitions"].as_object().unwrap();
        let mut expected = core.clone();
        expected["oneOf"] = serde_json::Value::Array(offered.clone());
        for key in ["$schema", "title", "definitions"] {
            expected.as_object_mut().unwrap().remove(key);
        }
        assert_eq!(definitions["SlidesOperation"], expected);
        for (name, definition) in definitions {
            if name != "SlidesOperation" {
                assert_eq!(definition, &core["definitions"][name], "{name}");
            }
        }
        let referenced: BTreeSet<String> = referenced_definitions(&schema).into_iter().collect();
        assert_eq!(referenced, keys(&schema["definitions"]));
        assert!(!definitions.contains_key("SlidesImageSpec"));
        let revision = &transaction["definitions"]["PackageRevision"];
        let base_revision = &schema["properties"]["baseRevision"];
        for key in ["type", "properties", "required"] {
            assert_eq!(base_revision[key], revision[key], "baseRevision {key}");
        }
        assert_eq!(
            pptx_edit_operations(),
            offered
                .iter()
                .map(|branch| branch["properties"]["op"]["enum"][0].as_str().unwrap())
                .collect::<Vec<_>>()
        );
    }

    /// The bounds the generated schema states are the core's limits, each
    /// on the field it bounds.
    #[test]
    fn schema_bounds_are_the_core_limits() {
        let schema = schema();
        let limits = crate::glass_slides::RESOURCE_LIMITS;
        let properties = &schema["properties"];
        for op in ["set_font_size", "insert_text_box"] {
            let font_size = edit_field(&schema, op, "font_size");
            assert_eq!(font_size["minimum"], limits.min_font_size, "{op}");
            assert_eq!(font_size["maximum"], limits.max_font_size, "{op}");
        }
        assert_eq!(
            edit_field(&schema, "replace_notes_text", "occurrence")["minimum"],
            1.0
        );
        assert_eq!(edit_field(&schema, "insert_table", "rows")["minItems"], 1);
        assert_eq!(properties["edits"]["minItems"], 1);
        assert_eq!(
            properties["edits"]["maxItems"],
            limits.max_transaction_operations
        );
        assert_eq!(properties["slides"]["maxItems"], limits.max_created_slides);
        let chart = &edit_field(&schema, "insert_chart", "chart")["properties"];
        assert_eq!(chart["categories"]["maxItems"], limits.max_chart_points);
        assert_eq!(chart["series"]["maxItems"], limits.max_chart_series);
        let assertion = edit_field(&schema, "add_assertion", "assertion");
        assert_eq!(
            assertion["properties"]["id"]["maxLength"],
            limits.max_assertion_name_chars
        );
        let scope = &schema["definitions"]["SlidesAssertionScope"];
        for (kind, field) in [("slides", "parts"), ("shapes", "anchors")] {
            let items = &variant(scope, "kind", kind)["properties"][field];
            assert_eq!(items["minItems"], 1, "{kind}");
            assert_eq!(
                items["maxItems"], limits.max_assertion_scope_items,
                "{kind}"
            );
        }
        let predicate = &schema["definitions"]["SlidesAssertionPredicate"];
        let inset = &variant(predicate, "kind", "within_safe_margin")["properties"]["inset_pt"];
        assert_eq!(inset["minimum"], 0.0);
        let families = &variant(predicate, "kind", "fonts_within")["properties"]["families"];
        assert_eq!(families["maxItems"], limits.max_assertion_values);
        assert_eq!(
            families["items"]["maxLength"],
            limits.max_assertion_name_chars
        );
        let colors = &variant(predicate, "kind", "colors_within")["properties"]["colors"];
        assert_eq!(colors["maxItems"], limits.max_assertion_values);
    }

    /// Field lock (the op-tag lock lives in `tests/slides_contract_locks.rs`):
    /// glassSlides.ts types each core operation, the host-only one too, with
    /// exactly the fields its generated schema branch names, so a field
    /// renamed in the core (say `body` to `bullets`) fails here instead of
    /// the UI sending what `deny_unknown_fields` refuses.
    #[test]
    fn typescript_operation_fields_are_the_core_fields() {
        let core =
            serde_json::to_value(schemars::schema_for!(crate::glass_slides::SlidesOperation))
                .unwrap();
        let core_fields: BTreeMap<String, BTreeSet<String>> = core["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|branch| {
                let tag = branch["properties"]["op"]["enum"][0].as_str().unwrap();
                (tag.to_owned(), keys(&branch["properties"]))
            })
            .collect();
        let ts = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/ipc/glassSlides.ts"),
        )
        .unwrap();
        let union = ts
            .split_once("export type SlidesOperation =")
            .and_then(|(_, rest)| rest.split("export interface").next())
            .expect("glassSlides.ts exports the SlidesOperation union");
        let union = regex::Regex::new(r"(?s)/\*.*?\*/")
            .unwrap()
            .replace_all(union, "");
        let field = regex::Regex::new(r"(\w+)\??\s*:").unwrap();
        let ts_fields: BTreeMap<String, BTreeSet<String>> =
            regex::Regex::new(r"\{\s*op:\s*'(\w+)'([^}]*)\}")
                .unwrap()
                .captures_iter(&union)
                .map(|member| {
                    let mut fields: BTreeSet<String> = field
                        .captures_iter(&member[2])
                        .map(|name| name[1].to_owned())
                        .collect();
                    fields.insert("op".into());
                    (member[1].to_owned(), fields)
                })
                .collect();
        assert!(core_fields.contains_key(HOST_ONLY_OPERATION));
        assert_eq!(
            ts_fields, core_fields,
            "glassSlides.ts drifted from the core"
        );
    }

    /// Value lock for `insert_shape`: the schema's `geometry` enum names
    /// exactly glassSlides.ts's `SlidesPresetGeometry` members (which
    /// `tests/slides_contract_locks.rs` locks to the core's variants), each
    /// one the core parses, and its editing `fill` pattern admits exactly
    /// the fills the core accepts. Assertions also accept retained opacity.
    /// A model held to a
    /// drifted enum or pattern could never send a value the core takes, or
    /// would send one it refuses.
    #[test]
    fn insert_shape_geometry_and_fill_are_the_core_values() {
        use crate::glass_slides::{
            SlideRect, SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionScope,
            SlidesDocument, SlidesOperation, SlidesPresetGeometry, SlidesTransaction,
        };
        let schema = schema();
        let geometries: BTreeSet<String> =
            enum_values(edit_field(&schema, "insert_shape", "geometry"))
                .iter()
                .map(|value| {
                    serde_json::from_value::<SlidesPresetGeometry>(value.clone())
                        .unwrap_or_else(|_| panic!("the core does not parse geometry {value}"));
                    value.as_str().unwrap().to_owned()
                })
                .collect();
        let ts = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/ipc/glassSlides.ts"),
        )
        .unwrap();
        let union = ts
            .split_once("export type SlidesPresetGeometry =")
            .and_then(|(_, rest)| rest.split(';').next())
            .expect("glassSlides.ts exports SlidesPresetGeometry");
        let members: BTreeSet<String> = regex::Regex::new(r"'(\w+)'")
            .unwrap()
            .captures_iter(union)
            .map(|member| member[1].to_owned())
            .collect();
        assert!(members.len() >= 3, "parsed only {members:?}");
        assert_eq!(
            geometries, members,
            "pptx_edit geometry enum drifted from glassSlides.ts"
        );

        let fill = edit_field(&schema, "insert_shape", "fill")["pattern"]
            .as_str()
            .unwrap();
        let predicate = &schema["definitions"]["SlidesAssertionPredicate"];
        assert_eq!(
            edit_field(&schema, "set_text_format", "color")["pattern"],
            fill
        );
        let assertion_pattern = regex::Regex::new(
            variant(predicate, "kind", "colors_within")["properties"]["colors"]["items"]["pattern"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let pattern = regex::Regex::new(fill).unwrap();
        let source =
            SlidesDocument::open(include_bytes!("../../fixtures/slides/report.pptx").to_vec())
                .unwrap();
        let core_accepts = |fill: &str| {
            source
                .apply(&SlidesTransaction {
                    base_revision: source.revision().clone(),
                    actor: None,
                    edits: vec![SlidesOperation::InsertShape {
                        part: "ppt/slides/slide1.xml".into(),
                        rect: SlideRect {
                            x: 72.0,
                            y: 72.0,
                            width: 100.0,
                            height: 50.0,
                            rotation: 0.0,
                        },
                        geometry: SlidesPresetGeometry::Rect,
                        fill: Some(fill.into()),
                        text: None,
                    }],
                })
                .is_ok()
        };
        let samples = [
            "#1F4E79",
            "#c6d9f1",
            "#AbCdEf",
            "#000000",
            "1F4E79",
            "#1F4E7",
            "#1F4E790",
            "#GGGGGG",
            "#1F4E79\n",
            " #1F4E79",
            "#",
            "",
            "#\u{FF11}F4E79",
            "rgb(0,0,0)",
        ];
        for fill in samples {
            assert_eq!(
                pattern.is_match(fill),
                core_accepts(fill),
                "the pptx_edit fill pattern and the core disagree on {fill:?}"
            );
        }
        for color in samples
            .into_iter()
            .chain(["#FF000080", "#00000000", "#123456GG"])
        {
            let accepted = source
                .apply(&SlidesTransaction {
                    base_revision: source.revision().clone(),
                    actor: None,
                    edits: vec![SlidesOperation::AddAssertion {
                        assertion: SlidesAssertion {
                            id: "color-contract".into(),
                            scope: SlidesAssertionScope::Deck {},
                            predicate: SlidesAssertionPredicate::ColorsWithin {
                                colors: vec![color.into()],
                            },
                        },
                    }],
                })
                .is_ok();
            assert_eq!(
                assertion_pattern.is_match(color),
                accepted,
                "assertion color {color:?}"
            );
        }
        assert_eq!(
            samples.iter().filter(|fill| core_accepts(fill)).count(),
            4,
            "the samples cover both sides"
        );
    }

    /// The package summary agrees with the core: report.pptx's
    /// `vbaProject.bin` is referenced by nothing, so the deck has no macros
    /// until a relationship wires it.
    #[test]
    fn package_summary_reads_macros_from_the_wiring_not_a_file_name() {
        use std::io::{Read as _, Write as _};
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pptx");
        std::fs::write(&report, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        assert_eq!(inspect_pptx_package(&report).unwrap()["hasMacros"], false);

        let rels_part = "ppt/_rels/presentation.xml.rels";
        let mut rels = String::new();
        zip::ZipArchive::new(std::fs::File::open(&report).unwrap())
            .unwrap()
            .by_name(rels_part)
            .unwrap()
            .read_to_string(&mut rels)
            .unwrap();
        let wired = dir.path().join("wired.pptx");
        ooxml::rewrite_zip_with_replacements(
            &report,
            &wired,
            [(
                rels_part.to_string(),
                rels.replace(
                    "</Relationships>",
                    r#"<Relationship Id="rIdVba" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/></Relationships>"#,
                )
                .into_bytes(),
            )]
            .into(),
        )
        .unwrap();
        assert_eq!(inspect_pptx_package(&wired).unwrap()["hasMacros"], true);

        // A package the core cannot open still gets its part counts.
        let bare = dir.path().join("bare.pptx");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&bare).unwrap());
        writer
            .start_file(
                "ppt/vbaProject.bin",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"inert").unwrap();
        writer.finish().unwrap();
        let summary = inspect_pptx_package(&bare).unwrap();
        assert_eq!(summary["partCount"], 1);
        assert_eq!(summary["hasMacros"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn human_and_agent_edits_share_core_receipts_and_preserved_parts() {
        let source_bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.pptx");
        std::fs::write(&source, source_bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(source_bytes.to_vec()).unwrap();
        let anchor = document.descriptor().slides[0].shapes[0].anchor.clone();
        let input = serde_json::json!({"path": source, "baseRevision": document.revision(), "edits":[{"op":"set_text","anchor":anchor,"text":"Shared core revision"}, {"op":"set_font_size","anchor":anchor,"font_size":32.25}]});
        let parsed = parse_pptx_edit_input(&input).unwrap();
        let expected = document
            .apply(parsed.transaction.as_ref().unwrap())
            .unwrap();
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(dir.path().to_path_buf());
        let sandbox = Arc::new(Mutex::new(sandbox));
        let publications = Arc::new(PublicationRefusalCheck::new(
            Default::default(),
            String::new(),
            Default::default(),
            sandbox.clone(),
        ));
        let tool = PptxEditTool::with_cwd(sandbox, None, publications);
        let result = tool.execute(input).await;
        assert!(result.success, "{result:?}");
        let value: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let saved = std::fs::read(value["path"].as_str().unwrap()).unwrap();
        assert_eq!(saved, expected.0.source_bytes());
        assert_eq!(
            value["receipt"]["output_revision"],
            serde_json::to_value(expected.1.output_revision).unwrap()
        );
        assert_eq!(
            value["receipt"]["preservation"]["untouched_parts_byte_identical"],
            true
        );
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        let verification = crate::agent::artifact_verify_tool::verify_artifact(
            Path::new(value["path"].as_str().unwrap()),
            &["Shared core revision".into()],
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(verification["ok"], true);
    }

    /// PowerPoint refuses a file whose extension disagrees with its main
    /// content type, so no pptx_edit path may write one: replacements and
    /// typed edits keep the package's format, a misnamed source cannot
    /// default to its misnamed extension, and creation writes only .pptx.
    #[tokio::test]
    async fn output_extension_must_match_the_package_content_type() {
        const PPTX: &str =
            "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
        const PPTM: &str = "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml";
        const POTX: &str =
            "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml";
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pptx");
        std::fs::write(&report, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let content_types = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&report).unwrap()).unwrap();
            zip_text(&mut archive, "[Content_Types].xml").unwrap()
        };
        assert!(content_types.contains(PPTX));
        let repackage = |name: &str, content_type: &str| {
            let path = dir.path().join(name);
            ooxml::rewrite_zip_with_replacements(
                &report,
                &path,
                BTreeMap::from([(
                    "[Content_Types].xml".to_string(),
                    content_types.replace(PPTX, content_type).into_bytes(),
                )]),
            )
            .unwrap();
            path
        };
        let macro_deck = repackage("macro.pptm", PPTM);
        let template = repackage("template.potx", POTX);
        let misnamed = repackage("misnamed.pptx", PPTM);
        let sources: Vec<_> = [&report, &macro_deck, &template, &misnamed]
            .iter()
            .map(|path| (path.to_path_buf(), std::fs::read(path).unwrap()))
            .collect();
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(dir.path().to_path_buf());
        let sandbox = Arc::new(Mutex::new(sandbox));
        let publications = Arc::new(PublicationRefusalCheck::new(
            Default::default(),
            String::new(),
            Default::default(),
            sandbox.clone(),
        ));
        let tool = PptxEditTool::with_cwd(sandbox, None, publications);
        let replace = serde_json::json!([{"find": "Revenue", "replace": "Checked revenue"}]);
        let typed = |source: &Path| {
            let document =
                crate::glass_slides::SlidesDocument::open(std::fs::read(source).unwrap()).unwrap();
            let anchor = document.descriptor().slides[0].shapes[0].anchor.clone();
            (
                serde_json::json!(document.revision()),
                serde_json::json!([{"op": "set_text", "anchor": anchor, "text": "Checked title"}]),
            )
        };
        let (macro_revision, macro_edits) = typed(&macro_deck);
        let (misnamed_revision, misnamed_edits) = typed(&misnamed);
        let output = |name: &str| dir.path().join(name);
        let slides = serde_json::json!([{"title": "Roadmap"}]);
        let refused = [
            (
                serde_json::json!({"path": macro_deck, "outputPath": output("a.pptx"), "replacements": replace}),
                ".pptm",
            ),
            (
                serde_json::json!({"path": report, "outputPath": output("b.pptm"), "replacements": replace}),
                ".pptx",
            ),
            (
                serde_json::json!({"path": report, "outputPath": output("c.potx"), "replacements": replace}),
                ".pptx",
            ),
            (
                serde_json::json!({"path": template, "outputPath": output("d.pptx"), "replacements": replace}),
                ".potx",
            ),
            (
                serde_json::json!({"path": misnamed, "replacements": replace}),
                ".pptm",
            ),
            (
                serde_json::json!({"path": macro_deck, "outputPath": output("e.pptx"), "baseRevision": macro_revision, "edits": macro_edits}),
                ".pptm",
            ),
            (
                serde_json::json!({"path": misnamed, "baseRevision": misnamed_revision, "edits": misnamed_edits}),
                ".pptm",
            ),
            (
                serde_json::json!({"outputPath": output("f.pptm"), "slides": slides}),
                ".pptx",
            ),
            (
                serde_json::json!({"outputPath": output("g.potx"), "slides": slides}),
                ".pptx",
            ),
        ];
        for (input, required) in refused {
            let result = tool.execute(input.clone()).await;
            let error = result.error.clone().unwrap_or_default();
            assert!(!result.success, "wrote a mismatched package: {input}");
            assert!(
                error.contains(&format!("requires the {required} extension")),
                "{input}: {error}"
            );
        }
        let mut entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        let mut expected: Vec<_> = sources.iter().map(|(path, _)| path.clone()).collect();
        expected.sort();
        assert_eq!(entries, expected, "a refused call left a file behind");
        for (path, bytes) in &sources {
            assert_eq!(&std::fs::read(path).unwrap(), bytes);
        }

        let accepted = [
            serde_json::json!({"path": macro_deck, "replacements": replace}),
            serde_json::json!({"path": template, "outputPath": output("h.potx"), "replacements": replace}),
            serde_json::json!({"path": macro_deck, "outputPath": output("i.pptm"), "baseRevision": macro_revision, "edits": macro_edits}),
            serde_json::json!({"outputPath": output("j.pptx"), "slides": slides}),
        ];
        for input in accepted {
            let result = tool.execute(input.clone()).await;
            assert!(result.success, "{input}: {result:?}");
        }
        assert!(dir.path().join("macro_v02.pptm").exists());
    }

    /// The docx race, closed for pptx too: the gate admitted a default-version
    /// edit, another writer took the next name, and the allocator's fallback
    /// is a candidate a resource rule denies. Neither the exact-replacement
    /// nor the typed-edit default may publish it.
    #[tokio::test]
    async fn default_version_refuses_a_denied_candidate_after_the_next_name_is_taken() {
        use super::super::config::AgentConfig;
        use super::super::tool_gate::{ToolGate, ToolGateDecision};
        use super::super::types::PermissionMode;
        use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};
        use crate::security::TrustManager;

        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("deck.pptx");
        std::fs::write(&source, bytes).unwrap();
        let occupied = dir.path().join("deck_v02.pptx");
        let denied = dir.path().join("deck_v03.pptx");
        let trust = Arc::new(Mutex::new(TrustManager::new()));
        trust
            .lock()
            .add_resource_policy(
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Deny,
                denied.to_string_lossy().into(),
            )
            .unwrap();
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let config = AgentConfig {
            permission_mode: Some(PermissionMode::Auto),
            working_directory: Some(dir.path().to_string_lossy().into()),
            ..AgentConfig::default()
        };
        let session = uuid::Uuid::new_v4().to_string();
        let gate = ToolGate::for_test(
            config.clone(),
            session.clone(),
            Vec::new(),
            Some(trust.clone()),
            Some(sandbox.clone()),
        );
        let publications = Arc::new(PublicationRefusalCheck::new(
            config,
            session,
            trust,
            sandbox.clone(),
        ));
        let tool = PptxEditTool::with_cwd(
            sandbox,
            Some(dir.path().to_string_lossy().into()),
            publications,
        );
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let anchor = document.descriptor().slides[0].shapes[0].anchor.clone();
        let inputs = [
            serde_json::json!({"path": source, "replacements": [{"find": "Revenue", "replace": "Checked revenue"}]}),
            serde_json::json!({"path": source, "baseRevision": document.revision(),
                "edits": [{"op": "set_text", "anchor": anchor, "text": "Checked title"}]}),
        ];
        for input in inputs {
            let _ = std::fs::remove_file(&occupied);
            assert!(matches!(
                gate.decision(&tool, &input, &tool.intent(&input)),
                ToolGateDecision::Allowed
            ));
            std::fs::write(&occupied, b"Other writer's deck").unwrap();
            let result = tool.execute(input).await;
            assert!(
                !result.success,
                "the denied candidate was published: {:?}",
                result.output
            );
            assert!(!denied.exists());
            assert_eq!(std::fs::read(&occupied).unwrap(), b"Other writer's deck");
        }
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// An approval covers the name the gate judged. A Default-mode edit
    /// under AlwaysAsk publishes its approved default name; once another
    /// writer takes the judged name after approval, the allocator's
    /// fallback is refused, because nobody was asked about it.
    #[tokio::test]
    async fn approved_default_version_refuses_an_unapproved_fallback_name() {
        use super::super::config::AgentConfig;
        use super::super::tool_gate::{ToolGate, ToolGateDecision};
        use super::super::types::PermissionMode;
        use crate::security::trust::TrustPolicy;
        use crate::security::TrustManager;

        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("deck.pptx");
        std::fs::write(&source, bytes).unwrap();
        let trust = Arc::new(Mutex::new(TrustManager::new()));
        trust
            .lock()
            .set_policy("pptx_edit".into(), TrustPolicy::AlwaysAsk)
            .unwrap();
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let config = AgentConfig {
            permission_mode: Some(PermissionMode::Default),
            working_directory: Some(dir.path().to_string_lossy().into()),
            ..AgentConfig::default()
        };
        let session = uuid::Uuid::new_v4().to_string();
        let gate = ToolGate::for_test(
            config.clone(),
            session.clone(),
            Vec::new(),
            Some(trust.clone()),
            Some(sandbox.clone()),
        );
        let publications = Arc::new(PublicationRefusalCheck::new(
            config,
            session,
            trust,
            sandbox.clone(),
        ));
        let tool = PptxEditTool::with_cwd(
            sandbox,
            Some(dir.path().to_string_lossy().into()),
            publications.clone(),
        );
        let input = serde_json::json!({"path": source,
            "replacements": [{"find": "Revenue", "replace": "Checked revenue"}]});
        // What the loop does before asking: judge the call and record it.
        let judge = || {
            let intent = tool.intent(&input);
            assert!(matches!(
                gate.decision(&tool, &input, &intent),
                ToolGateDecision::NeedsApproval(_)
            ));
            publications.note_judged(AdmittedCall::judged(&tool, &input, intent));
        };

        judge();
        let approved = tool.execute(input.clone()).await;
        assert!(approved.success, "{approved:?}");
        assert!(dir.path().join("deck_v02.pptx").exists());

        judge();
        let taken = dir.path().join("deck_v03.pptx");
        std::fs::write(&taken, b"Other writer's deck").unwrap();
        let result = tool.execute(input).await;
        let error = result.error.clone().unwrap_or_default();
        assert!(
            !result.success,
            "an unapproved fallback was published: {result:?}"
        );
        assert!(error.contains("deck_v03.pptx is taken"), "{error}");
        assert!(!dir.path().join("deck_v04.pptx").exists());
        assert_eq!(std::fs::read(&taken).unwrap(), b"Other writer's deck");
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    #[test]
    fn replacement_occurrence_uses_presentation_order_on_reordered_real_deck() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("reordered.pptx");
        std::fs::write(
            &source,
            include_bytes!("../../fixtures/slides/reordered.pptx"),
        )
        .unwrap();
        let result = edit_pptx_default(
            &source,
            &[TextReplacement {
                find: "Revenue".into(),
                replace: "First in presentation".into(),
                occurrence: Some(1),
            }],
            &|_| Ok(()),
        )
        .unwrap();
        let output = crate::glass_slides::SlidesDocument::open(
            std::fs::read(result["path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert!(output
            .plain_text()
            .unwrap()
            .contains("First in presentation"));
        assert_eq!(
            result["receipt"]["preservation"]["untouched_parts_byte_identical"],
            true
        );
    }
    #[test]
    fn replacements_ignore_shape_names_and_relationship_metadata() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.pptx");
        let output = dir.path().join("output.pptx");
        std::fs::write(&source, bytes).unwrap();
        for find in ["Title 1", "rId1", "http://schemas.openxmlformats.org"] {
            for occurrence in [None, Some(1)] {
                assert!(
                    edit_pptx(
                        &source,
                        &output,
                        &[TextReplacement {
                            find: find.into(),
                            replace: "Must never be written".into(),
                            occurrence
                        }]
                    )
                    .is_err(),
                    "matched metadata {find}"
                );
                assert!(!output.exists());
                assert_eq!(std::fs::read(&source).unwrap(), bytes);
            }
        }
    }

    #[test]
    fn explicit_version_can_create_a_new_output_directory() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.pptx");
        let output = dir.path().join("new-folder/version.pptx");
        std::fs::write(&source, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        edit_pptx(
            &source,
            &output,
            &[TextReplacement {
                find: "Revenue".into(),
                replace: "Verified revenue".into(),
                occurrence: None,
            }],
        )
        .unwrap();
        assert!(output.exists());
    }

    #[cfg(unix)]
    #[test]
    fn typed_and_exact_edits_refuse_source_through_symlink_parent_alias() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let source = alias.join("source.pptx");
        let output = real.join("source.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let transaction = crate::glass_slides::SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![crate::glass_slides::SlidesOperation::SetText {
                anchor: document.descriptor().slides[0].shapes[0].anchor.clone(),
                text: "Refused source overwrite".into(),
            }],
        };
        let child = real.join("child");
        std::fs::create_dir(&child).unwrap();
        let child_alias = dir.path().join("child-alias");
        std::os::unix::fs::symlink(&child, &child_alias).unwrap();
        let mixed = child_alias.join("../source.pptx");
        for output in [&output, &mixed] {
            assert!(
                edit_pptx_transaction(&source, Some(output), &transaction, &|_| Ok(()))
                    .unwrap_err()
                    .contains("overwrite the source")
            );
            assert!(edit_pptx(
                &source,
                output,
                &[TextReplacement {
                    find: "Revenue".into(),
                    replace: "Refused".into(),
                    occurrence: None,
                }]
            )
            .unwrap_err()
            .contains("overwrite the source"));
        }
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's JSON for slide structure edits reaches the core and
    /// saves a verified version in the new order, with the deletion and the
    /// saved order in the receipt.
    #[test]
    fn slide_structure_edits_parse_and_save_a_verified_version() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("deck.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let input = parse_pptx_edit_input(&serde_json::json!({
            "path": source, "baseRevision": document.revision(),
            "edits": [
                {"op": "move_slide", "part": "ppt/slides/slide2.xml"},
                {"op": "move_slide", "part": "ppt/slides/slide1.xml", "after": "ppt/slides/slide2.xml"},
                {"op": "delete_slide", "part": "ppt/slides/slide1.xml"}
            ]
        }))
        .unwrap();
        let result =
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(())).unwrap();
        assert_eq!(result["slideCount"], 1);
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        assert_eq!(
            result["receipt"]["removed_slides"],
            serde_json::json!(["ppt/slides/slide1.xml"])
        );
        assert_eq!(
            result["receipt"]["slide_order"],
            serde_json::json!(["ppt/slides/slide2.xml"])
        );
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        assert_eq!(saved.descriptor().slides[0].title, "Table and link");
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's set_layout JSON returns the placeholder remap in the
    /// receipt, and reset_placeholders reaches the core: on report.pptx,
    /// whose 4:3 master body leaves the 16:9 slide, it refuses and writes
    /// nothing.
    #[test]
    fn layout_remap_and_reset_reach_the_core_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("deck.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let edit = |op: serde_json::Value| {
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": [op]
            }))
            .unwrap();
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let result = edit(serde_json::json!({
            "op": "set_layout", "part": "ppt/slides/slide1.xml",
            "layout_part": "ppt/slideLayouts/slideLayout6.xml"
        }))
        .unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        let remap = &result["receipt"]["layout_remap"];
        assert_eq!(remap[1]["anchor"]["shape_id"], "3");
        assert_eq!(remap[1]["matched"], false);
        assert_eq!(remap[1]["materialized_geometry"], false);
        let before = std::fs::read_dir(dir.path()).unwrap().count();
        let refusal = edit(serde_json::json!({
            "op": "reset_placeholders", "part": "ppt/slides/slide1.xml"
        }))
        .unwrap_err();
        assert!(
            refusal.contains("Cannot reset ppt/slides/slide1.xml"),
            "{refusal}"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
    }

    /// The pptx-atomic-02 eval asks for a new slide titled "Appendix" after
    /// slide 1 of its seed. The model's insert_slide JSON, using the layout
    /// inspection reports for slide 1, saves a verified version whose slide
    /// count and titles are the ones the task asserts.
    #[test]
    fn insert_slide_solves_the_pptx_atomic_02_seed() {
        let bytes = include_bytes!("../../evals/doc-tasks/pptx-atomic-02/seed/deck2.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("deck2.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let first = &document.descriptor().slides[0];
        let input = parse_pptx_edit_input(&serde_json::json!({
            "path": source, "baseRevision": document.revision(),
            "edits": [{
                "op": "insert_slide", "layout_part": first.layout_part,
                "after": first.part, "title": "Appendix"
            }]
        }))
        .unwrap();
        let result =
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(())).unwrap();
        assert_eq!(result["slideCount"], 3);
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        assert_eq!(
            result["receipt"]["created_slides"],
            serde_json::json!(["ppt/slides/slide3.xml"])
        );
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        let titles: Vec<&str> = saved
            .descriptor()
            .slides
            .iter()
            .map(|slide| slide.title.as_str())
            .collect();
        assert_eq!(titles, ["Slide One", "Appendix", "Slide Two"]);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's insert_text_box and insert_shape JSON reaches the core:
    /// the saved version holds both objects on top of slide 1 under the ids
    /// the receipt's created_shapes names, and an off-slide box or a fill
    /// that is not #RRGGBB is refused, writing nothing.
    #[test]
    fn shape_authoring_saves_a_verified_version_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let slide = "ppt/slides/slide1.xml";
        let rect =
            serde_json::json!({"x": 72, "y": 300, "width": 288, "height": 60, "rotation": 0});
        let edit = |edits: serde_json::Value| {
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": edits
            }))?;
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let result = edit(serde_json::json!([
            {"op": "insert_text_box", "part": slide, "rect": rect, "text": "Source: 10-K", "font_size": 12},
            {"op": "insert_shape", "part": slide, "rect": rect, "geometry": "round_rect", "fill": "#1F4E79", "text": "Up 12%"}
        ]))
        .unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        assert_eq!(
            result["receipt"]["created_shapes"],
            serde_json::json!([
                {"part": slide, "shape_id": "6"},
                {"part": slide, "shape_id": "7"}
            ])
        );
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        let names: Vec<&str> = saved.descriptor().slides[0].shapes[4..]
            .iter()
            .map(|shape| shape.name.as_str())
            .collect();
        assert_eq!(names, ["TextBox 6", "Rounded Rectangle 7"]);
        for (edits, quoted) in [
            (
                serde_json::json!([{"op": "insert_text_box", "part": slide, "rect": {"x": 700, "y": 0, "width": 100, "height": 20, "rotation": 0}, "text": "Off"}]),
                "must lie on the slide",
            ),
            (
                serde_json::json!([{"op": "insert_shape", "part": slide, "rect": rect, "geometry": "rect", "fill": "navy"}]),
                "#RRGGBB",
            ),
        ] {
            let error = edit(edits).unwrap_err();
            assert!(error.contains(quoted), "{error}");
        }
        let files = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(
            files, 2,
            "only the source and the one verified version exist"
        );
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// Value lock for `set_z_order`: the schema's `position` enum names
    /// exactly glassSlides.ts's `SlidesZOrder` members (which
    /// `tests/slides_contract_locks.rs` locks to the core's variants), each
    /// one the core parses.
    #[test]
    fn set_z_order_positions_are_the_core_values() {
        let schema = schema();
        let positions: BTreeSet<String> =
            enum_values(edit_field(&schema, "set_z_order", "position"))
                .iter()
                .map(|value| {
                    serde_json::from_value::<crate::glass_slides::SlidesZOrder>(value.clone())
                        .unwrap_or_else(|_| panic!("the core does not parse position {value}"));
                    value.as_str().unwrap().to_owned()
                })
                .collect();
        let ts = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/ipc/glassSlides.ts"),
        )
        .unwrap();
        let union = ts
            .split_once("export type SlidesZOrder =")
            .and_then(|(_, rest)| rest.split(';').next())
            .expect("glassSlides.ts exports SlidesZOrder");
        let members: BTreeSet<String> = regex::Regex::new(r"'(\w+)'")
            .unwrap()
            .captures_iter(union)
            .map(|member| member[1].to_owned())
            .collect();
        assert_eq!(members.len(), 4, "parsed only {members:?}");
        assert_eq!(
            positions, members,
            "pptx_edit position enum drifted from glassSlides.ts"
        );
    }

    /// The model's set_z_order JSON reaches the core and saves a verified
    /// version with the object restacked; insert_image is refused by name,
    /// before anything is read or written, saying where pictures come from.
    #[test]
    fn set_z_order_saves_a_verified_version_and_insert_image_is_refused() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let slide = "ppt/slides/slide1.xml";
        let input = parse_pptx_edit_input(&serde_json::json!({
            "path": source, "baseRevision": document.revision(), "edits": [
                {"op": "set_z_order", "anchor": {"part": slide, "shape_id": "5"}, "position": "back"}
            ]
        }))
        .unwrap();
        let result =
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(())).unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        let order: Vec<&str> = saved.descriptor().slides[0]
            .shapes
            .iter()
            .map(|shape| shape.anchor.shape_id.as_str())
            .collect();
        assert_eq!(order, ["5", "2", "3", "4"]);
        for image in [
            serde_json::json!({"bytes": [137, 80, 78, 71], "alt_text": "Chart"}),
            serde_json::json!({"path": "/tmp/chart.png"}),
        ] {
            let error = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": [
                    {"op": "set_z_order", "anchor": {"part": slide, "shape_id": "5"}, "position": "front"},
                    {"op": "insert_image", "part": slide, "image": image}
                ]
            }))
            .unwrap_err();
            assert!(
                error.contains("insert_image is not a pptx_edit operation")
                    && error.contains("Insert > Picture"),
                "{error}"
            );
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    /// Value lock for `set_text_format`: the schema's `alignment` enum names
    /// exactly glassSlides.ts's `SlidesTextAlignment` members (which
    /// `tests/slides_contract_locks.rs` locks to the core's variants), each
    /// one the core parses, and its `color` pattern admits exactly the
    /// colours the core accepts.
    #[test]
    fn set_text_format_alignment_and_color_are_the_core_values() {
        use crate::glass_slides::{
            SlidesAnchor, SlidesDocument, SlidesOperation, SlidesTextAlignment, SlidesTransaction,
        };
        let schema = schema();
        let alignments: BTreeSet<String> =
            enum_values(edit_field(&schema, "set_text_format", "alignment"))
                .iter()
                .map(|value| {
                    serde_json::from_value::<SlidesTextAlignment>(value.clone())
                        .unwrap_or_else(|_| panic!("the core does not parse alignment {value}"));
                    value.as_str().unwrap().to_owned()
                })
                .collect();
        let ts = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/ipc/glassSlides.ts"),
        )
        .unwrap();
        let union = ts
            .split_once("export type SlidesTextAlignment =")
            .and_then(|(_, rest)| rest.split(';').next())
            .expect("glassSlides.ts exports SlidesTextAlignment");
        let members: BTreeSet<String> = regex::Regex::new(r"'(\w+)'")
            .unwrap()
            .captures_iter(union)
            .map(|member| member[1].to_owned())
            .collect();
        assert_eq!(members.len(), 4, "parsed only {members:?}");
        assert_eq!(
            alignments, members,
            "pptx_edit alignment enum drifted from glassSlides.ts"
        );

        let pattern = regex::Regex::new(
            edit_field(&schema, "set_text_format", "color")["pattern"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let source =
            SlidesDocument::open(include_bytes!("../../fixtures/slides/report.pptx").to_vec())
                .unwrap();
        let core_accepts = |color: &str| {
            source
                .apply(&SlidesTransaction {
                    base_revision: source.revision().clone(),
                    actor: None,
                    edits: vec![SlidesOperation::SetTextFormat {
                        anchor: SlidesAnchor {
                            part: "ppt/slides/slide1.xml".into(),
                            shape_id: "2".into(),
                        },
                        bold: None,
                        italic: None,
                        color: Some(color.into()),
                        alignment: None,
                    }],
                })
                .is_ok()
        };
        let samples = [
            "#1F4E79",
            "#c00000",
            "#AbCdEf",
            "1F4E79",
            "#1F4E7",
            "#1F4E790",
            "#GGGGGG",
            "#1F4E79\n",
            " #1F4E79",
            "#",
            "",
            "red",
        ];
        for color in samples {
            assert_eq!(
                pattern.is_match(color),
                core_accepts(color),
                "the pptx_edit color pattern and the core disagree on {color:?}"
            );
        }
        assert_eq!(
            samples.iter().filter(|color| core_accepts(color)).count(),
            3,
            "the samples cover both sides"
        );
    }

    /// The model's set_text_format JSON reaches the core: the saved version's
    /// linked text box is bold, coloured and right-aligned and keeps its
    /// hyperlink, and a request with no value or a colour that is not
    /// #RRGGBB is refused, writing nothing.
    #[test]
    fn set_text_format_saves_a_verified_version_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let anchor = serde_json::json!({"part": "ppt/slides/slide2.xml", "shape_id": "4"});
        let edit = |edits: serde_json::Value| {
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": edits
            }))?;
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let result = edit(serde_json::json!([
            {"op": "set_text_format", "anchor": anchor, "bold": true, "color": "#C00000", "alignment": "right"}
        ]))
        .unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        let linked = &saved.descriptor().slides[1].shapes[2];
        assert_eq!(linked.anchor.shape_id, "4");
        let paragraph = &linked.paragraphs[0];
        assert_eq!(paragraph.alignment, "r");
        let run = &paragraph.runs[0];
        assert_eq!(
            (run.weight, run.italic, run.color.as_str()),
            (700, false, "#C00000")
        );
        assert_eq!(run.hyperlink.as_deref(), Some("https://example.com/report"));
        for (edits, quoted) in [
            (
                serde_json::json!([{"op": "set_text_format", "anchor": anchor}]),
                "at least one of bold, italic, color or alignment",
            ),
            (
                serde_json::json!([{"op": "set_text_format", "anchor": anchor, "color": "red"}]),
                "#RRGGBB",
            ),
        ] {
            let error = edit(edits).unwrap_err();
            assert!(error.contains(quoted), "{error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's set_table_cell_text JSON reaches the core: the saved
    /// version's table reads the new cell text by the zero-based row and
    /// column the inspection lists, and a cell outside the grid or an object
    /// that is not a table is refused, writing nothing.
    #[test]
    fn set_table_cell_text_saves_a_verified_version_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let table = serde_json::json!({"part": "ppt/slides/slide2.xml", "shape_id": "3"});
        let edit = |edits: serde_json::Value| {
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": edits
            }))?;
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let result = edit(serde_json::json!([
            {"op": "set_table_cell_text", "anchor": table, "row": 1, "column": 1, "text": "125"}
        ]))
        .unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        let cells: Vec<Vec<String>> = saved.descriptor().slides[1].shapes[1]
            .table
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text()).collect())
            .collect();
        assert_eq!(cells, [["Metric", "Value"], ["Revenue", "125"]]);
        for (edits, quoted) in [
            (
                serde_json::json!([{"op": "set_table_cell_text", "anchor": table, "row": 2, "column": 0, "text": "x"}]),
                "has 2 rows and 2 columns",
            ),
            (
                serde_json::json!([{"op": "set_table_cell_text", "anchor": {"part": "ppt/slides/slide2.xml", "shape_id": "4"}, "row": 0, "column": 0, "text": "x"}]),
                "is not a table the engine reads into cells",
            ),
        ] {
            let error = edit(edits).unwrap_err();
            assert!(error.contains(quoted), "{error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's insert_table JSON reaches the core: the saved version
    /// holds the table on top of slide 1, read into its cells under the id
    /// the receipt's created_shapes names, and a ragged table or a turned
    /// box is refused, writing nothing.
    #[test]
    fn insert_table_saves_a_verified_version_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let slide = "ppt/slides/slide1.xml";
        let rect =
            serde_json::json!({"x": 72, "y": 120, "width": 432, "height": 90, "rotation": 0});
        let edit = |edits: serde_json::Value| {
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": edits
            }))?;
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let result = edit(serde_json::json!([
            {"op": "insert_table", "part": slide, "rect": rect, "header": true,
             "rows": [["Metric", "FY25"], ["Revenue", "120"]]}
        ]))
        .unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        assert_eq!(
            result["receipt"]["created_shapes"],
            serde_json::json!([{"part": slide, "shape_id": "6"}])
        );
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        let table = saved.descriptor().slides[0].shapes.last().unwrap();
        assert_eq!(
            (table.name.as_str(), table.kind.as_str()),
            ("Table 6", "table")
        );
        let cells: Vec<Vec<String>> = table
            .table
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text()).collect())
            .collect();
        assert_eq!(cells, [["Metric", "FY25"], ["Revenue", "120"]]);
        for (edits, quoted) in [
            (
                serde_json::json!([{"op": "insert_table", "part": slide, "rect": rect, "header": false, "rows": [["a", "b"], ["c"]]}]),
                "the same number of cells",
            ),
            (
                serde_json::json!([{"op": "insert_table", "part": slide, "rect": {"x": 72, "y": 120, "width": 432, "height": 90, "rotation": 90}, "header": false, "rows": [["a"]]}]),
                "cannot be rotated",
            ),
            (
                serde_json::json!([{"op": "insert_table", "part": slide, "rect": rect, "rows": [["a"]]}]),
                "missing field `header`",
            ),
        ] {
            let error = edit(edits).unwrap_err();
            assert!(error.contains(quoted), "{error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's add_assertion and remove_assertion JSON reach the core:
    /// the assertion is stored and its receipt evaluates it; a later edit's
    /// receipt re-checks it when the edit touches its scope, failing an
    /// overflow with the anchor; a malformed assertion refuses, writing
    /// nothing.
    #[test]
    fn assertions_are_stored_and_rechecked_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let edit = |path: &std::path::Path, edits: serde_json::Value| {
            let document =
                crate::glass_slides::SlidesDocument::open(std::fs::read(path).unwrap()).unwrap();
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": path, "baseRevision": document.revision(), "edits": edits
            }))?;
            edit_pptx_transaction(path, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let body = serde_json::json!({"part": "ppt/slides/slide1.xml", "shape_id": "4"});
        let added = edit(
            &source,
            serde_json::json!([{"op": "add_assertion", "assertion": {
                "id": "callout-fits", "scope": {"kind": "shapes", "anchors": [body]},
                "predicate": {"kind": "text_fits"}
            }}]),
        )
        .unwrap();
        assert_eq!(added["receipt"]["verification"]["passed"], true);
        let result = &added["receipt"]["assertions"][0];
        assert_eq!(result["assertion"]["id"], "callout-fits");
        assert_eq!(result["status"], "pass", "{result}");
        assert_eq!(result["browser_agreement"], "stale");
        let saved = std::path::PathBuf::from(added["path"].as_str().unwrap());
        let overflowed = edit(
            &saved,
            serde_json::json!([{"op": "set_text", "anchor": body, "text": "A callout far too long for its small rounded box, which now runs past the bottom edge of the box"}]),
        )
        .unwrap();
        let result = &overflowed["receipt"]["assertions"][0];
        assert_eq!(result["status"], "fail", "{result}");
        assert_eq!(result["subjects"][0]["anchor"], body);
        let overflowed = std::path::PathBuf::from(overflowed["path"].as_str().unwrap());
        let removed = edit(
            &overflowed,
            serde_json::json!([{"op": "remove_assertion", "id": "callout-fits"}]),
        )
        .unwrap();
        assert_eq!(removed["receipt"]["verification"]["passed"], true);
        let files = std::fs::read_dir(dir.path()).unwrap().count();
        for (edits, quoted) in [
            (
                serde_json::json!([{"op": "add_assertion", "assertion": {"id": "t", "scope": {"kind": "shapes", "anchors": [body]}, "predicate": {"kind": "has_title"}}}]),
                "has_title checks slides",
            ),
            (
                serde_json::json!([{"op": "add_assertion", "assertion": {"id": "t", "scope": {"kind": "deck"}, "predicate": {"kind": "text_fits", "inset_pt": 4}}}]),
                "unknown field `inset_pt`",
            ),
            (
                serde_json::json!([{"op": "remove_assertion", "id": "never-added"}]),
                "no assertion 'never-added'",
            ),
        ] {
            let error = edit(&source, edits).unwrap_err();
            assert!(error.contains(quoted), "{error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), files);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's insert_chart JSON reaches the core, and so does its
    /// update_chart_data: each saves a verified version, the chart reopens
    /// with the table the model sent, the update rewrites only the slide and
    /// its tags part, and a malformed table or a turned box is refused,
    /// writing nothing.
    #[test]
    fn insert_and_update_chart_save_verified_versions_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let slide = "ppt/slides/slide1.xml";
        let rect =
            serde_json::json!({"x": 60, "y": 150, "width": 420, "height": 230, "rotation": 0});
        let chart = serde_json::json!({
            "kind": "column", "title": "Revenue", "categories": ["North", "South"],
            "series": [{"name": "FY25", "values": [120.5, 98]}], "number_format": "$#,##0"
        });
        let edit = |path: &std::path::Path, edits: serde_json::Value| {
            let document =
                crate::glass_slides::SlidesDocument::open(std::fs::read(path).unwrap()).unwrap();
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": path, "baseRevision": document.revision(), "edits": edits
            }))?;
            edit_pptx_transaction(path, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let inserted = edit(
            &source,
            serde_json::json!([{"op": "insert_chart", "part": slide, "rect": rect, "chart": chart}]),
        )
        .unwrap();
        assert_eq!(inserted["receipt"]["verification"]["passed"], true);
        let anchor = serde_json::json!({"part": slide, "shape_id": "6"});
        assert_eq!(
            inserted["receipt"]["created_shapes"],
            serde_json::json!([anchor])
        );
        let saved = std::path::PathBuf::from(inserted["path"].as_str().unwrap());
        let reopened =
            crate::glass_slides::SlidesDocument::open(std::fs::read(&saved).unwrap()).unwrap();
        let shape = reopened.descriptor().slides[0].shapes.last().unwrap();
        assert_eq!(
            (shape.name.as_str(), shape.kind.as_str()),
            ("Chart 6", "chart")
        );
        assert_eq!(
            shape.chart,
            Some(
                serde_json::from_value::<crate::glass_slides::SlidesChartSpec>(chart.clone())
                    .unwrap()
            )
        );
        let pie = serde_json::json!({
            "kind": "pie", "categories": ["North", "South"],
            "series": [{"name": "Share", "values": [60, 40]}]
        });
        let updated = edit(
            &saved,
            serde_json::json!([{"op": "update_chart_data", "anchor": anchor, "chart": pie}]),
        )
        .unwrap();
        assert_eq!(updated["receipt"]["verification"]["passed"], true);
        let mut patched: Vec<String> =
            serde_json::from_value(updated["receipt"]["preservation"]["parts_patched"].clone())
                .unwrap();
        patched.sort();
        assert_eq!(patched, [slide, "ppt/tags/tag1.xml"]);
        let files = std::fs::read_dir(dir.path()).unwrap().count();
        for (edits, quoted) in [
            (
                serde_json::json!([{"op": "insert_chart", "part": slide, "rect": rect, "chart": {"kind": "pie", "categories": ["a"], "series": [{"name": "s", "values": [-1]}]}}]),
                "must not be negative",
            ),
            (
                serde_json::json!([{"op": "insert_chart", "part": slide, "rect": {"x": 60, "y": 150, "width": 420, "height": 230, "rotation": 5}, "chart": chart}]),
                "cannot be rotated",
            ),
            (
                serde_json::json!([{"op": "insert_chart", "part": slide, "rect": rect, "chart": {"kind": "column", "categories": ["a"], "series": [{"name": "s", "values": [1]}], "colours": ["red"]}}]),
                "unknown field `colours`",
            ),
            (
                serde_json::json!([{"op": "update_chart_data", "anchor": {"part": slide, "shape_id": "2"}, "chart": chart}]),
                "redraws a chart GlassSlides drew",
            ),
        ] {
            let error = edit(&source, edits).unwrap_err();
            assert!(error.contains(quoted), "{error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), files);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    /// The model's replace_notes_text JSON reaches the core: occurrence picks
    /// the match, the saved version reads the new notes, and a find that
    /// repeats without an occurrence is refused with the count, writing
    /// nothing.
    #[test]
    fn replace_notes_text_saves_a_verified_version_through_pptx_edit() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let first = &document.descriptor().slides[0];
        assert!(first.notes_editable);
        let call = |find: &str, occurrence: Option<u32>| {
            let mut edit = serde_json::json!({
                "op": "replace_notes_text", "part": first.part,
                "find": find, "replace": "evidence",
            });
            if let Some(occurrence) = occurrence {
                edit["occurrence"] = serde_json::json!(occurrence);
            }
            let input = parse_pptx_edit_input(&serde_json::json!({
                "path": source, "baseRevision": document.revision(), "edits": [edit],
            }))
            .unwrap();
            edit_pptx_transaction(&source, None, &input.transaction.unwrap(), &|_| Ok(()))
        };
        let result = call("source", Some(1)).unwrap();
        assert_eq!(result["receipt"]["verification"]["passed"], true);
        let saved = std::fs::read(result["path"].as_str().unwrap()).unwrap();
        let saved = crate::glass_slides::SlidesDocument::open(saved).unwrap();
        assert_eq!(
            saved.descriptor().slides[0].notes,
            "Original speaker note & evidence context"
        );
        let error = call("o", None).unwrap_err();
        assert!(error.contains("occurs 3 times"), "{error}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn byte_budget_refusal_writes_no_file_and_leaves_no_trace() {
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.pptx");
        std::fs::write(&source, bytes).unwrap();
        let document = crate::glass_slides::SlidesDocument::open(bytes.to_vec()).unwrap();
        let transaction = crate::glass_slides::SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![crate::glass_slides::SlidesOperation::SetText {
                anchor: document.descriptor().slides[0].shapes[0].anchor.clone(),
                text: "Refused by byte budget".into(),
            }],
        };
        // A zero budget forces the atomic admission refusal for any real deck.
        let error = edit_pptx_transaction_with_budget(&source, None, &transaction, 0, &|_| Ok(()))
            .unwrap_err();
        assert!(error.contains("byte budget exceeded"), "{error}");
        // No version file was created and the source is untouched: the only
        // file in the temp dir is still the source itself.
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(entries, vec![source.clone()]);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }
}
