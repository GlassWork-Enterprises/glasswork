//! Retained-package DOCX semantics shared by GlassWork UI and agent facades.
//!
//! GlassDocx is deliberately bytes-in and host-agnostic. It owns the source
//! package, exposes stable WordprocessingML anchors, and never imports Tauri,
//! GlassWork policy, filesystem paths, or agent code.

mod alternate_content;
#[cfg(test)]
mod anchor_compat_tests;
mod anchor_drift;
mod breaks;
mod comments;
#[cfg(test)]
mod conformance_tests;
mod create;
mod create_images;
mod fields;
mod formatted_text;
mod header_footer;
mod image_edit;
mod image_placements;
mod limitations;
mod notes_fields;
mod numbering;
mod operations;
mod package;
#[cfg(test)]
mod paragraph_walk_tests;
mod replace_all;
mod revisions;
mod sections;
mod session;
mod styles;
mod table_edit;
mod tables;
mod text_span;
mod tracked_objects;
mod wml;
mod xml_text;

pub use crate::opc_package::{OpcError, OpcErrorKind};
pub use alternate_content::{DocxAlternate, DocxAlternateBranch};
pub use breaks::DocxBreakKind;
pub use create::{DocxCreateSpec, DocxNewParagraph, BUILT_IN_STYLES};
pub use create_images::{
    validate_alt_text, validate_display_size, DocxBodyImage, DocxFirstPageHeader, DocxImageFormat,
    DocxImageSpec, EMU_PER_TWIP, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS,
    MAX_CREATE_HEADER_TEXT_CHARS, MAX_CREATE_IMAGES, MAX_CREATE_IMAGE_BYTES,
    MAX_CREATE_IMAGE_HEIGHT_TWIPS, MAX_CREATE_IMAGE_TOTAL_BYTES, MAX_CREATE_IMAGE_WIDTH_TWIPS,
    MAX_IMAGE_ALT_TEXT_BYTES,
};
pub use fields::{DocxDocumentProperty, DocxFieldSpec};
pub use formatted_text::DocxTextRun;
pub use image_edit::{DocxImageOffsetTwips, MAX_IMAGE_EDIT_TWIPS};
pub use image_placements::{
    DocxImageAxisPosition, DocxImageGeometry, DocxImageGeometryStatus, DocxImagePlacement,
    DocxImagePlacementInspection, DocxImagePlacementKind, DocxImagePosition, DocxImageSizeTwips,
};
pub use notes_fields::{DocxBookmark, DocxField, DocxFieldForm, DocxFieldKind, DocxNote};
pub use operations::{
    DocxChangeSummary, DocxEditReceipt, DocxOperation, DocxOperationOutcome, DocxTransaction,
    DocxVerification,
};
pub use package::{DocxPreservationReport, DocxRevision};
pub use replace_all::DocxReplacements;
pub use revisions::{
    DocxChangeIdentity, DocxReviewVerb, DocxRevisionKey, DocxRevisionKind, DocxTrackedChange,
};
pub use sections::{DocxHeaderFooterRef, DocxSection, DocxSectionStart};
pub use session::{
    verify_transaction, DocxEvent, DocxEventKind, DocxEventPage, DocxSession, DocxSessionLimits,
    EditSession, EditSessionError, EditSessionErrorCode, EditSessionEvent, EditSessionEventKind,
    EditSessionEventPage, EditSessionLimits, GlassDocxError, GlassDocxErrorCode, SessionDocument,
    SessionReceipt, SessionTransaction,
};
pub use table_edit::{DocxColumnPosition, DocxRowPosition, DocxTableAction};
pub use tables::DocxTableSpec;
pub use text_span::DocxTextPoint;
pub use wml::{
    DocxAlignment, DocxHeaderFooterKind, DocxHeaderFooterVariant, DocxHighlight, DocxIndent,
    DocxLineSpacing, DocxListKind, DocxNoteKind, DocxOrientation, DocxPageMargins, DocxPageSetup,
    DocxPageSize, DocxParagraphFormat, DocxRunFormat, DocxSpacing, DocxVerticalAlign,
};

use package::{Package, PackageLimits};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub const MAX_SOURCE_BYTES: usize = 128 * 1024 * 1024;
/// The main document part every anchor outside a header, footer, note or
/// comment names.
pub const MAIN_DOCUMENT_PART: &str = "word/document.xml";
const MAX_PARTS: usize = 20_000;
const MAX_PART_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 512 * 1024 * 1024;
const MAX_PARAGRAPHS: usize = 100_000;

