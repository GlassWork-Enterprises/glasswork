//! Typed, revision-guarded transactions and their receipts.
//!
//! One transaction is several operations applied in order to one base
//! revision, yielding one new document and one receipt. Every operation
//! addresses a paragraph through the same structural anchors the reader
//! resolves, so a human facade, an agent tool, replay and audit all speak
//! one vocabulary. Nothing is produced for a transaction that fails partway:
//! the working package is dropped and the caller keeps the base.
//!
//! Save is surgical — only the parts an operation touched are rewritten;
//! every other entry is copied byte for byte — and verification is
//! computed: the saved bytes are reopened through the reader and each step's
//! expected post-state is checked there. A check that cannot run is a
//! failure to pass. The inverse of any transaction is its base revision,
//! which the receipt names and a host that kept the bytes can return to.
//!
//! One documented cost: the read model is rebuilt after every operation so
//! later anchors resolve against the current state (a generated paragraph
//! id is content-derived and changes with the text). That is one full parse
//! per operation, measured at milliseconds on real documents and seconds
//! only at the 100k-paragraph limit.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::alternate_content;
use super::breaks::{self, DocxBreakKind};
use super::comments::{COMMENTS_CONTENT_TYPE, COMMENTS_PART, COMMENTS_RELATIONSHIP};
use super::create_images::{
    self, DocxImageSpec, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS, MAX_CREATE_IMAGE_HEIGHT_TWIPS,
};
use super::fields::{self, DocxFieldSpec};
use super::formatted_text::{self, DocxTextRun};
use super::header_footer;
use super::image_edit::{self, DocxImageOffsetTwips, ImageExpectation};
use super::image_placements::{self, DocxImagePlacementKind, DocxImageSizeTwips};
use super::numbering;
use super::package::{self, DocxPreservationReport, DocxRevision, PartPatches};
use super::replace_all::{self, DocxReplacements, ReplaceAllExpectation};
use super::revisions::{self, DocxChangeIdentity, DocxReviewVerb, Plan, Selector};
use super::table_edit::{self, DocxTableAction, TableExpectation};
use super::tables::WML_NAMESPACE;
use super::text_span::{self, DocxTextPoint};
use super::tracked_objects;
use super::wml::document_parts::{self as parts, NoteStyles, PageGeometry};
use super::wml::{
    self, Actor, DocxAlignment, DocxHeaderFooterKind, DocxHeaderFooterVariant, DocxListKind,
    DocxNoteKind, DocxPageSetup, DocxParagraphFormat, DocxRunFormat,
};
use super::xml_text;
use super::{
    build_descriptor, DocxAnchor, DocxChange, DocxChangeKind, DocxDescriptor, DocxDocument,
    DocxParagraph, DocxPartKind, DocxStructure, DocxTableSpec,
};

const MAIN_PART: &str = "word/document.xml";
const FOOTNOTES_PART: &str = "word/footnotes.xml";
const ENDNOTES_PART: &str = "word/endnotes.xml";
const STYLES_PART: &str = "word/styles.xml";
const DEFAULT_AUTHOR: &str = "GlassWork";

#[cfg(test)]
#[path = "exact_review_operation_tests.rs"]
mod exact_review_operation_tests;
#[cfg(test)]
#[path = "formatting_operation_tests.rs"]
mod formatting_operation_tests;
#[cfg(test)]
#[path = "header_footer_editing_tests.rs"]
mod header_footer_editing_tests;
#[cfg(test)]
#[path = "insert_operation_tests.rs"]
mod insert_operation_tests;
#[cfg(test)]
#[path = "text_range_operation_tests.rs"]
mod text_range_operation_tests;
#[cfg(test)]
#[path = "typing_operation_tests.rs"]
mod typing_operation_tests;

/// One operation. Anchors come from `inspect`/`search`/`resolve_anchor`;
/// `after: null` appends to the end of the main body.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxOperation {
    /// Replace a paragraph's text with one run, keeping its style, marks
    /// and the first run's character formatting. With `run_start`/`run_end`
    /// on the anchor, replace only those runs and leave the rest in place.
    SetParagraphText {
        anchor: DocxAnchor,
        text: String,
    },
    /// Replace exact Unicode scalar offsets in a paragraph's run-text
    /// concatenation. Requires a paragraph identity, source revision, and
    /// verbatim expected selected text; never snaps to a whole run.
    ReplaceTextRange {
        anchor: DocxAnchor,
        start: usize,
        end: usize,
        expected_text: String,
        text: String,
    },
    /// Replace every match of `find` in the main document's text with
    /// `replace`, or only in the `scope` paragraph. Case-insensitive unless
    /// `match_case`; `whole_word` needs no letter or digit on either side.
    /// `replace` is written as given in every match: unlike Word's Replace
    /// All with Match case off, it does not take on a match's capitals.
    /// A match the range rules refuse is skipped with a warning, and a note
    /// or comment reference inside a match moves past the replacement with
    /// one; hidden text (tracked deletions and moves, field codes) is not
    /// searched. Refused when
    /// the matches outnumber `max_replacements` (1000 when absent) or none
    /// can be replaced. Headers, footers, notes and comments are not
    /// searched. Must be its transaction's only edit.
    ReplaceAllText {
        find: String,
        replace: String,
        #[serde(default)]
        match_case: bool,
        #[serde(default)]
        whole_word: bool,
        #[serde(default)]
        scope: Option<DocxAnchor>,
        #[serde(default)]
        max_replacements: Option<usize>,
    },
    /// Type over, delete or paste across paragraphs: replace the selection
    /// from the `start` caret to the `end` caret, in a later paragraph of
    /// the main body, with `text` (no line break). What is left becomes one
    /// paragraph: the first paragraph's head, `text`, and the last
    /// paragraph's tail, with the first paragraph's paragraph properties
    /// and the last one's mark formatting, as Word leaves it after typing.
    /// `expected_text` is the selection verbatim, paragraphs joined with
    /// "\n". Each end needs a paragraph identity and the transaction a
    /// source revision. Tracked, the selection and every paragraph mark but
    /// the last are deletions, `text` an insertion in the last paragraph,
    /// and the last paragraph keeps its own properties in a formatting
    /// change, so rejecting restores every paragraph. Refused across
    /// tables, text boxes, a section break or a tracked paragraph mark;
    /// untracked, also when a middle paragraph holds a note or comment
    /// reference; and when a middle paragraph holds anything but text (a
    /// picture, a break, a field, a link, a tracked change).
    ReplaceTextSpan {
        start: DocxTextPoint,
        end: DocxTextPoint,
        expected_text: String,
        text: String,
    },
    /// Type `text` at a caret: `offset` Unicode scalars into the paragraph's
    /// run-text concatenation (0 is the start, the text's length is the end).
    /// The text takes the face of the character to its left. Requires a
    /// paragraph identity and source revision.
    InsertText {
        anchor: DocxAnchor,
        offset: usize,
        text: String,
        /// Where the text goes among the inline objects at `offset`: note
        /// references and pictures, which the text does not count, so one
        /// offset names both sides of them. `n` puts it after the first
        /// `n` of them in document order (0: before them all); a count
        /// the caret does not have is refused. Absent, the text follows
        /// the text to its left (so it comes before any object there), or
        /// with no text to its left goes before the text to its right.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_objects: Option<usize>,
    },
    /// Paste formatted text at a caret (`offset` and `after_objects` as
    /// `insert_text`'s): 1 to 200 consecutive runs, 20,000 characters in
    /// all, each in the face of the character to the left of the caret
    /// with its own `format` written over it (an absent property keeps the
    /// face's). Tracked, one insertion holds them all. Requires a
    /// paragraph identity and source revision.
    InsertFormattedText {
        anchor: DocxAnchor,
        offset: usize,
        runs: Vec<DocxTextRun>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_objects: Option<usize>,
    },
    /// Press Enter at a caret: the paragraph becomes two at `offset`, every
    /// run keeping its formatting. A split at the very end follows the
    /// style's `w:next` (Enter after a heading gives body text).
    SplitParagraph {
        anchor: DocxAnchor,
        offset: usize,
    },
    /// Press Backspace at the start: join this paragraph onto the end of the
    /// one directly above it, under that paragraph's formatting. Tracked,
    /// the paragraph mark between them is recorded as deleted instead.
    JoinParagraph {
        anchor: DocxAnchor,
    },
    /// Word's Layout > Breaks at a caret (`offset` as `insert_text`'s) in
    /// main-body text outside tables and text boxes. `page` and `column`
    /// place one `w:br` run, which reads as "\n" (tracked, an insertion).
    /// A `section_*` kind splits the paragraph there: the first half ends a
    /// new section with the original section's page, start and header and
    /// footer references, and the section after it starts as the kind says
    /// and draws the same headers and footers by inheritance. A section
    /// break is never tracked, and it is its transaction's only section
    /// edit (page setup, headers, footers, other section breaks).
    InsertBreak {
        anchor: DocxAnchor,
        offset: usize,
        kind: DocxBreakKind,
    },
    /// Format exactly the selected characters — the same Unicode scalar
    /// range and guard as `replace_text_range`: bold, italic, underline or
    /// strike set (`true`) or switched off (`false`); font, size, colour,
    /// highlight or vertical alignment set. An absent property is left
    /// alone. Tracked, the previous formatting is kept as a formatting
    /// change.
    FormatTextRange {
        anchor: DocxAnchor,
        start: usize,
        end: usize,
        expected_text: String,
        format: DocxRunFormat,
    },
    /// Change a paragraph's style, alignment, list membership, list level,
    /// indents, spacing or pagination (keep with next, keep lines together,
    /// page break before). A list continues the list of the same kind
    /// directly above or below it; otherwise a new list starts, so a
    /// numbered list begins at 1. A level must be one the list defines; a
    /// new list started with a level defines all nine.
    FormatParagraph {
        anchor: DocxAnchor,
        format: DocxParagraphFormat,
    },
    /// Insert a PNG or JPEG as its own paragraph after `after` or before
    /// `before` (give one, or neither for the end of the body): a whole
    /// paragraph of the main body, a header or a footer, outside tables
    /// and text boxes. In a header or footer the picture is at most 1440
    /// twips (one inch) tall. The core takes owned bytes; a host resolves
    /// files. Tracked, the paragraph's mark and its picture run are
    /// insertions.
    InsertImage {
        #[serde(default)]
        after: Option<DocxAnchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<DocxAnchor>,
        image: DocxImageSpec,
    },
    /// Swap a picture's image. Without `placement_index`: the inline
    /// picture of a main-body paragraph that shows nothing else
    /// (`image_placements` reports `paragraph_image_only`), redrawn at the
    /// spec's size. With it: that placement, in any main-body, header or
    /// footer paragraph (`anchor` must be its paragraph), inside its own
    /// frame, so a floating picture keeps its position and wrap and the
    /// paragraph's text stays byte for byte; the old picture's crop and its
    /// other images (an SVG version, an effect layer) go with it, with a
    /// warning. Replacing an image never removes text or other content.
    /// Tracked, the picture's run is a deletion followed by the new run as
    /// an insertion; its run must hold nothing but the picture, directly in
    /// the paragraph.
    ReplaceImage {
        anchor: DocxAnchor,
        image: DocxImageSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement_index: Option<usize>,
    },
    /// Resize, describe or move one picture: `placement_index` from
    /// `image_placements`, `anchor` its paragraph (main body, header or
    /// footer). `size_twips` sets the display size, `alt_text` the
    /// accessible description, `offset_twips` a floating picture's offsets
    /// from the frames it is already positioned against. An absent property
    /// is left alone. Track Changes does not record them; they are written
    /// directly.
    SetImageProperties {
        anchor: DocxAnchor,
        placement_index: usize,
        #[serde(default)]
        size_twips: Option<DocxImageSizeTwips>,
        #[serde(default)]
        alt_text: Option<String>,
        #[serde(default)]
        offset_twips: Option<DocxImageOffsetTwips>,
    },
    /// Make exactly the selected characters a link to an http(s) or mailto
    /// address, in the main body, a header or a footer. The selection must
    /// be plain text outside any existing link.
    InsertHyperlink {
        anchor: DocxAnchor,
        start: usize,
        end: usize,
        expected_text: String,
        url: String,
    },
    /// Add a footnote or endnote whose reference mark sits at the caret
    /// `offset` (Unicode scalars of the run text). Creates the notes part,
    /// with Word's separator notes, when the document has none.
    InsertNote {
        kind: DocxNoteKind,
        anchor: DocxAnchor,
        offset: usize,
        text: String,
    },
    /// Word's Insert > Field at a caret (`offset` as `insert_text`'s) in
    /// the text of the main body, a header or a footer: a complex field
    /// (begin, `w:instrText`, separate, the result, end) in the face of the
    /// character to its left, so the paragraph's run text gains the
    /// instruction and the result. `date` (the host supplies the result),
    /// `doc_property` and `ref` (the core reads them), and `page_number`:
    /// the page number, optionally followed by " of " and the page count
    /// (Page X of Y), as Word's Insert > Page Number writes them at the
    /// caret. The result is a cached value Word replaces when it updates
    /// fields; `w:updateFields` is never set. Tracked, one insertion holds
    /// the whole field.
    InsertField {
        anchor: DocxAnchor,
        offset: usize,
        field: DocxFieldSpec,
    },
    /// Set one section's header or footer of one variant: lines of plain
    /// text, the last optionally followed by a live page number and then
    /// " of " and the live page count (Page X of Y). A section that does not
    /// declare that variant gains a part of its own; later sections that
    /// declare none inherit it, as Word's Link to Previous does. A part that
    /// holds only text, PAGE/NUMPAGES fields and a leading inline picture
    /// has its text replaced and keeps the picture; anything richer (a
    /// table, a floating shape, another field) is refused rather than
    /// flattened. The `first` variant turns on the section's different
    /// first page (`w:titlePg`); `even` turns on different odd and even
    /// pages for the WHOLE document (`w:evenAndOddHeaders`). Either may be
    /// set blank: no text, no lines, no page number. A blank default clears
    /// the text of a part the section declares (Word's Remove Header) or
    /// creates one where it shows none, and refuses where the section
    /// inherits one. The receipt warns
    /// where the edit does not show and what else a switch it turned on
    /// changed. Old rows (text, page_number, alignment) write what they
    /// always wrote: the first section's default header or footer.
    SetHeaderFooter {
        kind: DocxHeaderFooterKind,
        /// One line of text. Give `lines` instead for several.
        #[serde(default)]
        text: String,
        #[serde(default)]
        page_number: bool,
        #[serde(default)]
        alignment: Option<DocxAlignment>,
        #[serde(default)]
        variant: DocxHeaderFooterVariant,
        /// Zero-based, as `sections` inspection numbers them; `None` is the
        /// first section. A section ordinal needs `base_revision`.
        #[serde(default)]
        section: Option<usize>,
        /// Up to eight lines, one paragraph each, in place of `text`. A
        /// line holds no line break: each is its own paragraph.
        #[serde(default)]
        lines: Vec<String>,
        /// After the page number, " of " and the live page count
        /// (`NUMPAGES`). Needs `page_number`.
        #[serde(default)]
        page_count: bool,
    },
    /// Place a picture (a logo) as the first paragraph of one section's
    /// header or footer, or replace the one already there, keeping the
    /// text. Addressed as `set_header_footer` is; a section without that
    /// variant gains a part holding only the picture. Refused on a part
    /// `set_header_footer` would refuse.
    SetHeaderFooterImage {
        kind: DocxHeaderFooterKind,
        #[serde(default)]
        variant: DocxHeaderFooterVariant,
        #[serde(default)]
        section: Option<usize>,
        image: DocxImageSpec,
    },
    /// Word's Header & Footer options: turn one section's different first
    /// page (`w:titlePg`) on or off, and different odd and even pages
    /// (`w:evenAndOddHeaders`) on or off for the WHOLE document. An absent
    /// option is left alone; refused when neither is given or neither
    /// would change. Only the switches change: no header or footer part is
    /// created, rewritten or removed, so a first-page or even-page header
    /// turned off stays in the document and shows again when turned back
    /// on, and one turned on where none is defined shows blank until
    /// `set_header_footer` sets it. The receipt says what each switch
    /// changed. Never tracked.
    SetHeaderFooterOptions {
        /// Zero-based, as `sections` inspection numbers them; `None` is
        /// the first section. A section ordinal needs `base_revision`.
        #[serde(default)]
        section: Option<usize>,
        #[serde(default)]
        different_first_page: Option<bool>,
        #[serde(default)]
        different_odd_even: Option<bool>,
    },
    /// Page size, orientation and margins, applied to every section, or
    /// only to `section`.
    SetPageSetup {
        setup: DocxPageSetup,
        /// Zero-based, as `sections` inspection numbers them; `None` is
        /// every section. A section ordinal needs `base_revision`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<usize>,
    },
    /// Insert a paragraph after `after`, or at the end of the body.
    InsertParagraph {
        #[serde(default)]
        after: Option<DocxAnchor>,
        text: String,
        #[serde(default)]
        style: Option<String>,
    },
    /// Insert a native table after a top-level body paragraph, or append
    /// before the final section properties. Tracked, every row, every cell
    /// paragraph's mark and every cell's text are insertions. The inserted
    /// table is separated from adjacent tables by empty body paragraphs so
    /// Word does not merge them when saving. These are ordinary paragraphs
    /// with anchors in the resulting document, never tracked, so rejecting
    /// the table cannot join its neighbours. The inserted
    /// table's text and markup are postconditions of this transaction;
    /// edit or comment on its cells in a subsequent transaction.
    InsertTable {
        #[serde(default)]
        after: Option<DocxAnchor>,
        table: DocxTableSpec,
    },
    DeleteParagraph {
        anchor: DocxAnchor,
    },
    /// Edit the table holding `anchor`, a paragraph directly in one of its
    /// cells (a table placed in the main document body): add or remove
    /// rows from the anchored row, delete the table, set its header rows or
    /// its column widths. Tracked, inserted and deleted rows are recorded
    /// as Word records them; header rows and widths are written directly.
    EditTable {
        anchor: DocxAnchor,
        action: DocxTableAction,
    },
    /// Attach a comment to a whole paragraph, or to the anchor's run range.
    AddComment {
        anchor: DocxAnchor,
        text: String,
    },
    /// Comment on exact Unicode scalar offsets, splitting boundary runs.
    AddCommentTextRange {
        anchor: DocxAnchor,
        start: usize,
        end: usize,
        expected_text: String,
        text: String,
    },
    /// Add a native threaded reply to a comment or its reply.
    ReplyComment {
        parent_id: String,
        text: String,
    },
    /// Resolve or reopen one comment thread (the root id is required).
    SetCommentResolved {
        comment_id: String,
        resolved: bool,
    },
    /// Resolve one revision identity, including every member of a paired move.
    ResolveChange {
        identity: DocxChangeIdentity,
        action: DocxReviewVerb,
    },
    /// Remove a comment and all linked range/reference marks by exact id.
    /// Parent threads containing replies must be resolved or deleted leaf first.
    DeleteComment {
        comment_id: String,
    },
    /// Resolve existing tracked changes: `scope` null is every semantic
    /// part, a paragraph anchor is that paragraph; `by_author` matches
    /// `w:author` exactly. OOXML records nothing about who accepted, so the
    /// transaction's actor plays no part.
    AcceptChanges {
        #[serde(default)]
        scope: Option<DocxAnchor>,
        #[serde(default)]
        by_author: Option<String>,
    },
    RejectChanges {
        #[serde(default)]
        scope: Option<DocxAnchor>,
        #[serde(default)]
        by_author: Option<String>,
    },
    /// Replace one XML part wholesale. A package-level escape hatch for
    /// hosts that already computed a rewrite; never accepted from wire
    /// input, so an agent cannot reach it.
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(skip_deserializing)]
    PatchPart {
        part: String,
        xml: String,
    },
}