const LIMITS: PackageLimits = PackageLimits {
    max_source_bytes: MAX_SOURCE_BYTES,
    max_parts: MAX_PARTS,
    max_part_bytes: MAX_PART_BYTES,
    max_expanded_bytes: MAX_EXPANDED_BYTES,
};

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxFormat {
    Docx,
    Docm,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxPartKind {
    MainDocument,
    Header,
    Footer,
    Footnotes,
    Endnotes,
    Comments,
    Other,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxCapabilities {
    pub retained_package: bool,
    pub semantic_inspection: bool,
    pub search: bool,
    pub text_selection: bool,
    pub links: bool,
    pub stable_citations: bool,
    pub comments: bool,
    pub tracked_changes: bool,
    pub edits: bool,
    /// Accept/reject of tracked changes through `apply`.
    pub review: bool,
    pub versioned_saving: bool,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxResourceLimits {
    pub max_source_bytes: usize,
    pub max_parts: usize,
    pub max_part_bytes: usize,
    pub max_expanded_bytes: usize,
    pub max_paragraphs: usize,
}

/// Where in a document something is: a part, a paragraph within it, and
/// optionally a run range within that paragraph.
///
/// `run_start`/`run_end` are half-open indices into `DocxParagraph.runs` as
/// the reader records them — text-bearing runs, plus text-less runs inside
/// hyperlinks or tracked changes — so a range can only be taken from a read
/// model, never counted from prose. `set_paragraph_text` and `add_comment`
/// honour a range; `delete_paragraph` and `insert_paragraph` refuse one.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct DocxAnchor {
    #[cfg_attr(feature = "schema", schemars(schema_with = "docx_anchor_kind_schema"))]
    pub kind: String,
    // The doc comments of these two travel in every tool schema, so they
    // say only what a caller does. Version 2 counts explicit hyphen/tab
    // tokens as characters; absent version-1 anchors must not reuse their
    // old offsets.
    /// Copy this and `revision` from inspection: they guard character
    /// offsets and which paragraph is meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_version: Option<u32>,
    // Names the revision the anchor was read from ([`anchor_revision`]).
    // A write refuses one read from another revision; an anchor without it
    // is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub part: String,
    pub paragraph_id: Option<String>,
    pub run_start: Option<usize>,
    pub run_end: Option<usize>,
    pub bookmark: Option<String>,
    pub text: Option<String>,
}

/// What an anchor read from `revision` carries as its `revision`: the
/// first 16 hex digits of the content hash, short enough to sit on every
/// paragraph a caller reads.
pub fn anchor_revision(revision: &DocxRevision) -> String {
    revision.content_hash.chars().take(16).collect()
}

/// An anchor as callers held it before anchors carried a revision.
#[cfg(test)]
pub(crate) fn unbound(anchor: &DocxAnchor) -> DocxAnchor {
    DocxAnchor {
        revision: None,
        ..anchor.clone()
    }
}

/// A paragraph as it compares with itself read from another revision.
#[cfg(test)]
pub(crate) fn across_revisions(paragraph: &DocxParagraph) -> DocxParagraph {
    DocxParagraph {
        anchor: unbound(&paragraph.anchor),
        ..paragraph.clone()
    }
}

#[cfg(feature = "schema")]
fn docx_anchor_kind_schema(_: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
    schemars::schema::SchemaObject {
        instance_type: Some(schemars::schema::InstanceType::String.into()),
        enum_values: Some(vec![serde_json::Value::String("docx".into())]),
        ..Default::default()
    }
    .into()
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxChangeKind {
    Inserted,
    Deleted,
    /// Content inside a `w:moveFrom` container: shown struck at its old place.
    MovedFrom,
    /// Content inside a `w:moveTo` container: shown inserted at its new place.
    MovedTo,
}

/// One revision as WordprocessingML attributes it: what kind, by whom,
/// when. `author`/`date` are the container's own attributes, absent when
/// the writer omitted them.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxChange {
    pub kind: DocxChangeKind,
    pub author: Option<String>,
    pub date: Option<String>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxRun {
    pub index: usize,
    pub text: String,
    /// The formatting fields are the run's DIRECT formatting (its own
    /// `w:rPr`), not what its style or the document defaults give it. The
    /// five value fields are left out of the JSON when the run sets none,
    /// so an inspect page spends no bytes on them.
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// The run's own Latin font (`w:rFonts w:ascii`). `None` when it names
    /// none, or names a theme font, which wins over an explicit one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// The run's own `w:sz`, in half-points (24 is 12 pt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size_half_points: Option<u16>,
    /// The run's own `w:color`: `RRGGBB` or `auto`. `None` when it has
    /// none, or a theme colour, which wins over the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<DocxHighlight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<DocxVerticalAlign>,
    /// The innermost tracked-change container this run sits in.
    pub change: Option<DocxChange>,
    pub hyperlink: Option<String>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxListLabel {
    pub level: usize,
    pub text: Option<String>,
    pub suffix: String,
    pub format: String,
    pub warning: Option<String>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxParagraph {
    pub anchor: DocxAnchor,
    pub ordinal: usize,
    /// Enclosing paragraph for text-box content; ordinals use XML closing order.
    #[serde(default)]
    pub parent_paragraph_id: Option<String>,
    pub part_kind: DocxPartKind,
    pub text: String,
    pub style_id: Option<String>,
    /// Effective numbering after direct properties and paragraph-style inheritance.
    /// A direct or inherited numId=0 cancels numbering and is reported as None.
    pub numbering_id: Option<String>,
    #[serde(default)]
    pub numbering_level: Option<usize>,
    #[serde(default)]
    pub list_label: Option<DocxListLabel>,
    /// The paragraph's own `w:jc`. Absent means its style decides, which
    /// reads as left in a left-to-right document.
    #[serde(default)]
    pub alignment: Option<DocxAlignment>,
    /// The paragraph's own indents, spacing and pagination; left out of the
    /// JSON when it sets none.
    #[serde(default, skip_serializing_if = "DocxParagraphLayout::is_empty")]
    pub layout: DocxParagraphLayout,
    /// A revision on the paragraph mark itself (`w:pPr/w:rPr/w:ins` and
    /// kin): the paragraph was inserted, or joins its neighbour on accept.
    pub mark_change: Option<DocxChange>,
    pub runs: Vec<DocxRun>,
    pub bookmarks: Vec<String>,
    pub comment_ids: Vec<String>,
    pub explicit_page_breaks: usize,
    pub in_table: bool,
    pub table_ordinal: Option<usize>,
    /// Which copy of a text box Word saved twice (`mc:AlternateContent`)
    /// this paragraph is. Ordinals count both copies; search reads only
    /// the `choice` one, and edits there reach both.
    #[serde(default)]
    pub alternate: Option<DocxAlternate>,
}

/// A paragraph's DIRECT layout: the values its own `w:pPr` writes, not what
/// its style, list level or the document defaults give it. Each value is
/// left out of the JSON when the paragraph does not set it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxParagraphLayout {
    /// `w:ind`, with `w:start`/`w:end` read as left/right and `w:hanging`
    /// as a negative first line. An indent given only in character units
    /// (`*Chars`) reads as absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indent: Option<DocxIndent>,
    /// `w:spacing`. Spacing given only as automatic or in line units reads
    /// as absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<DocxSpacing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_with_next: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_lines: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_break_before: Option<bool>,
}

impl DocxParagraphLayout {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxTable {
    pub ordinal: usize,
    pub part: String,
    pub row_count: usize,
    pub cell_count: usize,
    pub paragraph_ordinals: Vec<usize>,
    pub rows: Vec<DocxTableRow>,
    /// How many leading rows repeat at the top of each page (`w:tblHeader`
    /// on each, from the first row on). A header row after a plain row does
    /// not repeat in Word and is not counted.
    #[serde(default)]
    pub header_rows: usize,
    /// The table grid's column widths (`w:tblGrid/w:gridCol`), in order. A
    /// grid column without a width reads as 0; a table without a grid reads
    /// as empty.
    #[serde(default)]
    pub column_widths_twips: Vec<u32>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxTableRow {
    pub ordinal: usize,
    pub cells: Vec<DocxTableCell>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxTableCell {
    pub ordinal: usize,
    pub text: String,
    pub paragraph_ordinals: Vec<usize>,
    pub column_span: usize,
    /// `w:vMerge`: this cell starts a vertically merged cell, or continues
    /// the one above it. Absent for a cell that is not merged vertically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_merge: Option<DocxVerticalMerge>,
}

/// A cell's part in a vertical merge, as `w:vMerge` records it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxVerticalMerge {
    Restart,
    Continue,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxImage {
    pub part: String,
    pub content_type: String,
    pub byte_size: usize,
    pub content_hash: String,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxLinkKind {
    External,
    Bookmark,
    Package,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxLink {
    pub anchor: DocxAnchor,
    pub run_index: usize,
    pub target: String,
    pub kind: DocxLinkKind,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxComment {
    pub id: String,
    pub author: Option<String>,
    pub date: Option<String>,
    /// Current reading text, excluding tracked deletions and move-source content.
    pub text: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub paragraph_id: Option<String>,
    #[serde(default)]
    pub durable_id: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub date_utc: Option<String>,
    /// Retained comment paragraphs include attributed deletions and insertions.
    #[serde(default)]
    pub paragraphs: Vec<DocxParagraph>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxStructure {
    pub part_count: usize,
    pub expanded_bytes: usize,
    pub section_count: usize,
    pub paragraph_count: usize,
    pub run_count: usize,
    pub table_count: usize,
    pub table_row_count: usize,
    pub table_cell_count: usize,
    pub image_count: usize,
    pub link_count: usize,
    pub header_count: usize,
    pub footer_count: usize,
    pub comment_count: usize,
    /// Every revision element a review pass has to resolve: `w:ins`, `w:del`,
    /// `w:moveFrom` and `w:moveTo` containers and marks (paragraph and table
    /// row), every property-change record (`rPrChange`, `pPrChange`,
    /// `sectPrChange`, `tblPrChange`, `tblPrExChange`, `trPrChange`,
    /// `tcPrChange`, `tblGridChange`), `numberingChange`, `cellIns`,
    /// `cellDel` and `cellMerge`. Move range markers are not counted (they
    /// pair a moveFrom with its moveTo), and nothing under a property
    /// change's original is — that is history, not a change to resolve.
    pub tracked_change_count: usize,
    pub bookmark_count: usize,
    pub explicit_page_break_count: usize,
    pub has_macros: bool,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxDescriptor {
    pub format: DocxFormat,
    pub title: Option<String>,
    pub capabilities: DocxCapabilities,
    pub limits: DocxResourceLimits,
    pub structure: DocxStructure,
    pub paragraphs: Vec<DocxParagraph>,
    pub tables: Vec<DocxTable>,
    pub images: Vec<DocxImage>,
    pub links: Vec<DocxLink>,
    pub comments: Vec<DocxComment>,
    /// Unsupported or inconsistent graph remains readable; mutation is refused.
    #[serde(default)]
    pub comment_thread_warning: Option<String>,
    /// Revision-bound identities, including complete grouped moves.
    pub tracked_changes: Vec<DocxTrackedChange>,
    /// Indexing failures never make an otherwise readable source inaccessible.
    pub review_warnings: Vec<String>,
    /// The paragraph styles this document defines: what `format_paragraph`
    /// accepts, and what a styles gallery offers.
    #[serde(default)]
    pub paragraph_styles: Vec<DocxParagraphStyle>,
    /// The font names the document's font table (`word/fontTable.xml`)
    /// declares, in its order: the fonts it was written with, which a font
    /// picker offers first. Declared is not installed or embedded.
    #[serde(default)]
    pub fonts: Vec<String>,
    /// What this document refuses, or where an edit reaches less or more
    /// than it names, known before any edit. Read once per open; the
    /// descriptor an edit step rebuilds leaves it empty.
    #[serde(default)]
    pub limitations: Vec<DocxLimitation>,
    /// Whether every limitation check ran. False when one could not read
    /// its part (`review_warnings` says which), and on the descriptor an
    /// edit step rebuilds: an absent code then means unknown, not absent.
    #[serde(default)]
    pub limitations_complete: bool,
}

/// One thing a host or agent should know before editing this document.
/// Presence only: nothing here is a validity or rendering check.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxLimitation {
    pub code: DocxLimitationCode,
    /// What it means for an edit, in words a person or an agent can act on.
    pub detail: String,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxLimitationCode {
    /// The package carries a digital signature, which saving any edit
    /// breaks. The signature is never checked.
    DigitallySigned,
    /// `set_header_footer` refuses the header: the first section's default
    /// header holds more than lines of text, page numbers and counts and
    /// one leading picture.
    RichDefaultHeader,
    /// The same for the footer, which the page-number control also sets.
    RichDefaultFooter,
    /// A section has a different first page (`w:titlePg`), which shows its
    /// first-page header and footer, not the default ones.
    FirstPageHeaderFooter,
    /// Odd and even pages differ (`w:evenAndOddHeaders`): even pages show
    /// the even-page header and footer, not the default ones.
    EvenPageHeaderFooter,
    /// More than one section: `set_page_setup` changes every section unless
    /// it names one, and
    /// `set_header_footer` sets one section's (the first unless it names
    /// another).
    MultipleSections,
    /// Not in Word 2013+ format (compatibility mode 15): replying to a
    /// comment and resolving or reopening one refuse. Adding and deleting
    /// comments still work.
    LegacyCommentCompatibility,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxParagraphStyle {
    pub id: String,
    /// The name Word shows ("heading 1"); the id when the style has none.
    pub name: String,
    /// Marked `w:qFormat`: one of the styles Word puts in its gallery.
    pub quick: bool,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxSearchHit {
    pub anchor: DocxAnchor,
    pub excerpt: String,
    pub paragraph_ordinal: usize,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxResolvedAnchor {
    pub anchor: DocxAnchor,
    pub paragraph: DocxParagraph,
    pub label: String,
}

/// An owned DOCX package and its semantic read model. Keeping the original
/// bytes is the D0 preservation guarantee: no read path rebuilds the ZIP, and
/// every write (`apply`) is a pure function of one revision that yields a new
/// handle rather than mutating this one.
pub struct DocxDocument {
    source: Vec<u8>,
    revision: DocxRevision,
    descriptor: DocxDescriptor,
}

impl std::fmt::Debug for DocxDocument {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DocxDocument")
            .field("revision", &self.revision)
            .field("structure", &self.descriptor.structure)
            .finish_non_exhaustive()
    }
}

impl DocxDocument {
    pub fn open(source: Vec<u8>) -> Result<Self, String> {
        let package = Package::open(&source, LIMITS).map_err(open_refusal)?;
        let revision = DocxRevision::of(&source);
        let mut descriptor = build_descriptor(&package)?;
        let mut parts: Vec<_> = package
            .part_names()
            .filter(|name| is_semantic_part(name))
            .collect();
        parts.sort_by_key(|name| part_sort_key(name));
        for part in parts {
            match package
                .xml(part)
                .map_err(|error| error.to_string())
                .and_then(|xml| revisions::tracked_changes(part, xml, &revision))
            {
                Ok(changes) => descriptor.tracked_changes.extend(changes),
                Err(error) => descriptor.review_warnings.push(format!("{part}: {error}")),
            }
        }
        // A check that cannot read its part still lets the document open;
        // its warning and the completeness flag say the list is partial.
        let (found, unchecked) = limitations::read(&package, &descriptor.structure);
        descriptor.limitations = found;
        descriptor.limitations_complete = unchecked.is_empty();
        descriptor.review_warnings.extend(unchecked);
        // Every anchor a caller can read is cut from one of these two.
        let read_from = anchor_revision(&revision);
        let paragraphs = descriptor.paragraphs.iter_mut().map(|p| &mut p.anchor);
        let links = descriptor.links.iter_mut().map(|link| &mut link.anchor);
        for anchor in paragraphs.chain(links) {
            anchor.revision = Some(read_from.clone());
        }
        Ok(Self {
            revision,
            source,
            descriptor,
        })
    }

    pub fn descriptor(&self) -> &DocxDescriptor {
        &self.descriptor
    }

    /// The exact bytes this handle was opened from.
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }

    pub fn revision(&self) -> &DocxRevision {
        &self.revision
    }

    /// The retained package, inflated again from the source bytes. Writes
    /// mutate this scratch copy, never the handle.
    pub(crate) fn package(&self) -> Result<Package, String> {
        Package::open(&self.source, LIMITS).map_err(|error| error.to_string())
    }

    /// The XML of every part the reader draws text from — main document,
    /// headers, footers, footnotes, endnotes, comments — in archive order.
    /// One inflation; the host facade's find/replace walks these.
    pub fn semantic_parts(&self) -> Result<Vec<(String, String)>, String> {
        let package = self.package()?;
        package
            .part_names()
            .filter(|name| is_semantic_part(name))
            .map(|name| {
                package
                    .xml(name)
                    .map(|xml| (name.to_string(), xml.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn table_candidates(&self) -> Vec<crate::glass_tabular::TableCandidate> {
        self.descriptor
            .tables
            .iter()
            .filter(|table| table.row_count > 0 && table.cell_count > 0)
            .map(|table| {
                let column_count = table
                    .rows
                    .iter()
                    .map(|row| row.cells.iter().map(|cell| cell.column_span).sum::<usize>())
                    .max()
                    .unwrap_or(0);
                let preview = table
                    .rows
                    .iter()
                    .take(6)
                    .map(|row| {
                        row.cells
                            .iter()
                            .map(|cell| cell.text.clone())
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                crate::glass_tabular::TableCandidate {
                    id: format!("docx:{}:{}", table.part, table.ordinal),
                    source_kind: crate::glass_tabular::TableSourceKind::Docx,
                    label: format!("Table {}", table.ordinal + 1),
                    anchor: crate::glass_tabular::TableAnchor {
                        source_kind: crate::glass_tabular::TableSourceKind::Docx,
                        page_number: None,
                        bbox: None,
                        part: Some(table.part.clone()),
                        table_ordinal: Some(table.ordinal),
                    },
                    row_count: table.row_count,
                    column_count,
                    confidence: 1.0,
                    extraction_note: "Structural WordprocessingML table; the data-first XLSX flattens merged-cell layout while retaining values and source anchors."
                        .to_string(),
                    preview,
                }
            })
            .collect()
    }

    pub fn capture_table(&self, id: &str) -> Result<crate::glass_tabular::TableSnapshot, String> {
        let candidate = self
            .table_candidates()
            .into_iter()
            .find(|candidate| candidate.id == id)
            .ok_or_else(|| "DOCX table is not present in this source revision.".to_string())?;
        let table = self
            .descriptor
            .tables
            .iter()
            .find(|table| {
                candidate.anchor.table_ordinal == Some(table.ordinal)
                    && candidate.anchor.part.as_deref() == Some(table.part.as_str())
            })
            .ok_or_else(|| "DOCX table is not present in this source revision.".to_string())?;
        let cells = table
            .rows
            .iter()
            .flat_map(|row| {
                row.cells.iter().scan(0usize, |column_index, cell| {
                    let current = *column_index;
                    *column_index += cell.column_span.max(1);
                    Some(crate::glass_tabular::TableCell {
                        row_index: row.ordinal,
                        column_index: current,
                        text: cell.text.clone(),
                        row_span: 1,
                        column_span: cell.column_span.max(1),
                        anchor: crate::glass_tabular::TableCellAnchor {
                            table: candidate.anchor.clone(),
                            row_index: row.ordinal,
                            column_index: current,
                            text: Some(cell.text.clone()),
                            paragraph_ids: Some(
                                cell.paragraph_ordinals
                                    .iter()
                                    .filter_map(|ordinal| self.descriptor.paragraphs.get(*ordinal))
                                    .filter_map(|paragraph| paragraph.anchor.paragraph_id.clone())
                                    .collect(),
                            ),
                        },
                    })
                })
            })
            .collect::<Vec<_>>();
        Ok(crate::glass_tabular::TableSnapshot {
            candidate,
            source_hash: format!("{:x}", Sha256::digest(&self.source)),
            cells,
            diagnostics: vec![
                "Values came from retained DOCX table cells; the original DOCX was not rewritten."
                    .to_string(),
            ],
        })
    }

    pub fn plain_text(&self) -> String {
        self.descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| {
                !paragraph.text.trim().is_empty() && !paragraph.is_alternate_fallback()
            })
            .map(|paragraph| paragraph.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn search(&self, query: &str, max_results: usize) -> Vec<DocxSearchHit> {
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let query_folded = query.to_lowercase();
        self.descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| {
                !paragraph.is_alternate_fallback()
                    && paragraph.text.to_lowercase().contains(&query_folded)
            })
            .take(max_results.clamp(1, 500))
            .map(|paragraph| DocxSearchHit {
                anchor: DocxAnchor {
                    text: Some(query.to_string()),
                    ..paragraph.anchor.clone()
                },
                excerpt: excerpt(&paragraph.text, query),
                paragraph_ordinal: paragraph.ordinal,
            })
            .collect()
    }

    /// Resolve a citation: by Word paragraph id, then bookmark, then
    /// fallback text. A stale id still lands somewhere readable.
    pub fn resolve_anchor(&self, anchor: &DocxAnchor) -> Result<DocxResolvedAnchor, String> {
        resolve_in(&self.descriptor, anchor, false)
    }
}

/// Resolve an anchor for a WRITE: like [`DocxDocument::resolve_anchor`],
/// except that an id nothing in the part carries is refused instead of
/// falling through to the text — the fallback anchored an edit on the
/// first paragraph containing the anchor text, verified it there, and
/// reported success. An anchor with no id keeps the text fallback.
pub(crate) fn resolve_anchor_in(
    descriptor: &DocxDescriptor,
    anchor: &DocxAnchor,
) -> Result<DocxResolvedAnchor, String> {
    resolve_in(descriptor, anchor, true)
}

fn resolve_in(
    descriptor: &DocxDescriptor,
    anchor: &DocxAnchor,
    refuse_stale_id: bool,
) -> Result<DocxResolvedAnchor, String> {
    if anchor.kind != "docx" {
        return Err(format!(
            "Anchor kind must be \"docx\", received {:?}. Copy the complete anchor from inspect_docx; do not replace its kind with paragraph or table.",
            anchor.kind
        ));
    }
    let same_part = |paragraph: &&DocxParagraph| paragraph.anchor.part == anchor.part;
    let by_id = anchor.paragraph_id.as_deref().map(|id| {
        descriptor
            .paragraphs
            .iter()
            .filter(same_part)
            .find(|paragraph| paragraph.anchor.paragraph_id.as_deref() == Some(id))
    });
    if let (true, Some(None)) = (refuse_stale_id, &by_id) {
        return Err(format!(
            "paragraph_id {} is not in {} at this revision: the paragraph changed (take its \
             new anchor from receipt.steps[].anchor) or the id was inspected from another \
             document (ids belong to the handle they came from; inspect this one)",
            anchor.paragraph_id.as_deref().unwrap_or_default(),
            anchor.part
        ));
    }
    let paragraph = by_id
        .flatten()
        .or_else(|| {
            anchor.bookmark.as_deref().and_then(|bookmark| {
                descriptor
                    .paragraphs
                    .iter()
                    .filter(same_part)
                    .find(|paragraph| paragraph.bookmarks.iter().any(|value| value == bookmark))
            })
        })
        .or_else(|| {
            anchor
                .text
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .and_then(|text| {
                    let text = text.to_lowercase();
                    descriptor
                        .paragraphs
                        .iter()
                        .filter(same_part)
                        .filter(|paragraph| !paragraph.is_alternate_fallback())
                        .find(|paragraph| paragraph.text.to_lowercase().contains(&text))
                })
        })
        .ok_or_else(|| {
            format!(
                "GlassDocx could not resolve the citation in {}.",
                anchor.part
            )
        })?;

    if refuse_stale_id
        && paragraph.anchor.text_version.is_some()
        && anchor.text_version != paragraph.anchor.text_version
    {
        return Err("This paragraph's character offsets changed in DOCX contract 25. Inspect again and copy the complete anchor, including text_version, before editing.".into());
    }

    if let Some(run_end) = anchor.run_end {
        if run_end > paragraph.runs.len() {
            return Err(wml::run_end_refusal(run_end, paragraph.runs.len()));
        }
    }
    if let (Some(run_start), Some(run_end)) = (anchor.run_start, anchor.run_end) {
        if run_start > run_end {
            return Err(wml::empty_range_refusal(run_start, run_end));
        }
    }

    Ok(DocxResolvedAnchor {
        anchor: DocxAnchor {
            text_version: paragraph.anchor.text_version,
            revision: paragraph.anchor.revision.clone(),
            paragraph_id: paragraph.anchor.paragraph_id.clone(),
            bookmark: anchor
                .bookmark
                .clone()
                .or_else(|| paragraph.bookmarks.first().cloned()),
            text: anchor.text.clone().or_else(|| Some(paragraph.text.clone())),
            ..anchor.clone()
        },
        paragraph: paragraph.clone(),
        label: anchor
            .bookmark
            .as_deref()
            .map(|bookmark| format!("Bookmark {bookmark}"))
            .unwrap_or_else(|| format!("Paragraph {}", paragraph.ordinal + 1)),
    })
}

/// Word's wording for the two package refusals a user fixes in Word, chosen
/// by the typed kind; every other package failure keeps its own message.
fn open_refusal(error: OpcError) -> String {
    match error.kind {
        OpcErrorKind::EncryptedPackage => "This Word document is password-protected or \
             rights-managed, and GlassDocx does not decrypt documents. Remove the protection \
             in Word, save, and open it again."
            .to_string(),
        OpcErrorKind::LegacyCompoundFile => "This is a legacy binary file, such as a Word \
             97-2003 .doc, not a .docx package. Open it in Word, save it as a Word Document \
             (.docx), and open that copy."
            .to_string(),
        _ => error.message,
    }
}

pub(crate) fn build_descriptor(package: &Package) -> Result<DocxDescriptor, String> {
    let content_types = package.xml("[Content_Types].xml")?;
    let has_macros = package.has_part("word/vbaProject.bin");
    let format = if content_types.contains("macroEnabled") || has_macros {
        DocxFormat::Docm
    } else {
        DocxFormat::Docx
    };
    let title = package
        .part("docProps/core.xml")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|xml| first_element_text(xml, b"title").ok().flatten());

    let mut paragraphs = Vec::new();
    let mut stats = ParseStats::default();
    let mut part_names = package
        .part_names()
        .filter(|name| is_semantic_part(name))
        .map(str::to_string)
        .collect::<Vec<_>>();
    part_names.sort_by_key(|name| part_sort_key(name));
    for part_name in part_names {
        if part_name == "word/comments.xml" {
            continue;
        }
        let kind = part_kind(&part_name);
        let relationships = relationships_for_part(package, &part_name)?;
        parse_paragraph_part(
            package.xml(&part_name)?,
            &part_name,
            kind,
            &relationships,
            &mut paragraphs,
            &mut stats,
        )?;
        if paragraphs.len() > MAX_PARAGRAPHS {
            return Err(format!(
                "DOCX has more than {MAX_PARAGRAPHS} paragraphs; inspection was stopped."
            ));
        }
    }
    if stats.section_count == 0 {
        stats.section_count = 1;
    }
    let paragraph_styles = if package.has_part("word/styles.xml") {
        styles::ParagraphStyles::parse(package.xml("word/styles.xml")?)?
    } else {
        styles::ParagraphStyles::default()
    };
    paragraph_styles.apply(&mut paragraphs);
    numbering::apply(package, &paragraph_styles, &mut paragraphs)?;
    let mut comments = package
        .part("word/comments.xml")
        .map(parse_comments)
        .transpose()?
        .unwrap_or_default();
    let mut comment_thread_warning = None;
    match comments::read_threads(package) {
        Ok(metadata) => {
            for comment in &mut comments {
                if let Some(entry) = metadata.get(&comment.id) {
                    comment.parent_id = entry.parent_id.clone();
                    comment.paragraph_id = entry.paragraph_id.clone();
                    comment.durable_id = entry.durable_id.clone();
                    comment.done = entry.done;
                    comment.date_utc = entry.date_utc.clone();
                }
            }
        }
        Err(error) => comment_thread_warning = Some(error),
    }
    match comments::read_comment_paragraphs(package) {
        Ok(mut paragraphs) => {
            for comment in &mut comments {
                comment.paragraphs = paragraphs.remove(&comment.id).unwrap_or_default();
            }
        }
        Err(error) => {
            comment_thread_warning = Some(match comment_thread_warning {
                Some(previous) => format!("{previous}; {error}"),
                None => error,
            });
        }
    }

    let mut images = package
        .part_names()
        .filter(|name| name.starts_with("word/media/") && !name.ends_with('/'))
        .filter_map(|part| package.part(part).map(|bytes| (part, bytes)))
        .map(|(part, bytes)| DocxImage {
            part: part.to_string(),
            content_type: image_content_type(part).to_string(),
            byte_size: bytes.len(),
            content_hash: format!("{:x}", Sha256::digest(bytes)),
        })
        .collect::<Vec<_>>();
    images.sort_by(|left, right| left.part.cmp(&right.part));
    let links = paragraphs
        .iter()
        .flat_map(|paragraph| {
            paragraph.runs.iter().filter_map(move |run| {
                let target = run.hyperlink.as_ref()?;
                Some(DocxLink {
                    anchor: DocxAnchor {
                        run_start: Some(run.index),
                        run_end: Some(run.index + 1),
                        text: Some(run.text.clone()),
                        ..paragraph.anchor.clone()
                    },
                    run_index: run.index,
                    target: target.clone(),
                    kind: if target.starts_with('#') {
                        DocxLinkKind::Bookmark
                    } else if target.starts_with("package://") {
                        DocxLinkKind::Package
                    } else {
                        DocxLinkKind::External
                    },
                })
            })
        })
        .collect::<Vec<_>>();
    let header_count = package
        .part_names()
        .filter(|name| name.starts_with("word/header") && name.ends_with(".xml"))
        .count();
    let footer_count = package
        .part_names()
        .filter(|name| name.starts_with("word/footer") && name.ends_with(".xml"))
        .count();

    Ok(DocxDescriptor {
        format,
        title,
        capabilities: DocxCapabilities {
            retained_package: true,
            semantic_inspection: true,
            search: true,
            text_selection: true,
            links: true,
            stable_citations: true,
            comments: true,
            tracked_changes: true,
            edits: true,
            review: true,
            versioned_saving: false,
        },
        limits: DocxResourceLimits {
            max_source_bytes: MAX_SOURCE_BYTES,
            max_parts: MAX_PARTS,
            max_part_bytes: MAX_PART_BYTES,
            max_expanded_bytes: MAX_EXPANDED_BYTES,
            max_paragraphs: MAX_PARAGRAPHS,
        },
        structure: DocxStructure {
            part_count: package.part_count(),
            expanded_bytes: package.expanded_bytes(),
            section_count: stats.section_count,
            paragraph_count: paragraphs.len(),
            run_count: stats.run_count,
            table_count: stats.tables.len(),
            table_row_count: stats.tables.iter().map(|table| table.row_count).sum(),
            table_cell_count: stats.tables.iter().map(|table| table.cell_count).sum(),
            image_count: images.len(),
            link_count: links.len(),
            header_count,
            footer_count,
            comment_count: comments.len(),
            tracked_change_count: stats.tracked_change_count,
            bookmark_count: stats.bookmark_count,
            explicit_page_break_count: stats.explicit_page_break_count,
            has_macros,
        },
        paragraphs,
        tables: stats.tables,
        images,
        links,
        comments,
        comment_thread_warning,
        tracked_changes: Vec::new(),
        review_warnings: Vec::new(),
        paragraph_styles: if package.has_part("word/styles.xml") {
            wml::paragraph_styles(package.xml("word/styles.xml")?)?
        } else {
            Vec::new()
        },
        fonts: if package.has_part("word/fontTable.xml") {
            wml::font_table_names(package.xml("word/fontTable.xml")?)?
        } else {
            Vec::new()
        },
        limitations: Vec::new(),
        limitations_complete: false,
    })
}

fn image_content_type(part: &str) -> &'static str {
    match part
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        "emf" => "image/emf",
        "wmf" => "image/wmf",
        _ => "application/octet-stream",
    }
}

fn is_semantic_part(name: &str) -> bool {
    name == "word/document.xml"
        || (name.starts_with("word/header") && name.ends_with(".xml"))
        || (name.starts_with("word/footer") && name.ends_with(".xml"))
        || matches!(
            name,
            "word/footnotes.xml" | "word/endnotes.xml" | "word/comments.xml"
        )
}

fn part_sort_key(name: &str) -> (u8, String) {
    let priority = if name == "word/document.xml" {
        0
    } else if name.starts_with("word/header") {
        1
    } else if name.starts_with("word/footer") {
        2
    } else if name == "word/footnotes.xml" {
        3
    } else if name == "word/endnotes.xml" {
        4
    } else {
        5
    };
    (priority, name.to_string())
}

fn part_kind(name: &str) -> DocxPartKind {
    if name == "word/document.xml" {
        DocxPartKind::MainDocument
    } else if name.starts_with("word/header") {
        DocxPartKind::Header
    } else if name.starts_with("word/footer") {
        DocxPartKind::Footer
    } else if name == "word/footnotes.xml" {
        DocxPartKind::Footnotes
    } else if name == "word/endnotes.xml" {
        DocxPartKind::Endnotes
    } else if name == "word/comments.xml" {
        DocxPartKind::Comments
    } else {
        DocxPartKind::Other
    }
}

#[derive(Default)]
struct ParseStats {
    section_count: usize,
    run_count: usize,
    tables: Vec<DocxTable>,
    tracked_change_count: usize,
    bookmark_count: usize,
    explicit_page_break_count: usize,
}

#[derive(Default)]
struct ParagraphBuilder {
    /// Read from one `<w:p/>` tag: see [`settle_self_closed_ids`].
    self_closed: bool,
    has_character_tokens: bool,
    child_ordinals: Vec<usize>,
    paragraph_id: Option<String>,
    text: String,
    style_id: Option<String>,
    numbering_id: Option<String>,
    numbering_level: Option<usize>,
    alignment: Option<DocxAlignment>,
    layout: DocxParagraphLayout,
    /// The reader depth of this paragraph's `w:p`, and of its own `w:pPr`
    /// while that is open: layout is read only from that bag's children,
    /// never from a run's or the mark's `w:rPr` (whose `w:spacing` is
    /// character spacing).
    depth: usize,
    properties_depth: Option<usize>,
    mark_change: Option<DocxChange>,
    runs: Vec<DocxRun>,
    bookmarks: Vec<String>,
    comment_ids: Vec<String>,
    explicit_page_breaks: usize,
    in_table: bool,
    table_ordinal: Option<usize>,
    table_cell: Option<(usize, usize, usize)>,
}

#[derive(Default)]
struct RunBuilder {
    text: String,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    font_family: Option<String>,
    font_size_half_points: Option<u16>,
    color: Option<String>,
    highlight: Option<DocxHighlight>,
    vertical_align: Option<DocxVerticalAlign>,
    change: Option<DocxChange>,
    /// Inside a `w:hyperlink` element, whether or not its target resolved:
    /// a run is recorded for being link content, not for having a URL.
    in_hyperlink: bool,
    hyperlink: Option<String>,
}

#[derive(Debug, Clone)]
struct Relationship {
    target: String,
    external: bool,
}

/// Revision containers and marks: `w:ins`, `w:del`, `w:moveFrom`, `w:moveTo`.
fn change_kind(local_name: &[u8]) -> Option<DocxChangeKind> {
    match local_name {
        b"ins" => Some(DocxChangeKind::Inserted),
        b"del" => Some(DocxChangeKind::Deleted),
        b"moveFrom" => Some(DocxChangeKind::MovedFrom),
        b"moveTo" => Some(DocxChangeKind::MovedTo),
        _ => None,
    }
}

/// Property-change records: the element carries the ORIGINAL properties
/// as history, so nothing inside one is a change context or a change.
fn is_change_record(local_name: &[u8]) -> bool {
    matches!(
        local_name,
        b"rPrChange"
            | b"pPrChange"
            | b"sectPrChange"
            | b"tblPrChange"
            | b"tblPrExChange"
            | b"trPrChange"
            | b"tcPrChange"
            | b"tblGridChange"
            | b"numberingChange"
    )
}

/// Where the walk is when it meets a revision element; decides whether it
/// is a run context, a paragraph-mark revision, or history.
#[derive(Clone, Default)]
struct ChangeContext {
    /// Open `w:ins`/`w:del`/`w:moveFrom`/`w:moveTo` containers around run
    /// content, innermost last. A stack because Word nests them: a `w:del`
    /// by one reviewer inside another's `w:ins`. Closing the inner one must
    /// restore the outer, not clear it.
    stack: Vec<DocxChange>,
    /// Open `w:pPr`/`w:rPr` elements: a revision here is a paragraph mark.
    mark_depth: usize,
    /// Open `w:trPr` elements: a revision here is a table row's.
    row_depth: usize,
    /// Open property-change records: nothing inside counts.
    record_depth: usize,
}

fn parse_paragraph_part(
    xml: &str,
    part: &str,
    kind: DocxPartKind,
    relationships: &HashMap<String, Relationship>,
    paragraphs: &mut Vec<DocxParagraph>,
    stats: &mut ParseStats,
) -> Result<(), String> {
    let mut reader = quick_xml::NsReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut paragraph: Option<ParagraphBuilder> = None;
    let mut run: Option<RunBuilder> = None;
    let mut enclosing = Vec::new();
    let mut text_tag = false;
    let mut textbox_depth = 0usize;
    let mut hyperlink_depth = 0usize;
    let mut hyperlink: Option<String> = None;
    let mut changes = ChangeContext::default();
    let mut table_stack = Vec::<usize>::new();
    let mut row_stack = Vec::<(usize, usize)>::new();
    let mut cell_stack = Vec::<(usize, usize, usize)>::new();
    // quick-xml reports mismatched end tags but not a document that simply
    // stops: a truncated part would otherwise read as an empty one.
    let mut depth = 0usize;
    let mut reading = PartReading {
        part,
        kind,
        first_ordinal: paragraphs.len(),
        seen_ids: HashSet::new(),
        generated: HashMap::new(),
        self_closed: Vec::new(),
        alternates: Vec::new(),
    };
    let mut ordinals = wml::ParagraphOrdinals::default();
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|error| format!("Invalid XML in {part}: {error}"))?;
        let closed = ordinals.close(&event);
        let markup_compatibility = matches!(&namespace, quick_xml::name::ResolveResult::Bound(value)
            if value.as_ref() == alternate_content::MC_NAMESPACE);
        // DrawingML paragraphs share local names (a:p/a:r/a:t), but their
        // writer contract is different. Only WordprocessingML text-box content
        // can be exposed as editable nested Word paragraphs.
        if matches!(&event, Event::Start(element) | Event::Empty(element) if element.local_name().as_ref() == b"p")
            && paragraph.is_some()
        {
            let word_namespace = matches!(namespace, quick_xml::name::ResolveResult::Bound(value)
                if matches!(value.as_ref(), b"http://schemas.openxmlformats.org/wordprocessingml/2006/main" | b"http://purl.oclc.org/ooxml/wordprocessingml/main"));
            if textbox_depth == 0 || !word_namespace {
                return Err(format!("DOCX part {part} contains a nested paragraph outside supported Word text-box content. DrawingML and other paragraph schemas cannot be edited as Word text. Open this document in Word."));
            }
        }
        match event {
            Event::Start(element) => {
                depth += 1;
                let name = element.local_name();
                if let Some(change_kind) = change_kind(name.as_ref()) {
                    let change = DocxChange {
                        kind: change_kind,
                        author: attribute(&element, b"author")?,
                        date: attribute(&element, b"date")?,
                    };
                    note_change(&mut changes, change, paragraph.as_mut(), stats, true);
                    continue;
                }
                match name.as_ref() {
                    b"p" => {
                        if let Some(parent) = paragraph.take() {
                            enclosing.push((
                                parent,
                                run.take(),
                                text_tag,
                                hyperlink_depth,
                                hyperlink.take(),
                                changes.clone(),
                            ));
                            // Text-box paragraphs have their own run/format/link state.
                            text_tag = false;
                            hyperlink_depth = 0;
                            changes.mark_depth = 0;
                            changes.row_depth = 0;
                        }
                        paragraph = Some(ParagraphBuilder {
                            paragraph_id: attribute(&element, b"paraId")?,
                            depth,
                            in_table: !table_stack.is_empty(),
                            table_ordinal: table_stack.last().copied(),
                            table_cell: cell_stack.last().copied(),
                            ..ParagraphBuilder::default()
                        });
                    }
                    b"r" if paragraph.is_some() => {
                        run = Some(RunBuilder {
                            change: changes.stack.last().cloned(),
                            in_hyperlink: hyperlink_depth > 0,
                            hyperlink: hyperlink.clone(),
                            ..RunBuilder::default()
                        });
                    }
                    b"txbxContent" => textbox_depth += 1,
                    b"AlternateContent" if markup_compatibility => reading
                        .alternates
                        .push(alternate_content::AlternateFrame::default()),
                    b"Choice" | b"Fallback" if markup_compatibility => {
                        if let Some(frame) = reading.alternates.last_mut() {
                            frame.enter(name.as_ref());
                        }
                    }
                    b"t" | b"delText" | b"instrText" => text_tag = true,
                    b"hyperlink" => {
                        hyperlink_depth += 1;
                        hyperlink = hyperlink_target(&element, relationships)?;
                    }
                    b"pPr" | b"rPr" => {
                        if let Some(paragraph) = paragraph.as_mut().filter(|paragraph| {
                            name.as_ref() == b"pPr" && paragraph.depth + 1 == depth
                        }) {
                            paragraph.properties_depth = Some(depth);
                        }
                        changes.mark_depth += 1
                    }
                    b"trPr" => changes.row_depth += 1,
                    _ if is_change_record(name.as_ref()) => {
                        if changes.record_depth == 0 {
                            stats.tracked_change_count += 1;
                        }
                        changes.record_depth += 1;
                    }
                    b"tbl" => {
                        let ordinal = stats.tables.len();
                        stats.tables.push(DocxTable {
                            ordinal,
                            part: part.to_string(),
                            row_count: 0,
                            cell_count: 0,
                            paragraph_ordinals: Vec::new(),
                            rows: Vec::new(),
                            header_rows: 0,
                            column_widths_twips: Vec::new(),
                        });
                        table_stack.push(ordinal);
                    }
                    b"tr" => {
                        if let Some(table) = table_stack
                            .last()
                            .and_then(|index| stats.tables.get_mut(*index))
                        {
                            table.row_count += 1;
                            let ordinal = table.rows.len();
                            table.rows.push(DocxTableRow {
                                ordinal,
                                cells: Vec::new(),
                            });
                            row_stack.push((table.ordinal, ordinal));
                        }
                    }
                    b"tc" => {
                        if let Some((table_ordinal, row_ordinal)) = row_stack.last().copied() {
                            let Some(table) = stats.tables.get_mut(table_ordinal) else {
                                continue;
                            };
                            table.cell_count += 1;
                            let Some(row) = table.rows.get_mut(row_ordinal) else {
                                continue;
                            };
                            let ordinal = row.cells.len();
                            row.cells.push(DocxTableCell {
                                ordinal,
                                text: String::new(),
                                paragraph_ordinals: Vec::new(),
                                column_span: 1,
                                vertical_merge: None,
                            });
                            cell_stack.push((table_ordinal, row_ordinal, ordinal));
                        }
                    }
                    b"sectPr" if changes.record_depth == 0 => stats.section_count += 1,
                    b"sectPr" | b"fldSimple" => {}
                    _ => {
                        apply_paragraph_layout(&element, paragraph.as_mut(), depth - 1)?;
                        apply_table_semantics(
                            &element,
                            &changes,
                            TableAt {
                                table: table_stack.last().copied(),
                                row: row_stack.last().copied(),
                                cell: cell_stack.last().copied(),
                            },
                            stats,
                        )?;
                        apply_empty_semantics(
                            &element,
                            paragraph.as_mut(),
                            run.as_mut(),
                            relationships,
                            stats,
                            &changes,
                        )?
                    }
                }
            }
            Event::Empty(element) => {
                let name = element.local_name();
                if let Some(change_kind) = change_kind(name.as_ref()) {
                    let change = DocxChange {
                        kind: change_kind,
                        author: attribute(&element, b"author")?,
                        date: attribute(&element, b"date")?,
                    };
                    note_change(&mut changes, change, paragraph.as_mut(), stats, false);
                    continue;
                }
                if name.as_ref() == b"p" {
                    // Word's `<w:p/>`: an empty paragraph without
                    // properties, opened and closed by one tag. Inside a
                    // text box its host is the open paragraph.
                    let builder = ParagraphBuilder {
                        self_closed: true,
                        paragraph_id: attribute(&element, b"paraId")?,
                        depth: depth + 1,
                        in_table: !table_stack.is_empty(),
                        table_ordinal: table_stack.last().copied(),
                        table_cell: cell_stack.last().copied(),
                        ..ParagraphBuilder::default()
                    };
                    let ordinal =
                        finish_paragraph(builder, closed, &mut reading, paragraphs, stats)?;
                    if let Some(host) = paragraph.as_mut() {
                        host.child_ordinals.push(ordinal);
                    }
                    continue;
                }
                apply_paragraph_layout(&element, paragraph.as_mut(), depth)?;
                apply_table_semantics(
                    &element,
                    &changes,
                    TableAt {
                        table: table_stack.last().copied(),
                        row: row_stack.last().copied(),
                        cell: cell_stack.last().copied(),
                    },
                    stats,
                )?;
                apply_empty_semantics(
                    &element,
                    paragraph.as_mut(),
                    run.as_mut(),
                    relationships,
                    stats,
                    &changes,
                )?
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if text_tag => {
                let value = event_text(&event)
                    .map_err(|error| format!("Invalid text in {part}: {error}"))?;
                if let Some(run) = run.as_mut() {
                    run.text.push_str(&value);
                } else if let Some(paragraph) = paragraph.as_mut() {
                    paragraph.text.push_str(&value);
                }
            }
            Event::CData(text) if text_tag => {
                let value = String::from_utf8_lossy(text.as_ref());
                if let Some(run) = run.as_mut() {
                    run.text.push_str(&value);
                }
            }
            Event::End(element) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| format!("Invalid XML in {part}: end tag without a start tag"))?;
                let name = element.local_name();
                if change_kind(name.as_ref()).is_some() {
                    // Only a container pushed; marks and history did not.
                    if changes.record_depth == 0
                        && changes.mark_depth == 0
                        && changes.row_depth == 0
                    {
                        changes.stack.pop();
                    }
                    continue;
                }
                match name.as_ref() {
                    b"txbxContent" => textbox_depth = textbox_depth.saturating_sub(1),
                    b"AlternateContent" if markup_compatibility => {
                        if let Some(frame) = reading.alternates.pop() {
                            frame.finish(paragraphs);
                        }
                    }
                    b"Choice" | b"Fallback" if markup_compatibility => {
                        if let Some(frame) = reading.alternates.last_mut() {
                            frame.leave();
                        }
                    }
                    b"t" | b"delText" | b"instrText" => text_tag = false,
                    b"pPr" | b"rPr" => {
                        if let Some(paragraph) = paragraph
                            .as_mut()
                            .filter(|paragraph| paragraph.properties_depth == Some(depth + 1))
                        {
                            paragraph.properties_depth = None;
                        }
                        changes.mark_depth = changes.mark_depth.saturating_sub(1)
                    }
                    b"trPr" => changes.row_depth = changes.row_depth.saturating_sub(1),
                    _ if is_change_record(name.as_ref()) => {
                        changes.record_depth = changes.record_depth.saturating_sub(1)
                    }
                    b"r" => {
                        if let (Some(paragraph), Some(run)) = (paragraph.as_mut(), run.take()) {
                            if !run.text.is_empty() || run.in_hyperlink || run.change.is_some() {
                                let index = paragraph.runs.len();
                                paragraph.text.push_str(&run.text);
                                paragraph.runs.push(DocxRun {
                                    index,
                                    text: run.text,
                                    bold: run.bold,
                                    italic: run.italic,
                                    underline: run.underline,
                                    strike: run.strike,
                                    font_family: run.font_family,
                                    font_size_half_points: run.font_size_half_points,
                                    color: run.color,
                                    highlight: run.highlight,
                                    vertical_align: run.vertical_align,
                                    change: run.change,
                                    hyperlink: run.hyperlink,
                                });
                                stats.run_count += 1;
                            }
                        }
                    }
                    b"p" => {
                        if let Some(builder) = paragraph.take() {
                            let ordinal =
                                finish_paragraph(builder, closed, &mut reading, paragraphs, stats)?;
                            if let Some((
                                mut parent,
                                parent_run,
                                parent_text_tag,
                                parent_link_depth,
                                parent_link,
                                parent_changes,
                            )) = enclosing.pop()
                            {
                                parent.child_ordinals.push(ordinal);
                                paragraph = Some(parent);
                                run = parent_run;
                                text_tag = parent_text_tag;
                                hyperlink_depth = parent_link_depth;
                                hyperlink = parent_link;
                                changes = parent_changes;
                            }
                        }
                    }
                    b"hyperlink" => {
                        hyperlink_depth = hyperlink_depth.saturating_sub(1);
                        if hyperlink_depth == 0 {
                            hyperlink = None;
                        }
                    }
                    b"tbl" => {
                        table_stack.pop();
                    }
                    b"tr" => {
                        row_stack.pop();
                    }
                    b"tc" => {
                        cell_stack.pop();
                    }
                    _ => {}
                }
            }
            Event::Eof if depth > 0 => {
                return Err(format!(
                    "Invalid XML in {part}: the part ends with {depth} element(s) still open"
                ))
            }
            Event::Eof => break,
            _ => {}
        }
    }
    settle_self_closed_ids(&mut reading, paragraphs);
    Ok(())
}

/// What the reader keeps per part while numbering its paragraphs.
struct PartReading<'a> {
    part: &'a str,
    kind: DocxPartKind,
    /// Ordinals run across parts; the part's own numbering starts here.
    first_ordinal: usize,
    /// Word paragraph ids seen in this part: a repeated w14:paraId (a
    /// python-docx deep copy keeps the source's; Word tolerates it) would
    /// make two paragraphs one anchor, so only the first keeps it.
    seen_ids: HashSet<String>,
    /// How many paragraphs without a Word id have already read each
    /// normalized text in this part: the occurrence a generated id names.
    generated: HashMap<String, usize>,
    /// The part's `<w:p/>` paragraphs, as (index in the paragraph list,
    /// Word id), awaiting [`settle_self_closed_ids`].
    self_closed: Vec<(usize, Option<String>)>,
    /// Open `mc:AlternateContent`, innermost last: a text box Word saved twice.
    alternates: Vec<alternate_content::AlternateFrame>,
}

/// Give the part's `<w:p/>` paragraphs their anchor ids, once every other
/// paragraph has its own.
///
/// Before contract 29 no walk read these paragraphs, and an anchor issued
/// then must still name the paragraph it was issued for, on the same
/// bytes. So a `<w:p/>` takes nothing an earlier build gave another
/// paragraph: it keeps its Word id only when no paragraph with content
/// markup carries that id anywhere in the part (the first such paragraph
/// kept it then and keeps it now), and without one its generated id counts
/// among the part's `<w:p/>` paragraphs alone, never among the empty
/// paragraphs [`generated_paragraph_id`] numbers.
fn settle_self_closed_ids(reading: &mut PartReading<'_>, paragraphs: &mut [DocxParagraph]) {
    let mut generated = 0;
    for (index, word_id) in std::mem::take(&mut reading.self_closed) {
        let id = match word_id {
            Some(id) if reading.seen_ids.insert(id.clone()) => id,
            _ => {
                let digest =
                    Sha256::digest(format!("{}\0\0self-closed\0{generated}", reading.part));
                generated += 1;
                format!("gw-{}", &format!("{digest:x}")[..16])
            }
        };
        paragraphs[index].anchor.paragraph_id = Some(id);
    }
}

/// Close a paragraph: give it the ordinal `closed` says it takes, record
/// it in its table and cell, settle its anchor id and push it. Returns
/// the ordinal.
fn finish_paragraph(
    builder: ParagraphBuilder,
    closed: Option<usize>,
    reading: &mut PartReading<'_>,
    paragraphs: &mut Vec<DocxParagraph>,
    stats: &mut ParseStats,
) -> Result<usize, String> {
    let Some(ordinal) = closed
        .map(|closed| reading.first_ordinal + closed)
        .filter(|ordinal| *ordinal == paragraphs.len())
    else {
        return Err(format!(
            "DOCX part {}: the reader lost count of its paragraphs",
            reading.part
        ));
    };
    if let Some(table) = builder
        .table_ordinal
        .and_then(|index| stats.tables.get_mut(index))
    {
        table.paragraph_ordinals.push(ordinal);
    }
    if let Some((table_ordinal, row_ordinal, cell_ordinal)) = builder.table_cell {
        if let Some(cell) = stats
            .tables
            .get_mut(table_ordinal)
            .and_then(|table| table.rows.get_mut(row_ordinal))
            .and_then(|row| row.cells.get_mut(cell_ordinal))
        {
            cell.paragraph_ordinals.push(ordinal);
            if !cell.text.is_empty() && !builder.text.is_empty() {
                cell.text.push('\n');
            }
            cell.text.push_str(&builder.text);
        }
    }
    let paragraph_id = if builder.self_closed {
        // Settled when the part ends: it defers to every other paragraph.
        reading
            .self_closed
            .push((paragraphs.len(), builder.paragraph_id));
        None
    } else {
        Some(match builder.paragraph_id {
            Some(id) if reading.seen_ids.insert(id.clone()) => id,
            _ => {
                let occurrence = reading
                    .generated
                    .entry(normalize_text(&builder.text))
                    .or_default();
                let id = generated_paragraph_id(reading.part, &builder.text, *occurrence);
                *occurrence += 1;
                id
            }
        })
    };
    for child in builder.child_ordinals {
        paragraphs[child].parent_paragraph_id = paragraph_id.clone();
    }
    paragraphs.push(DocxParagraph {
        anchor: DocxAnchor {
            kind: "docx".to_string(),
            text_version: builder.has_character_tokens.then_some(2),
            revision: None,
            part: reading.part.to_string(),
            paragraph_id,
            run_start: None,
            run_end: None,
            bookmark: builder.bookmarks.first().cloned(),
            text: Some(builder.text.clone()),
        },
        ordinal,
        parent_paragraph_id: None,
        part_kind: reading.kind.clone(),
        text: builder.text,
        style_id: builder.style_id,
        numbering_id: builder.numbering_id,
        numbering_level: builder.numbering_level,
        alignment: builder.alignment,
        layout: builder.layout,
        list_label: None,
        mark_change: builder.mark_change,
        runs: builder.runs,
        bookmarks: builder.bookmarks,
        comment_ids: builder.comment_ids,
        explicit_page_breaks: builder.explicit_page_breaks,
        in_table: builder.in_table,
        table_ordinal: builder.table_ordinal,
        alternate: None,
    });
    // Every open frame: an outer twice-saved box
    // must see the copies of a box nested inside it.
    for frame in &mut reading.alternates {
        frame.record(ordinal);
    }
    Ok(ordinal)
}

/// A revision element met at `changes`: under a property-change record it
/// is history; inside `w:pPr`/`w:rPr` it is the paragraph mark's; inside
/// `w:trPr` it is a row's; otherwise it wraps run content and — when it is
/// a container rather than an empty mark — becomes the run context.
fn note_change(
    changes: &mut ChangeContext,
    change: DocxChange,
    paragraph: Option<&mut ParagraphBuilder>,
    stats: &mut ParseStats,
    container: bool,
) {
    if changes.record_depth > 0 {
        return;
    }
    stats.tracked_change_count += 1;
    if changes.mark_depth > 0 {
        if let Some(paragraph) = paragraph {
            paragraph.mark_change = Some(change);
        }
    } else if changes.row_depth == 0 && container {
        changes.stack.push(change);
    }
}

/// The innermost open table, row and cell, as reader ordinals.
#[derive(Clone, Copy)]
struct TableAt {
    table: Option<usize>,
    row: Option<(usize, usize)>,
    cell: Option<(usize, usize, usize)>,
}

/// Table facts read from property elements: a cell's `w:gridSpan` and
/// `w:vMerge`, a row's `w:tblHeader`, the grid's `w:gridCol`. Nothing inside
/// a property-change record counts: `w:tcPrChange`, `w:trPrChange` and
/// `w:tblGridChange` hold the properties as they were.
fn apply_table_semantics(
    element: &BytesStart<'_>,
    changes: &ChangeContext,
    at: TableAt,
    stats: &mut ParseStats,
) -> Result<(), String> {
    if changes.record_depth > 0 {
        return Ok(());
    }
    match element.local_name().as_ref() {
        b"gridSpan" | b"vMerge" => {
            let Some((table_ordinal, row_ordinal, cell_ordinal)) = at.cell else {
                return Ok(());
            };
            let Some(cell) = stats
                .tables
                .get_mut(table_ordinal)
                .and_then(|table| table.rows.get_mut(row_ordinal))
                .and_then(|row| row.cells.get_mut(cell_ordinal))
            else {
                return Ok(());
            };
            let value = attribute(element, b"val")?;
            if element.local_name().as_ref() == b"vMerge" {
                cell.vertical_merge = Some(match value.as_deref() {
                    Some("restart") => DocxVerticalMerge::Restart,
                    _ => DocxVerticalMerge::Continue,
                });
            } else {
                cell.column_span = value
                    .as_deref()
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|value| *value > 0)
                    .unwrap_or(1);
            }
        }
        b"tblHeader" if changes.row_depth > 0 && enabled(element)? => {
            if let Some(table) = at.row.and_then(|(table, row)| {
                stats.tables.get_mut(table).filter(|t| t.header_rows == row)
            }) {
                table.header_rows += 1;
            }
        }
        b"gridCol" if at.row.is_none_or(|(table, _)| Some(table) != at.table) => {
            if let Some(table) = at.table.and_then(|table| stats.tables.get_mut(table)) {
                table.column_widths_twips.push(
                    attribute(element, b"w")?
                        .and_then(|width| width.parse().ok())
                        .unwrap_or(0),
                );
            }
        }
        _ => {}
    }
    Ok(())
}

fn apply_empty_semantics(
    element: &BytesStart<'_>,
    paragraph: Option<&mut ParagraphBuilder>,
    run: Option<&mut RunBuilder>,
    relationships: &HashMap<String, Relationship>,
    stats: &mut ParseStats,
    changes: &ChangeContext,
) -> Result<(), String> {
    // Formatting under a property-change record is the run's OLD face:
    // history, not what the reader shows.
    let run = run.filter(|_| changes.record_depth == 0);
    let paragraph = paragraph.filter(|_| changes.record_depth == 0);
    match element.local_name().as_ref() {
        b"b" => {
            if let Some(run) = run {
                run.bold = enabled(element)?;
            }
        }
        b"i" => {
            if let Some(run) = run {
                run.italic = enabled(element)?;
            }
        }
        b"u" => {
            if let Some(run) = run {
                run.underline = attribute(element, b"val")?.as_deref() != Some("none");
            }
        }
        b"strike" | b"dstrike" => {
            if let Some(run) = run {
                run.strike = enabled(element)?;
            }
        }
        // A theme attribute overrides the explicit value beside it, and the
        // theme is not resolved here: such a run reports no font or colour.
        b"rFonts" => {
            if let Some(run) = run {
                run.font_family = if attribute(element, b"asciiTheme")?.is_some() {
                    None
                } else {
                    attribute(element, b"ascii")?
                };
            }
        }
        b"sz" => {
            if let Some(run) = run {
                run.font_size_half_points =
                    attribute(element, b"val")?.and_then(|value| value.parse().ok());
            }
        }
        b"color" => {
            if let Some(run) = run {
                run.color = if attribute(element, b"themeColor")?.is_some() {
                    None
                } else {
                    attribute(element, b"val")?
                };
            }
        }
        b"highlight" => {
            if let Some(run) = run {
                run.highlight = attribute(element, b"val")?
                    .as_deref()
                    .and_then(DocxHighlight::from_value);
            }
        }
        b"vertAlign" => {
            if let Some(run) = run {
                run.vertical_align = attribute(element, b"val")?
                    .as_deref()
                    .and_then(DocxVerticalAlign::from_value);
            }
        }
        // A tab or break is text only inside a run: `w:pPr/w:tabs/w:tab` is
        // a tab-stop definition and once read as a leading "\t".
        b"noBreakHyphen" | b"softHyphen" | b"ptab" => {
            if let Some(paragraph) = paragraph {
                paragraph.has_character_tokens = true;
            }
            if let Some(run) = run {
                let name = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                run.text
                    .push(wml::inline_character(&name).expect("character token"));
            }
        }
        b"tab" => {
            if let Some(run) = run {
                run.text.push('\t');
            }
        }
        b"br" => {
            let page_break = attribute(element, b"type")?.as_deref() == Some("page");
            if let Some(run) = run {
                run.text.push('\n');
            }
            if page_break {
                if let Some(paragraph) = paragraph {
                    paragraph.explicit_page_breaks += 1;
                }
                stats.explicit_page_break_count += 1;
            }
        }
        // A carriage return (ECMA-376 17.3.3.4) ends the line as a
        // text-wrapping break does; LibreOffice saves it back as `w:br`.
        b"cr" => {
            if let Some(run) = run {
                run.text.push('\n');
            }
        }
        b"lastRenderedPageBreak" => {
            if let Some(paragraph) = paragraph {
                paragraph.explicit_page_breaks += 1;
            }
            stats.explicit_page_break_count += 1;
        }
        b"pStyle" => {
            if let Some(paragraph) = paragraph {
                paragraph.style_id = attribute(element, b"val")?;
            }
        }
        b"ilvl" => {
            if let Some(paragraph) = paragraph {
                paragraph.numbering_level = attribute(element, b"val")?
                    .map(|value| {
                        value
                            .parse::<usize>()
                            .map_err(|_| "Invalid numbering level".to_string())
                    })
                    .transpose()?;
            }
        }
        b"numId" => {
            if let Some(paragraph) = paragraph {
                paragraph.numbering_id = attribute(element, b"val")?;
            }
        }
        b"jc" => {
            if let Some(paragraph) = paragraph {
                paragraph.alignment = attribute(element, b"val")?
                    .as_deref()
                    .and_then(DocxAlignment::from_value);
            }
        }
        b"bookmarkStart" => {
            if let (Some(paragraph), Some(name)) = (paragraph, attribute(element, b"name")?) {
                paragraph.bookmarks.push(name);
                stats.bookmark_count += 1;
            }
        }
        b"commentRangeStart" | b"commentReference" => {
            if let (Some(paragraph), Some(id)) = (paragraph, attribute(element, b"id")?) {
                if !paragraph.comment_ids.contains(&id) {
                    paragraph.comment_ids.push(id);
                }
            }
        }
        b"blip" => {
            let _ = attribute(element, b"embed")?.and_then(|id| relationships.get(&id));
        }
        b"sectPr" if changes.record_depth == 0 => stats.section_count += 1,
        b"cellIns" | b"cellDel" | b"cellMerge" if changes.record_depth == 0 => {
            stats.tracked_change_count += 1
        }
        name if is_change_record(name) && changes.record_depth == 0 => {
            stats.tracked_change_count += 1
        }
        _ => {}
    }
    Ok(())
}

/// A child of the paragraph's own `w:pPr` (`parent_depth` is the reader
/// depth of the element's parent): its indents, spacing and pagination.
fn apply_paragraph_layout(
    element: &BytesStart<'_>,
    paragraph: Option<&mut ParagraphBuilder>,
    parent_depth: usize,
) -> Result<(), String> {
    let Some(paragraph) =
        paragraph.filter(|paragraph| paragraph.properties_depth == Some(parent_depth))
    else {
        return Ok(());
    };
    let number = |name: &[u8]| -> Result<Option<i64>, String> {
        Ok(attribute(element, name)?.and_then(|value| value.parse().ok()))
    };
    // A value the schema says another attribute overrides (character or
    // line units, automatic spacing) is not what renders: it reads absent.
    let overridden = |names: &[&[u8]]| -> Result<bool, String> {
        for name in names {
            if attribute(element, name)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let layout = &mut paragraph.layout;
    match element.local_name().as_ref() {
        b"keepNext" => layout.keep_with_next = Some(enabled(element)?),
        b"keepLines" => layout.keep_lines = Some(enabled(element)?),
        b"pageBreakBefore" => layout.page_break_before = Some(enabled(element)?),
        b"ind" => {
            let twips = |value: Option<i64>, overridden: bool| {
                value
                    .filter(|_| !overridden)
                    .and_then(|value| i32::try_from(value).ok())
            };
            let indent = DocxIndent {
                left_twips: twips(
                    number(b"start")?.or(number(b"left")?),
                    overridden(&[b"startChars", b"leftChars"])?,
                ),
                right_twips: twips(
                    number(b"end")?.or(number(b"right")?),
                    overridden(&[b"endChars", b"rightChars"])?,
                ),
                // With both, the schema has `w:hanging` win.
                first_line_twips: twips(
                    number(b"hanging")?
                        .map(|hanging| -hanging)
                        .or(number(b"firstLine")?),
                    overridden(&[b"hangingChars", b"firstLineChars"])?,
                ),
            };
            layout.indent = (indent != DocxIndent::default()).then_some(indent);
        }
        b"spacing" => {
            let automatic = |name: &[u8]| -> Result<bool, String> {
                Ok(attribute(element, name)?
                    .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "on")))
            };
            let twips = |value: Option<i64>, overridden: bool| {
                value
                    .filter(|_| !overridden)
                    .and_then(|value| u32::try_from(value).ok())
            };
            let rule = attribute(element, b"lineRule")?;
            let spacing = DocxSpacing {
                before_twips: twips(
                    number(b"before")?,
                    overridden(&[b"beforeLines"])? || automatic(b"beforeAutospacing")?,
                ),
                after_twips: twips(
                    number(b"after")?,
                    overridden(&[b"afterLines"])? || automatic(b"afterAutospacing")?,
                ),
                line: attribute(element, b"line")?
                    .and_then(|line| DocxLineSpacing::from_attributes(&line, rule.as_deref())),
            };
            layout.spacing = (spacing != DocxSpacing::default()).then_some(spacing);
        }
        _ => {}
    }
    Ok(())
}

fn enabled(element: &BytesStart<'_>) -> Result<bool, String> {
    Ok(!matches!(
        attribute(element, b"val")?.as_deref(),
        Some("0" | "false" | "off" | "none")
    ))
}

fn hyperlink_target(
    element: &BytesStart<'_>,
    relationships: &HashMap<String, Relationship>,
) -> Result<Option<String>, String> {
    if let Some(anchor) = attribute(element, b"anchor")? {
        return Ok(Some(format!("#{anchor}")));
    }
    Ok(attribute(element, b"id")?
        .and_then(|id| relationships.get(&id))
        .map(|relationship| {
            if relationship.external || relationship.target.starts_with('#') {
                relationship.target.clone()
            } else {
                format!("package://{}", relationship.target)
            }
        }))
}

fn relationships_for_part(
    package: &Package,
    part: &str,
) -> Result<HashMap<String, Relationship>, String> {
    let Some((directory, file)) = part.rsplit_once('/') else {
        return Ok(HashMap::new());
    };
    let rels_name = format!("{directory}/_rels/{file}.rels");
    let Some(bytes) = package.part(&rels_name) else {
        return Ok(HashMap::new());
    };
    let xml = std::str::from_utf8(bytes)
        .map_err(|error| format!("DOCX part {rels_name} is not UTF-8 XML: {error}"))?;
    let mut reader = Reader::from_str(xml);
    let mut result = HashMap::new();
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid relationships XML {rels_name}: {error}"))?
        {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"Relationship" =>
            {
                if let (Some(id), Some(target)) =
                    (attribute(&element, b"Id")?, attribute(&element, b"Target")?)
                {
                    let external =
                        attribute(&element, b"TargetMode")?.as_deref() == Some("External");
                    result.insert(
                        id,
                        Relationship {
                            target: if external {
                                target
                            } else {
                                resolve_part_target(directory, &target)
                            },
                            external,
                        },
                    );
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(result)
}

fn resolve_part_target(directory: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_string();
    }
    let mut segments = directory.split('/').collect::<Vec<_>>();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            value => segments.push(value),
        }
    }
    segments.join("/")
}

fn parse_comments(bytes: &[u8]) -> Result<Vec<DocxComment>, String> {
    let xml = std::str::from_utf8(bytes)
        .map_err(|error| format!("DOCX comments.xml is not UTF-8 XML: {error}"))?;
    let mut reader = Reader::from_str(xml);
    let mut comments = Vec::new();
    let mut current: Option<DocxComment> = None;
    let mut in_text = false;
    let mut excluded_depth = 0usize;
    let mut run_depth = 0usize;
    let mut paragraph_count = 0usize;
    let mut depth = 0usize;
    loop {
        let event = reader
            .read_event()
            .map_err(|error| format!("Invalid DOCX comments.xml: {error}"))?;
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("Invalid DOCX comments.xml: end tag without a start tag")?
            }
            _ => {}
        }
        match event {
            Event::Start(element) if element.local_name().as_ref() == b"comment" => {
                if current.is_some() {
                    return Err("Invalid DOCX comments.xml: nested comment".into());
                }
                paragraph_count = 0;
                current = Some(DocxComment {
                    id: attribute(&element, b"id")?.unwrap_or_default(),
                    author: attribute(&element, b"author")?,
                    date: attribute(&element, b"date")?,
                    text: String::new(),
                    ..DocxComment::default()
                });
            }
            Event::Start(element)
                if matches!(element.local_name().as_ref(), b"del" | b"moveFrom") =>
            {
                excluded_depth += 1;
            }
            Event::End(element)
                if matches!(element.local_name().as_ref(), b"del" | b"moveFrom") =>
            {
                excluded_depth = excluded_depth.saturating_sub(1);
            }
            Event::Start(element)
                if element.local_name().as_ref() == b"p" && excluded_depth == 0 =>
            {
                if let Some(comment) = current.as_mut() {
                    if paragraph_count > 0 {
                        comment.text.push('\n');
                    }
                    paragraph_count += 1;
                }
            }
            Event::Start(element) if element.local_name().as_ref() == b"r" => run_depth += 1,
            Event::End(element) if element.local_name().as_ref() == b"r" => {
                run_depth = run_depth.saturating_sub(1)
            }
            Event::Start(element) if element.local_name().as_ref() == b"t" => {
                in_text = excluded_depth == 0
            }
            Event::Empty(element)
                if element.local_name().as_ref() == b"p" && excluded_depth == 0 =>
            {
                if let Some(comment) = current.as_mut() {
                    if paragraph_count > 0 {
                        comment.text.push('\n');
                    }
                    paragraph_count += 1;
                }
            }
            Event::Start(element) | Event::Empty(element)
                if excluded_depth == 0
                    && run_depth > 0
                    && matches!(element.local_name().as_ref(), b"tab" | b"br" | b"cr") =>
            {
                if let Some(comment) = current.as_mut() {
                    match element.local_name().as_ref() {
                        b"tab" => comment.text.push('\t'),
                        b"br" | b"cr" => comment.text.push('\n'),
                        _ => {}
                    }
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if in_text => {
                if let Some(comment) = current.as_mut() {
                    comment.text.push_str(
                        &event_text(&event)
                            .map_err(|error| format!("Invalid comment text: {error}"))?,
                    );
                }
            }
            Event::CData(text) if in_text => {
                if let Some(comment) = current.as_mut() {
                    comment
                        .text
                        .push_str(&String::from_utf8_lossy(text.as_ref()));
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"t" => in_text = false,
            Event::End(element) if element.local_name().as_ref() == b"comment" => {
                if let Some(comment) = current.take() {
                    comments.push(comment);
                }
            }
            Event::Eof if depth > 0 => {
                return Err("Invalid DOCX comments.xml: unclosed elements".into())
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(comments)
}

/// The first text node inside the first `tag` element, references
/// resolved; `None` when the element holds none.
fn first_element_text(xml: &str, tag: &[u8]) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut inside = false;
    let mut text = String::new();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            event @ (Event::Text(_) | Event::GeneralRef(_)) if inside => {
                text.push_str(&event_text(&event).map_err(|error| error.to_string())?)
            }
            _ if !text.is_empty() => return Ok(Some(text)),
            Event::Start(element) if element.local_name().as_ref() == tag => inside = true,
            Event::End(element) if element.local_name().as_ref() == tag => return Ok(None),
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

pub(crate) fn attribute(
    element: &BytesStart<'_>,
    local_name: &[u8],
) -> Result<Option<String>, String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let key = attribute.key.as_ref();
        let key_local = key.rsplit(|byte| *byte == b':').next().unwrap_or(key);
        if key_local == local_name {
            let raw = String::from_utf8_lossy(attribute.value.as_ref());
            return quick_xml::escape::unescape(&raw)
                .map(|value| Some(value.into_owned()))
                .map_err(|error| error.to_string());
        }
    }
    Ok(None)
}

/// The characters a text event adds to its element: a text node's own, or
/// the one a reference such as `&amp;` or `&#x20;` stands for. quick-xml
/// reports each reference as its own `Event::GeneralRef` between the text
/// around it, so every reader that collects text matches both variants and
/// reads them here; any other event adds nothing.
pub(crate) fn event_text<'a>(
    event: &Event<'a>,
) -> Result<std::borrow::Cow<'a, str>, quick_xml::Error> {
    Ok(match event {
        Event::Text(text) => text.decode()?,
        Event::GeneralRef(reference) => {
            let reference = format!("&{};", reference.decode()?);
            quick_xml::escape::unescape(&reference)?.into_owned().into()
        }
        _ => "".into(),
    })
}

/// An attribute's value decoded and unescaped, nothing more: quick-xml's
/// `decoded_and_normalized_value` also turns raw tabs and line breaks into
/// spaces (XML 1.0 §3.3.3), which would change the values
/// the core reads back and rewrites.
pub(crate) fn unescaped_value(
    attribute: &quick_xml::events::attributes::Attribute<'_>,
    decoder: quick_xml::encoding::Decoder,
) -> Result<String, quick_xml::Error> {
    let decoded = decoder.decode(attribute.value.as_ref())?;
    Ok(quick_xml::escape::unescape(&decoded)?.into_owned())
}

/// The anchor id of a paragraph that carries no `w14:paraId`: derived from
/// the part, the paragraph's whitespace-normalized text and `occurrence`,
/// its index among the part's id-less paragraphs with that same text, in
/// document order. Position plays no part, so inserting or deleting other
/// paragraphs leaves the id alone; it changes only when the paragraph's own
/// text changes or when an id-less paragraph with identical text is
/// inserted or removed BEFORE it (the survivors then shift down one
/// occurrence and the next identical paragraph takes the vacated id).
fn generated_paragraph_id(part: &str, text: &str, occurrence: usize) -> String {
    let digest = Sha256::digest(format!("{part}\0{}\0{occurrence}", normalize_text(text)));
    let digest = format!("{:x}", digest);
    format!("gw-{}", &digest[..16])
}

fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn excerpt(text: &str, query: &str) -> String {
    let normalized = normalize_text(text);
    let folded = normalized.to_ascii_lowercase();
    let query_folded = query.to_ascii_lowercase();
    let Some(byte_start) = folded.find(&query_folded) else {
        return normalized.chars().take(180).collect();
    };
    let start = normalized[..byte_start].chars().count().saturating_sub(48);
    let query_chars = normalized[byte_start..]
        .chars()
        .take(query.chars().count())
        .count();
    let end = (start + query_chars + 128).min(normalized.chars().count());
    let excerpt = normalized
        .chars()
        .skip(start)
        .take(end - start)
        .collect::<String>();
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        excerpt,
        if end < normalized.chars().count() {
            "…"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn minimal_package(
        document_xml: &str,
        content_type: &str,
        extras: &[(&str, &[u8])],
    ) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut bytes);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("[Content_Types].xml", options).unwrap();
            write!(
                zip,
                r#"<Types><Override PartName="/word/document.xml" ContentType="{content_type}"/></Types>"#
            )
            .unwrap();
            zip.start_file("word/document.xml", options).unwrap();
            zip.write_all(document_xml.as_bytes()).unwrap();
            for (name, body) in extras {
                zip.start_file(name, options).unwrap();
                zip.write_all(body).unwrap();
            }
            zip.finish().unwrap();
        }
        bytes.into_inner()
    }

    fn fixture() -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut bytes);
            let options = zip::write::SimpleFileOptions::default();
            let mut add = |name: &str, body: &str| {
                zip.start_file(name, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            };
            add(
                "[Content_Types].xml",
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/><Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/><Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/></Types>"#,
            );
            add(
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            );
            add(
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:title>GlassDocx fixture</dc:title></cp:coreProperties>"#,
            );
            add(
                "word/document.xml",
                r#"<w:document xmlns:w="w" xmlns:w14="w14" xmlns:r="r"><w:body><w:p w14:paraId="A1B2C3D4"><w:bookmarkStart w:id="1" w:name="terms"/><w:pPr><w:pStyle w:val="Heading1"/><w:numPr><w:numId w:val="7"/></w:numPr></w:pPr><w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>Quarterly terms</w:t></w:r><w:hyperlink r:id="rLink"><w:r><w:t> example</w:t></w:r></w:hyperlink></w:p><w:tbl><w:tr><w:tc><w:p><w:commentRangeStart w:id="4"/><w:del w:id="9"><w:r><w:delText>Old</w:delText></w:r></w:del><w:ins w:id="10"><w:r><w:t>New</w:t></w:r></w:ins><w:r><w:br w:type="page"/><w:t> page</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr/></w:body></w:document>"#,
            );
            add(
                "word/_rels/document.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/><Relationship Id="rHeader" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#,
            );
            add(
                "word/header1.xml",
                r#"<w:hdr xmlns:w="w"><w:p><w:r><w:t>Company header</w:t></w:r></w:p></w:hdr>"#,
            );
            add(
                "word/footer1.xml",
                r#"<w:ftr xmlns:w="w"><w:p><w:r><w:t>Confidential footer</w:t></w:r></w:p></w:ftr>"#,
            );
            add(
                "word/comments.xml",
                r#"<w:comments xmlns:w="w"><w:comment w:id="4" w:author="Reviewer" w:date="2026-09-03T00:00:00Z"><w:p><w:r><w:t>Check this term.</w:t></w:r></w:p></w:comment></w:comments>"#,
            );
            add("word/media/image1.png", "fixture-image-bytes");
            zip.finish().unwrap();
        }
        bytes.into_inner()
    }

    #[test]
    fn retained_model_reads_real_ooxml_features_and_preserves_source() {
        let source = fixture();
        let document = DocxDocument::open(source.clone()).unwrap();
        let descriptor = document.descriptor();
        assert_eq!(document.source_bytes(), source);
        assert_eq!(descriptor.title.as_deref(), Some("GlassDocx fixture"));
        assert_eq!(descriptor.structure.table_count, 1);
        assert_eq!(descriptor.structure.table_row_count, 1);
        assert_eq!(descriptor.structure.table_cell_count, 1);
        assert_eq!(descriptor.tables[0].paragraph_ordinals, vec![1]);
        assert_eq!(descriptor.tables[0].rows[0].cells[0].text, "OldNew\n page");
        assert_eq!(
            descriptor.tables[0].rows[0].cells[0].paragraph_ordinals,
            vec![1]
        );
        assert_eq!(descriptor.paragraphs[1].table_ordinal, Some(0));
        assert_eq!(descriptor.structure.image_count, 1);
        assert_eq!(descriptor.images[0].content_type, "image/png");
        assert_eq!(descriptor.images[0].byte_size, 19);
        assert_eq!(descriptor.structure.link_count, 1);
        assert_eq!(descriptor.links[0].kind, DocxLinkKind::External);
        assert_eq!(descriptor.links[0].anchor.run_start, Some(1));
        assert_eq!(descriptor.structure.header_count, 1);
        assert_eq!(descriptor.structure.footer_count, 1);
        assert_eq!(descriptor.structure.comment_count, 1);
        assert_eq!(descriptor.structure.tracked_change_count, 2);
        assert_eq!(descriptor.structure.explicit_page_break_count, 1);
        assert_eq!(descriptor.structure.bookmark_count, 1);
        assert_eq!(descriptor.comments[0].text, "Check this term.");
        assert!(descriptor.paragraphs[0].runs[0].bold);
        assert_eq!(
            descriptor.paragraphs[0].runs[1].hyperlink.as_deref(),
            Some("https://example.com")
        );
    }

    #[test]
    fn references_read_as_the_characters_they_stand_for() {
        // quick-xml reports `&amp;` or `&#x20;` as an event of its own
        // between the text around it; every reader joins it back.
        let paragraph = r#"<w:p><w:r><w:t>Q3 &amp; Q4</w:t></w:r><w:r><w:t xml:space="preserve">&lt;draft&gt;&#x20;</w:t></w:r></w:p>"#;
        let source = minimal_package(
            &format!(
                r#"<w:document xmlns:w="w"><w:body>{paragraph}<w:tbl><w:tr><w:tc><w:p><w:r><w:t>&quot;A&quot;</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr/></w:body></w:document>"#
            ),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            &[
                (
                    "docProps/core.xml",
                    br#"<cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:title>Fees &amp; terms</dc:title></cp:coreProperties>"#,
                ),
                (
                    "word/comments.xml",
                    br#"<w:comments xmlns:w="w"><w:comment w:id="4" w:author="R"><w:p><w:r><w:t>Check &apos;net&apos;</w:t></w:r></w:p></w:comment></w:comments>"#,
                ),
            ],
        );
        let document = DocxDocument::open(source).unwrap();
        let descriptor = document.descriptor();
        assert_eq!(descriptor.title.as_deref(), Some("Fees & terms"));
        assert_eq!(descriptor.paragraphs[0].text, "Q3 & Q4<draft> ");
        assert_eq!(descriptor.paragraphs[0].runs[0].text, "Q3 & Q4");
        assert_eq!(descriptor.tables[0].rows[0].cells[0].text, "\"A\"");
        assert_eq!(descriptor.comments[0].text, "Check 'net'");
        let runs = wml::run_spans(paragraph).unwrap();
        assert_eq!(
            runs.iter().map(|run| run.text.as_str()).collect::<Vec<_>>(),
            ["Q3 & Q4", "<draft> "]
        );
    }

    #[test]
    fn table_capture_keeps_structural_cells_and_docx_anchors() {
        let document = DocxDocument::open(fixture()).unwrap();
        let candidate = document.table_candidates().remove(0);
        assert_eq!(
            candidate.source_kind,
            crate::glass_tabular::TableSourceKind::Docx
        );
        assert_eq!(candidate.row_count, 1);
        assert_eq!(candidate.column_count, 1);
        let snapshot = document.capture_table(&candidate.id).unwrap();
        assert_eq!(snapshot.cells.len(), 1);
        assert_eq!(
            snapshot.cells[0].anchor.table.part.as_deref(),
            Some("word/document.xml")
        );
        assert!(snapshot.cells[0]
            .anchor
            .paragraph_ids
            .as_ref()
            .is_some_and(|ids| ids.len() == 1));
    }

    #[test]
    fn table_capture_preserves_rows_cells_and_declared_column_spans() {
        let source = minimal_package(
            r#"<w:document xmlns:w="w"><w:body><w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>North</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>10</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>South</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>8</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>12</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            &[],
        );
        let document = DocxDocument::open(source).unwrap();
        let table = &document.descriptor().tables[0];
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].cells[0].text, "North");
        assert_eq!(table.rows[0].cells[0].column_span, 2);
        let candidate = document.table_candidates().remove(0);
        assert_eq!(candidate.column_count, 3);
        let snapshot = document.capture_table(&candidate.id).unwrap();
        assert_eq!(snapshot.cells[1].column_index, 2);
        assert_eq!(snapshot.cells[1].text, "10");
    }

    #[test]
    fn structural_search_and_anchor_resolution_share_the_same_model() {
        let document = DocxDocument::open(fixture()).unwrap();
        let hit = document.search("quarterly terms", 10).remove(0);
        assert_eq!(hit.anchor.part, "word/document.xml");
        assert_eq!(hit.anchor.paragraph_id.as_deref(), Some("A1B2C3D4"));
        let resolved = document.resolve_anchor(&hit.anchor).unwrap();
        assert!(resolved.paragraph.text.contains("Quarterly terms"));

        let bookmark = DocxAnchor {
            kind: "docx".to_string(),
            text_version: None,
            revision: None,
            part: "word/document.xml".to_string(),
            paragraph_id: None,
            run_start: Some(0),
            run_end: Some(1),
            bookmark: Some("terms".to_string()),
            text: None,
        };
        assert_eq!(
            document
                .resolve_anchor(&bookmark)
                .unwrap()
                .paragraph
                .anchor
                .paragraph_id
                .as_deref(),
            Some("A1B2C3D4")
        );
    }

    fn open_body(body: &str) -> DocxDocument {
        DocxDocument::open(minimal_package(
            &format!(r#"<w:document xmlns:w="w" xmlns:r="r"><w:body>{body}</w:body></w:document>"#),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            &[],
        ))
        .unwrap()
    }

    #[test]
    fn a_stale_paragraph_id_is_refused_for_writes_and_falls_back_for_citations() {
        let document = open_body(
            r#"<w:p><w:r><w:t>Bulleted alpha</w:t></w:r></w:p><w:p><w:r><w:t>Bulleted beta</w:t></w:r></w:p>"#,
        );
        let stale = DocxAnchor {
            kind: "docx".to_string(),
            text_version: None,
            revision: None,
            part: "word/document.xml".to_string(),
            paragraph_id: Some("DEADBEEF".to_string()),
            run_start: None,
            run_end: None,
            bookmark: None,
            text: Some("bulleted".to_string()),
        };
        // A citation still reads something: the first paragraph holding the text.
        let cited = document.resolve_anchor(&stale).unwrap();
        assert_eq!(cited.paragraph.text, "Bulleted alpha");
        // A write must not land on a paragraph the id did not name.
        let error = resolve_anchor_in(document.descriptor(), &stale).unwrap_err();
        assert!(
            error.contains("paragraph_id DEADBEEF is not in word/document.xml")
                && error.contains("receipt.steps[].anchor")
                && error.contains("another document"),
            "{error}"
        );
        // No id: the text fallback stays, for both.
        let by_text = DocxAnchor {
            paragraph_id: None,
            text: Some("beta".to_string()),
            ..stale.clone()
        };
        assert_eq!(
            resolve_anchor_in(document.descriptor(), &by_text)
                .unwrap()
                .paragraph
                .text,
            "Bulleted beta"
        );
        assert_eq!(
            document.resolve_anchor(&by_text).unwrap().paragraph.text,
            "Bulleted beta"
        );
    }

    #[test]
    fn generated_paragraph_ids_depend_on_part_text_and_occurrence_only() {
        let id = generated_paragraph_id("word/document.xml", "Total  due", 0);
        assert!(id.starts_with("gw-") && id.len() == 19, "{id}");
        // Whitespace is normalized; nothing else about the paragraph counts.
        assert_eq!(
            id,
            generated_paragraph_id("word/document.xml", " Total due ", 0)
        );
        assert_ne!(
            id,
            generated_paragraph_id("word/document.xml", "Total due", 1)
        );
        assert_ne!(
            id,
            generated_paragraph_id("word/header1.xml", "Total due", 0)
        );
        assert_ne!(id, generated_paragraph_id("word/document.xml", "Total", 0));
    }

    #[test]
    fn a_repeated_word_paragraph_id_names_only_its_first_paragraph() {
        // python-docx deep copies keep the source's w14:paraId; Word tolerates
        // the duplicate. The first occurrence keeps the id, the later ones
        // get a content-derived one, so every anchor names one paragraph.
        let document = DocxDocument::open(minimal_package(
            r#"<w:document xmlns:w="w" xmlns:w14="w14"><w:body><w:p w14:paraId="X"><w:r><w:t>Total</w:t></w:r></w:p><w:p w14:paraId="X"><w:r><w:t>Net</w:t></w:r></w:p><w:p w14:paraId="X"><w:r><w:t>Gross</w:t></w:r></w:p></w:body></w:document>"#,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            &[],
        ))
        .unwrap();
        let paragraphs = &document.descriptor().paragraphs;
        assert_eq!(paragraphs[0].anchor.paragraph_id.as_deref(), Some("X"));
        assert!(paragraphs[1]
            .anchor
            .paragraph_id
            .as_deref()
            .unwrap()
            .starts_with("gw-"));
        assert!(paragraphs[2]
            .anchor
            .paragraph_id
            .as_deref()
            .unwrap()
            .starts_with("gw-"));
        assert_ne!(
            paragraphs[1].anchor.paragraph_id,
            paragraphs[2].anchor.paragraph_id
        );
        for (paragraph, text) in paragraphs.iter().zip(["Total", "Net", "Gross"]) {
            assert_eq!(
                resolve_anchor_in(document.descriptor(), &paragraph.anchor)
                    .unwrap()
                    .paragraph
                    .text,
                text
            );
        }
    }

    #[test]
    fn tab_stop_definitions_are_not_text() {
        let document = open_body(
            r#"<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:t>Label</w:t><w:tab/><w:t>Value</w:t></w:r></w:p>"#,
        );
        let paragraph = &document.descriptor().paragraphs[0];
        assert_eq!(paragraph.text, "Label\tValue");
        assert_eq!(paragraph.runs[0].text, "Label\tValue");
    }

    /// `w:cr` (ECMA-376 17.3.3.4) ends the line as a text-wrapping `w:br`
    /// does, and LibreOffice draws it so. Every text walk reads it as "\n"
    /// in every part kind, and the run walk the edits use counts it too, so
    /// anchors, run indices and offsets agree with what the reader reports.
    #[test]
    fn a_carriage_return_reads_as_a_line_break_in_every_part() {
        const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:v="urn:schemas-microsoft-com:vml""#;
        const CR: &str =
            r#"<w:r><w:t>Alpha</w:t><w:cr/><w:t xml:space="preserve">Bravo</w:t></w:r>"#;
        let body = [
            format!(r#"<w:p w14:paraId="0C0C0C01">{CR}</w:p>"#),
            format!("<w:p>{CR}</w:p>"),
            r#"<w:p w14:paraId="0C0C0C02"><w:r><w:t>One</w:t></w:r><w:r><w:cr/></w:r><w:r><w:t>Two</w:t></w:r></w:p>"#.to_string(),
            format!("<w:tbl><w:tr><w:tc><w:p>{CR}</w:p></w:tc></w:tr></w:tbl>"),
            format!("<w:p><w:r><w:pict><v:shape><v:textbox><w:txbxContent><w:p>{CR}</w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"),
            format!(r#"<w:p w14:paraId="0C0C0C03"><w:fldSimple w:instr=" TITLE ">{CR}</w:fldSimple></w:p>"#),
            format!(r#"<w:p w14:paraId="0C0C0C04"><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> SUBJECT </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{CR}<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#),
        ]
        .concat();
        let parts = [
            (
                "word/header1.xml",
                format!("<w:hdr {W}><w:p>{CR}</w:p></w:hdr>"),
            ),
            (
                "word/footer1.xml",
                format!("<w:ftr {W}><w:p>{CR}</w:p></w:ftr>"),
            ),
            (
                "word/footnotes.xml",
                format!(
                    r#"<w:footnotes {W}><w:footnote w:id="1"><w:p>{CR}</w:p></w:footnote></w:footnotes>"#
                ),
            ),
            (
                "word/endnotes.xml",
                format!(
                    r#"<w:endnotes {W}><w:endnote w:id="1"><w:p>{CR}</w:p></w:endnote></w:endnotes>"#
                ),
            ),
            (
                "word/comments.xml",
                format!(
                    r#"<w:comments {W}><w:comment w:id="0" w:author="A"><w:p>{CR}</w:p></w:comment></w:comments>"#
                ),
            ),
        ];
        let extras: Vec<(&str, &[u8])> = parts
            .iter()
            .map(|(name, xml)| (*name, xml.as_bytes()))
            .collect();
        let document = DocxDocument::open(minimal_package(
            &format!("<w:document {W}><w:body>{body}</w:body></w:document>"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            &extras,
        ))
        .unwrap();
        let descriptor = document.descriptor();

        let read: Vec<(&str, &str)> = descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.text.contains("Bravo"))
            .map(|paragraph| (paragraph.anchor.part.as_str(), paragraph.text.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("word/document.xml", "Alpha\nBravo"),
                ("word/document.xml", "Alpha\nBravo"),
                ("word/document.xml", "Alpha\nBravo"),
                ("word/document.xml", "Alpha\nBravo"),
                ("word/document.xml", "Alpha\nBravo"),
                // A complex field's instruction reads as run text.
                ("word/document.xml", " SUBJECT Alpha\nBravo"),
                ("word/header1.xml", "Alpha\nBravo"),
                ("word/footer1.xml", "Alpha\nBravo"),
                ("word/footnotes.xml", "Alpha\nBravo"),
                ("word/endnotes.xml", "Alpha\nBravo"),
            ]
        );
        assert_eq!(descriptor.tables[0].rows[0].cells[0].text, "Alpha\nBravo");
        // Comments read through their own walk, which already took `w:cr`.
        assert_eq!(descriptor.comments[0].text, "Alpha\nBravo");
        let notes: Vec<String> = document
            .notes()
            .unwrap()
            .into_iter()
            .map(|note| note.text)
            .collect();
        assert_eq!(notes, ["Alpha\nBravo", "Alpha\nBravo"]);
        let results: Vec<Option<String>> = document
            .fields()
            .unwrap()
            .into_iter()
            .map(|field| field.cached_result)
            .collect();
        assert_eq!(
            results,
            [
                Some("Alpha\nBravo".to_string()),
                Some("Alpha\nBravo".to_string())
            ]
        );

        // A run holding only the return is a run of its own, as one holding
        // only a `w:br` is.
        let by_id = |id: &str| {
            descriptor
                .paragraphs
                .iter()
                .find(|paragraph| paragraph.anchor.paragraph_id.as_deref() == Some(id))
                .unwrap()
        };
        let runs: Vec<&str> = by_id("0C0C0C02")
            .runs
            .iter()
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(runs, ["One", "\n", "Two"]);

        // Anchors: a paragraph without a Word id takes its id from the text
        // read, and every anchor resolves back to its own paragraph.
        let unnamed = descriptor
            .paragraphs
            .iter()
            .find(|paragraph| {
                paragraph
                    .anchor
                    .paragraph_id
                    .as_deref()
                    .unwrap()
                    .starts_with("gw-")
            })
            .unwrap();
        assert_eq!(
            unnamed.anchor.paragraph_id.as_deref(),
            Some(generated_paragraph_id("word/document.xml", "Alpha\nBravo", 0).as_str())
        );
        for paragraph in &descriptor.paragraphs {
            let resolved = resolve_anchor_in(descriptor, &paragraph.anchor).unwrap();
            assert_eq!(resolved.paragraph.ordinal, paragraph.ordinal);
        }

        // The run walk edits use reads every run as the reader records it.
        let package = document.package().unwrap();
        for paragraph in &descriptor.paragraphs {
            let xml = package.xml(&paragraph.anchor.part).unwrap();
            let first = descriptor
                .paragraphs
                .iter()
                .position(|other| other.anchor.part == paragraph.anchor.part)
                .unwrap();
            let span = wml::paragraph_spans(xml).unwrap()[paragraph.ordinal - first];
            let walked: Vec<String> = wml::run_spans(&xml[span.start..span.end])
                .unwrap()
                .into_iter()
                .filter(|run| run.recorded)
                .map(|run| run.text)
                .collect();
            let recorded: Vec<&str> = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
            assert_eq!(
                walked, recorded,
                "{} {}",
                paragraph.anchor.part, paragraph.ordinal
            );
        }

        // A rewrite over the return writes the `w:br` it behaves as, and
        // typing after it lands where the reader counts.
        let edit = |edit: DocxOperation| {
            document.apply(&DocxTransaction {
                base_revision: Some(document.revision().clone()),
                track_changes: false,
                author: None,
                date: None,
                edits: vec![edit],
            })
        };
        let anchor = by_id("0C0C0C01").anchor.clone();
        let (rewritten, _) = edit(DocxOperation::SetParagraphText {
            anchor,
            text: "Alpha\nBravo!".to_string(),
        })
        .unwrap();
        let package = rewritten.package().unwrap();
        let body = package.xml("word/document.xml").unwrap();
        assert!(
            body.contains(r#"<w:p w14:paraId="0C0C0C01"><w:r><w:t>Alpha</w:t><w:br/><w:t>Bravo!</w:t></w:r></w:p>"#),
            "{body}"
        );
        let anchor = by_id("0C0C0C02").anchor.clone();
        let (typed, _) = edit(DocxOperation::InsertText {
            anchor,
            offset: 5,
            text: "X".to_string(),
            after_objects: None,
        })
        .unwrap();
        let typed = typed
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.anchor.paragraph_id.as_deref() == Some("0C0C0C02"))
            .unwrap();
        assert_eq!(typed.text, "One\nTXwo");
    }

    #[test]
    fn nested_revisions_restore_the_outer_context_and_carry_their_author() {
        let document = open_body(
            r#"<w:p><w:ins w:id="1" w:author="A" w:date="2026-09-01T00:00:00Z"><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:ins><w:r><w:t> plain</w:t></w:r></w:p>"#,
        );
        let runs = &document.descriptor().paragraphs[0].runs;
        assert_eq!(
            runs[0].change,
            Some(DocxChange {
                kind: DocxChangeKind::Deleted,
                author: Some("B".to_string()),
                date: None,
            })
        );
        assert_eq!(
            runs[1].change,
            Some(DocxChange {
                kind: DocxChangeKind::Inserted,
                author: Some("A".to_string()),
                date: Some("2026-09-01T00:00:00Z".to_string()),
            })
        );
        assert_eq!(runs[2].change, None);
        assert_eq!(document.descriptor().structure.tracked_change_count, 2);
    }

    #[test]
    fn mark_row_and_property_revisions_are_counted_but_history_is_not() {
        let document = open_body(
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="A"/></w:rPr></w:pPr><w:r><w:rPr><w:rPrChange w:id="2" w:author="A"><w:rPr><w:b/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r></w:p><w:tbl><w:tr><w:trPr><w:del w:id="3" w:author="A"/></w:trPr><w:tc><w:tcPr><w:cellIns w:id="4" w:author="A"/></w:tcPr><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:pPr><w:pPrChange w:id="7" w:author="A"><w:pPr><w:rPr><w:del w:id="8" w:author="A"/></w:rPr></w:pPr></w:pPrChange></w:pPr><w:moveFromRangeStart w:id="5" w:name="m"/><w:moveFrom w:id="6" w:author="A"><w:r><w:t>moved</w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="5"/></w:p>"#,
        );
        let descriptor = document.descriptor();
        let first = &descriptor.paragraphs[0];
        assert_eq!(
            first.mark_change.as_ref().map(|change| &change.kind),
            Some(&DocxChangeKind::Inserted)
        );
        assert_eq!(
            first.runs[0].change, None,
            "an rPrChange is not a run context"
        );
        assert!(!first.runs[0].bold, "history formatting is not the run's");
        let cell = &descriptor.paragraphs[1];
        assert_eq!(cell.runs[0].change, None, "a row mark is not a run context");
        let moved = &descriptor.paragraphs[2];
        assert_eq!(
            moved.runs[0].change.as_ref().map(|change| &change.kind),
            Some(&DocxChangeKind::MovedFrom)
        );
        assert_eq!(
            moved.mark_change, None,
            "a mark inside pPrChange is history"
        );
        // ins mark, rPrChange, row del, cellIns, moveFrom, pPrChange.
        assert_eq!(descriptor.structure.tracked_change_count, 6);
    }

    #[test]
    fn hyperlink_runs_are_recorded_by_element_not_by_resolved_target() {
        let document = open_body(
            r#"<w:p><w:hyperlink r:id="missing"><w:r><w:rPr/></w:r></w:hyperlink><w:r><w:t>after</w:t></w:r></w:p>"#,
        );
        let runs = &document.descriptor().paragraphs[0].runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].text, "");
        assert_eq!(runs[0].hyperlink, None);
        assert_eq!(runs[1].text, "after");
    }

    #[test]
    fn anchors_refuse_unknown_wire_fields() {
        let error = serde_json::from_str::<DocxAnchor>(
            r#"{"kind":"docx","part":"word/document.xml","runStart":0}"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("runStart"), "{error}");
        let anchor: DocxAnchor =
            serde_json::from_str(r#"{"kind":"docx","part":"word/document.xml"}"#).unwrap();
        assert_eq!(anchor.run_start, None);
    }

    #[test]
    fn docm_packages_are_retained_and_reported_explicitly() {
        let source = minimal_package(
            r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Macro document</w:t></w:r></w:p></w:body></w:document>"#,
            "application/vnd.ms-word.document.macroEnabled.main+xml",
            &[("word/vbaProject.bin", b"macro-fixture")],
        );
        let document = DocxDocument::open(source.clone()).unwrap();
        assert_eq!(document.source_bytes(), source);
        assert_eq!(document.descriptor().format, DocxFormat::Docm);
        assert!(document.descriptor().structure.has_macros);
        // These bytes intentionally test opaque retention, not VBA validity or
        // Word interoperability. The real corpus must never contain fake VBA.
        let (edited, receipt) = document
            .apply(&DocxTransaction {
                base_revision: Some(document.revision().clone()),
                track_changes: false,
                author: None,
                date: None,
                edits: vec![DocxOperation::SetParagraphText {
                    anchor: document.descriptor().paragraphs[0].anchor.clone(),
                    text: "Edited macro document".to_string(),
                }],
            })
            .unwrap();
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert_eq!(
            edited.package().unwrap().part("word/vbaProject.bin"),
            Some(b"macro-fixture".as_slice())
        );
    }

    #[test]
    fn numbering_uses_current_direct_properties_then_style_inheritance() {
        let styles = br#"<w:styles xmlns:w="w">
            <w:style w:type="paragraph" w:styleId="Normal" w:default="1"><w:pPr><w:numPr><w:numId w:val="8"/></w:numPr></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="Base"><w:pPr><w:numPr><w:numId w:val="3"/></w:numPr></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="Middle"><w:basedOn w:val="Base"/></w:style>
            <w:style w:type="paragraph" w:styleId="Inherited"><w:basedOn w:val="Middle"/><w:pPr><w:pPrChange><w:pPr><w:numPr><w:numId w:val="90"/></w:numPr></w:pPr></w:pPrChange></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="Cancelled"><w:basedOn w:val="Base"/><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="CycleA"><w:basedOn w:val="CycleB"/></w:style>
            <w:style w:type="paragraph" w:styleId="CycleB"><w:basedOn w:val="CycleA"/></w:style>
            <w:style w:type="character" w:styleId="Character"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style>
        </w:styles>"#;
        let body = r#"<w:document xmlns:w="w"><w:body>
            <w:p><w:pPr><w:pStyle w:val="Inherited"/></w:pPr><w:r><w:t>Inherited</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Inherited"/><w:numPr><w:numId w:val="7"/></w:numPr></w:pPr><w:r><w:t>Direct</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Inherited"/><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr><w:r><w:t>Cancel direct</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Cancelled"/></w:pPr><w:r><w:t>Cancel inherited</w:t></w:r></w:p>
            <w:p><w:r><w:t>Default</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Inherited"/><w:numPr><w:numId w:val="4"/></w:numPr><w:pPrChange><w:pPr><w:pStyle w:val="Cancelled"/><w:numPr><w:numId w:val="91"/></w:numPr></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Current properties</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="CycleA"/></w:pPr><w:r><w:t>Cycle</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Character"/></w:pPr><w:r><w:t>Wrong style type</w:t></w:r></w:p>
        </w:body></w:document>"#;
        let document = DocxDocument::open(minimal_package(
            body,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            &[("word/styles.xml", styles)],
        ))
        .unwrap();
        assert_eq!(
            document
                .descriptor()
                .paragraphs
                .iter()
                .map(|p| p.numbering_id.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("3"),
                Some("7"),
                None,
                None,
                Some("8"),
                Some("4"),
                None,
                None
            ]
        );
        assert_eq!(
            document.descriptor().paragraphs[5].style_id.as_deref(),
            Some("Inherited")
        );
    }

    #[test]
    fn comment_reading_text_preserves_boundaries_and_excludes_deleted_and_moved_text() {
        let xml = br#"<w:comments xmlns:w="w"><w:comment w:id="4">
            <w:p><w:pPr><w:tabs><w:tab w:pos="720"/></w:tabs></w:pPr><w:r><w:t>First</w:t><w:tab/><w:t>value</w:t><w:br/><w:t><![CDATA[<&>]]></w:t></w:r>
            <w:del><w:r><w:delText>deleted</w:delText></w:r><w:ins><w:r><w:t>nested deleted insertion</w:t></w:r></w:ins></w:del>
            <w:moveFrom><w:r><w:t>moved source</w:t><w:br/></w:r></w:moveFrom></w:p>
            <w:p/><w:p><w:moveTo><w:r><w:t>Second</w:t></w:r></w:moveTo><w:ins><w:r><w:t> kept</w:t></w:r></w:ins></w:p>
        </w:comment></w:comments>"#;
        let comments = parse_comments(xml).unwrap();
        assert_eq!(comments[0].text, "First\tvalue\n<&>\n\nSecond kept");
        assert!(
            parse_comments(b"<w:comments><w:comment><w:p><w:r><w:t>truncated")
                .unwrap_err()
                .contains("unclosed")
        );
    }

    /// The opaque part the real corpus used to carry, and no longer does.
    ///
    /// An XML body in a namespace nothing knows, declared with an
    /// `application/xml` content-type override and reached only by a custom
    /// relationship type. Microsoft Word 365 on macOS refused every REAL
    /// package that carried it — inside `word/` and at package level alike
    /// (bisected 2026-09-10; the ladder and both results are recorded in
    /// `fixtures/docx/repair_probes.py`, rungs p12 and p13) — so it was taken
    /// out of `fixtures/docx/`, which exists to hold documents Word accepts.
    ///
    /// The claim it carries is about our own zip machinery, not about Word
    /// interop, so it belongs on a synthetic package: an unrecognised part,
    /// its relationship and `[Content_Types].xml` survive a real edit byte for
    /// byte.
    const UNKNOWN_PART: &str = "glasswork/unknown.xml";
    const UNKNOWN_PART_BYTES: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?><glasswork:unknown xmlns:glasswork="urn:glasswork:fixture">A part no reader understands must survive every save byte for byte.</glasswork:unknown>"#;

    /// A minimal valid DOCX carrying the unknown part exactly as the corpus
    /// used to: a package-level relationship of an unknown type, an
    /// `application/xml` override, and STORED zip bytes beside the DEFLATED
    /// part the edit rewrites, so a save that re-compresses everything is
    /// caught too.
    fn package_with_unknown_part() -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut bytes);
            let deflated = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("[Content_Types].xml", deflated).unwrap();
            zip.write_all(
                br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/glasswork/unknown.xml" ContentType="application/xml"/></Types>"#,
            )
            .unwrap();
            zip.start_file("_rels/.rels", deflated).unwrap();
            zip.write_all(
                br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rIdGwUnknown" Type="urn:glasswork:fixture/unknown" Target="glasswork/unknown.xml"/></Relationships>"#,
            )
            .unwrap();
            zip.start_file("word/document.xml", deflated).unwrap();
            zip.write_all(
                br#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Footnoted claim.</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#,
            )
            .unwrap();
            zip.start_file(UNKNOWN_PART, stored).unwrap();
            zip.write_all(UNKNOWN_PART_BYTES).unwrap();
            zip.finish().unwrap();
        }
        bytes.into_inner()
    }

    fn opened(bytes: &[u8]) -> Package {
        Package::open(
            bytes,
            PackageLimits {
                max_source_bytes: usize::MAX,
                max_parts: usize::MAX,
                max_part_bytes: usize::MAX,
                max_expanded_bytes: usize::MAX,
            },
        )
        .unwrap()
    }

    #[test]
    fn an_edit_preserves_an_unrecognised_part_byte_for_byte() {
        let source = package_with_unknown_part();
        let document = DocxDocument::open(source.clone()).unwrap();
        assert!(
            opened(&source).has_part(UNKNOWN_PART),
            "the fixture under test does not carry the unknown part"
        );

        let (edited, receipt) = document
            .apply(&DocxTransaction {
                base_revision: None,
                track_changes: false,
                author: None,
                date: None,
                edits: vec![DocxOperation::SetParagraphText {
                    anchor: DocxAnchor {
                        kind: "docx".to_string(),
                        text_version: None,
                        revision: None,
                        part: "word/document.xml".to_string(),
                        paragraph_id: None,
                        run_start: None,
                        run_end: None,
                        bookmark: None,
                        text: Some("Footnoted claim.".to_string()),
                    },
                    text: "Footnoted claim, edited beside an opaque part.".to_string(),
                }],
            })
            .unwrap();

        // The edit must really have happened: a save that changed nothing
        // would satisfy every preservation assertion below for free.
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        assert_eq!(receipt.preservation.parts_patched, ["word/document.xml"]);
        assert!(receipt.preservation.parts_added.is_empty());
        assert!(receipt.preservation.parts_removed.is_empty());
        assert_eq!(
            edited.descriptor().paragraphs[0].text,
            "Footnoted claim, edited beside an opaque part."
        );

        // The gate. `untouched_parts_byte_identical` is measured on the saved
        // bytes — compressed stream, method and CRC — so it also catches a
        // save that re-deflates what it should have copied.
        assert!(
            receipt.preservation.untouched_parts_byte_identical,
            "{:?}",
            receipt.preservation.mismatched_parts
        );
        let after = opened(edited.source_bytes());
        assert!(
            after.has_part(UNKNOWN_PART),
            "the save dropped the unrecognised part {UNKNOWN_PART}"
        );
        let before = opened(&source);
        for part in [UNKNOWN_PART, "_rels/.rels", "[Content_Types].xml"] {
            assert_eq!(
                before.part(part),
                after.part(part),
                "{part} did not survive the edit byte for byte"
            );
        }
        assert!(after
            .xml("_rels/.rels")
            .unwrap()
            .contains(r#"Type="urn:glasswork:fixture/unknown""#));
        assert!(after.xml("[Content_Types].xml").unwrap().contains(
            r#"<Override PartName="/glasswork/unknown.xml" ContentType="application/xml"/>"#
        ));
        assert!(
            receipt.steps.iter().all(|step| !step
                .warnings
                .contains(&package::SIGNED_EDIT_WARNING.to_string())),
            "an unsigned package must not warn about a signature"
        );
        // An unknown package relationship is not a signature.
        assert!(edited
            .descriptor()
            .limitations
            .iter()
            .all(|limitation| limitation.code != DocxLimitationCode::DigitallySigned));
    }

    #[test]
    fn encrypted_and_legacy_compound_files_refuse_in_words_for_word() {
        let mut legacy = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        legacy.resize(512, 0);
        let name = "EncryptedPackage"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut entry = [0u8; 128];
        entry[..name.len()].copy_from_slice(&name);
        entry[0x40] = name.len() as u8;
        entry[0x42] = 2;
        let mut encrypted = legacy.clone();
        encrypted.extend_from_slice(&entry);

        let error = DocxDocument::open(encrypted).unwrap_err();
        assert!(
            error.starts_with("This Word document is password-protected or rights-managed"),
            "{error}"
        );
        let error = DocxDocument::open(legacy).unwrap_err();
        assert!(
            error.starts_with("This is a legacy binary file, such as a Word 97-2003 .doc"),
            "{error}"
        );
        // Every other package failure keeps the container's message.
        assert_eq!(
            DocxDocument::open(b"not a package".to_vec()).unwrap_err(),
            Package::open(b"not a package", LIMITS).unwrap_err().message
        );
    }

    /// A package signed the way Word signs one: the package relationship
    /// names an origin part, which relates to one XML signature. `directory`
    /// holds those parts; Word uses `_xmlsignatures`, .NET's packaging API
    /// `package/services/digital-signature`.
    fn signed_package(directory: &str) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut bytes);
            let options = zip::write::SimpleFileOptions::default();
            let mut add = |name: &str, body: &str| {
                zip.start_file(name, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            };
            add(
                "[Content_Types].xml",
                &format!(
                    r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="sigs" ContentType="application/vnd.openxmlformats-package.digital-signature-origin"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/{directory}/sig1.xml" ContentType="application/vnd.openxmlformats-package.digital-signature-xmlsignature+xml"/></Types>"#
                ),
            );
            add(
                "_rels/.rels",
                &format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/origin" Target="{directory}/origin.sigs"/></Relationships>"#
                ),
            );
            add(
                "word/document.xml",
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Signed terms.</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#,
            );
            add(&format!("{directory}/origin.sigs"), "");
            add(
                &format!("{directory}/_rels/origin.sigs.rels"),
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/signature" Target="sig1.xml"/></Relationships>"#,
            );
            add(
                &format!("{directory}/sig1.xml"),
                r#"<?xml version="1.0"?><Signature xmlns="http://www.w3.org/2000/09/xmldsig#" Id="idPackageSignature"><SignedInfo/><SignatureValue>c2lnbmVk</SignatureValue></Signature>"#,
            );
            zip.finish().unwrap();
        }
        bytes.into_inner()
    }

    #[test]
    fn an_edit_of_a_signed_package_warns_first_and_keeps_its_signature_parts() {
        let anchor = DocxAnchor {
            kind: "docx".to_string(),
            text_version: None,
            revision: None,
            part: "word/document.xml".to_string(),
            paragraph_id: None,
            run_start: None,
            run_end: None,
            bookmark: None,
            text: Some("Signed terms.".to_string()),
        };
        // (edit, track changes)
        let edits = [
            (
                DocxOperation::SetParagraphText {
                    anchor: anchor.clone(),
                    text: "Signed terms, edited.".to_string(),
                },
                false,
            ),
            // Adds a part, so [Content_Types].xml and the document's
            // relationships are rewritten around the signature's entries.
            (
                DocxOperation::AddComment {
                    anchor,
                    text: "Check before countersigning.".to_string(),
                },
                false,
            ),
            // Tracked, a page setup warns on its own step: the signature
            // warning must still come before that one.
            (
                DocxOperation::SetPageSetup {
                    setup: DocxPageSetup {
                        orientation: Some(DocxOrientation::Landscape),
                        ..DocxPageSetup::default()
                    },
                    section: None,
                },
                true,
            ),
        ];
        for directory in ["_xmlsignatures", "package/services/digital-signature"] {
            let source = signed_package(directory);
            // Known before any edit, in the receipt warning's own words.
            let signed = vec![DocxLimitation {
                code: DocxLimitationCode::DigitallySigned,
                detail: package::SIGNED_EDIT_WARNING.to_string(),
            }];
            let signature = |document: &DocxDocument| -> Vec<DocxLimitation> {
                document
                    .descriptor()
                    .limitations
                    .iter()
                    .filter(|limitation| limitation.code == DocxLimitationCode::DigitallySigned)
                    .cloned()
                    .collect()
            };
            assert_eq!(
                signature(&DocxDocument::open(source.clone()).unwrap()),
                signed,
                "{directory}"
            );
            let signature_parts = [
                format!("{directory}/origin.sigs"),
                format!("{directory}/_rels/origin.sigs.rels"),
                format!("{directory}/sig1.xml"),
                "_rels/.rels".to_string(),
            ];
            for (index, (edit, track_changes)) in edits.iter().enumerate() {
                let (edited, receipt) = DocxDocument::open(source.clone())
                    .unwrap()
                    .apply(&DocxTransaction {
                        base_revision: None,
                        track_changes: *track_changes,
                        author: None,
                        date: None,
                        edits: vec![edit.clone()],
                    })
                    .unwrap();
                let label = format!("{directory} edit {index}");
                // The saved version still carries the signature parts.
                assert_eq!(signature(&edited), signed, "{label}");
                assert!(
                    receipt.verification.passed,
                    "{label}: {:?}",
                    receipt.verification
                );
                let warnings = &receipt.steps[0].warnings;
                assert_eq!(
                    warnings.first().map(String::as_str),
                    Some(package::SIGNED_EDIT_WARNING),
                    "{label}"
                );
                if *track_changes {
                    assert!(
                        warnings.len() == 2 && warnings[1].contains("page setup was changed"),
                        "{label}: {warnings:?}"
                    );
                }
                assert!(
                    receipt.preservation.untouched_parts_byte_identical,
                    "{label}"
                );
                if index == 1 {
                    assert!(
                        receipt
                            .preservation
                            .parts_patched
                            .contains(&"[Content_Types].xml".to_string()),
                        "{label}: the comment must rewrite the content types"
                    );
                }
                let (before, after) = (opened(&source), opened(edited.source_bytes()));
                for part in &signature_parts {
                    assert_eq!(before.part(part), after.part(part), "{label}: {part}");
                }
                let types = after.xml("[Content_Types].xml").unwrap();
                assert!(
                    types.contains(r#"<Default Extension="sigs" ContentType="application/vnd.openxmlformats-package.digital-signature-origin"/>"#)
                        && types.contains(&format!(r#"<Override PartName="/{directory}/sig1.xml""#)),
                    "{label}: {types}"
                );
            }
        }
    }

    /// One 20,000-paragraph document opens in about the time of sixteen
    /// 1,250-paragraph ones when the reader is linear, and in up to sixteen
    /// times that when it is quadratic in paragraphs; 4x separates the two.
    /// A quadratic costs only its own share of the work, so the size is what
    /// makes a modest one show: a linear scan for repeated paragraph ids
    /// read 2.7-4.7x at 10,000 paragraphs and 5.2-5.3x at 20,000.
    /// Machine-relative: both sides last about as long, so a busy machine
    /// slows both alike, and each keeps its fastest of five interleaved
    /// rounds. Measured on 2026-10-01 at 1.00-1.03x idle, 0.55-1.65x under 20
    /// busy loops and 0.73-1.02x on efficiency cores.
    #[test]
    fn large_documents_parse_with_bounded_reader_latency() {
        let package = |count: usize| {
            let paragraphs = (0..count)
                .map(|index| format!(r#"<w:p w14:paraId="{index:08X}"><w:r><w:t>Paragraph {index} performance evidence.</w:t></w:r></w:p>"#))
                .collect::<String>();
            minimal_package(
                &format!(
                    r#"<w:document xmlns:w="w" xmlns:w14="w14"><w:body>{paragraphs}</w:body></w:document>"#
                ),
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
                &[],
            )
        };
        let (small, large) = (package(1_250), package(20_000));
        let document = DocxDocument::open(large.clone()).unwrap();
        assert_eq!(document.descriptor().structure.paragraph_count, 20_000);
        assert_eq!(document.search("Paragraph 19999", 5).len(), 1);

        let (mut sixteen, mut one) = (std::time::Duration::MAX, std::time::Duration::MAX);
        for _ in 0..5 {
            let started = std::time::Instant::now();
            for _ in 0..16 {
                DocxDocument::open(small.clone()).unwrap();
            }
            sixteen = sixteen.min(started.elapsed());
            let started = std::time::Instant::now();
            DocxDocument::open(large.clone()).unwrap();
            one = one.min(started.elapsed());
        }
        let growth = one.as_secs_f64() / sixteen.as_secs_f64();
        eprintln!(
            "GlassDocx opened 16 x 1,250 paragraphs in {sixteen:?}, 20,000 in {one:?}: {growth:.2}x"
        );
        assert!(
            growth < 4.0,
            "one 20,000-paragraph DOCX took {growth:.2}x sixteen 1,250-paragraph ones"
        );
    }
}