impl DocxOperation {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::SetParagraphText { .. } => "set_paragraph_text",
            Self::ReplaceTextRange { .. } => "replace_text_range",
            Self::ReplaceAllText { .. } => "replace_all_text",
            Self::ReplaceTextSpan { .. } => "replace_text_span",
            Self::InsertText { .. } => "insert_text",
            Self::InsertFormattedText { .. } => "insert_formatted_text",
            Self::SplitParagraph { .. } => "split_paragraph",
            Self::JoinParagraph { .. } => "join_paragraph",
            Self::InsertBreak { .. } => "insert_break",
            Self::FormatTextRange { .. } => "format_text_range",
            Self::FormatParagraph { .. } => "format_paragraph",
            Self::InsertImage { .. } => "insert_image",
            Self::ReplaceImage { .. } => "replace_image",
            Self::SetImageProperties { .. } => "set_image_properties",
            Self::InsertHyperlink { .. } => "insert_hyperlink",
            Self::InsertNote { .. } => "insert_note",
            Self::InsertField { .. } => "insert_field",
            Self::SetHeaderFooter { .. } => "set_header_footer",
            Self::SetHeaderFooterImage { .. } => "set_header_footer_image",
            Self::SetHeaderFooterOptions { .. } => "set_header_footer_options",
            Self::SetPageSetup { .. } => "set_page_setup",
            Self::InsertParagraph { .. } => "insert_paragraph",
            Self::InsertTable { .. } => "insert_table",
            Self::DeleteParagraph { .. } => "delete_paragraph",
            Self::EditTable { .. } => "edit_table",
            Self::AddComment { .. } => "add_comment",
            Self::AddCommentTextRange { .. } => "add_comment_text_range",
            Self::DeleteComment { .. } => "delete_comment",
            Self::ReplyComment { .. } => "reply_comment",
            Self::SetCommentResolved { .. } => "set_comment_resolved",
            Self::ResolveChange { .. } => "resolve_change",
            Self::AcceptChanges { .. } => "accept_changes",
            Self::RejectChanges { .. } => "reject_changes",
            Self::PatchPart { .. } => "patch_part",
        }
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocxTransaction {
    /// The revision the edits were composed against. When given, `apply`
    /// refuses any other revision; when absent, the receipt records which
    /// revision was used, so the guard can be added next time.
    #[serde(default)]
    pub base_revision: Option<DocxRevision>,
    /// Record text and paragraph changes as Word tracked changes by
    /// `author` instead of applying them silently.
    #[serde(default)]
    pub track_changes: bool,
    #[serde(default)]
    pub author: Option<String>,
    /// ISO-8601 timestamp stamped on tracked changes and comments. The
    /// core has no clock; a host that wants dates supplies one.
    #[serde(default)]
    pub date: Option<String>,
    pub edits: Vec<DocxOperation>,
}

/// What one step did and what the reopened document showed for it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxOperationOutcome {
    pub op: String,
    pub part: String,
    /// The paragraph the step left behind, resolved from the saved
    /// document. Absent after an untracked deletion or a part patch.
    pub anchor: Option<DocxAnchor>,
    pub tracked: bool,
    pub warnings: Vec<String>,
    /// True only when the reopened document showed the expected post-state.
    pub verified: bool,
    pub detail: String,
    /// What an accept/reject resolved; absent on every other operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<DocxChangeSummary>,
    /// What a replace_all_text replaced and skipped; absent on every other
    /// operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacements: Option<DocxReplacements>,
}

/// What one accept/reject did, counted by the kind of revision element.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxChangeSummary {
    pub verb: DocxReviewVerb,
    pub by_author: Option<String>,
    /// Parts this step rewrote.
    pub parts: Vec<String>,
    pub resolved: BTreeMap<String, usize>,
    /// Counted revisions still in the walked parts after this step, read
    /// back from the resolved XML rather than predicted.
    pub remaining: usize,
    /// Counted revisions the selector left alone that went anyway, nested
    /// in a container or row whose content this step dropped.
    #[serde(default)]
    pub removed_with_content: usize,
    pub merged_paragraphs: usize,
    pub removed_rows: usize,
    pub removed_tables: usize,
}

/// The checks across every step, folded to what a caller acts on.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxVerification {
    /// The saved bytes reopened through the reader under its limits.
    pub reopened: bool,
    pub structure: DocxStructure,
    pub checks_run: usize,
    pub checks_failed: Vec<String>,
    /// True only when every check ran and none failed.
    pub passed: bool,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxEditReceipt {
    pub base_revision: DocxRevision,
    pub output_revision: DocxRevision,
    /// Whether the caller supplied `base_revision` and it was checked.
    pub base_revision_guarded: bool,
    pub steps: Vec<DocxOperationOutcome>,
    pub preservation: DocxPreservationReport,
    pub verification: DocxVerification,
}

/// A paragraph pinned to its part and its ordinal within that part — the
/// coordinates operations edit at.
struct Located {
    part: String,
    part_ordinal: usize,
    paragraph: DocxParagraph,
}

fn locate(descriptor: &DocxDescriptor, anchor: &DocxAnchor) -> Result<Located, String> {
    let resolved = super::resolve_anchor_in(descriptor, anchor)?;
    let first = descriptor
        .paragraphs
        .iter()
        .position(|paragraph| paragraph.anchor.part == resolved.paragraph.anchor.part)
        .unwrap_or(0);
    Ok(Located {
        part: resolved.paragraph.anchor.part.clone(),
        part_ordinal: resolved.paragraph.ordinal - first,
        paragraph: resolved.paragraph,
    })
}

fn paragraph_count(descriptor: &DocxDescriptor, part: &str) -> usize {
    descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .count()
}

fn paragraph_at<'a>(
    descriptor: &'a DocxDescriptor,
    part: &str,
    part_ordinal: usize,
) -> Option<&'a DocxParagraph> {
    descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .nth(part_ordinal)
}

/// The anchor's run range, or `None` for the whole paragraph. Both ends or
/// neither; half-open.
fn run_range(anchor: &DocxAnchor) -> Result<Option<(usize, usize)>, String> {
    match (anchor.run_start, anchor.run_end) {
        (None, None) => Ok(None),
        (Some(start), Some(end)) => {
            // `resolve_anchor_in` already refused an end past the recorded
            // runs, with the teaching wording; only the shape is checked here.
            if start >= end {
                return Err(wml::empty_range_refusal(start, end));
            }
            Ok(Some((start, end)))
        }
        _ => Err(
            "run_start and run_end must be given together as a half-open range \
             [run_start, run_end); drop both to address the whole paragraph"
                .to_string(),
        ),
    }
}

fn refuse_range(anchor: &DocxAnchor, guidance: &str) -> Result<(), String> {
    if anchor.run_start.is_some() || anchor.run_end.is_some() {
        return Err(guidance.to_string());
    }
    Ok(())
}

fn require_character_anchor(anchor: &DocxAnchor) -> Result<(), String> {
    refuse_range(
        anchor,
        "character offsets require a whole-paragraph anchor; omit run_start and run_end",
    )?;
    if anchor.paragraph_id.as_deref().is_none_or(str::is_empty) {
        return Err("character offsets require paragraph_id from inspection".into());
    }
    Ok(())
}

fn part_kind_label(kind: &DocxPartKind) -> &'static str {
    match kind {
        DocxPartKind::MainDocument => "the main document",
        DocxPartKind::Header => "header",
        DocxPartKind::Footer => "footer",
        DocxPartKind::Footnotes => "footnotes part",
        DocxPartKind::Endnotes => "endnotes part",
        DocxPartKind::Comments => "comments part",
        DocxPartKind::Other => "non-body part",
    }
}

/// What a step promised, checked against the reopened document. Text
/// expectations are computed from the read model's run texts at apply time
/// and compared with the reopened paragraph's run-text concatenation, never
/// its `text` field, so stray text outside runs cannot mask a wrong splice.
enum Expect {
    /// An `edit_table` step's promise, owned by `table_edit`.
    TableEdit {
        part: String,
        expectation: TableExpectation,
    },
    Table {
        part: String,
        part_ordinal: usize,
        table: DocxTableSpec,
        /// The table exactly as written, tracked marks included.
        markup: String,
    },
    ParagraphText {
        part: String,
        part_ordinal: usize,
        text: String,
        /// Tracked: the runs reading `text` are insertions by this author.
        tracked_by: Option<String>,
        /// A tracked insert_paragraph: its mark is an insertion too.
        mark_inserted: bool,
    },
    RunRangeText {
        part: String,
        part_ordinal: usize,
        run_start: usize,
        text: String,
        full_text: String,
        /// Whether a run carrying `text` exists at `run_start` (an empty
        /// replacement emits no run).
        replacement_recorded: bool,
    },
    RunRangeTracked {
        part: String,
        part_ordinal: usize,
        run_start: usize,
        author: String,
        deleted: Vec<String>,
        inserted: Option<String>,
        full_text: String,
    },
    /// An image paragraph: the package holds the bytes and the paragraph
    /// at the ordinal embeds them.
    Image {
        part: String,
        part_ordinal: usize,
        content_hash: String,
        media_part: String,
        relation: String,
        tracked: Option<tracked_objects::Attribution>,
    },
    /// A `replace_all_text` step's promise, owned by `replace_all`.
    ReplaceAll {
        expectation: ReplaceAllExpectation,
    },
    /// An `image_edit` step's promise: one picture of the paragraph.
    ImageEdit {
        part: String,
        expectation: ImageExpectation,
    },
    /// The selected runs link to `url`, and the text is unchanged.
    Hyperlink {
        part: String,
        part_ordinal: usize,
        run_start: usize,
        run_end: usize,
        url: String,
        full_text: String,
    },
    /// The paragraph points at a note that reads `text`. Found by that
    /// link, never by a remembered id: a later note renumbers this one.
    Note {
        part: String,
        part_ordinal: usize,
        kind: DocxNoteKind,
        text: String,
        full_text: String,
        /// Tracked: the reference and the note's runs are insertions by
        /// this author.
        author: Option<String>,
    },
    /// The slot points at the part, its switch is on, and the part shows
    /// what the step wrote (`header_footer::check`).
    HeaderFooter {
        expectation: header_footer::Expectation,
    },
    /// The section's first page and the document's odd and even pages
    /// read as the step set them (`header_footer::check_options`).
    HeaderFooterOptions {
        expectation: header_footer::OptionsExpectation,
    },
    /// Each section declares its page: the one the step set, or the one
    /// it already had.
    PageSetup {
        sections: Vec<PageGeometry>,
    },
    /// An `insert_break` step's promise, owned by `breaks`.
    Break {
        expectation: breaks::Expectation,
    },
    /// An `insert_field` step's promise, owned by `fields`.
    Field {
        expectation: fields::Expectation,
    },
    /// An `insert_formatted_text` step's promise, owned by
    /// `formatted_text`.
    FormattedText {
        expectation: formatted_text::Expectation,
    },
    /// A `replace_text_span` step's promise, owned by `text_span`.
    Span {
        expectation: text_span::Expectation,
    },
    /// Formatting: the runs now covering the selection carry it, and the
    /// paragraph reads exactly as before.
    RunFormat {
        part: String,
        part_ordinal: usize,
        run_start: usize,
        run_end: usize,
        format: DocxRunFormat,
        full_text: String,
    },
    /// Paragraph formatting as the reopened model reports it. The format's
    /// `list` is whether the paragraph is in a list at all, and of which
    /// kind; its layout is the paragraph's own.
    ParagraphFormat {
        part: String,
        part_ordinal: usize,
        format: DocxParagraphFormat,
        full_text: String,
    },
    /// A split: the paragraph reads `first_text`, the one after it
    /// `second_text`, and a tracked split's new mark is an insertion.
    Split {
        part: String,
        part_ordinal: usize,
        first_text: String,
        second_text: String,
        tracked_by: Option<String>,
    },
    /// An untracked join: one paragraph fewer, reading both texts in order.
    Joined {
        part: String,
        part_ordinal: usize,
        text: String,
        expected_count: usize,
    },
    /// A tracked join: the paragraph mark is a deletion by this author.
    MarkDeleted {
        part: String,
        part_ordinal: usize,
        author: String,
    },
    ParagraphGone {
        part: String,
        expected_count: usize,
        /// `(notes part, note id)` removed by the deletion's cascade.
        notes_removed: Vec<(String, String)>,
    },
    /// A tracked delete_paragraph: the mark and every text run are
    /// deletions by this author; runs without text (references) stay.
    ParagraphDeletedTracked {
        part: String,
        part_ordinal: usize,
        author: String,
    },
    Comment {
        part: String,
        part_ordinal: usize,
        id: String,
        text: String,
        run_range: Option<(usize, usize)>,
        /// Character-range comments must preserve all paragraph text and
        /// wrap exactly the explicitly selected text on reopen.
        selected_text: Option<String>,
        full_text: Option<String>,
    },
    CommentDeleted {
        id: String,
    },
    CommentReply {
        id: String,
        parent: String,
        text: String,
    },
    CommentResolved {
        id: String,
        resolved: bool,
    },
    PartParses {
        part: String,
    },
    /// An accept/reject: every walked part's paragraphs read as the plan
    /// predicted and nothing the selector addressed remains.
    Resolved {
        by_author: Option<String>,
        parts: Vec<ResolvedPart>,
        whole_document: bool,
        notes_removed: Vec<(String, String)>,
    },
}

/// One part of a `Resolved` expectation. `expected` is the run-text
/// concatenation of every surviving paragraph in order; an entry blanked
/// by a later step's rewrite is not compared.
struct ResolvedPart {
    part: String,
    expected: Vec<Option<String>>,
    /// The scoped paragraph's ordinal, when the step addressed one.
    scope_ordinal: Option<usize>,
    /// A later tracked step's author: its revisions may remain.
    tolerated_author: Option<String>,
    exact: Option<revisions::ExactRevisionExpectation>,
}

impl Expect {
    fn pinned(&mut self) -> Option<(&str, &mut usize)> {
        match self {
            Expect::TableEdit { part, expectation } => {
                expectation.pinned().map(|ordinal| (part.as_str(), ordinal))
            }
            Expect::Table {
                part, part_ordinal, ..
            } => Some((part.as_str(), part_ordinal)),
            Expect::ImageEdit { part, expectation } => {
                Some((part.as_str(), &mut expectation.part_ordinal))
            }
            Expect::Break { expectation } => Some((MAIN_PART, &mut expectation.part_ordinal)),
            Expect::Field { expectation } => {
                Some((expectation.part.as_str(), &mut expectation.part_ordinal))
            }
            Expect::Span { expectation } => Some((MAIN_PART, &mut expectation.part_ordinal)),
            Expect::FormattedText { expectation } => {
                Some((expectation.part.as_str(), &mut expectation.part_ordinal))
            }
            Expect::ParagraphText {
                part, part_ordinal, ..
            }
            | Expect::RunRangeText {
                part, part_ordinal, ..
            }
            | Expect::RunRangeTracked {
                part, part_ordinal, ..
            }
            | Expect::ParagraphDeletedTracked {
                part, part_ordinal, ..
            }
            | Expect::Image {
                part, part_ordinal, ..
            }
            | Expect::Hyperlink {
                part, part_ordinal, ..
            }
            | Expect::Note {
                part, part_ordinal, ..
            }
            | Expect::RunFormat {
                part, part_ordinal, ..
            }
            | Expect::ParagraphFormat {
                part, part_ordinal, ..
            }
            | Expect::Split {
                part, part_ordinal, ..
            }
            | Expect::Joined {
                part, part_ordinal, ..
            }
            | Expect::MarkDeleted {
                part, part_ordinal, ..
            }
            | Expect::Comment {
                part, part_ordinal, ..
            } => Some((part.as_str(), part_ordinal)),
            // The only edit of its transaction: nothing later moves it.
            Expect::ReplaceAll { .. }
            | Expect::ParagraphGone { .. }
            | Expect::HeaderFooter { .. }
            | Expect::HeaderFooterOptions { .. }
            | Expect::PageSetup { .. }
            | Expect::CommentDeleted { .. }
            | Expect::CommentReply { .. }
            | Expect::CommentResolved { .. }
            | Expect::PartParses { .. }
            | Expect::Resolved { .. } => None,
        }
    }

    /// Tables this step added to `in_part` (negative when it removed some),
    /// for an earlier step that counts them.
    fn tables_added(&self, in_part: &str) -> isize {
        match self {
            Expect::Table { part, .. } if part == in_part => 1,
            Expect::TableEdit { part, expectation } if part == in_part => {
                expectation.tables_added()
            }
            _ => 0,
        }
    }
}

struct Step {
    op: &'static str,
    part: String,
    tracked: bool,
    warnings: Vec<String>,
    expect: Expect,
    /// `(part, ordinal, delta)` for every paragraph the step inserted (+1)
    /// or removed (-1), so earlier expectations can follow.
    shifts: Vec<(String, usize, isize)>,
    /// Set when a later step removed the paragraph this one is pinned to:
    /// the check must fail with that reason, never read the survivor.
    invalidated: Option<String>,
    changes: Option<DocxChangeSummary>,
    /// `(part, ordinal)` whose run text this step changed, or `(part,
    /// None)` for a whole part, so an earlier `Resolved` expectation stops
    /// comparing it.
    rewrites: Vec<(String, Option<usize>)>,
    /// The author whose revisions this tracked step added to `part`.
    actor: Option<String>,
}

impl Step {
    /// A later insertion or deletion in the same part moves every paragraph
    /// after it; an expectation recorded earlier follows, so verification
    /// reads the paragraph the step actually left behind.
    fn shift(&mut self, in_part: &str, at: usize, delta: isize, by_step: usize) {
        if self.invalidated.is_some() {
            return;
        }
        if let Expect::ParagraphGone {
            part,
            expected_count,
            ..
        } = &mut self.expect
        {
            if part == in_part {
                *expected_count = expected_count.saturating_add_signed(delta);
            }
            return;
        }
        if let Expect::TableEdit { part, expectation } = &mut self.expect {
            if part == in_part {
                expectation.shift_count(delta);
            }
        }
        if let Expect::Span { expectation } = &mut self.expect {
            if in_part == MAIN_PART && !expectation.shift(at, delta) {
                self.invalidated = Some(format!(
                    "paragraph {at} of {in_part}, which the span reads, was {} by step {by_step}",
                    if delta < 0 { "removed" } else { "added" }
                ));
            }
            return;
        }
        if let Expect::Joined {
            part,
            expected_count,
            ..
        } = &mut self.expect
        {
            if part == in_part {
                *expected_count = expected_count.saturating_add_signed(delta);
            }
        }
        if let Expect::Resolved { parts, .. } = &mut self.expect {
            for entry in parts.iter_mut().filter(|entry| entry.part == in_part) {
                if delta > 0 {
                    let at = at.min(entry.expected.len());
                    entry
                        .expected
                        .splice(at..at, std::iter::repeat_n(None, delta as usize));
                } else if at < entry.expected.len() {
                    entry.expected.remove(at);
                }
                let Some(scope) = entry.scope_ordinal.as_mut() else {
                    continue;
                };
                if delta < 0 && *scope == at {
                    self.invalidated = Some(format!(
                        "paragraph {at} of {in_part} was removed by step {by_step}"
                    ));
                    return;
                }
                if (delta > 0 && *scope >= at) || (delta < 0 && *scope > at) {
                    *scope = scope.saturating_add_signed(delta);
                }
            }
            return;
        }
        let Some((part, part_ordinal)) = self.expect.pinned() else {
            return;
        };
        if part != in_part {
            return;
        }
        if delta < 0 && *part_ordinal == at {
            self.invalidated = Some(format!(
                "paragraph {at} of {in_part} was removed by step {by_step}"
            ));
            return;
        }
        let moved = if delta > 0 {
            *part_ordinal >= at
        } else {
            *part_ordinal > at
        };
        if moved {
            *part_ordinal = part_ordinal.saturating_add_signed(delta);
        }
    }

    /// A later step rewrote paragraph text, or added revisions by its own
    /// author: a `Resolved` expectation stops comparing that text and
    /// tolerates that author's revisions. A later review that resolved
    /// this step's own tracked change ends the promise of attribution: an
    /// accepted insertion is checked as plain text, anything else is
    /// invalidated by name rather than read as a mismatch.
    fn follow(&mut self, later: &Step, by_step: usize, descriptor: &DocxDescriptor) {
        if let Expect::TableEdit { part, expectation } = &mut self.expect {
            expectation.shift_tables(later.expect.tables_added(part));
            if let Expect::TableEdit {
                part: later_part,
                expectation: later_expectation,
            } = &later.expect
            {
                if part == later_part {
                    expectation.follow_rows(later_expectation, descriptor, part);
                }
            }
        }
        if let (
            Expect::HeaderFooter { expectation },
            Expect::HeaderFooter {
                expectation: placed,
            },
        ) = (&mut self.expect, &later.expect)
        {
            expectation.follow(placed);
        }
        if let (Some(actor), Some(review)) = (&self.actor, &later.changes) {
            let resolved_here = review
                .by_author
                .as_deref()
                .is_none_or(|author| author == actor)
                && self.expect.pinned().is_some_and(|(part, ordinal)| {
                    later.rewrites.iter().any(|(rewritten, at)| {
                        rewritten == part && at.is_none_or(|at| at == *ordinal)
                    })
                });
            if resolved_here {
                match (&mut self.expect, review.verb) {
                    (
                        Expect::ParagraphText {
                            tracked_by,
                            mark_inserted,
                            ..
                        },
                        DocxReviewVerb::Accept,
                    ) => {
                        *tracked_by = None;
                        *mark_inserted = false;
                    }
                    _ => {
                        self.invalidated = Some(format!(
                            "step {by_step} ({}) resolved the tracked change this step recorded; \
                             review it in a separate transaction",
                            later.op
                        ));
                    }
                }
            }
            return;
        }
        let Expect::Resolved { parts, .. } = &mut self.expect else {
            return;
        };
        for (part, ordinal) in &later.rewrites {
            for entry in parts.iter_mut().filter(|entry| entry.part == *part) {
                match ordinal {
                    Some(ordinal) => {
                        if let Some(slot) = entry.expected.get_mut(*ordinal) {
                            *slot = None;
                        }
                    }
                    None => entry.expected.iter_mut().for_each(|slot| *slot = None),
                }
            }
        }
        if let Some(author) = &later.actor {
            // A tracked note adds its text's insertion to its notes part too.
            let notes_part = match &later.expect {
                Expect::Note { kind, .. } => Some(kind.part()),
                _ => None,
            };
            for entry in parts
                .iter_mut()
                .filter(|entry| entry.part == later.part || Some(entry.part.as_str()) == notes_part)
            {
                entry.tolerated_author = Some(author.clone());
            }
        }
    }
}

impl DocxDocument {
    /// Apply a transaction to this revision, yielding the output document
    /// and its receipt. Refuses a stale base revision; emits nothing on any
    /// failure.
    pub fn apply(
        &self,
        transaction: &DocxTransaction,
    ) -> Result<(DocxDocument, DocxEditReceipt), String> {
        if let Some(expected) = &transaction.base_revision {
            if expected != self.revision() {
                return Err(format!(
                    "transaction refused: it was composed against revision {} ({} bytes) but \
                     the document is revision {} ({} bytes). Inspect again and recompose.",
                    expected.content_hash,
                    expected.byte_size,
                    self.revision().content_hash,
                    self.revision().byte_size
                ));
            }
        }
        if transaction.edits.is_empty() {
            return Err("transaction has no edits".to_string());
        }
        xml_text::check_transaction(transaction)?;
        // It may touch any paragraph, and a transaction cannot address one
        // paragraph twice: its checks would read a later step's text.
        if transaction.edits.len() > 1
            && transaction
                .edits
                .iter()
                .any(|edit| matches!(edit, DocxOperation::ReplaceAllText { .. }))
        {
            return Err(
                "replace_all_text must be the only edit in its transaction; apply the other \
                 edits in a transaction of their own"
                    .into(),
            );
        }
        // A section break renumbers the sections after it, and its check
        // reads the sections on both sides of it: no other step may
        // address or change a section.
        let section_edits = transaction
            .edits
            .iter()
            .filter(|edit| {
                matches!(
                    edit,
                    DocxOperation::SetPageSetup { .. }
                        | DocxOperation::SetHeaderFooter { .. }
                        | DocxOperation::SetHeaderFooterImage { .. }
                        | DocxOperation::SetHeaderFooterOptions { .. }
                ) || matches!(edit, DocxOperation::InsertBreak { kind, .. } if kind.is_section())
            })
            .count();
        if section_edits > 1
            && transaction.edits.iter().any(
                |edit| matches!(edit, DocxOperation::InsertBreak { kind, .. } if kind.is_section()),
            )
        {
            return Err(
                "a section break must be its transaction's only section edit (page setup, \
                 headers, footers and their options, other section breaks): it renumbers \
                 the sections after it; apply the others in a transaction of their own"
                    .into(),
            );
        }
        if transaction.base_revision.is_none()
            && transaction.edits.iter().any(|edit| {
                matches!(
                    edit,
                    DocxOperation::ReplaceTextRange { .. }
                        | DocxOperation::ReplaceAllText { .. }
                        | DocxOperation::ReplaceTextSpan { .. }
                        | DocxOperation::InsertText { .. }
                        | DocxOperation::InsertFormattedText { .. }
                        | DocxOperation::SplitParagraph { .. }
                        | DocxOperation::InsertBreak { .. }
                        | DocxOperation::InsertField { .. }
                        | DocxOperation::FormatTextRange { .. }
                        | DocxOperation::InsertHyperlink { .. }
                        | DocxOperation::InsertNote { .. }
                        | DocxOperation::AddCommentTextRange { .. }
                        | DocxOperation::ResolveChange { .. }
                        | DocxOperation::SetHeaderFooter {
                            section: Some(_),
                            ..
                        }
                        | DocxOperation::SetHeaderFooterImage {
                            section: Some(_),
                            ..
                        }
                        | DocxOperation::SetHeaderFooterOptions {
                            section: Some(_),
                            ..
                        }
                        | DocxOperation::SetPageSetup {
                            section: Some(_),
                            ..
                        }
                )
            })
        {
            return Err(
                "character-range, exact-review and section-addressed operations require base_revision from inspection"
                    .into(),
            );
        }
        for edit in &transaction.edits {
            if let DocxOperation::ResolveChange { identity, .. } = edit {
                if &identity.revision != self.revision() {
                    return Err(
                        "change identity is from a different source revision; inspect again".into(),
                    );
                }
            }
        }
        let actor = Actor {
            author: transaction
                .author
                .as_deref()
                .filter(|author| !author.trim().is_empty())
                .unwrap_or(DEFAULT_AUTHOR),
            date: transaction.date.as_deref(),
        };
        let mut package = self.package()?;
        let signed = package::digitally_signed(&package);
        let mut descriptor = self.descriptor.clone();
        // IDs deleted earlier in this transaction must not be reassigned
        // to new comments: receipts identify comments by this durable id.
        let mut comment_id_high_water = descriptor
            .comments
            .iter()
            .filter_map(|comment| comment.id.parse::<u32>().ok())
            .max();
        let mut touched = BTreeSet::new();
        let mut steps: Vec<Step> = Vec::with_capacity(transaction.edits.len());
        // Steps whose edit also reached a text box's legacy copy.
        let mut mirrored = BTreeSet::new();
        let mut drift = super::anchor_drift::AnchorDrift::new(
            &self.descriptor,
            super::anchor_revision(self.revision()),
        );
        let previewed = drift.awaits_a_preview(&transaction.edits)?;
        // What the document saves as once the steps so far have landed.
        // Nothing changed: hand back the source bytes as they are. A save
        // with zero patches is not guaranteed byte-identical (package.rs
        // measures that), so it is not used to say "unchanged".
        let save = |package: &package::Package, touched: &BTreeSet<String>| {
            let patches: PartPatches = touched
                .iter()
                .map(|name| (name.clone(), package.part(name).map(<[u8]>::to_vec)))
                .collect();
            let output = if patches.is_empty() {
                self.source.clone()
            } else {
                package::save_patched(&self.source, &patches)?
            };
            Ok::<_, String>((output, patches))
        };
        for (index, edit) in transaction.edits.iter().enumerate() {
            let refused = |error: String| {
                format!(
                    "edit {} of {} ({}): {error}",
                    index + 1,
                    transaction.edits.len(),
                    edit.name()
                )
            };
            drift.check(edit, &descriptor).map_err(refused)?;
            let patched = match edit {
                DocxOperation::PatchPart { part, .. } => package
                    .xml(part)
                    .ok()
                    .map(|xml| (part.as_str(), xml.to_string())),
                _ => None,
            };
            let twin = alternate_content::twin_edit(&descriptor, edit).map_err(refused)?;
            let mut step = apply_one(
                &mut package,
                &descriptor,
                edit,
                transaction.track_changes,
                &actor,
                &mut touched,
                &mut comment_id_high_water,
            )
            .map_err(refused)?;
            // The same edit on the legacy copy, located in the same pre-edit
            // model: mirrored operations never add or remove a paragraph.
            if let Some(twin) = twin {
                let mirror = apply_one(
                    &mut package,
                    &descriptor,
                    &twin,
                    transaction.track_changes,
                    &actor,
                    &mut touched,
                    &mut comment_id_high_water,
                )
                .map_err(|error| {
                    refused(format!(
                        "the text box's legacy copy could not take the same edit ({error}); \
                         edit it in Word"
                    ))
                })?;
                step.rewrites.extend(mirror.rewrites);
                mirrored.insert(steps.len());
            }
            // Descending, so several removals computed against one state
            // stay addressed correctly as each one lands.
            let mut shifts = step.shifts.clone();
            shifts.sort_by_key(|shift| std::cmp::Reverse(shift.1));
            // Rewrites are named in this step's own pre-op ordinals, so
            // they land before its shifts move anything.
            for earlier in &mut steps {
                earlier.follow(&step, index + 1, &descriptor);
            }
            for (part, at, delta) in &shifts {
                for earlier in &mut steps {
                    earlier.shift(part, *at, *delta, index + 1);
                }
            }
            steps.push(step);
            let edited = build_descriptor(&package)?;
            if index + 1 < transaction.edits.len() {
                let removed = shifts
                    .iter()
                    .filter(|(_, _, delta)| *delta < 0)
                    .map(|(part, at, _)| (part.as_str(), *at))
                    .collect();
                let patched = patched.as_ref().map(|(part, xml)| (*part, xml.as_str()));
                drift.record(&descriptor, &edited, &removed, !shifts.is_empty(), patched);
                if previewed {
                    let (saved, _) = save(&package, &touched)?;
                    drift.pass(super::anchor_revision(&DocxRevision::of(&saved)));
                }
            }
            descriptor = edited;
        }
        let (output, patches) = save(&package, &touched)?;
        let preservation = package::preservation_report(&self.source, &output, &patches)?;
        let document = DocxDocument::open(output)
            .map_err(|error| format!("the saved document does not reopen: {error}"))?;
        let (mut outcomes, verification) = verify(
            &steps,
            &mirrored,
            &document,
            &preservation,
            !patches.is_empty(),
        );
        // Returned source bytes still match their signature; saved ones do not.
        if signed && !patches.is_empty() {
            if let Some(first) = outcomes.first_mut() {
                first
                    .warnings
                    .insert(0, package::SIGNED_EDIT_WARNING.to_string());
            }
        }
        let receipt = DocxEditReceipt {
            base_revision: self.revision().clone(),
            output_revision: document.revision().clone(),
            base_revision_guarded: transaction.base_revision.is_some(),
            steps: outcomes,
            preservation,
            verification,
        };
        Ok((document, receipt))
    }
}

/// Splice `replacement` over `span` in a part and record the part as touched.
pub(super) fn splice_part(
    package: &mut package::Package,
    touched: &mut BTreeSet<String>,
    part: &str,
    xml: &str,
    span: wml::Span,
    replacement: &str,
) {
    let mut updated = String::with_capacity(xml.len() + replacement.len());
    updated.push_str(&xml[..span.start]);
    updated.push_str(replacement);
    updated.push_str(&xml[span.end..]);
    package.set_part(part, updated.into_bytes());
    touched.insert(part.to_string());
}

/// Add an image's media part, a relationship to it from `part` (the part
/// whose drawing shows it: the main document, a header or a footer) and its
/// content type; return the media part and the relationship id. The old
/// media of a replaced picture stays, as every opaque part does.
pub(super) fn stage_image(
    package: &mut package::Package,
    touched: &mut BTreeSet<String>,
    part: &str,
    image: &DocxImageSpec,
) -> Result<(String, String), String> {
    let rels_name = &rels_name(part)?;
    let extension = image.format.extension();
    let media_part = (1..)
        .map(|number| format!("word/media/image{number}.{extension}"))
        .find(|name| !package.has_part(name))
        .ok_or("no free media part name")?;
    let rels = package.xml(rels_name).ok().map(str::to_string);
    let (rels, relation) = parts::add_relationship(
        rels.as_deref(),
        &format!("{}/image", parts::R_NS),
        media_part.trim_start_matches("word/"),
        false,
    );
    let content_types = package.xml("[Content_Types].xml")?.to_string();
    let content_types =
        parts::ensure_default_content_type(&content_types, extension, image.format.content_type());
    package.set_part(&media_part, image.bytes.clone());
    package.set_part(rels_name, rels.into_bytes());
    package.set_part("[Content_Types].xml", content_types.into_bytes());
    touched.extend([media_part.as_str(), rels_name, "[Content_Types].xml"].map(str::to_string));
    Ok((media_part, relation))
}

/// The relationships part of a part in `word/` (the main document, a
/// header, a footer): `word/_rels/<file>.rels`.
fn rels_name(part: &str) -> Result<String, String> {
    let file = part
        .strip_prefix("word/")
        .filter(|file| !file.contains('/'))
        .ok_or_else(|| format!("relationships are added beside parts in word/, not {part}"))?;
    Ok(format!("word/_rels/{file}.rels"))
}

/// The drawing names its relationship through `r:`, which a producer
/// other than Word may not have bound on the root.
pub(super) fn bind_relationship_prefix(drawing: String) -> String {
    drawing.replacen(
        "<a:blip r:embed=",
        &format!(r#"<a:blip xmlns:r="{}" r:embed="#, parts::R_NS),
        1,
    )
}

fn apply_one(
    package: &mut package::Package,
    descriptor: &DocxDescriptor,
    edit: &DocxOperation,
    track_changes: bool,
    actor: &Actor<'_>,
    touched: &mut BTreeSet<String>,
    comment_id_high_water: &mut Option<u32>,
) -> Result<Step, String> {
    match edit {
        DocxOperation::ReplaceTextRange {
            anchor,
            start,
            end,
            expected_text,
            text,
        } => {
            require_character_anchor(anchor)?;
            let located = locate(descriptor, anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let rewrite = wml::set_text_range_text(
                &xml[span.start..span.end],
                *start,
                *end,
                expected_text,
                text,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            let original = run_texts(&located.paragraph);
            let before: String = original.chars().take(*start).collect();
            let after: String = original.chars().skip(*end).collect();
            let expect = if track_changes {
                Expect::RunRangeTracked {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    run_start: rewrite.run_start,
                    author: actor.author.to_string(),
                    full_text: format!("{before}{expected_text}{text}{after}"),
                    deleted: rewrite.deleted,
                    inserted: (!text.is_empty()).then(|| text.clone()),
                }
            } else {
                Expect::RunRangeText {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    run_start: rewrite.run_start,
                    text: text.clone(),
                    full_text: format!("{before}{text}{after}"),
                    replacement_recorded: !text.is_empty(),
                }
            };
            splice_part(package, touched, &located.part, &xml, span, &rewrite.xml);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: rewrite.warnings,
                expect,
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: vec![(located.part, Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::ReplaceAllText {
            find,
            replace,
            match_case,
            whole_word,
            scope,
            max_replacements,
        } => {
            let xml = package.xml(MAIN_PART)?.to_string();
            let next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let applied = replace_all::apply(
                &xml,
                descriptor,
                &replace_all::Request {
                    find,
                    replace,
                    match_case: *match_case,
                    whole_word: *whole_word,
                    scope: scope.as_ref(),
                    max_replacements: *max_replacements,
                },
                next_id.map(|id| (actor, id)),
            )?;
            package.set_part(MAIN_PART, applied.xml.into_bytes());
            touched.insert(MAIN_PART.to_string());
            Ok(Step {
                op: edit.name(),
                part: MAIN_PART.to_string(),
                tracked: track_changes,
                warnings: applied.warnings,
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: applied
                    .expectation
                    .part_ordinals()
                    .map(|ordinal| (MAIN_PART.to_string(), Some(ordinal)))
                    .collect(),
                actor: track_changes.then(|| actor.author.to_string()),
                expect: Expect::ReplaceAll {
                    expectation: applied.expectation,
                },
            })
        }
        DocxOperation::InsertText {
            anchor,
            offset,
            text,
            after_objects,
        } => {
            require_character_anchor(anchor)?;
            let located = locate(descriptor, anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let insertion = wml::insert_text_at(
                &xml[span.start..span.end],
                *offset,
                text,
                *after_objects,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            let original = run_texts(&located.paragraph);
            let before: String = original.chars().take(*offset).collect();
            let after: String = original.chars().skip(*offset).collect();
            let full_text = format!("{before}{text}{after}");
            let expect = if track_changes {
                Expect::RunRangeTracked {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    run_start: insertion.run_index,
                    author: actor.author.to_string(),
                    deleted: Vec::new(),
                    inserted: Some(text.clone()),
                    full_text,
                }
            } else {
                Expect::RunRangeText {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    run_start: insertion.run_index,
                    text: text.clone(),
                    full_text,
                    replacement_recorded: true,
                }
            };
            splice_part(package, touched, &located.part, &xml, span, &insertion.xml);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect,
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: vec![(located.part, Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::InsertFormattedText {
            anchor,
            offset,
            runs,
            after_objects,
        } => {
            require_character_anchor(anchor)?;
            let located = locate(descriptor, anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let applied = formatted_text::insert(
                &xml[span.start..span.end],
                &located.paragraph,
                &located.part,
                located.part_ordinal,
                *offset,
                runs,
                *after_objects,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            splice_part(package, touched, &located.part, &xml, span, &applied.xml);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::FormattedText {
                    expectation: applied.expectation,
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: vec![(located.part, Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::InsertImage {
            after,
            before,
            image,
        } => {
            let (part, insert_at, part_ordinal) =
                image_placement(package, descriptor, after.as_ref(), before.as_ref())?;
            if part == MAIN_PART {
                create_images::validate_image(image, MAX_CREATE_IMAGE_HEIGHT_TWIPS)?;
            } else {
                create_images::validate_image(image, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS)
                    .map_err(|error| format!("{error} in {part}, a header or footer"))?;
            }
            let xml = package.xml(&part)?.to_string();
            let id = header_footer::next_drawing_id(package)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let (media_part, relation) = stage_image(package, touched, &part, image)?;
            let paragraph = bind_relationship_prefix(match next_id.as_mut() {
                Some(next_id) => {
                    tracked_objects::image_paragraph(image, id, &relation, actor, next_id)
                }
                None => create_images::paragraph(image, id, &relation),
            });
            splice_part(
                package,
                touched,
                &part,
                &xml,
                wml::Span {
                    start: insert_at,
                    end: insert_at,
                },
                &paragraph,
            );
            Ok(Step {
                op: edit.name(),
                part: part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::Image {
                    part: part.clone(),
                    part_ordinal,
                    content_hash: format!("{:x}", Sha256::digest(&image.bytes)),
                    media_part,
                    tracked: track_changes.then(|| tracked_objects::Attribution {
                        author: actor.author.to_string(),
                        relation: relation.clone(),
                        deleted: None,
                        mark_inserted: true,
                    }),
                    relation,
                },
                shifts: vec![(part, part_ordinal, 1)],
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::ReplaceImage {
            anchor,
            image,
            placement_index,
        } => {
            refuse_range(
                anchor,
                "replace_image swaps a whole paragraph's picture; drop run_start/run_end from the anchor",
            )?;
            create_images::validate_image(image, MAX_CREATE_IMAGE_HEIGHT_TWIPS)?;
            let located = locate(descriptor, anchor)?;
            if let Some(index) = placement_index {
                let target = image_edit::target(
                    package,
                    descriptor,
                    &located.paragraph,
                    located.part_ordinal,
                    *index,
                    edit.name(),
                )?;
                let xml = package.xml(&target.part)?.to_string();
                let old = &xml[target.span.start..target.span.end];
                let (media_part, relation) = stage_image(package, touched, &target.part, image)?;
                let (drawing, warnings) = image_edit::replace_in_frame(old, image, &relation)?;
                let mut expectation = ImageExpectation::new(&target, &located.paragraph);
                let (span, written) = if track_changes {
                    // Placements skip deleted pictures, so the new one keeps
                    // the old one's place among them.
                    expectation.tracked = Some(tracked_objects::Attribution::swap(
                        actor.author,
                        &relation,
                        old,
                    ));
                    let fresh = image_edit::with_fresh_identity(
                        &drawing,
                        header_footer::next_drawing_id(package)?,
                    )?;
                    let paragraph = paragraph_span(&xml, target.part_ordinal)?;
                    tracked_objects::replaced_run(&xml, paragraph, target.span, &fresh, actor)?
                } else {
                    (target.span, drawing)
                };
                splice_part(package, touched, &target.part, &xml, span, &written);
                expectation.size = Some(DocxImageSizeTwips {
                    width_twips: image.width_twips,
                    height_twips: image.height_twips,
                });
                expectation.alt_text = Some(image.alt_text.clone());
                expectation.media =
                    Some((media_part, format!("{:x}", Sha256::digest(&image.bytes))));
                return Ok(Step {
                    op: edit.name(),
                    part: target.part.clone(),
                    tracked: track_changes,
                    warnings,
                    expect: Expect::ImageEdit {
                        part: target.part,
                        expectation,
                    },
                    shifts: Vec::new(),
                    invalidated: None,
                    changes: None,
                    rewrites: Vec::new(),
                    actor: track_changes.then(|| actor.author.to_string()),
                });
            }
            if located.part != MAIN_PART || located.paragraph.parent_paragraph_id.is_some() {
                return Err(
                    "replace_image swaps pictures in main-body paragraphs, not text boxes, headers or notes"
                        .into(),
                );
            }
            let xml = package.xml(&located.part)?.to_string();
            let span = paragraph_span(&xml, located.part_ordinal)?;
            let sole = image_placements::sole_image(&xml[span.start..span.end])?.ok_or(
                "the paragraph is not paragraph_image_only: it holds text, a field or another \
                 object beside its picture, and replace_image never removes content; insert the \
                 new image as its own paragraph instead",
            )?;
            if sole.kind == DocxImagePlacementKind::Floating {
                return Err("replace_image swaps inline pictures; this one floats, and an inline swap would move it".into());
            }
            let id = parts::max_drawing_id(&xml) + 1;
            let (media_part, relation) = stage_image(package, touched, MAIN_PART, image)?;
            let drawing = bind_relationship_prefix(create_images::drawing(image, id, &relation));
            let old = wml::Span {
                start: span.start + sole.drawing.start,
                end: span.start + sole.drawing.end,
            };
            let (at, written, tracked) = if track_changes {
                let (run, replaced) =
                    tracked_objects::replaced_run(&xml, span, old, &drawing, actor)?;
                let old = &xml[old.start..old.end];
                let attribution = tracked_objects::Attribution::swap(actor.author, &relation, old);
                (run, replaced, Some(attribution))
            } else {
                (old, drawing, None)
            };
            splice_part(package, touched, &located.part, &xml, at, &written);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::Image {
                    part: located.part,
                    part_ordinal: located.part_ordinal,
                    content_hash: format!("{:x}", Sha256::digest(&image.bytes)),
                    media_part,
                    relation,
                    tracked,
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::SetImageProperties {
            anchor,
            placement_index,
            size_twips,
            alt_text,
            offset_twips,
        } => {
            refuse_range(
                anchor,
                "set_image_properties takes the picture's whole paragraph; drop run_start/run_end",
            )?;
            image_edit::validate(
                size_twips.as_ref(),
                alt_text.as_deref(),
                offset_twips.as_ref(),
            )?;
            let located = locate(descriptor, anchor)?;
            let target = image_edit::target(
                package,
                descriptor,
                &located.paragraph,
                located.part_ordinal,
                *placement_index,
                edit.name(),
            )?;
            let xml = package.xml(&target.part)?.to_string();
            let (drawing, mut warnings) = image_edit::set_properties(
                &xml[target.span.start..target.span.end],
                &target.placement.kind,
                size_twips.as_ref(),
                alt_text.as_deref(),
                offset_twips.as_ref(),
            )?;
            splice_part(package, touched, &target.part, &xml, target.span, &drawing);
            let mut expectation = ImageExpectation::new(&target, &located.paragraph);
            expectation.size = size_twips.clone();
            expectation.alt_text = alt_text.clone();
            expectation.offset = offset_twips.clone().map(|offset| {
                let frames = target.placement.position.as_ref().map(|position| {
                    [
                        position.horizontal.relative_from.clone(),
                        position.vertical.relative_from.clone(),
                    ]
                });
                (offset, frames.unwrap_or_default())
            });
            if track_changes {
                warnings.insert(
                    0,
                    "Track Changes does not record a picture's size, alt text or position; \
                     set_image_properties wrote them directly."
                        .to_string(),
                );
            }
            Ok(Step {
                op: edit.name(),
                part: target.part.clone(),
                tracked: false,
                warnings,
                expect: Expect::ImageEdit {
                    part: target.part,
                    expectation,
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::InsertHyperlink {
            anchor,
            start,
            end,
            expected_text,
            url,
        } => {
            require_character_anchor(anchor)?;
            // Word for Mac tracks a link on existing text as one insertion
            // of a HYPERLINK field holding that text, with no deletion, and
            // its own reject then deletes the text
            // (`fixtures/docx/native-word/hyperlink-tracked-insert.docx`).
            // That shape cannot reject back to the original, so the core
            // does not write it.
            if track_changes {
                return Err(
                    "insert_hyperlink cannot be tracked: Word records a link on existing text as \
                     an insertion of a field holding that text, and rejecting it deletes the \
                     text; turn off Track Changes to add the link, then review the saved version"
                        .into(),
                );
            }
            let url = url.trim();
            let scheme_ok = ["https://", "http://", "mailto:"].iter().any(|scheme| {
                url.len() > scheme.len() && url.to_ascii_lowercase().starts_with(scheme)
            });
            if !scheme_ok
                || url.len() > 2048
                || url.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err("a link needs an http://, https:// or mailto: address of at most 2048 characters with no spaces".into());
            }
            let located = locate(descriptor, anchor)?;
            if !matches!(
                located.paragraph.part_kind,
                DocxPartKind::MainDocument | DocxPartKind::Header | DocxPartKind::Footer
            ) {
                return Err(format!(
                    "insert_hyperlink links text in the main body, a header or a footer; this paragraph is in the {}",
                    part_kind_label(&located.paragraph.part_kind)
                ));
            }
            // Each part holds its own links' relationships.
            let rels_name = &rels_name(&located.part)?;
            let rels = package.xml(rels_name).ok().map(str::to_string);
            let (rels, relation) = parts::add_relationship(
                rels.as_deref(),
                &format!("{}/hyperlink", parts::R_NS),
                url,
                true,
            );
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let (linked, run_start, run_end) = wml::link_text_range(
                &xml[span.start..span.end],
                *start,
                *end,
                expected_text,
                &relation,
                style_defined(package, "Hyperlink", "character"),
            )?;
            splice_part(package, touched, &located.part, &xml, span, &linked);
            package.set_part(rels_name, rels.into_bytes());
            touched.insert(rels_name.to_string());
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: false,
                warnings: Vec::new(),
                expect: Expect::Hyperlink {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    run_start,
                    run_end,
                    url: url.to_string(),
                    full_text: run_texts(&located.paragraph),
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::InsertNote {
            kind,
            anchor,
            offset,
            text,
        } => {
            require_character_anchor(anchor)?;
            if text.trim().is_empty() || text.chars().count() > 4000 {
                return Err("a note needs text of at most 4000 characters".into());
            }
            let located = locate(descriptor, anchor)?;
            if located.part != MAIN_PART {
                return Err(
                    "insert_note places its reference in the main document body only".into(),
                );
            }
            let styles = NoteStyles {
                reference: style_defined(
                    package,
                    &format!("{}Reference", capitalized(kind.element())),
                    "character",
                ),
                text: style_defined(
                    package,
                    &format!("{}Text", capitalized(kind.element())),
                    "paragraph",
                ),
            };
            let notes_part = kind.part();
            let existing = package.xml(notes_part).ok().map(str::to_string);
            let mut xml = package.xml(&located.part)?.to_string();
            // Tracked as Word tracks a new note: the reference run in an
            // insertion in the body, numbered first, the note's runs in the
            // next, both past every id in the body and the notes parts.
            let mut next_id = if track_changes {
                let mut parts = vec![xml.as_str()];
                parts.extend(
                    [DocxNoteKind::Footnote, DocxNoteKind::Endnote]
                        .iter()
                        .filter_map(|kind| package.xml(kind.part()).ok()),
                );
                Some(wml::next_id(&parts)?)
            } else {
                None
            };
            let note_insertion = next_id.map(|id| wml::change_open("ins", actor, id + 1));
            let (notes, id) = parts::with_note(
                existing.as_deref(),
                *kind,
                text,
                styles,
                note_insertion.as_deref(),
            )?;
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let paragraph = wml::insert_run_at(
                &xml[span.start..span.end],
                *offset,
                next_id.as_mut().map(|id| (actor, id)),
                |_| parts::note_reference_run(*kind, id, styles),
            )?;
            let document = format!("{}{paragraph}{}", &xml[..span.start], &xml[span.end..]);
            // Word's order and numbering, so every reader pairs the note
            // with this reference.
            let (document, notes, _) = parts::renumber_notes(&document, &notes, *kind)?;
            // Where the new note's paragraph landed among the part's own.
            let landed = notes
                .find(&wml::run_xml(&format!(" {text}"), None, "t"))
                .ok_or("the new note is not in the notes part")?;
            let note_ordinal = wml::paragraph_spans(&notes)?
                .iter()
                .filter(|paragraph| paragraph.end <= landed)
                .count();
            package.set_part(&located.part, document.into_bytes());
            touched.insert(located.part.clone());
            package.set_part(notes_part, notes.into_bytes());
            touched.insert(notes_part.to_string());
            if existing.is_none() {
                let rels_name = "word/_rels/document.xml.rels";
                let rels = package.xml(rels_name).ok().map(str::to_string);
                package.set_part(
                    rels_name,
                    wml::ensure_relationship(rels.as_deref(), &kind.relationship(), kind.target())
                        .into_bytes(),
                );
                let content_types = package.xml("[Content_Types].xml")?.to_string();
                package.set_part(
                    "[Content_Types].xml",
                    wml::ensure_content_type(&content_types, notes_part, &kind.content_type())
                        .into_bytes(),
                );
                touched.extend([rels_name, "[Content_Types].xml"].map(str::to_string));
            }
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::Note {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    kind: *kind,
                    text: text.clone(),
                    full_text: run_texts(&located.paragraph),
                    author: track_changes.then(|| actor.author.to_string()),
                },
                shifts: vec![(notes_part.to_string(), note_ordinal, 1)],
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::SetHeaderFooter {
            kind,
            text,
            page_number,
            alignment,
            variant,
            section,
            lines,
            page_count,
        } => {
            let slot = header_footer::Slot {
                kind: *kind,
                variant: *variant,
                section: *section,
            };
            let content = header_footer::Content {
                text,
                lines,
                page_number: *page_number,
                page_count: *page_count,
                alignment: *alignment,
            };
            let applied =
                header_footer::set_content(package, touched, &slot, &content, track_changes)?;
            Ok(header_footer_step(edit.name(), applied))
        }
        DocxOperation::SetHeaderFooterImage {
            kind,
            variant,
            section,
            image,
        } => {
            let slot = header_footer::Slot {
                kind: *kind,
                variant: *variant,
                section: *section,
            };
            let applied = header_footer::set_image(package, touched, &slot, image, track_changes)?;
            Ok(header_footer_step(edit.name(), applied))
        }
        DocxOperation::SetHeaderFooterOptions {
            section,
            different_first_page,
            different_odd_even,
        } => {
            let options = header_footer::Options {
                section: *section,
                different_first_page: *different_first_page,
                different_odd_even: *different_odd_even,
            };
            let applied = header_footer::set_options(package, touched, &options, track_changes)?;
            Ok(Step {
                op: edit.name(),
                part: applied.part,
                tracked: false,
                warnings: applied.warnings,
                expect: Expect::HeaderFooterOptions {
                    expectation: applied.expectation,
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                // Only switches change: no paragraph's text does.
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::SetPageSetup { setup, section } => {
            if setup == &DocxPageSetup::default() {
                return Err(
                    "set_page_setup needs at least one of orientation, size or margins".into(),
                );
            }
            let mut warnings = Vec::new();
            if track_changes {
                warnings.push(
                    "page setup was changed directly; it is not recorded as a tracked change"
                        .to_string(),
                );
            }
            let xml = package.xml(MAIN_PART)?.to_string();
            let spans = parts::section_spans(&xml)?;
            if let Some(index) = section.filter(|index| *index > 0 && *index >= spans.len()) {
                return Err(format!(
                    "section {index} has no section properties to hold a page setup: the \
                     document declares {} (zero-based, as inspection numbers sections)",
                    spans.len()
                ));
            }
            let mut updated = xml.clone();
            let mut sections = Vec::new();
            if spans.is_empty() {
                let (section, geometry) = parts::section_with_page_setup("<w:sectPr/>", setup)?;
                let at = body_append_offset(&xml)?;
                updated.insert_str(at, &section);
                sections.push(geometry);
            }
            // From the end, so earlier spans stay valid. A section the step
            // does not name keeps its page, and the check says so.
            for (index, span) in spans.iter().enumerate().rev() {
                let own = &xml[span.start..span.end];
                let geometry = if section.is_none_or(|named| named == index) {
                    let (rewritten, geometry) = parts::section_with_page_setup(own, setup)?;
                    updated.replace_range(span.start..span.end, &rewritten);
                    geometry
                } else {
                    parts::page_geometry(own)?
                };
                sections.insert(0, geometry);
            }
            package.set_part(MAIN_PART, updated.into_bytes());
            touched.insert(MAIN_PART.to_string());
            Ok(Step {
                op: edit.name(),
                part: MAIN_PART.to_string(),
                tracked: false,
                warnings,
                expect: Expect::PageSetup { sections },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::FormatTextRange {
            anchor,
            start,
            end,
            expected_text,
            format,
        } => {
            require_character_anchor(anchor)?;
            if format.is_empty() {
                return Err("format_text_range needs at least one format property".into());
            }
            format.validate()?;
            let located = locate(descriptor, anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let (formatted, run_start, run_end) = wml::format_text_range(
                &xml[span.start..span.end],
                *start,
                *end,
                expected_text,
                format,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            splice_part(package, touched, &located.part, &xml, span, &formatted);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::RunFormat {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    run_start,
                    run_end,
                    format: format.clone(),
                    full_text: run_texts(&located.paragraph),
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                // The text is untouched, so an earlier review's text
                // expectation for this paragraph still holds.
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::FormatParagraph { anchor, format } => {
            refuse_range(
                anchor,
                "format_paragraph formats a whole paragraph; drop run_start/run_end, or use \
                 format_text_range for characters",
            )?;
            if format.is_empty() {
                return Err("format_paragraph needs at least one format property".into());
            }
            format.validate()?;
            if let Some(style) = format.style.as_deref() {
                validate_style(package, style)?;
            }
            let located = locate(descriptor, anchor)?;
            let level = format.list_level.map(usize::from);
            let numbering = match (format.list, level) {
                (None, None) => None,
                (Some(DocxListKind::None), _) => Some(None),
                (Some(kind), _) => Some(Some(list_for(
                    package, touched, descriptor, &located, kind, level,
                )?)),
                (None, Some(level)) => Some(Some(list_level_in_place(
                    package,
                    &located.paragraph,
                    level,
                )?)),
            };
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let formatted = wml::format_paragraph(
                &xml[span.start..span.end],
                &wml::ParagraphProperties { format, numbering },
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            splice_part(package, touched, &located.part, &xml, span, &formatted);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::ParagraphFormat {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    format: format.clone(),
                    full_text: run_texts(&located.paragraph),
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::SplitParagraph { anchor, offset } => {
            require_character_anchor(anchor)?;
            let located = locate(descriptor, anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            // A text-box paragraph splits inside its own w:txbxContent: both
            // halves stay in the box, and postorder puts the new one before
            // the enclosing paragraph closes, so the shift below holds. The
            // paragraph holding a box would carry the shape into one half.
            if wml::contains_nested_paragraphs(&xml[span.start..span.end])? {
                return Err("this paragraph holds a text box, and splitting it is not yet supported; split a paragraph inside the text box, or edit this paragraph's text instead".into());
            }
            let next_style = located
                .paragraph
                .style_id
                .as_deref()
                .and_then(|style| next_paragraph_style(package, style));
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let split = wml::split_paragraph(
                &xml[span.start..span.end],
                *offset,
                next_style.as_deref(),
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            let replacement = format!("{}{}", split.first, split.second);
            splice_part(package, touched, &located.part, &xml, span, &replacement);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::Split {
                    part: located.part.clone(),
                    part_ordinal: located.part_ordinal,
                    first_text: split.first_text,
                    second_text: split.second_text,
                    tracked_by: track_changes.then(|| actor.author.to_string()),
                },
                shifts: vec![(located.part.clone(), located.part_ordinal + 1, 1)],
                invalidated: None,
                changes: None,
                rewrites: vec![(located.part, Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::InsertBreak {
            anchor,
            offset,
            kind,
        } => {
            require_character_anchor(anchor)?;
            let located = locate(descriptor, anchor)?;
            let mut next_id = track_changes
                .then(|| wml::next_id(&[package.xml(MAIN_PART)?]))
                .transpose()?;
            let applied = breaks::insert(
                package,
                descriptor,
                &located.paragraph,
                located.part_ordinal,
                *offset,
                *kind,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            package.set_part(MAIN_PART, applied.xml.into_bytes());
            touched.insert(MAIN_PART.to_string());
            Ok(Step {
                op: edit.name(),
                part: MAIN_PART.to_string(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::Break {
                    expectation: applied.expectation,
                },
                shifts: if applied.adds_paragraph {
                    vec![(MAIN_PART.to_string(), located.part_ordinal + 1, 1)]
                } else {
                    Vec::new()
                },
                invalidated: None,
                changes: None,
                rewrites: vec![(MAIN_PART.to_string(), Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::InsertField {
            anchor,
            offset,
            field,
        } => {
            require_character_anchor(anchor)?;
            let located = locate(descriptor, anchor)?;
            let mut next_id = track_changes
                .then(|| wml::next_id(&[package.xml(&located.part)?]))
                .transpose()?;
            let applied = fields::insert(
                package,
                &located.part,
                &located.paragraph,
                located.part_ordinal,
                *offset,
                field,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            package.set_part(&located.part, applied.xml.into_bytes());
            touched.insert(located.part.clone());
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: vec![field.warning().into()],
                expect: Expect::Field {
                    expectation: applied.expectation,
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: vec![(located.part, Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::ReplaceTextSpan {
            start,
            end,
            expected_text,
            text,
        } => {
            require_character_anchor(&start.anchor)?;
            require_character_anchor(&end.anchor)?;
            let first = locate(descriptor, &start.anchor)?;
            let last = locate(descriptor, &end.anchor)?;
            if first.part != last.part {
                return Err(format!(
                    "the span starts in {} and ends in {}; a span stays in one part",
                    first.part, last.part
                ));
            }
            if first.part != MAIN_PART {
                return Err(format!(
                    "replace_text_span edits main-body text; this span is in the {}",
                    part_kind_label(&first.paragraph.part_kind)
                ));
            }
            let xml = package.xml(MAIN_PART)?.to_string();
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let applied = text_span::apply(
                &xml,
                descriptor,
                text_span::End {
                    part_ordinal: first.part_ordinal,
                    offset: start.offset,
                },
                text_span::End {
                    part_ordinal: last.part_ordinal,
                    offset: end.offset,
                },
                expected_text,
                text,
                next_id.as_mut().map(|id| (actor, id)),
            )?;
            package.set_part(MAIN_PART, applied.xml.into_bytes());
            touched.insert(MAIN_PART.to_string());
            // Descending shifts are applied by the caller; each names one
            // removed paragraph after the first.
            let removed = first.part_ordinal + 1..=first.part_ordinal + applied.removed;
            let rewritten = if track_changes {
                first.part_ordinal..=last.part_ordinal
            } else {
                first.part_ordinal..=first.part_ordinal
            };
            Ok(Step {
                op: edit.name(),
                part: MAIN_PART.to_string(),
                tracked: track_changes,
                warnings: applied.warnings,
                expect: Expect::Span {
                    expectation: applied.expectation,
                },
                shifts: removed
                    .map(|ordinal| (MAIN_PART.to_string(), ordinal, -1))
                    .collect(),
                invalidated: None,
                changes: None,
                rewrites: rewritten
                    .map(|ordinal| (MAIN_PART.to_string(), Some(ordinal)))
                    .collect(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::JoinParagraph { anchor } => {
            refuse_range(
                anchor,
                "join_paragraph joins a whole paragraph to the one above; drop run_start/run_end",
            )?;
            let located = locate(descriptor, anchor)?;
            if located.part_ordinal == 0 {
                return Err(
                    "this is the first paragraph of its part; nothing is above it to join".into(),
                );
            }
            let mut xml = package.xml(&located.part)?.to_string();
            let previous = opened_paragraph_span(&mut xml, located.part_ordinal - 1)?;
            let current = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let above = paragraph_at(descriptor, &located.part, located.part_ordinal - 1)
                .ok_or("the paragraph above was read but is not in the model")?;
            if located.paragraph.parent_paragraph_id.is_some()
                || above.parent_paragraph_id.is_some()
                || wml::contains_nested_paragraphs(&xml[current.start..current.end])?
                || wml::contains_nested_paragraphs(&xml[previous.start..previous.end])?
            {
                return Err("joining text-box paragraphs or their enclosing paragraphs is not yet supported; edit their text instead. A paragraph break made in a text box is undone by rejecting it when tracked, or by restoring the earlier version".into());
            }
            // Siblings only: a table, a cell boundary or a content control
            // between them means they are not one run of text.
            if previous.end > current.start || !xml[previous.end..current.start].trim().is_empty() {
                return Err("the paragraph above is not directly adjacent (a table, cell or content-control boundary lies between them); they cannot be joined".into());
            }
            let joined_text = format!("{}{}", run_texts(above), run_texts(&located.paragraph));
            let count_before = paragraph_count(descriptor, &located.part);
            let (replacement, expect, shifts, rewrites) = if track_changes {
                let mut next_id = wml::next_id(&[&xml])?;
                let marked = wml::mark_paragraph_end_deleted(
                    &xml[previous.start..previous.end],
                    &xml[current.start..current.end],
                    actor,
                    &mut next_id,
                )?;
                (
                    format!("{marked}{}", &xml[previous.end..current.end]),
                    Expect::MarkDeleted {
                        part: located.part.clone(),
                        part_ordinal: located.part_ordinal - 1,
                        author: actor.author.to_string(),
                    },
                    Vec::new(),
                    Vec::new(),
                )
            } else {
                (
                    wml::join_paragraphs(
                        &xml[previous.start..previous.end],
                        &xml[current.start..current.end],
                    )?,
                    Expect::Joined {
                        part: located.part.clone(),
                        part_ordinal: located.part_ordinal - 1,
                        text: joined_text,
                        expected_count: count_before - 1,
                    },
                    vec![(located.part.clone(), located.part_ordinal, -1)],
                    vec![(located.part.clone(), Some(located.part_ordinal - 1))],
                )
            };
            splice_part(
                package,
                touched,
                &located.part,
                &xml,
                wml::Span {
                    start: previous.start,
                    end: current.end,
                },
                &replacement,
            );
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect,
                shifts,
                invalidated: None,
                changes: None,
                rewrites,
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::SetParagraphText { anchor, text } => {
            let located = locate(descriptor, anchor)?;
            let range = run_range(anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let tracked = next_id.as_mut().map(|next_id| (actor, next_id));
            let (rewrite, expect) = match range {
                None => (
                    wml::set_paragraph_text(&xml[span.start..span.end], text, tracked)?,
                    Expect::ParagraphText {
                        part: located.part.clone(),
                        part_ordinal: located.part_ordinal,
                        text: text.clone(),
                        tracked_by: track_changes.then(|| actor.author.to_string()),
                        mark_inserted: false,
                    },
                ),
                Some((run_start, run_end)) => {
                    let rewrite = wml::set_run_range_text(
                        &xml[span.start..span.end],
                        run_start,
                        run_end,
                        text,
                        tracked,
                    )?;
                    let texts: Vec<&str> = located
                        .paragraph
                        .runs
                        .iter()
                        .map(|run| run.text.as_str())
                        .collect();
                    let before = texts[..run_start].concat();
                    let after = texts[run_end..].concat();
                    let expect = if track_changes {
                        let deleted =
                            wml::tracked_deletions(&xml[span.start..span.end], run_start, run_end)?;
                        Expect::RunRangeTracked {
                            part: located.part.clone(),
                            part_ordinal: located.part_ordinal,
                            run_start,
                            author: actor.author.to_string(),
                            full_text: format!("{before}{}{text}{after}", deleted.concat()),
                            deleted,
                            inserted: (!text.is_empty()).then(|| text.clone()),
                        }
                    } else {
                        Expect::RunRangeText {
                            part: located.part.clone(),
                            part_ordinal: located.part_ordinal,
                            run_start,
                            text: text.clone(),
                            full_text: format!("{before}{text}{after}"),
                            replacement_recorded: !text.is_empty(),
                        }
                    };
                    (rewrite, expect)
                }
            };
            splice_part(package, touched, &located.part, &xml, span, &rewrite.xml);
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: track_changes,
                warnings: rewrite.warnings,
                expect,
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: vec![(located.part, Some(located.part_ordinal))],
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::InsertParagraph { after, text, style } => {
            if let Some(style) = style.as_deref() {
                validate_style(package, style)?;
            }
            let (part, insert_at, part_ordinal) = match after {
                Some(anchor) => {
                    refuse_range(
                        anchor,
                        "insert_paragraph places a paragraph after a whole paragraph; drop \
                         run_start/run_end from 'after'",
                    )?;
                    let located = locate(descriptor, anchor)?;
                    let xml = package.xml(&located.part)?;
                    let span = paragraph_span(xml, located.part_ordinal)?;
                    if located.paragraph.parent_paragraph_id.is_some()
                        || wml::contains_nested_paragraphs(&xml[span.start..span.end])?
                    {
                        return Err("inserting beside a nested text-box paragraph or its enclosing paragraph is not yet supported; edit its text instead".into());
                    }
                    (located.part, span.end, located.part_ordinal + 1)
                }
                None => {
                    let xml = package.xml(MAIN_PART)?;
                    (
                        MAIN_PART.to_string(),
                        body_append_offset(xml)?,
                        paragraph_count(descriptor, MAIN_PART),
                    )
                }
            };
            let xml = package.xml(&part)?.to_string();
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let paragraph = wml::paragraph_xml(
                text,
                style.as_deref(),
                next_id.as_mut().map(|next_id| (actor, next_id)),
            );
            splice_part(
                package,
                touched,
                &part,
                &xml,
                wml::Span {
                    start: insert_at,
                    end: insert_at,
                },
                &paragraph,
            );
            Ok(Step {
                op: edit.name(),
                part: part.clone(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::ParagraphText {
                    part: part.clone(),
                    part_ordinal,
                    text: text.clone(),
                    tracked_by: track_changes.then(|| actor.author.to_string()),
                    mark_inserted: track_changes,
                },
                shifts: vec![(part, part_ordinal, 1)],
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::InsertTable { after, table } => {
            let xml = package.xml(MAIN_PART)?.to_string();
            let mut next_id = track_changes.then(|| wml::next_id(&[&xml])).transpose()?;
            let table_xml = table.to_xml_with(next_id.as_mut().map(|next_id| (actor, next_id)))?;
            let body = wml::child_spans(&xml)?
                .into_iter()
                .find(|child| child.name == "body")
                .ok_or("the main document part has no w:body")?;
            let children = wml::child_spans(&xml[body.span.start..body.span.end])?;
            let (insert_at, part_ordinal) = match after {
                Some(anchor) => {
                    refuse_range(
                        anchor,
                        "insert_table requires a whole body paragraph; drop run_start/run_end",
                    )?;
                    let located = locate(descriptor, anchor)?;
                    if located.part != MAIN_PART || located.paragraph.in_table {
                        return Err("insert_table requires a top-level body paragraph; tables in other parts or inside cells are not authored".into());
                    }
                    let span = paragraph_span(&xml, located.part_ordinal)?;
                    if !children.iter().any(|child| {
                        child.name == "p" && body.span.start + child.span.start == span.start
                    }) {
                        return Err("insert_table cannot insert inside a content control or nested drawing; select a top-level body paragraph".into());
                    }
                    (span.end, located.part_ordinal + 1)
                }
                None => (
                    body_append_offset(&xml)?,
                    paragraph_count(descriptor, MAIN_PART),
                ),
            };
            // Word treats adjacent w:tbl elements as one table on save.
            // Retain the neighboring XML and add only the body paragraphs
            // needed to keep the new table structurally independent.
            let offset = insert_at - body.span.start;
            let separate_before = children
                .iter()
                .rev()
                .find(|child| child.span.end <= offset)
                .is_some_and(|child| child.name == "tbl");
            let separate_after = children
                .iter()
                .find(|child| child.span.start >= offset)
                .is_some_and(|child| child.name == "tbl");
            // Bind every inserted sibling independently: a valid source
            // can use a default namespace or a prefix other than w.
            let separator = format!(r#"<w:p xmlns:w="{WML_NAMESPACE}"></w:p>"#);
            let insertion = format!(
                "{}{}{}",
                if separate_before {
                    separator.as_str()
                } else {
                    ""
                },
                table_xml,
                if separate_after {
                    separator.as_str()
                } else {
                    ""
                },
            );
            let inserted_paragraphs = table.rows.len() * table.rows[0].len()
                + usize::from(separate_before)
                + usize::from(separate_after);
            splice_part(
                package,
                touched,
                MAIN_PART,
                &xml,
                wml::Span {
                    start: insert_at,
                    end: insert_at,
                },
                &insertion,
            );
            Ok(Step {
                op: edit.name(),
                part: MAIN_PART.into(),
                tracked: track_changes,
                warnings: Vec::new(),
                expect: Expect::Table {
                    part: MAIN_PART.into(),
                    part_ordinal: part_ordinal + usize::from(separate_before),
                    table: table.clone(),
                    markup: table_xml,
                },
                shifts: vec![(MAIN_PART.into(), part_ordinal, inserted_paragraphs as isize)],
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::EditTable { anchor, action } => {
            refuse_range(
                anchor,
                "edit_table takes a whole paragraph in a cell; drop run_start/run_end",
            )?;
            let located = locate(descriptor, anchor)?;
            if located.part != MAIN_PART {
                return Err(format!(
                    "edit_table edits tables in the main document body; this paragraph is in {}",
                    located.part
                ));
            }
            let xml = package.xml(MAIN_PART)?.to_string();
            let tracked = track_changes.then_some(actor);
            let changed = table_edit::apply(
                &xml,
                descriptor,
                &located.paragraph,
                located.part_ordinal,
                action,
                tracked,
            )?;
            splice_part(
                package,
                touched,
                MAIN_PART,
                &xml,
                changed.span,
                &changed.xml,
            );
            Ok(Step {
                op: edit.name(),
                part: MAIN_PART.into(),
                tracked: changed.tracked,
                warnings: changed.warnings,
                expect: Expect::TableEdit {
                    part: MAIN_PART.into(),
                    expectation: changed.expect,
                },
                shifts: changed
                    .shifts
                    .into_iter()
                    .map(|(at, delta)| (MAIN_PART.to_string(), at, delta))
                    .collect(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: changed.tracked.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::DeleteParagraph { anchor } => {
            refuse_range(
                anchor,
                "delete_paragraph removes a whole paragraph; to remove only those runs use \
                 set_paragraph_text with text \"\" on that range",
            )?;
            let located = locate(descriptor, anchor)?;
            // An empty w:hdr has nothing to click into: a header or footer
            // is cleared to one empty line with a blank set_header_footer.
            if matches!(
                located.paragraph.part_kind,
                DocxPartKind::Header | DocxPartKind::Footer
            ) && paragraph_count(descriptor, &located.part) == 1
            {
                return Err(format!(
                    "a {} keeps at least one paragraph; clear its text instead",
                    part_kind_label(&located.paragraph.part_kind)
                ));
            }
            if let Some(cell) = located
                .paragraph
                .table_ordinal
                .and_then(|table| descriptor.tables.get(table))
                .and_then(|table| {
                    table
                        .rows
                        .iter()
                        .flat_map(|row| row.cells.iter())
                        .find(|cell| cell.paragraph_ordinals.contains(&located.paragraph.ordinal))
                })
            {
                if cell.paragraph_ordinals.len() == 1 && !track_changes {
                    return Err(
                        "a table cell must keep at least one paragraph; set its text to an empty \
                         string instead of deleting it"
                            .to_string(),
                    );
                }
            }
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            if located.paragraph.parent_paragraph_id.is_some()
                || wml::contains_nested_paragraphs(&xml[span.start..span.end])?
            {
                return Err("deleting a nested text-box paragraph or its enclosing paragraph is not yet supported; edit its text instead".into());
            }
            let count_before = paragraph_count(descriptor, &located.part);
            let (replacement, expect, shifts) = if track_changes {
                let mut next_id = wml::next_id(&[&xml])?;
                (
                    wml::delete_paragraph_tracked(&xml[span.start..span.end], actor, &mut next_id)?,
                    Expect::ParagraphDeletedTracked {
                        part: located.part.clone(),
                        part_ordinal: located.part_ordinal,
                        author: actor.author.to_string(),
                    },
                    Vec::new(),
                )
            } else {
                let references = wml::reference_ids(&xml[span.start..span.end])?;
                if let Some((_, id)) = references.iter().find(|(kind, _)| *kind == "comment") {
                    return Err(format!(
                        "paragraph anchors comment {id}; delete the comment first with \
                         delete_comment, or remove it in Word"
                    ));
                }
                let removals = remove_referenced_notes(package, &references, touched)?;
                let mut shifts = vec![(located.part.clone(), located.part_ordinal, -1)];
                for removal in &removals {
                    shifts.extend(
                        (removal.first_ordinal..removal.first_ordinal + removal.paragraphs)
                            .map(|ordinal| (removal.part.clone(), ordinal, -1)),
                    );
                }
                (
                    String::new(),
                    Expect::ParagraphGone {
                        part: located.part.clone(),
                        expected_count: count_before - 1,
                        notes_removed: removals
                            .into_iter()
                            .map(|removal| (removal.part, removal.id))
                            .collect(),
                    },
                    shifts,
                )
            };
            splice_part(package, touched, &located.part, &xml, span, &replacement);
            Ok(Step {
                op: edit.name(),
                part: located.part,
                tracked: track_changes,
                warnings: Vec::new(),
                expect,
                shifts,
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: track_changes.then(|| actor.author.to_string()),
            })
        }
        DocxOperation::AddComment { anchor, text }
        | DocxOperation::AddCommentTextRange { anchor, text, .. } => {
            if matches!(edit, DocxOperation::AddCommentTextRange { .. }) {
                require_character_anchor(anchor)?;
            }
            let located = locate(descriptor, anchor)?;
            if located.paragraph.part_kind != DocxPartKind::MainDocument {
                // Word only shows comments anchored in the body.
                return Err(format!(
                    "comments attach to body paragraphs; {} is a {}",
                    located.part,
                    part_kind_label(&located.paragraph.part_kind)
                ));
            }
            let mut range = run_range(anchor)?;
            let mut xml = package.xml(&located.part)?.to_string();
            let span = opened_paragraph_span(&mut xml, located.part_ordinal)?;
            let existing = package.xml(COMMENTS_PART).ok().map(str::to_string);
            let reserved_next = comment_id_high_water
                .map(|id| {
                    id.checked_add(1)
                        .ok_or("w:id space exhausted; repair the document in Word")
                })
                .transpose()?
                .unwrap_or(0) as usize;
            let id = wml::next_id(&[existing.as_deref().unwrap_or(""), &xml])?.max(reserved_next);
            *comment_id_high_water = Some(id as u32);
            // The comment's text is one more paragraph at the end of
            // comments.xml; an earlier whole-document review counted them.
            let comment_paragraphs = existing
                .as_deref()
                .map(wml::paragraph_spans)
                .transpose()?
                .map_or(0, |spans| spans.len());
            let mut selected_text = None;
            let mut full_text = None;
            let paragraph = if let DocxOperation::AddCommentTextRange {
                start,
                end,
                expected_text,
                ..
            } = edit
            {
                let result = wml::add_comment_text_range_markup(
                    &xml[span.start..span.end],
                    *start,
                    *end,
                    expected_text,
                    id,
                )?;
                range = Some((result.run_start, result.run_end));
                selected_text = Some(expected_text.clone());
                full_text = Some(run_texts(&located.paragraph));
                result.xml
            } else {
                match range {
                    None => wml::add_comment_markup(&xml[span.start..span.end], id)?,
                    Some((run_start, run_end)) => wml::add_comment_range_markup(
                        &xml[span.start..span.end],
                        run_start,
                        run_end,
                        id,
                    )?,
                }
            };
            splice_part(package, touched, &located.part, &xml, span, &paragraph);
            package.set_part(
                COMMENTS_PART,
                wml::comments_part_with(existing.as_deref(), id, actor, text).into_bytes(),
            );
            let rels_name = "word/_rels/document.xml.rels";
            let rels = package.xml(rels_name).ok().map(str::to_string);
            package.set_part(
                rels_name,
                wml::ensure_relationship(rels.as_deref(), COMMENTS_RELATIONSHIP, "comments.xml")
                    .into_bytes(),
            );
            let content_types = package.xml("[Content_Types].xml")?.to_string();
            package.set_part(
                "[Content_Types].xml",
                wml::ensure_content_type(&content_types, COMMENTS_PART, COMMENTS_CONTENT_TYPE)
                    .into_bytes(),
            );
            touched.extend([COMMENTS_PART, rels_name, "[Content_Types].xml"].map(str::to_string));
            Ok(Step {
                op: edit.name(),
                part: located.part.clone(),
                tracked: false,
                warnings: Vec::new(),
                expect: Expect::Comment {
                    part: located.part,
                    part_ordinal: located.part_ordinal,
                    id: id.to_string(),
                    text: text.clone(),
                    run_range: range,
                    selected_text,
                    full_text,
                },
                shifts: vec![(COMMENTS_PART.to_string(), comment_paragraphs, 1)],
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::ReplyComment { parent_id, text } => {
            let existing = package.xml(COMMENTS_PART)?;
            let paragraph_count = wml::paragraph_spans(existing)?.len();
            let reserved_next = comment_id_high_water
                .map(|id| {
                    id.checked_add(1)
                        .ok_or("w:id space exhausted; repair the document in Word")
                })
                .transpose()?
                .unwrap_or(0) as usize;
            let id = wml::next_id(&[existing, package.xml(MAIN_PART)?])?.max(reserved_next);
            let reply = super::comments::plan_reply(package, parent_id, id, actor, text)?;
            *comment_id_high_water = Some(id as u32);
            for (part, bytes) in reply.patches {
                package.set_part(&part, bytes);
                touched.insert(part);
            }
            Ok(Step {
                op: edit.name(),
                part: COMMENTS_PART.into(),
                tracked: false,
                warnings: Vec::new(),
                expect: Expect::CommentReply {
                    id: reply.comment_id,
                    parent: reply.parent_id,
                    text: text.clone(),
                },
                shifts: vec![(COMMENTS_PART.into(), paragraph_count, 1)],
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::SetCommentResolved {
            comment_id,
            resolved,
        } => {
            for (part, bytes) in super::comments::plan_set_resolved(package, comment_id, *resolved)?
            {
                package.set_part(&part, bytes);
                touched.insert(part);
            }
            Ok(Step {
                op: edit.name(),
                part: COMMENTS_PART.into(),
                tracked: false,
                warnings: Vec::new(),
                expect: Expect::CommentResolved {
                    id: comment_id.clone(),
                    resolved: *resolved,
                },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::ResolveChange { identity, action } => {
            if touched.contains(&identity.part) {
                return Err("exact change identity was composed before an earlier edit to this part; resolve in a separate transaction".into());
            }
            review(
                package,
                descriptor,
                *action,
                None,
                None,
                Some(identity),
                touched,
            )
        }
        DocxOperation::DeleteComment { comment_id } => {
            let deletion = super::comments::plan(package, comment_id)?;
            for (part, bytes) in deletion.patches {
                package.set_part(&part, bytes);
                touched.insert(part);
            }
            Ok(Step {
                op: edit.name(),
                part: COMMENTS_PART.to_string(),
                tracked: false,
                warnings: Vec::new(),
                expect: Expect::CommentDeleted {
                    id: comment_id.clone(),
                },
                shifts: deletion
                    .paragraph_ordinals
                    .into_iter()
                    .map(|ordinal| (COMMENTS_PART.to_string(), ordinal, -1))
                    .collect(),
                invalidated: None,
                changes: None,
                rewrites: Vec::new(),
                actor: None,
            })
        }
        DocxOperation::AcceptChanges { scope, by_author } => review(
            package,
            descriptor,
            DocxReviewVerb::Accept,
            scope.as_ref(),
            by_author.as_deref(),
            None,
            touched,
        ),
        DocxOperation::RejectChanges { scope, by_author } => review(
            package,
            descriptor,
            DocxReviewVerb::Reject,
            scope.as_ref(),
            by_author.as_deref(),
            None,
            touched,
        ),
        DocxOperation::PatchPart { part, xml } => {
            package.set_part(part, xml.clone().into_bytes());
            touched.insert(part.clone());
            Ok(Step {
                op: edit.name(),
                part: part.clone(),
                tracked: false,
                warnings: Vec::new(),
                expect: Expect::PartParses { part: part.clone() },
                shifts: Vec::new(),
                invalidated: None,
                changes: None,
                rewrites: vec![(part.clone(), None)],
                actor: None,
            })
        }
    }
}

/// Where a note sits in its part: its span, the ordinal of its first
/// paragraph within the part, and how many paragraphs it holds.
fn note_location(xml: &str, id: &str) -> Result<Option<(wml::Span, usize, usize)>, String> {
    let Some((_, span)) = wml::note_spans(xml)?
        .into_iter()
        .find(|(note_id, _)| note_id == id)
    else {
        return Ok(None);
    };
    let paragraphs = wml::paragraph_spans(xml)?;
    let first_ordinal = paragraphs
        .iter()
        .position(|paragraph| paragraph.start >= span.start)
        .unwrap_or(paragraphs.len());
    let inside = paragraphs
        .iter()
        .filter(|paragraph| paragraph.start >= span.start && paragraph.end <= span.end)
        .count();
    Ok(Some((span, first_ordinal, inside)))
}

fn notes_part_for(kind: &str) -> Option<&'static str> {
    match kind {
        "footnote" => Some(FOOTNOTES_PART),
        "endnote" => Some(ENDNOTES_PART),
        _ => None,
    }
}

/// One part an accept/reject walked, planned before anything is written.
struct Walked {
    part: String,
    xml: String,
    plan: Plan,
}

/// Accept or reject tracked changes across the scoped paragraph or every
/// semantic part. Every part is planned first so ONE error lists every
/// refusal; only then is any part rewritten.
fn review(
    package: &mut package::Package,
    descriptor: &DocxDescriptor,
    verb: DocxReviewVerb,
    scope: Option<&DocxAnchor>,
    by_author: Option<&str>,
    exact: Option<&DocxChangeIdentity>,
    touched: &mut BTreeSet<String>,
) -> Result<Step, String> {
    let scoped = match scope {
        Some(anchor) => {
            if anchor.run_start.is_some() || anchor.run_end.is_some() {
                return Err(format!(
                    "{} does not honour run windows; scope a paragraph or the whole document",
                    verb.op_name()
                ));
            }
            let located = locate(descriptor, anchor)?;
            Some((located.part, located.part_ordinal))
        }
        None => None,
    };
    if let Some(identity) = exact {
        if !super::is_semantic_part(&identity.part) {
            return Err("exact change identity must address a semantic Word part".into());
        }
    }
    let parts: Vec<String> = match (exact, &scoped) {
        (Some(identity), _) => vec![identity.part.clone()],
        (None, Some((part, _))) => vec![part.clone()],
        (None, None) => {
            let mut names: Vec<String> = package
                .part_names()
                .filter(|name| super::is_semantic_part(name))
                .map(str::to_string)
                .collect();
            names.sort_by_key(|name| super::part_sort_key(name));
            names
        }
    };
    let mut walked = Vec::with_capacity(parts.len());
    let mut refusals = Vec::new();
    // Who made the exact change: a note it removes may take their own
    // inserted text along, nobody else's.
    let mut exact_authors = BTreeSet::new();
    for part in parts {
        let xml = package.xml(&part)?.to_string();
        let index = revisions::revision_index(&xml).map_err(|error| format!("{part}: {error}"))?;
        if let Some(identity) = exact {
            exact_authors.extend(
                index
                    .revisions
                    .iter()
                    .filter(|revision| {
                        identity
                            .members
                            .iter()
                            .any(|member| member.start == revision.start)
                    })
                    .filter_map(|revision| revision.author.clone()),
            );
        }
        let paragraph = match &scoped {
            Some((_, ordinal)) => Some(paragraph_span(&xml, *ordinal)?.start),
            None => None,
        };
        let planned = match exact {
            // The transaction source revision was checked before any edit.
            Some(identity) => {
                revisions::plan_exact(&index, verb, identity, &part, &identity.revision, &xml)
            }
            None => revisions::plan(
                &index,
                verb,
                &Selector {
                    paragraph,
                    by_author,
                },
            ),
        };
        match planned {
            Ok(plan) => walked.push(Walked { part, xml, plan }),
            Err(list) => {
                refusals.extend(list.into_iter().map(|reason| format!("{part}: {reason}")))
            }
        }
    }
    if !refusals.is_empty() {
        return Err(format!(
            "refused, {} change(s) cannot be resolved: {}",
            refusals.len(),
            refusals
                .iter()
                .enumerate()
                .map(|(index, reason)| format!("[{}] {reason}", index + 1))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }

    // Notes a dropped reference orphans are located BEFORE any part is
    // rewritten, so their paragraph ordinals are pre-op like every other
    // shift; they are spliced out last, from the resolved notes part.
    let mut notes: Vec<(&'static str, String)> = walked
        .iter()
        .flat_map(|walked| walked.plan.notes_to_remove.iter().cloned())
        .collect();
    notes.sort();
    notes.dedup();
    let mut cascades: Vec<(&'static str, String, usize, usize)> = Vec::new();
    let mut removed_with_content = 0;
    // Each notes part's revisions, read once however many notes go.
    let mut indexed: BTreeMap<&'static str, Vec<revisions::RevisionRef>> = BTreeMap::new();
    for (kind, id) in notes {
        let Some(part) = notes_part_for(kind) else {
            continue;
        };
        let xml = package.xml(part).map_err(|_| {
            format!("a dropped change references {kind} {id} but the document has no {part}; edit it in Word")
        })?;
        let (span, first_ordinal, count) = note_location(xml, &id)?.ok_or_else(|| {
            format!("a dropped change references {kind} {id}, which {part} does not define; edit it in Word")
        })?;
        // A review that walks the notes part resolves and counts the
        // note's changes there; only an exact review or an unwalked part
        // reads them here.
        let part_walked = walked.iter().any(|walked| walked.part == part);
        if exact.is_some() || !part_walked {
            if !indexed.contains_key(part) {
                indexed.insert(part, revisions::revision_index(xml)?.revisions);
            }
            let inside: Vec<_> = indexed[part]
                .iter()
                .filter(|revision| revision.start >= span.start && revision.start < span.end)
                .collect();
            // Rejecting a tracked note's reference removes a new note
            // (Word's shape), whose own text is an insertion by the same
            // author: it goes along, as it would if rejected by name.
            // Anything else in it, and any change in a note an accepted
            // deletion removes, must be resolved first.
            let own_text = |revision: &revisions::RevisionRef| {
                matches!(verb, DocxReviewVerb::Reject)
                    && matches!(
                        revision.kind,
                        revisions::RevisionKind::RunInsertion
                            | revisions::RevisionKind::ParagraphMarkInsertion
                    )
                    && revision
                        .author
                        .as_ref()
                        .is_some_and(|author| exact_authors.contains(author))
            };
            if exact.is_some() && inside.iter().any(|revision| !own_text(revision)) {
                return Err(format!("exact review would remove unselected revisions in {kind} {id} (only a rejected reference takes its note's own inserted text along); resolve those changes first"));
            }
            if !part_walked {
                removed_with_content += inside.iter().filter(|revision| revision.counted()).count();
            }
        }
        cascades.push((part, id, first_ordinal, count));
    }

    let mut resolved: BTreeMap<String, usize> = BTreeMap::new();
    let mut remaining = 0;
    let mut warnings = Vec::new();
    let mut shifts = Vec::new();
    let mut parts_patched = BTreeSet::new();
    let mut expectations = Vec::with_capacity(walked.len());
    let mut rewrites = Vec::new();
    let mut invalidated = None;
    let (mut merged_paragraphs, mut removed_rows, mut removed_tables) = (0, 0, 0);
    for Walked { part, xml, plan } in &walked {
        removed_with_content += plan.removed_with_content;
        warnings.extend(
            plan.warnings
                .iter()
                .map(|warning| format!("{part}: {warning}")),
        );
        let mut gone: BTreeSet<usize> = plan.merges.iter().copied().collect();
        for (first, end) in &plan.removed_rows {
            gone.extend(*first..*end);
        }
        // A cascaded note's paragraphs go whether or not this part is
        // walked; the shift is what lets an earlier step follow.
        for (notes_part, _, first_ordinal, count) in &cascades {
            if notes_part == part {
                gone.extend(*first_ordinal..first_ordinal + count);
            }
        }
        let mut dropped_empty = BTreeSet::new();
        if plan.actions.is_empty() {
            remaining += plan.remaining;
        } else {
            let resolution =
                revisions::resolve(xml, plan).map_err(|error| format!("{part}: {error}"))?;
            // What is left is read back, not predicted: a revision the
            // selector skipped can still go with a dropped container.
            remaining += revisions::revision_index(&resolution.xml)
                .map_err(|error| format!("{part}: {error}"))?
                .counted();
            if resolution.changed {
                package.set_part(part, resolution.xml.into_bytes());
                touched.insert(part.clone());
                parts_patched.insert(part.clone());
            }
            for (kind, count) in &resolution.resolved {
                *resolved.entry(kind.clone()).or_default() += count;
            }
            warnings.extend(
                resolution
                    .warnings
                    .iter()
                    .map(|warning| format!("{part}: {warning}")),
            );
            rewrites.extend(
                resolution
                    .changed_paragraph_ordinals
                    .iter()
                    .map(|ordinal| (part.clone(), Some(*ordinal))),
            );
            merged_paragraphs += resolution.merged_paragraph_ordinals.len();
            removed_rows += resolution.removed_rows;
            removed_tables += resolution.removed_tables;
            let mut predicted = plan.merges.clone();
            predicted.sort_unstable();
            if resolution.merged_paragraph_ordinals != predicted {
                invalidated = Some(format!(
                    "{part}: the resolver merged paragraphs {:?} but the plan predicted {:?}",
                    resolution.merged_paragraph_ordinals, predicted
                ));
            }
            // The resolver may drop a paragraph nothing follows once it
            // resolved to no content; the plan must agree it had no text.
            let texts = revisions::expected_texts(xml, plan, &BTreeSet::new())?;
            for ordinal in resolution.removed_paragraph_ordinals {
                if gone.contains(&ordinal) {
                    continue;
                }
                if let Some((_, text)) = texts.iter().find(|(candidate, _)| *candidate == ordinal) {
                    if !text.is_empty() {
                        invalidated = Some(format!(
                            "{part}: paragraph {ordinal} was dropped although it reads {text:?}"
                        ));
                    }
                }
                dropped_empty.insert(ordinal);
            }
        }
        gone.extend(dropped_empty);
        let expected = revisions::expected_texts(xml, plan, &gone)?;
        shifts.extend(gone.iter().map(|ordinal| (part.clone(), *ordinal, -1)));
        expectations.push(ResolvedPart {
            part: part.clone(),
            expected: expected.into_iter().map(|(_, text)| Some(text)).collect(),
            scope_ordinal: scoped
                .as_ref()
                .filter(|(scoped_part, _)| scoped_part == part)
                .map(|(_, ordinal)| *ordinal),
            tolerated_author: None,
            exact: plan.exact.clone(),
        });
    }
    let mut notes_removed = Vec::new();
    for (notes_part, id, first_ordinal, count) in &cascades {
        let current = package.xml(notes_part)?.to_string();
        let (span, _, _) = note_location(&current, id)?
            .ok_or_else(|| format!("{notes_part}: note {id} vanished during resolution"))?;
        splice_part(package, touched, notes_part, &current, span, "");
        parts_patched.insert(notes_part.to_string());
        if !walked.iter().any(|walked| walked.part == *notes_part) {
            shifts.extend(
                (*first_ordinal..first_ordinal + count)
                    .map(|ordinal| (notes_part.to_string(), ordinal, -1)),
            );
        }
        notes_removed.push((notes_part.to_string(), id.clone()));
    }
    let part = exact
        .map(|identity| identity.part.clone())
        .or_else(|| scoped.as_ref().map(|(part, _)| part.clone()))
        .unwrap_or_else(|| MAIN_PART.to_string());
    Ok(Step {
        op: if exact.is_some() {
            "resolve_change"
        } else {
            verb.op_name()
        },
        part,
        tracked: false,
        warnings,
        expect: Expect::Resolved {
            by_author: by_author.map(str::to_string),
            parts: expectations,
            whole_document: scoped.is_none() && exact.is_none(),
            notes_removed,
        },
        shifts,
        invalidated,
        changes: Some(DocxChangeSummary {
            verb,
            by_author: by_author.map(str::to_string),
            parts: parts_patched.into_iter().collect(),
            resolved,
            remaining,
            removed_with_content,
            merged_paragraphs,
            removed_rows,
            removed_tables,
        }),
        rewrites,
        actor: None,
    })
}

/// One note taken out of its part by a deletion cascade.
struct NoteRemoval {
    part: String,
    id: String,
    /// Ordinal (within the notes part) of the note's first paragraph, and
    /// how many paragraphs it had — the shifts earlier expectations need.
    first_ordinal: usize,
    paragraphs: usize,
}

/// Remove every footnote/endnote that `references` name from its part, so
/// deleting the paragraph that referenced them leaves no orphaned note.
/// A reference to a note the part does not define is refused rather than
/// dropped: the document is already inconsistent, and pretending otherwise
/// would report a clean deletion.
fn remove_referenced_notes(
    package: &mut package::Package,
    references: &[(&str, String)],
    touched: &mut BTreeSet<String>,
) -> Result<Vec<NoteRemoval>, String> {
    // Every note is located in its part's PRE-op XML before any is cut
    // out, so the ordinals recorded share one frame with the step's other
    // shifts; a second note located after the first splice would sit one
    // note too early and move an earlier expectation instead of voiding it.
    let mut removals: Vec<NoteRemoval> = Vec::new();
    let mut spans: BTreeMap<&'static str, Vec<wml::Span>> = BTreeMap::new();
    for (kind, id) in references {
        let Some(part) = notes_part_for(kind) else {
            continue;
        };
        if removals
            .iter()
            .any(|removal| removal.part == part && removal.id == *id)
        {
            continue;
        }
        let xml = package
            .xml(part)
            .map_err(|_| format!("the paragraph references {kind} {id} but the document has no {part}; edit it in Word"))?;
        let (span, first_ordinal, inside) = note_location(xml, id)?.ok_or_else(|| {
            format!(
                "the paragraph references {kind} {id}, which {part} does not define; edit \
                 it in Word"
            )
        })?;
        spans.entry(part).or_default().push(span);
        removals.push(NoteRemoval {
            part: part.to_string(),
            id: id.clone(),
            first_ordinal,
            paragraphs: inside,
        });
    }
    for (part, mut spans) in spans {
        // From the end backwards, so every span still names its note.
        spans.sort_by_key(|span| std::cmp::Reverse(span.start));
        let mut xml = package.xml(part)?.to_string();
        for span in spans {
            xml.replace_range(span.start..span.end, "");
        }
        package.set_part(part, xml.into_bytes());
        touched.insert(part.to_string());
    }
    Ok(removals)
}

fn paragraph_span(xml: &str, part_ordinal: usize) -> Result<wml::Span, String> {
    wml::paragraph_spans(xml)?
        .get(part_ordinal)
        .copied()
        .ok_or_else(|| {
            format!("paragraph {part_ordinal} was read but cannot be located in the part XML")
        })
}

/// The paragraph at `part_ordinal`, opened in place where Word saved it
/// self-closed (`wml::opened`), for an edit that writes inside it. Take
/// each paragraph's span after opening the ones before it: opening
/// lengthens the part.
fn opened_paragraph_span(xml: &mut String, part_ordinal: usize) -> Result<wml::Span, String> {
    let span = paragraph_span(xml, part_ordinal)?;
    Ok(wml::open_in_place(xml, span))
}

/// Where an appended paragraph goes: before the body's final section
/// properties, or before the body closes.
pub(super) fn body_append_offset(xml: &str) -> Result<usize, String> {
    let root = wml::child_spans(xml)?;
    let body = root
        .iter()
        .find(|child| child.name == "body")
        .ok_or_else(|| "the main document part has no w:body".to_string())?;
    let body_xml = &xml[body.span.start..body.span.end];
    let children = wml::child_spans(body_xml)?;
    let offset = match children.last() {
        Some(last) if last.name == "sectPr" => last.span.start,
        _ => body_xml
            .rfind("</")
            .ok_or_else(|| "the main document body does not close".to_string())?,
    };
    Ok(body.span.start + offset)
}

fn validate_style(package: &package::Package, style: &str) -> Result<(), String> {
    let Ok(styles_xml) = package.xml(STYLES_PART) else {
        return Err(format!(
            "style {style:?} was requested but the document has no styles part; insert without \
             a style"
        ));
    };
    let styles = wml::style_ids(styles_xml)?;
    if styles
        .iter()
        .any(|(id, kind)| id == style && kind == "paragraph")
    {
        return Ok(());
    }
    let available = styles
        .iter()
        .filter(|(_, kind)| kind == "paragraph")
        .map(|(id, _)| id.as_str())
        .take(40)
        .collect::<Vec<_>>();
    Err(format!(
        "style {style:?} is not a paragraph style in this document; paragraph styles: {}",
        available.join(", ")
    ))
}

/// Where a new picture paragraph goes: after or before a whole top-level
/// paragraph of the main body, a header or a footer, or at the end of the
/// main body. `(part, byte offset, ordinal it will take)`.
fn image_placement(
    package: &package::Package,
    descriptor: &DocxDescriptor,
    after: Option<&DocxAnchor>,
    before: Option<&DocxAnchor>,
) -> Result<(String, usize, usize), String> {
    let (anchor, ahead) = match (after, before) {
        (Some(_), Some(_)) => return Err(
            "insert_image goes after one paragraph or before one, not both; give after or before"
                .into(),
        ),
        (Some(anchor), None) => (anchor, false),
        (None, Some(anchor)) => (anchor, true),
        (None, None) => {
            let xml = package.xml(MAIN_PART)?;
            return Ok((
                MAIN_PART.to_string(),
                body_append_offset(xml)?,
                paragraph_count(descriptor, MAIN_PART),
            ));
        }
    };
    let side = if ahead { "before" } else { "after" };
    refuse_range(
        anchor,
        &format!(
            "insert_image places a picture {side} a whole paragraph; drop run_start/run_end from '{side}'"
        ),
    )?;
    let located = locate(descriptor, anchor)?;
    if !matches!(
        located.paragraph.part_kind,
        DocxPartKind::MainDocument | DocxPartKind::Header | DocxPartKind::Footer
    ) {
        return Err(format!(
            "insert_image places pictures in the main body, a header or a footer; this paragraph is in the {}",
            part_kind_label(&located.paragraph.part_kind)
        ));
    }
    let xml = package.xml(&located.part)?;
    let span = paragraph_span(xml, located.part_ordinal)?;
    if located.paragraph.parent_paragraph_id.is_some()
        || wml::contains_nested_paragraphs(&xml[span.start..span.end])?
    {
        return Err("insert_image beside a nested text-box paragraph or its enclosing paragraph is not yet supported".into());
    }
    if located.paragraph.in_table {
        return Err(
            "insert_image inside a table cell is not yet supported; choose a paragraph outside the table"
                .into(),
        );
    }
    Ok(if ahead {
        (located.part, span.start, located.part_ordinal)
    } else {
        (located.part, span.end, located.part_ordinal + 1)
    })
}

/// Whether the styles part defines `style` of that type. A reference to an
/// undefined style makes Word offer to repair the document.
pub(super) fn style_defined(package: &package::Package, style: &str, kind: &str) -> bool {
    package
        .xml(STYLES_PART)
        .ok()
        .and_then(|styles| wml::style_ids(styles).ok())
        .is_some_and(|styles| {
            styles
                .iter()
                .any(|(id, found)| id == style && found == kind)
        })
}

/// A header or footer step: untracked, whatever was asked, and the part
/// rewritten whole, so no earlier expectation reads it.
fn header_footer_step(op: &'static str, applied: header_footer::Applied) -> Step {
    Step {
        op,
        part: applied.part.clone(),
        tracked: false,
        warnings: applied.warnings,
        expect: Expect::HeaderFooter {
            expectation: applied.expectation,
        },
        shifts: Vec::new(),
        invalidated: None,
        changes: None,
        rewrites: vec![(applied.part, None)],
        actor: None,
    }
}

pub(super) fn capitalized(word: &str) -> String {
    let mut characters = word.chars();
    characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect())
        .unwrap_or_default()
}

/// The part `set_header_footer` replaces: the FIRST section's default
/// header or footer. Later sections inherit a header they do not declare,
/// so this default reaches furthest; the scope warnings say which pages it
/// still does not reach. `None` when that section declares none, and the
/// operation adds one.
pub(super) fn default_header_footer_part(
    package: &package::Package,
    document: &str,
    kind: DocxHeaderFooterKind,
) -> Result<Option<String>, String> {
    let Some(span) = parts::section_spans(document)?.into_iter().next() else {
        return Ok(None);
    };
    parts::default_reference(&document[span.start..span.end], kind)?
        .map(|relation| relationship_target(package, "word/_rels/document.xml.rels", &relation))
        .transpose()
}

/// Why `set_header_footer` and `set_header_footer_image` refuse a header or
/// footer that holds more than they write back
/// (`is_replaceable_header_footer`).
pub(super) fn rich_header_footer_refusal(kind: DocxHeaderFooterKind) -> String {
    format!(
        "this document's {0} holds more than lines of text, page numbers and counts and one leading picture (a table, a floating shape, text beside the picture or another field); replacing it would discard that — edit the {0} in Word",
        kind.name()
    )
}

/// The part a relationship of the main document points at.
pub(super) fn relationship_target(
    package: &package::Package,
    rels_name: &str,
    relation: &str,
) -> Result<String, String> {
    let rels = package.xml(rels_name)?;
    for child in wml::child_spans(rels)? {
        let xml = &rels[child.span.start..child.span.end];
        if wml::attribute_of(xml, b"Id")?.as_deref() == Some(relation) {
            let target = wml::attribute_of(xml, b"Target")?
                .ok_or("a header/footer relationship has no target")?;
            return Ok(match target.strip_prefix('/') {
                Some(absolute) => absolute.to_string(),
                None => format!("word/{target}"),
            });
        }
    }
    Err(format!("relationship {relation} is not in {rels_name}"))
}

const NUMBERING_PART: &str = "word/numbering.xml";
const NUMBERING_RELATIONSHIP: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
const NUMBERING_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";

/// Which kind of list the read model says a paragraph is in.
fn list_kind(paragraph: &DocxParagraph) -> DocxListKind {
    match (&paragraph.numbering_id, &paragraph.list_label) {
        (None, _) => DocxListKind::None,
        (Some(_), Some(label)) if label.format == "bullet" => DocxListKind::Bullet,
        (Some(_), _) => DocxListKind::Numbered,
    }
}

/// The `(numId, level)` that keeps a paragraph in its own list at `level`.
fn list_level_in_place(
    package: &package::Package,
    paragraph: &DocxParagraph,
    level: usize,
) -> Result<(usize, usize), String> {
    let Some(id) = paragraph.numbering_id.as_deref() else {
        return Err(
            "list_level needs a list: this paragraph is in none; set list to bullet or \
             numbered as well"
                .into(),
        );
    };
    let num = id
        .parse::<usize>()
        .map_err(|_| format!("this paragraph's list id {id:?} is not a number"))?;
    numbering::require_level(package, id, level)?;
    Ok((num, level))
}

/// The `(numId, level)` that puts a paragraph in a list of `kind`: the list
/// it is already in, else the list of that kind directly above or below it
/// (so consecutive items are one list and number on), else a new list. With
/// `level` the paragraph takes that level, which the list must define, and a
/// new list defines all nine; without it the paragraph takes the level of
/// the item it joins, and a new list defines one.
fn list_for(
    package: &mut package::Package,
    touched: &mut BTreeSet<String>,
    descriptor: &DocxDescriptor,
    located: &Located,
    kind: DocxListKind,
    level: Option<usize>,
) -> Result<(usize, usize), String> {
    let neighbours = [
        Some(located.part_ordinal),
        located.part_ordinal.checked_sub(1),
        Some(located.part_ordinal + 1),
    ];
    for paragraph in neighbours
        .into_iter()
        .flatten()
        .filter_map(|ordinal| paragraph_at(descriptor, &located.part, ordinal))
        .filter(|paragraph| list_kind(paragraph) == kind)
    {
        if let Some(num) = paragraph
            .numbering_id
            .as_deref()
            .and_then(|id| id.parse::<usize>().ok())
        {
            let Some(level) = level else {
                return Ok((num, paragraph.numbering_level.unwrap_or(0)));
            };
            numbering::require_level(package, &num.to_string(), level)?;
            return Ok((num, level));
        }
    }
    let existing = package.xml(NUMBERING_PART).ok().map(str::to_string);
    let levels = match level {
        Some(_) => wml::NewListLevels::Nine,
        None => wml::NewListLevels::One,
    };
    let (numbering, num) = wml::with_new_list(existing.as_deref(), kind, levels)?;
    package.set_part(NUMBERING_PART, numbering.into_bytes());
    touched.insert(NUMBERING_PART.to_string());
    if existing.is_none() {
        let rels_name = "word/_rels/document.xml.rels";
        let rels = package.xml(rels_name).ok().map(str::to_string);
        package.set_part(
            rels_name,
            wml::ensure_relationship(rels.as_deref(), NUMBERING_RELATIONSHIP, "numbering.xml")
                .into_bytes(),
        );
        let content_types = package.xml("[Content_Types].xml")?.to_string();
        package.set_part(
            "[Content_Types].xml",
            wml::ensure_content_type(&content_types, NUMBERING_PART, NUMBERING_CONTENT_TYPE)
                .into_bytes(),
        );
        touched.extend([rels_name, "[Content_Types].xml"].map(str::to_string));
    }
    Ok((num, level.unwrap_or(0)))
}

/// The style Word applies to the paragraph Enter creates after `style`
/// (`w:next`), when it names a different paragraph style that exists.
fn next_paragraph_style(package: &package::Package, style: &str) -> Option<String> {
    let styles_xml = package.xml(STYLES_PART).ok()?;
    let next = wml::next_style_id(styles_xml, style).ok()??;
    (next != style
        && wml::style_ids(styles_xml)
            .ok()?
            .iter()
            .any(|(id, kind)| *id == next && kind == "paragraph"))
    .then_some(next)
}

fn run_texts(paragraph: &DocxParagraph) -> String {
    paragraph
        .runs
        .iter()
        .map(|run| run.text.as_str())
        .collect::<String>()
}

fn change_is(run: &super::DocxRun, kind: DocxChangeKind, author: &str) -> bool {
    run.change
        .as_ref()
        .is_some_and(|change| change.kind == kind && change.author.as_deref() == Some(author))
}

fn mark_change_is(paragraph: &DocxParagraph, kind: DocxChangeKind, author: &str) -> bool {
    paragraph
        .mark_change
        .as_ref()
        .is_some_and(|change| change.kind == kind && change.author.as_deref() == Some(author))
}

/// The paragraph at `part_ordinal` of `part` in the reopened bytes, for
/// checks that read markup the model does not carry.
fn reopened_paragraph_xml(
    package: &Result<package::Package, String>,
    part: &str,
    part_ordinal: usize,
) -> Result<String, String> {
    let package = package.as_ref().map_err(|error| error.clone())?;
    let xml = package.xml(part)?;
    let span = paragraph_span(xml, part_ordinal)?;
    Ok(xml[span.start..span.end].to_string())
}

fn verify(
    steps: &[Step],
    mirrored: &BTreeSet<usize>,
    document: &DocxDocument,
    preservation: &DocxPreservationReport,
    changed: bool,
) -> (Vec<DocxOperationOutcome>, DocxVerification) {
    let reopened = document.descriptor();
    // One inflation for every check that needs the saved markup.
    let package = document.package();
    let mut outcomes = Vec::with_capacity(steps.len());
    let mut failed = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let label = format!("step {} ({})", index + 1, step.op);
        let (mut verified, anchor, mut detail) = if let Some(reason) = &step.invalidated {
            (false, None, reason.clone())
        } else {
            check(&step.expect, reopened, &package)
        };
        if verified && mirrored.contains(&index) {
            match anchor
                .as_ref()
                .and_then(|anchor| alternate_content::mirror_mismatch(reopened, anchor))
            {
                None if anchor.is_some() => {
                    detail.push_str("; the text box's legacy (VML) copy took the same edit")
                }
                mismatch => {
                    verified = false;
                    detail = mismatch.unwrap_or_else(|| {
                        "the edited text box paragraph was not found after reopening".into()
                    });
                }
            }
        }
        if !verified {
            failed.push(format!("{label}: {detail}"));
        }
        outcomes.push(DocxOperationOutcome {
            op: step.op.to_string(),
            part: step.part.clone(),
            anchor,
            tracked: step.tracked,
            warnings: step.warnings.clone(),
            verified,
            detail,
            changes: step.changes.clone(),
            replacements: match &step.expect {
                Expect::ReplaceAll { expectation } => Some(expectation.counts.clone()),
                _ => None,
            },
        });
    }
    // Byte preservation is a check like any other, and folding it in here is
    // the point: `passed` is the ONE question a host asks — "is this output a
    // deliverable?" It used to answer only "did every step's post-state check
    // pass", leaving `preservation.untouched_parts_byte_identical` as a
    // separate field each host had to remember to combine. None of the four
    // hosts did, so a save that silently re-deflated untouched parts still
    // shipped as a version and the byte-identity promise was advisory.
    // One per step, one more per mirrored legacy copy, +1 for the
    // preservation check and +1 for the no-op check folded in below.
    let checks_run = steps.len() + mirrored.len() + 2;
    if !preservation.untouched_parts_byte_identical {
        failed.push(format!(
            "package preservation: {} untouched part(s) changed bytes ({})",
            preservation.mismatched_parts.len(),
            preservation.mismatched_parts.join(", ")
        ));
    }
    // A transaction that patched nothing is not a deliverable: hosts must
    // not write a version for it, and `passed` is the one boolean they read.
    if !changed {
        failed.push("transaction changed nothing: the patch set is empty".to_string());
    }
    let verification = DocxVerification {
        reopened: true,
        structure: reopened.structure.clone(),
        checks_run,
        passed: failed.is_empty(),
        checks_failed: failed,
    };
    (outcomes, verification)
}

fn check(
    expect: &Expect,
    reopened: &DocxDescriptor,
    package: &Result<package::Package, String>,
) -> (bool, Option<DocxAnchor>, String) {
    match expect {
        Expect::TableEdit { part, expectation } => {
            table_edit::check(expectation, reopened, package, part)
        }
        Expect::ImageEdit { part, expectation } => {
            image_edit::check(expectation, reopened, package, part)
        }
        Expect::ReplaceAll { expectation } => replace_all::check(expectation, reopened),
        Expect::Break { expectation } => breaks::check(expectation, reopened, package),
        Expect::Field { expectation } => fields::check(expectation, reopened, package),
        Expect::Span { expectation } => text_span::check(expectation, reopened, package),
        Expect::FormattedText { expectation } => formatted_text::check(expectation, reopened),
        Expect::Table {
            part,
            part_ordinal,
            table,
            markup,
        } => {
            let paragraph = paragraph_at(reopened, part, *part_ordinal);
            let found = paragraph
                .and_then(|paragraph| paragraph.table_ordinal)
                .and_then(|ordinal| reopened.tables.get(ordinal));
            let values_match = found.is_some_and(|found| {
                found.part == *part
                    && found
                        .rows
                        .iter()
                        .map(|row| {
                            row.cells
                                .iter()
                                .map(|cell| cell.text.clone())
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>()
                        == table.rows
            });
            // Verify the authored markup independently of the semantic
            // reader, which does not yet expose header repetition/widths.
            let markup_match = (|| -> Result<bool, String> {
                let package = package.as_ref().map_err(Clone::clone)?;
                let xml = package.xml(part)?;
                let paragraph = paragraph_span(xml, *part_ordinal)?;
                let body = wml::child_spans(xml)?
                    .into_iter()
                    .find(|child| child.name == "body")
                    .ok_or("the main document has no body")?;
                let body_xml = &xml[body.span.start..body.span.end];
                let found = wml::child_spans(body_xml)?
                    .into_iter()
                    .find(|child| {
                        child.name == "tbl"
                            && body.span.start + child.span.start <= paragraph.start
                            && body.span.start + child.span.end >= paragraph.end
                    })
                    .ok_or("the inserted table is missing")?;
                Ok(body_xml[found.span.start..found.span.end] == *markup)
            })()
            .unwrap_or(false);
            (
                values_match && markup_match,
                paragraph.map(|p| p.anchor.clone()),
                format!(
                    "native table: {} rows × {} columns; cells {}, header/width markup {}{}",
                    table.rows.len(),
                    table.rows[0].len(),
                    if values_match {
                        "verified"
                    } else {
                        "mismatched"
                    },
                    if markup_match {
                        "verified"
                    } else {
                        "mismatched"
                    },
                    if values_match && markup_match {
                        ""
                    } else {
                        "; inserted table text and markup must remain unchanged through this transaction; apply cell edits or comments in a subsequent transaction"
                    }
                ),
            )
        }
        Expect::ParagraphText {
            part,
            part_ordinal,
            text,
            tracked_by,
            mark_inserted,
        } => match (paragraph_at(reopened, part, *part_ordinal), tracked_by) {
            (Some(paragraph), Some(author)) => {
                let inserted = paragraph
                    .runs
                    .iter()
                    .filter(|run| change_is(run, DocxChangeKind::Inserted, author))
                    .map(|run| run.text.as_str())
                    .collect::<String>();
                let mark_ok =
                    !*mark_inserted || mark_change_is(paragraph, DocxChangeKind::Inserted, author);
                (
                    inserted == *text && mark_ok,
                    Some(paragraph.anchor.clone()),
                    format!(
                        "inserted run reads {inserted:?} by {author}{}",
                        match (mark_inserted, mark_ok) {
                            (false, _) => "",
                            (true, true) => "; mark inserted",
                            (true, false) => "; mark NOT inserted",
                        }
                    ),
                )
            }
            (Some(paragraph), None) => (
                paragraph.text == *text,
                Some(paragraph.anchor.clone()),
                format!("paragraph reads {:?}", paragraph.text),
            ),
            (None, _) => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::RunRangeText {
            part,
            part_ordinal,
            run_start,
            text,
            full_text,
            replacement_recorded,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let concat = run_texts(paragraph);
                let run_end = run_start + usize::from(*replacement_recorded);
                let replacement_ok = !*replacement_recorded
                    || paragraph
                        .runs
                        .get(*run_start)
                        .is_some_and(|run| run.text == *text && run.change.is_none());
                (
                    concat == *full_text && replacement_ok,
                    Some(DocxAnchor {
                        run_start: Some(*run_start),
                        run_end: Some(run_end),
                        ..paragraph.anchor.clone()
                    }),
                    format!("runs read {concat:?}"),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::RunRangeTracked {
            part,
            part_ordinal,
            run_start,
            author,
            deleted,
            inserted,
            full_text,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let concat = run_texts(paragraph);
                let runs = &paragraph.runs;
                let deleted_ok = deleted.iter().enumerate().all(|(offset, text)| {
                    runs.get(run_start + offset).is_some_and(|run| {
                        run.text == *text && change_is(run, DocxChangeKind::Deleted, author)
                    })
                });
                let inserted_ok = inserted.as_ref().is_none_or(|text| {
                    runs.get(run_start + deleted.len()).is_some_and(|run| {
                        run.text == *text && change_is(run, DocxChangeKind::Inserted, author)
                    })
                });
                let run_end = run_start + deleted.len() + usize::from(inserted.is_some());
                (
                    concat == *full_text && deleted_ok && inserted_ok,
                    Some(DocxAnchor {
                        run_start: Some(*run_start),
                        run_end: Some(run_end),
                        ..paragraph.anchor.clone()
                    }),
                    format!(
                        "runs read {concat:?}; deletions {}, insertion {}",
                        if deleted_ok {
                            "attributed"
                        } else {
                            "not attributed"
                        },
                        if inserted_ok {
                            "attributed"
                        } else {
                            "not attributed"
                        }
                    ),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::Image {
            part,
            part_ordinal,
            content_hash,
            media_part,
            relation,
            tracked,
        } => {
            let stored = reopened
                .images
                .iter()
                .any(|image| image.part == *media_part && image.content_hash == *content_hash);
            let paragraph = paragraph_at(reopened, part, *part_ordinal);
            let xml = reopened_paragraph_xml(package, part, *part_ordinal);
            let embedded = xml
                .as_ref()
                .is_ok_and(|xml| xml.contains(&format!(r#"r:embed="{relation}""#)));
            let attribution = match (tracked, &xml, paragraph) {
                (None, _, _) => Ok(String::new()),
                (Some(tracked), Ok(xml), Some(paragraph)) => {
                    let failures = tracked.failures(xml, paragraph);
                    if failures.is_empty() {
                        Ok(format!("; {}", tracked.detail()))
                    } else {
                        Err(format!("; {}", failures.join("; ")))
                    }
                }
                (Some(_), _, _) => Err("; its tracked change could not be read".into()),
            };
            (
                stored && embedded && attribution.is_ok(),
                paragraph.map(|paragraph| paragraph.anchor.clone()),
                format!(
                    "image {content_hash} {} as {media_part}; paragraph {}{}",
                    if stored { "stored" } else { "NOT stored" },
                    if embedded {
                        "embeds it"
                    } else {
                        "does not embed it"
                    },
                    attribution.unwrap_or_else(|failure| failure)
                ),
            )
        }
        Expect::Hyperlink {
            part,
            part_ordinal,
            run_start,
            run_end,
            url,
            full_text,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let concat = run_texts(paragraph);
                let runs = paragraph.runs.get(*run_start..*run_end).unwrap_or_default();
                let linked = !runs.is_empty()
                    && runs
                        .iter()
                        .all(|run| run.hyperlink.as_deref() == Some(url.as_str()));
                (
                    concat == *full_text && linked,
                    Some(DocxAnchor {
                        run_start: Some(*run_start),
                        run_end: Some(*run_end),
                        ..paragraph.anchor.clone()
                    }),
                    format!(
                        "runs read {concat:?}; selection {}",
                        if linked {
                            "links to the address"
                        } else {
                            "does not link to the address"
                        }
                    ),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::Note {
            part,
            part_ordinal,
            kind,
            text,
            full_text,
            author,
        } => {
            let paragraph = paragraph_at(reopened, part, *part_ordinal);
            let concat = paragraph.map(run_texts).unwrap_or_default();
            // Every note this paragraph references, read through its id,
            // with how a tracked one breaks Word's shape.
            let linked = reopened_paragraph_xml(package, part, *part_ordinal).and_then(|xml| {
                let notes =
                    package
                        .as_ref()
                        .map_err(|error| error.clone())
                        .and_then(|package| {
                            package
                                .xml(kind.part())
                                .map(str::to_string)
                                .map_err(|error| error.to_string())
                        })?;
                let spans = wml::note_spans(&notes)?;
                let marker = format!("<w:{}Reference ", kind.element());
                let mut read = Vec::new();
                for (index, _) in xml.match_indices(&marker) {
                    let Some(id) = wml::attribute_of(&xml[index..], b"id")? else {
                        continue;
                    };
                    if let Some((_, span)) = spans.iter().find(|(note, _)| *note == id) {
                        let note = &notes[span.start..span.end];
                        let failures = match author {
                            Some(author) => {
                                tracked_objects::note_failures(&xml, index, note, author)?
                            }
                            None => Vec::new(),
                        };
                        read.push((run_texts_from_xml(note)?.concat(), failures));
                    }
                }
                Ok(read)
            });
            // Of the notes reading the text, the one attributed as promised:
            // an earlier untracked note with the same text ("Ibid.") in
            // this paragraph is not the one the step added.
            let found = linked.as_ref().ok().and_then(|read| {
                read.iter()
                    .filter(|(note, _)| note.trim() == text.trim())
                    .map(|(_, failures)| failures)
                    .min_by_key(|failures| failures.len())
            });
            let texts = linked.as_ref().map(|read| {
                read.iter()
                    .map(|(note, _)| note.clone())
                    .collect::<Vec<_>>()
            });
            let attribution = match (author, found) {
                (Some(author), Some(failures)) if failures.is_empty() => {
                    format!("; reference and note inserted by {author}")
                }
                (Some(_), Some(failures)) => format!("; {}", failures.join("; ")),
                _ => String::new(),
            };
            (
                paragraph.is_some()
                    && concat == *full_text
                    && found.is_some_and(|failures| failures.is_empty()),
                paragraph.map(|paragraph| paragraph.anchor.clone()),
                format!(
                    "paragraph reads {concat:?}; the notes it references read \
                     {texts:?}{attribution}"
                ),
            )
        }
        Expect::HeaderFooter { expectation } => {
            header_footer::check(expectation, reopened, package)
        }
        Expect::HeaderFooterOptions { expectation } => {
            header_footer::check_options(expectation, reopened, package)
        }
        Expect::PageSetup { sections } => {
            let read = package
                .as_ref()
                .map_err(|error| error.clone())
                .and_then(|package| {
                    let xml = package.xml(MAIN_PART)?;
                    parts::section_spans(xml)?
                        .into_iter()
                        .map(|span| parts::page_geometry(&xml[span.start..span.end]))
                        .collect::<Result<Vec<_>, _>>()
                });
            (
                read.as_ref().is_ok_and(|read| read == sections),
                None,
                format!("sections declare {read:?}"),
            )
        }
        Expect::RunFormat {
            part,
            part_ordinal,
            run_start,
            run_end,
            format,
            full_text,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let concat = run_texts(paragraph);
                let runs = paragraph.runs.get(*run_start..*run_end).unwrap_or_default();
                let formatted = format.carried_by(runs);
                (
                    concat == *full_text && formatted,
                    Some(DocxAnchor {
                        run_start: Some(*run_start),
                        run_end: Some(*run_end),
                        ..paragraph.anchor.clone()
                    }),
                    format!(
                        "runs read {concat:?}; formatting {}",
                        if formatted {
                            "as requested"
                        } else {
                            "not as requested"
                        }
                    ),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::ParagraphFormat {
            part,
            part_ordinal,
            format,
            full_text,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let concat = run_texts(paragraph);
                let style_ok = format
                    .style
                    .as_ref()
                    .is_none_or(|style| paragraph.style_id.as_ref() == Some(style));
                let alignment_ok = format
                    .alignment
                    .is_none_or(|alignment| paragraph.alignment == Some(alignment));
                let list_ok = format.list.is_none_or(|kind| list_kind(paragraph) == kind)
                    && format.list_level.is_none_or(|level| {
                        paragraph.numbering_id.is_some()
                            && paragraph.numbering_level == Some(usize::from(level))
                    });
                let layout_ok = format.layout_carried_by(&paragraph.layout);
                (
                    concat == *full_text && style_ok && alignment_ok && list_ok && layout_ok,
                    Some(paragraph.anchor.clone()),
                    format!(
                        "style {:?}, alignment {:?}, list {:?} at level {:?}, layout {:?}",
                        paragraph.style_id,
                        paragraph.alignment,
                        list_kind(paragraph),
                        paragraph.numbering_level,
                        paragraph.layout
                    ),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::Split {
            part,
            part_ordinal,
            first_text,
            second_text,
            tracked_by,
        } => {
            let first = paragraph_at(reopened, part, *part_ordinal);
            let second = paragraph_at(reopened, part, *part_ordinal + 1);
            match (first, second) {
                (Some(first), Some(second)) => {
                    let (read_first, read_second) = (run_texts(first), run_texts(second));
                    let mark_ok = tracked_by.as_ref().is_none_or(|author| {
                        mark_change_is(first, DocxChangeKind::Inserted, author)
                    });
                    (
                        read_first == *first_text && read_second == *second_text && mark_ok,
                        Some(second.anchor.clone()),
                        format!(
                            "paragraphs read {read_first:?} then {read_second:?}; new mark {}",
                            if mark_ok {
                                "as expected"
                            } else {
                                "not attributed"
                            }
                        ),
                    )
                }
                _ => (
                    false,
                    None,
                    "a split paragraph is missing after save".to_string(),
                ),
            }
        }
        Expect::Joined {
            part,
            part_ordinal,
            text,
            expected_count,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let concat = run_texts(paragraph);
                let count = paragraph_count(reopened, part);
                (
                    concat == *text && count == *expected_count,
                    Some(paragraph.anchor.clone()),
                    format!("runs read {concat:?}; {part} has {count} paragraphs, expected {expected_count}"),
                )
            }
            None => (
                false,
                None,
                "the joined paragraph is missing after save".to_string(),
            ),
        },
        Expect::MarkDeleted {
            part,
            part_ordinal,
            author,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let ok = mark_change_is(paragraph, DocxChangeKind::Deleted, author);
                (
                    ok,
                    Some(paragraph.anchor.clone()),
                    format!(
                        "paragraph mark {}",
                        if ok {
                            "is a deletion by the author"
                        } else {
                            "is not an attributed deletion"
                        }
                    ),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::ParagraphGone {
            part,
            expected_count,
            notes_removed,
        } => {
            let count = paragraph_count(reopened, part);
            let mut detail = format!("{part} has {count} paragraphs, expected {expected_count}");
            let mut notes_ok = true;
            for (notes_part, id) in notes_removed {
                let present = package
                    .as_ref()
                    .map_err(|error| error.clone())
                    .and_then(|package| {
                        package
                            .xml(notes_part)
                            .map(str::to_string)
                            .map_err(|error| error.to_string())
                    })
                    .and_then(|xml| wml::note_spans(&xml))
                    .map(|notes| notes.iter().any(|(note_id, _)| note_id == id));
                match present {
                    Ok(false) => detail.push_str(&format!("; note {id} removed from {notes_part}")),
                    Ok(true) => {
                        notes_ok = false;
                        detail.push_str(&format!("; note {id} still in {notes_part}"));
                    }
                    Err(error) => {
                        notes_ok = false;
                        detail.push_str(&format!("; {notes_part} unreadable: {error}"));
                    }
                }
            }
            (count == *expected_count && notes_ok, None, detail)
        }
        Expect::ParagraphDeletedTracked {
            part,
            part_ordinal,
            author,
        } => match paragraph_at(reopened, part, *part_ordinal) {
            Some(paragraph) => {
                let mark_ok = mark_change_is(paragraph, DocxChangeKind::Deleted, author);
                let text_runs = paragraph.runs.iter().filter(|run| !run.text.is_empty());
                let (deleted, kept) = text_runs.fold((0, 0), |(deleted, kept), run| {
                    if change_is(run, DocxChangeKind::Deleted, author) {
                        (deleted + 1, kept)
                    } else {
                        (deleted, kept + 1)
                    }
                });
                (
                    mark_ok && kept == 0,
                    Some(paragraph.anchor.clone()),
                    format!(
                        "mark {} by {author}; {deleted} text run(s) marked deleted, {kept} not",
                        if mark_ok { "deleted" } else { "NOT deleted" }
                    ),
                )
            }
            None => (false, None, "paragraph is missing after save".to_string()),
        },
        Expect::Comment {
            part,
            part_ordinal,
            id,
            text,
            run_range,
            selected_text,
            full_text,
        } => {
            let comment = reopened.comments.iter().find(|comment| comment.id == *id);
            let paragraph = paragraph_at(reopened, part, *part_ordinal);
            let anchored = paragraph.is_some_and(|paragraph| paragraph.comment_ids.contains(id));
            let (range_ok, range_detail) = match run_range {
                None => (true, String::new()),
                Some(range) => match reopened_paragraph_xml(package, part, *part_ordinal)
                    .and_then(|xml| wml::comment_range(&xml, id))
                {
                    Ok(found) => (
                        found == Some(*range),
                        format!(", markers wrap {found:?} (expected {range:?})"),
                    ),
                    Err(error) => (false, format!(", markers unreadable: {error}")),
                },
            };
            (
                comment.is_some_and(|comment| comment.text == *text)
                    && anchored
                    && range_ok
                    && full_text.as_ref().is_none_or(|expected| {
                        paragraph.is_some_and(|p| run_texts(p) == *expected)
                    })
                    && selected_text.as_ref().is_none_or(|expected| {
                        paragraph.is_some_and(|p| {
                            run_range.is_some_and(|(start, end)| {
                                p.runs.get(start..end).is_some_and(|runs| {
                                    runs.iter().map(|run| run.text.as_str()).collect::<String>()
                                        == *expected
                                })
                            })
                        })
                    }),
                paragraph.map(|paragraph| DocxAnchor {
                    run_start: run_range.map(|(start, _)| start),
                    run_end: run_range.map(|(_, end)| end),
                    ..paragraph.anchor.clone()
                }),
                format!(
                    "comment {id} {}, paragraph {}{range_detail}",
                    if comment.is_some() {
                        "saved"
                    } else {
                        "missing"
                    },
                    if anchored { "anchored" } else { "not anchored" }
                ),
            )
        }
        Expect::CommentDeleted { id } => {
            let result = package
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|package| super::comments::verify_deleted(package, id));
            match result {
                Ok(()) => (
                    true,
                    None,
                    format!("comment {id} and all linked marks removed"),
                ),
                Err(error) => (false, None, error),
            }
        }
        Expect::CommentReply { id, parent, text } => {
            let result = package
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|package| super::comments::verify_reply(package, id, parent, text));
            match result {
                Ok(()) => (true, None, format!("reply {id} saved in thread {parent}")),
                Err(error) => (false, None, error),
            }
        }
        Expect::CommentResolved { id, resolved } => {
            let result = package
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|package| super::comments::verify_resolved(package, id, *resolved));
            match result {
                Ok(()) => (true, None, format!("comment {id} resolved={resolved}")),
                Err(error) => (false, None, error),
            }
        }
        Expect::PartParses { part } => (true, None, format!("{part} reopened")),
        Expect::Resolved {
            by_author,
            parts,
            whole_document,
            notes_removed,
        } => check_resolved(
            reopened,
            package,
            by_author.as_deref(),
            parts,
            *whole_document,
            notes_removed,
        ),
    }
}

/// A change the selector addressed and a later step did not add.
fn addressed(change: &DocxChange, by_author: Option<&str>, tolerated: Option<&str>) -> bool {
    let author = change.author.as_deref().filter(|author| !author.is_empty());
    by_author.is_none_or(|filter| author == Some(filter))
        && (tolerated.is_none() || author != tolerated)
}

/// Run texts of a part the read model does not carry (comments.xml),
/// walked the way the reader would.
pub(super) fn run_texts_from_xml(xml: &str) -> Result<Vec<String>, String> {
    wml::paragraph_spans(xml)?
        .iter()
        .map(|span| {
            Ok(wml::run_spans(&xml[span.start..span.end])?
                .into_iter()
                .filter(|run| run.recorded)
                .map(|run| run.text)
                .collect())
        })
        .collect()
}

/// Test seam: run the real `Resolved` text check against a document with
/// a caller-supplied expectation, so a test can prove the check fails when
/// the expectation is wrong — the property that makes it worth computing.
/// Test seam: the verification verdict this module would reach for a given
/// preservation report. Lets a test prove the preservation gate BITES without
/// needing a save path that actually corrupts a package — every real path
/// preserves bytes, which is why the gate went unnoticed as advisory.
#[cfg(test)]
pub(super) fn verdict_for_preservation(
    document: &DocxDocument,
    preservation: &DocxPreservationReport,
) -> DocxVerification {
    // Preservation is tested in isolation here; the transaction behind the
    // verdict is assumed to have changed something.
    verify(&[], &BTreeSet::new(), document, preservation, true).1
}

/// Test seam for the legacy-copy check: the verdict for one mirrored
/// `set_paragraph_text` step whose own check passes (the paragraph at
/// `part_ordinal` reads `text`), so a test can prove the check on the
/// reopened twin alone decides it.
#[cfg(test)]
pub(super) fn verdict_for_mirrored_step(
    document: &DocxDocument,
    part: &str,
    part_ordinal: usize,
    text: &str,
    preservation: &DocxPreservationReport,
) -> (DocxOperationOutcome, DocxVerification) {
    let step = Step {
        op: "set_paragraph_text",
        part: part.to_string(),
        tracked: false,
        warnings: Vec::new(),
        expect: Expect::ParagraphText {
            part: part.to_string(),
            part_ordinal,
            text: text.to_string(),
            tracked_by: None,
            mark_inserted: false,
        },
        shifts: Vec::new(),
        invalidated: None,
        changes: None,
        rewrites: Vec::new(),
        actor: None,
    };
    let (mut outcomes, verification) =
        verify(&[step], &BTreeSet::from([0]), document, preservation, true);
    (outcomes.remove(0), verification)
}

/// Test seam for the no-op gate: the verdict for a transaction whose patch
/// set came back empty.
#[cfg(test)]
pub(super) fn verdict_for_noop(
    document: &DocxDocument,
    preservation: &DocxPreservationReport,
) -> DocxVerification {
    verify(&[], &BTreeSet::new(), document, preservation, false).1
}

#[cfg(test)]
pub(super) fn verify_resolved_texts(
    document: &DocxDocument,
    part: &str,
    expected: Vec<Option<String>>,
) -> (bool, String) {
    let package = document.package();
    let (passed, _, detail) = check_resolved(
        document.descriptor(),
        &package,
        None,
        &[ResolvedPart {
            part: part.to_string(),
            expected,
            scope_ordinal: None,
            tolerated_author: None,
            exact: None,
        }],
        false,
        &[],
    );
    (passed, detail)
}

fn check_resolved(
    reopened: &DocxDescriptor,
    package: &Result<package::Package, String>,
    by_author: Option<&str>,
    parts: &[ResolvedPart],
    whole_document: bool,
    notes_removed: &[(String, String)],
) -> (bool, Option<DocxAnchor>, String) {
    let mut problems = Vec::new();
    let mut compared = 0usize;
    let mut anchor = None;
    let mut tolerated_anywhere = false;
    for entry in parts {
        let part = entry.part.as_str();
        let tolerated = entry.tolerated_author.as_deref();
        tolerated_anywhere |= tolerated.is_some();
        let xml = package
            .as_ref()
            .map_err(|error| error.clone())
            .and_then(|package| {
                package
                    .xml(part)
                    .map(str::to_string)
                    .map_err(|error| error.to_string())
            });
        let paragraphs: Vec<&DocxParagraph> = reopened
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.anchor.part == part)
            .collect();
        let actual: Result<Vec<String>, String> = if part == COMMENTS_PART {
            xml.as_deref()
                .map_err(|error| error.clone())
                .and_then(run_texts_from_xml)
        } else {
            Ok(paragraphs
                .iter()
                .map(|paragraph| run_texts(paragraph))
                .collect())
        };
        match actual {
            Err(error) => problems.push(format!("{part} unreadable: {error}")),
            Ok(actual) if actual.len() != entry.expected.len() => problems.push(format!(
                "{part} has {} paragraphs, expected {}",
                actual.len(),
                entry.expected.len()
            )),
            Ok(actual) => {
                for (ordinal, (expected, text)) in entry.expected.iter().zip(&actual).enumerate() {
                    let Some(expected) = expected else {
                        continue;
                    };
                    compared += 1;
                    if expected != text {
                        problems.push(format!(
                            "{part} paragraph {ordinal} reads {text:?}, expected {expected:?}"
                        ));
                    }
                }
            }
        }
        match xml
            .as_deref()
            .map_err(|error| error.clone())
            .and_then(revisions::revision_index)
        {
            Err(error) => problems.push(format!("{part} unreadable: {error}")),
            Ok(index) => {
                if let Some(expectation) = &entry.exact {
                    if let Err(error) = revisions::verify_exact(
                        &index,
                        expectation,
                        xml.as_ref().expect("index parsed XML"),
                    ) {
                        problems.push(format!("{part}: {error}"));
                    }
                    continue;
                }
                for orphan in &index.orphans {
                    problems.push(format!(
                        "{part}: w:delText at {} is outside any deletion",
                        index.paths.of(orphan.node)
                    ));
                }
                if whole_document && by_author.is_none() && tolerated.is_none() && !index.is_empty()
                {
                    problems.push(format!(
                        "{part}: {} revision element(s) remain",
                        index.revisions.len()
                    ));
                }
                let left = index
                    .revisions
                    .iter()
                    .filter(|revision| {
                        entry
                            .scope_ordinal
                            .is_none_or(|scope| revision.paragraph_ordinal == Some(scope))
                    })
                    .filter(|revision| {
                        by_author.is_none_or(|filter| revision.author.as_deref() == Some(filter))
                            && (tolerated.is_none() || revision.author.as_deref() != tolerated)
                    })
                    .count();
                if left > 0 {
                    problems.push(format!("{part}: {left} addressed revision(s) remain"));
                }
            }
        }
        for (ordinal, paragraph) in paragraphs.iter().enumerate() {
            if entry.scope_ordinal.is_some_and(|scope| scope != ordinal) {
                continue;
            }
            if entry.scope_ordinal == Some(ordinal) {
                anchor = Some(paragraph.anchor.clone());
            }
            let carried = paragraph
                .runs
                .iter()
                .filter_map(|run| run.change.as_ref())
                .chain(paragraph.mark_change.iter())
                .filter(|change| addressed(change, by_author, tolerated))
                .count();
            if carried > 0 {
                problems.push(format!(
                    "{part} paragraph {ordinal} still carries {carried} addressed change(s)"
                ));
            }
        }
    }
    if whole_document
        && by_author.is_none()
        && !tolerated_anywhere
        && reopened.structure.tracked_change_count != 0
    {
        problems.push(format!(
            "the reopened document counts {} tracked change(s)",
            reopened.structure.tracked_change_count
        ));
    }
    for (notes_part, id) in notes_removed {
        let present = package
            .as_ref()
            .map_err(|error| error.clone())
            .and_then(|package| {
                package
                    .xml(notes_part)
                    .map(str::to_string)
                    .map_err(|error| error.to_string())
            })
            .and_then(|xml| wml::note_spans(&xml))
            .map(|notes| notes.iter().any(|(note_id, _)| note_id == id));
        match present {
            Ok(false) => {}
            Ok(true) => problems.push(format!("note {id} still in {notes_part}")),
            Err(error) => problems.push(format!("{notes_part} unreadable: {error}")),
        }
    }
    let detail = if problems.is_empty() {
        format!(
            "{compared} paragraph(s) across {} part(s) read as planned; no addressed revision \
             remains",
            parts.len()
        )
    } else {
        problems.join("; ")
    };
    (problems.is_empty(), anchor, detail)
}
