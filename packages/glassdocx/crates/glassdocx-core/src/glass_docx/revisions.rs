//! Accept and reject of existing tracked changes, as three pure functions
//! over one part's XML.
//!
//! [`revision_index`] lists every revision element with the facts a decision
//! needs: where it sits, who made it, what dropping it would take with it.
//! [`plan`] turns that index, a verb and a selector into one action per
//! element and collects EVERY refusal before anything is touched, so a
//! transaction never leaves a part half-resolved. [`resolve`] runs the plan
//! in one streaming pass: a frame per open element, rules applied as the
//! element CLOSES so nested revisions resolve inner-first, and every byte
//! outside a rewritten element copied from its source slice rather than
//! re-serialised.
//!
//! WordprocessingML records a change in eight shapes — run container,
//! paragraph mark, row mark, cell mark, property change, move range,
//! numbering change, and the `w:delText` that a rejected deletion turns back
//! into `w:t` — and each has its own rule here, named by the element it
//! touches. A revision in a context the schema does not give it is refused
//! with its path: never resolved by guesswork, never silently kept.

use std::collections::{BTreeMap, BTreeSet};

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::wml::{self, local_name};
use super::DocxRevision;

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocxReviewVerb {
    Accept,
    Reject,
}

impl DocxReviewVerb {
    pub(crate) fn op_name(self) -> &'static str {
        match self {
            Self::Accept => "accept_changes",
            Self::Reject => "reject_changes",
        }
    }
}

/// What a revision element records, keyed the way `changes.resolved`
/// reports it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocxRevisionKind {
    RunInsertion,
    RunDeletion,
    MoveSource,
    MoveDestination,
    ParagraphMarkInsertion,
    ParagraphMarkDeletion,
    ParagraphMarkMoveSource,
    ParagraphMarkMoveDestination,
    RowInsertion,
    RowDeletion,
    CellInsertion,
    CellMerge,
    CellDeletion,
    RunPropertyChange,
    ParagraphPropertyChange,
    SectionPropertyChange,
    TablePropertyChange,
    RowPropertyChange,
    CellPropertyChange,
    TableGridChange,
    NumberingChange,
}

pub(crate) type RevisionKind = DocxRevisionKind;

/// One physical revision element, valid only in its identity's source
/// revision. The offset disambiguates absent or repeated Word ids.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocxRevisionKey {
    pub start: usize,
    pub id: Option<String>,
    pub kind: DocxRevisionKind,
}

/// One logical change. Moves explicitly enumerate their complete source,
/// destination, paragraph marks, and range markers; callers never infer a
/// move's members from an author or a paragraph.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocxChangeIdentity {
    pub revision: DocxRevision,
    pub part: String,
    pub members: Vec<DocxRevisionKey>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocxTrackedChange {
    pub identity: DocxChangeIdentity,
    pub author: Option<String>,
    pub authors: Vec<String>,
    pub date: Option<String>,
    /// A single paragraph when every member belongs to it.
    pub paragraph_ordinal: Option<usize>,
    pub paragraph_ordinals: Vec<usize>,
    pub description: String,
}

impl RevisionKind {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::RunInsertion => "run_insertion",
            Self::RunDeletion => "run_deletion",
            Self::MoveSource => "move_source",
            Self::MoveDestination => "move_destination",
            Self::ParagraphMarkInsertion => "paragraph_mark_insertion",
            Self::ParagraphMarkDeletion => "paragraph_mark_deletion",
            Self::ParagraphMarkMoveSource => "paragraph_mark_move_source",
            Self::ParagraphMarkMoveDestination => "paragraph_mark_move_destination",
            Self::RowInsertion => "row_insertion",
            Self::RowDeletion => "row_deletion",
            Self::CellInsertion => "cell_insertion",
            Self::CellMerge => "cell_merge",
            Self::CellDeletion => "cell_deletion",
            Self::RunPropertyChange => "run_property_change",
            Self::ParagraphPropertyChange => "paragraph_property_change",
            Self::SectionPropertyChange => "section_property_change",
            Self::TablePropertyChange => "table_property_change",
            Self::RowPropertyChange => "row_property_change",
            Self::CellPropertyChange => "cell_property_change",
            Self::TableGridChange => "table_grid_change",
            Self::NumberingChange => "numbering_change",
        }
    }

    fn is_property_change(self) -> bool {
        matches!(
            self,
            Self::RunPropertyChange
                | Self::ParagraphPropertyChange
                | Self::SectionPropertyChange
                | Self::TablePropertyChange
                | Self::RowPropertyChange
                | Self::CellPropertyChange
                | Self::TableGridChange
        )
    }
}

/// Where the element sits, which decides the rule that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Context {
    RunContainer,
    ParagraphMark,
    Row,
    Cell,
    PropertyChange,
    /// `moveFromRangeStart` and kin: they pair a move, they are not a
    /// change of their own and the reader does not count them.
    MoveMarker,
    /// The schema gives this element no meaning here; refused by path.
    Unexpected,
}

/// What dropping an element's content would take with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DroppedContent {
    /// Its references: a range of [`RevisionIndex::references`]. Nested
    /// containers share the one list, so a part nesting thousands of
    /// them costs a range each, not a copy of everything beneath.
    pub references: std::ops::Range<usize>,
    pub field_unbalanced: bool,
}

/// A comment or note reference inside a revision container or a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContentReference {
    Comment(String),
    Note(&'static str, String),
}

/// One revision element and the facts a plan decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RevisionRef {
    pub kind: RevisionKind,
    pub context: Context,
    /// Local element name (`ins`, `moveFromRangeStart`, `rPrChange`, …).
    pub element: String,
    /// `w:author`, unescaped; `None` when absent or empty.
    pub author: Option<String>,
    pub date: Option<String>,
    pub id: Option<String>,
    /// Byte offset of the start tag in the part: the element's identity.
    pub start: usize,
    /// End of this XML element, before a row's drop extent is enlarged.
    pub element_end: usize,
    /// Byte offset past what dropping this revision drops: the element
    /// itself, or the whole row for a row mark.
    pub extent: usize,
    /// The element's node in the index's [`Paths`]; the qualified path is
    /// built only when a refusal or warning names it.
    pub node: usize,
    pub paragraph_start: Option<usize>,
    /// The enclosing paragraph's ordinal within the part, as the reader
    /// numbers it; `None` inside a paragraph the reader does not record.
    pub paragraph_ordinal: Option<usize>,
    pub table_start: Option<usize>,
    /// The `w:name` of the move range this element belongs to.
    pub move_name: Option<String>,
    pub in_math: bool,
    pub content: DroppedContent,
    /// Marks: the paragraph's `w:pPr` carries a `w:sectPr`.
    pub in_section_paragraph: bool,
    /// Marks: a `w:p` sibling follows in the same parent (a merge target).
    pub next_is_paragraph: bool,
    /// Property changes: the original snapshot itself holds revisions.
    pub original_has_revisions: bool,
    /// Rows: the reader ordinals of the paragraphs inside, half-open.
    pub row_paragraphs: Option<(usize, usize)>,
}

impl RevisionRef {
    /// Whether the reader counts this element in `tracked_change_count`.
    pub(crate) fn counted(&self) -> bool {
        self.context != Context::MoveMarker
    }

    fn describe(&self, paths: &Paths) -> String {
        let author = self
            .author
            .as_deref()
            .map(|author| format!(" by {author}"))
            .unwrap_or_default();
        let stamp = match (self.id.as_deref(), self.date.as_deref()) {
            (Some(id), Some(date)) => format!(" (id {id}, {date})"),
            (Some(id), None) => format!(" (id {id})"),
            (None, Some(date)) => format!(" ({date})"),
            (None, None) => String::new(),
        };
        format!(
            "w:{}{author}{stamp} at {}",
            self.element,
            paths.of(self.node)
        )
    }
}

/// Every element of the walked part as a parent-pointer tree, so a path is
/// O(depth) to build on demand instead of O(depth) memory per revision —
/// a document nesting thousands of containers around thousands of
/// revisions would otherwise hold gigabytes of ancestor strings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Paths(Vec<(Option<usize>, String)>);

impl Paths {
    fn push(&mut self, parent: Option<usize>, qname: String) -> usize {
        self.0.push((parent, qname));
        self.0.len() - 1
    }

    /// Qualified ancestor names down to the node, `w:document/w:body/…`.
    pub(crate) fn of(&self, node: usize) -> String {
        let mut names = Vec::new();
        let mut next = Some(node);
        while let Some(current) = next {
            let (parent, qname) = &self.0[current];
            names.push(qname.as_str());
            next = *parent;
        }
        names.reverse();
        names.join("/")
    }
}

/// A `w:delText`/`w:delInstrText` with no `w:del`/`w:moveFrom` ancestor:
/// deleted text the document no longer attributes to a deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Orphan {
    pub start: usize,
    pub node: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RevisionIndex {
    pub revisions: Vec<RevisionRef>,
    pub orphans: Vec<Orphan>,
    pub paths: Paths,
    /// Every reference inside a container or row, in document order.
    pub references: Vec<ContentReference>,
}

impl RevisionIndex {
    pub(crate) fn is_empty(&self) -> bool {
        self.revisions.is_empty() && self.orphans.is_empty()
    }

    /// The count the reader's `tracked_change_count` must agree with; the
    /// conformance lock reads both, and a receipt reports it as what
    /// remains after a review.
    pub(crate) fn counted(&self) -> usize {
        self.revisions.iter().filter(|r| r.counted()).count()
    }

    fn references(&self, content: &DroppedContent) -> &[ContentReference] {
        &self.references[content.references.clone()]
    }

    /// The notes dropping `content` would orphan, in document order.
    fn notes<'a>(
        &'a self,
        content: &DroppedContent,
    ) -> impl Iterator<Item = (&'static str, String)> + 'a {
        self.references(content)
            .iter()
            .filter_map(|reference| match reference {
                ContentReference::Note(kind, id) => Some((*kind, id.clone())),
                ContentReference::Comment(_) => None,
            })
    }
}

const CONTAINERS: [&str; 4] = ["ins", "del", "moveFrom", "moveTo"];
const CELL_MARKS: [&str; 3] = ["cellIns", "cellDel", "cellMerge"];
const MOVE_MARKERS: [&str; 4] = [
    "moveFromRangeStart",
    "moveFromRangeEnd",
    "moveToRangeStart",
    "moveToRangeEnd",
];
/// Range markup that outlives the content around it: hoisted out of
/// dropped content in document order.
const HOISTED: [&str; 10] = [
    "bookmarkStart",
    "bookmarkEnd",
    "commentRangeStart",
    "commentRangeEnd",
    "permStart",
    "permEnd",
    "moveFromRangeStart",
    "moveFromRangeEnd",
    "moveToRangeStart",
    "moveToRangeEnd",
];
/// Elements that decide a revision's context: the nearest of these above
/// a container says whether it wraps run content.
const STRUCTURAL: [&str; 21] = [
    "p",
    "pPr",
    "rPr",
    "trPr",
    "tcPr",
    "tblPr",
    "tblPrEx",
    "tblGrid",
    "sectPr",
    "numPr",
    "tbl",
    "tr",
    "tc",
    "body",
    "hdr",
    "ftr",
    "footnote",
    "endnote",
    "comment",
    "document",
    "txbxContent",
];

fn property_change_kind(element: &str) -> Option<(RevisionKind, &'static str)> {
    Some(match element {
        "rPrChange" => (RevisionKind::RunPropertyChange, "rPr"),
        "pPrChange" => (RevisionKind::ParagraphPropertyChange, "pPr"),
        "sectPrChange" => (RevisionKind::SectionPropertyChange, "sectPr"),
        "tblPrChange" => (RevisionKind::TablePropertyChange, "tblPr"),
        "tblPrExChange" => (RevisionKind::TablePropertyChange, "tblPrEx"),
        "trPrChange" => (RevisionKind::RowPropertyChange, "trPr"),
        "tcPrChange" => (RevisionKind::CellPropertyChange, "tcPr"),
        "tblGridChange" => (RevisionKind::TableGridChange, "tblGrid"),
        "numberingChange" => (RevisionKind::NumberingChange, "numPr"),
        _ => return None,
    })
}

fn is_record(element: &str) -> bool {
    property_change_kind(element).is_some()
}

fn is_marker_between_paragraphs(element: &str) -> bool {
    HOISTED.contains(&element) || element == "proofErr"
}

/// `w:author` (absent when empty), `w:date` and `w:id` of a revision tag.
struct Stamp {
    author: Option<String>,
    date: Option<String>,
    id: Option<String>,
}

fn stamp(element: &BytesStart<'_>) -> Result<Stamp, String> {
    Ok(Stamp {
        author: super::attribute(element, b"author")?.filter(|author| !author.is_empty()),
        date: super::attribute(element, b"date")?,
        id: super::attribute(element, b"id")?,
    })
}

/// What an element inherits from the frames above it, settled when it
/// opens so no rule scans the stack: a crafted part nests thousands of
/// containers, and every per-ancestor loop would multiply by that depth.
#[derive(Clone, Copy, Default)]
struct Above {
    /// Stack positions of the nearest `w:p`, `w:pPr` and `w:tr`: the only
    /// frames that read the entries recorded under them.
    paragraph: Option<usize>,
    properties: Option<usize>,
    row: Option<usize>,
    /// Stack position of the nearest property-change record.
    record: Option<usize>,
    table_start: Option<usize>,
    /// The nearest structural ancestor is a `w:p`: containers wrap runs.
    in_runs: bool,
    in_math: bool,
    /// Inside a `w:del`/`w:moveFrom`: deleted text here is attributed.
    attributed: bool,
    /// The parent's node in [`Paths`].
    node: Option<usize>,
}

/// An open element during the index walk and the facts gathered under it.
struct IndexFrame {
    local: String,
    start: usize,
    node: usize,
    above: Above,
    /// Containers and rows: what dropping them takes, settled at close.
    content: DroppedContent,
    /// `RevisionIndex::references` length when this frame opened.
    references_from: usize,
    /// The part's field depth when this frame opened, and the lowest it
    /// reached inside so far; nested consumers pass theirs up at close.
    field_base: isize,
    field_low: isize,
    /// Records: a revision element sits in the original snapshot.
    original_has_revisions: bool,
    /// `w:pPr`: has a `w:sectPr` child; marks inside it learn this at close.
    has_section: bool,
    /// Entries created under this `w:p`/`w:pPr`/`w:tr`, for close-time fixups.
    entries: Vec<usize>,
    /// Mark entries of the last `w:p` child, awaiting the next sibling.
    pending_marks: Vec<usize>,
    /// `w:tr`: the reader ordinal the row's first paragraph would take.
    first_ordinal: usize,
}

/// Frames whose `content` and field balance a rule reads: containers
/// (what dropping them takes along) and rows.
fn consumes_content(local: &str) -> bool {
    CONTAINERS.contains(&local) || local == "tr"
}

// The run-recording predicate is still implemented twice (mod.rs and
// wml::RunSpan::is_recorded); the conformance locks tie them together on
// the corpus. Paragraph ordinals come from the one wml::ParagraphOrdinals.
struct Indexer<'a> {
    xml: &'a str,
    stack: Vec<IndexFrame>,
    /// Stack positions of the open frames `consumes_content` names.
    consumers: Vec<usize>,
    index: RevisionIndex,
    ordinals: wml::ParagraphOrdinals,
    /// Complex-field depth so far: `begin` minus `end` field characters.
    field_depth: isize,
    open_from: Vec<(String, String)>,
    open_to: Vec<(String, String)>,
}

impl<'a> Indexer<'a> {
    /// What an element opening now inherits from the top of the stack.
    fn above(&self) -> Above {
        let Some(parent) = self.stack.last() else {
            return Above::default();
        };
        let position = self.stack.len() - 1;
        let local = parent.local.as_str();
        let here = |name: &str, inherited: Option<usize>| {
            if local == name {
                Some(position)
            } else {
                inherited
            }
        };
        Above {
            paragraph: here("p", parent.above.paragraph),
            properties: here("pPr", parent.above.properties),
            row: here("tr", parent.above.row),
            record: if is_record(local) {
                Some(position)
            } else {
                parent.above.record
            },
            table_start: if local == "tbl" {
                Some(parent.start)
            } else {
                parent.above.table_start
            },
            in_runs: if STRUCTURAL.contains(&local) {
                local == "p"
            } else {
                parent.above.in_runs
            },
            // Math lives in its own namespace (`m:oMath`); matching the
            // local name catches it under any prefix binding, and
            // WordprocessingML defines no element of that name.
            in_math: parent.above.in_math || matches!(local, "oMath" | "oMathPara"),
            attributed: parent.above.attributed || matches!(local, "del" | "moveFrom"),
            node: Some(parent.node),
        }
    }

    fn paragraph_start(&self, above: &Above) -> Option<usize> {
        above.paragraph.map(|position| self.stack[position].start)
    }

    /// The next sibling of the last closed `w:p` under the current parent
    /// has arrived (or the parent is closing): marks in that paragraph now
    /// know whether a paragraph follows them.
    fn settle_marks(&mut self, next_is_paragraph: bool) {
        let Some(parent) = self.stack.last_mut() else {
            return;
        };
        for entry in parent.pending_marks.drain(..) {
            self.index.revisions[entry].next_is_paragraph = next_is_paragraph;
        }
    }

    fn classify(&self, element: &str, above: &Above) -> Option<(RevisionKind, Context)> {
        let parent = self.stack.last().map(|frame| frame.local.as_str());
        let grandparent = self
            .stack
            .len()
            .checked_sub(2)
            .map(|index| self.stack[index].local.as_str());
        if CONTAINERS.contains(&element) {
            let in_mark = parent == Some("rPr") && grandparent == Some("pPr");
            let in_row = parent == Some("trPr");
            let in_runs = above.in_runs;
            let (context, kind) = match element {
                "ins" if in_mark => (Context::ParagraphMark, RevisionKind::ParagraphMarkInsertion),
                "del" if in_mark => (Context::ParagraphMark, RevisionKind::ParagraphMarkDeletion),
                "moveFrom" if in_mark => (
                    Context::ParagraphMark,
                    RevisionKind::ParagraphMarkMoveSource,
                ),
                "moveTo" if in_mark => (
                    Context::ParagraphMark,
                    RevisionKind::ParagraphMarkMoveDestination,
                ),
                "ins" if in_row => (Context::Row, RevisionKind::RowInsertion),
                "del" if in_row => (Context::Row, RevisionKind::RowDeletion),
                "ins" => (
                    if in_runs {
                        Context::RunContainer
                    } else {
                        Context::Unexpected
                    },
                    RevisionKind::RunInsertion,
                ),
                "del" => (
                    if in_runs {
                        Context::RunContainer
                    } else {
                        Context::Unexpected
                    },
                    RevisionKind::RunDeletion,
                ),
                "moveFrom" => (
                    if in_runs {
                        Context::RunContainer
                    } else {
                        Context::Unexpected
                    },
                    RevisionKind::MoveSource,
                ),
                _ => (
                    if in_runs {
                        Context::RunContainer
                    } else {
                        Context::Unexpected
                    },
                    RevisionKind::MoveDestination,
                ),
            };
            return Some((kind, context));
        }
        if CELL_MARKS.contains(&element) {
            let kind = match element {
                "cellIns" => RevisionKind::CellInsertion,
                "cellDel" => RevisionKind::CellDeletion,
                _ => RevisionKind::CellMerge,
            };
            return Some((
                kind,
                if parent == Some("tcPr") {
                    Context::Cell
                } else {
                    Context::Unexpected
                },
            ));
        }
        if let Some((kind, outer)) = property_change_kind(element) {
            return Some((
                kind,
                if parent == Some(outer) {
                    Context::PropertyChange
                } else {
                    Context::Unexpected
                },
            ));
        }
        if MOVE_MARKERS.contains(&element) {
            let kind = if element.starts_with("moveFrom") {
                RevisionKind::MoveSource
            } else {
                RevisionKind::MoveDestination
            };
            return Some((kind, Context::MoveMarker));
        }
        None
    }

    /// Record one revision element that just closed (or was empty).
    /// `above` and `node` are the element's own; for a closed element they
    /// come from its popped frame, for an empty one from the stack top.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        element: &BytesStart<'_>,
        start: usize,
        end: usize,
        above: Above,
        node: usize,
        closed: Option<&IndexFrame>,
    ) -> Result<(), String> {
        let local = local_name(element.name().as_ref());
        if let Some(record) = above.record {
            if CONTAINERS.contains(&local.as_str()) || CELL_MARKS.contains(&local.as_str()) {
                self.stack[record].original_has_revisions = true;
            }
            return Ok(());
        }
        let Some((kind, context)) = self.classify(&local, &above) else {
            return Ok(());
        };
        let Stamp { author, date, id } = stamp(element)?;
        let move_name = match local.as_str() {
            "moveFromRangeStart" => {
                let name = super::attribute(element, b"name")?;
                if let (Some(id), Some(name)) = (&id, &name) {
                    self.open_from.push((id.clone(), name.clone()));
                }
                name
            }
            "moveToRangeStart" => {
                let name = super::attribute(element, b"name")?;
                if let (Some(id), Some(name)) = (&id, &name) {
                    self.open_to.push((id.clone(), name.clone()));
                }
                name
            }
            "moveFromRangeEnd" => take_open(&mut self.open_from, id.as_deref()),
            "moveToRangeEnd" => take_open(&mut self.open_to, id.as_deref()),
            "moveFrom" => self.open_from.last().map(|(_, name)| name.clone()),
            "moveTo" => self.open_to.last().map(|(_, name)| name.clone()),
            _ => None,
        };
        let (content, original_has_revisions) = match closed {
            Some(frame) => (frame.content.clone(), frame.original_has_revisions),
            None => (DroppedContent::default(), false),
        };
        let entry = RevisionRef {
            kind,
            context,
            element: local.clone(),
            author,
            date,
            id,
            start,
            element_end: end,
            extent: end,
            node,
            paragraph_start: self.paragraph_start(&above),
            paragraph_ordinal: None,
            table_start: above.table_start,
            move_name,
            in_math: above.in_math,
            content,
            in_section_paragraph: false,
            next_is_paragraph: false,
            original_has_revisions,
            row_paragraphs: None,
        };
        let index = self.index.revisions.len();
        self.index.revisions.push(entry);
        for consumer in [above.paragraph, above.properties, above.row]
            .into_iter()
            .flatten()
        {
            self.stack[consumer].entries.push(index);
        }
        Ok(())
    }

    fn note_content(
        &mut self,
        element: &BytesStart<'_>,
        start: usize,
        above: &Above,
        node: usize,
    ) -> Result<(), String> {
        let local = element.local_name();
        match local.as_ref() {
            b"commentReference" | b"footnoteReference" | b"endnoteReference" => {
                let Some(id) = super::attribute(element, b"id")? else {
                    return Ok(());
                };
                // Every open consumer's range takes it in at close.
                if !self.consumers.is_empty() {
                    self.index.references.push(match local.as_ref() {
                        b"commentReference" => ContentReference::Comment(id),
                        b"footnoteReference" => ContentReference::Note("footnote", id),
                        _ => ContentReference::Note("endnote", id),
                    });
                }
            }
            b"fldChar" => {
                self.field_depth += match super::attribute(element, b"fldCharType")?.as_deref() {
                    Some("begin") => 1,
                    Some("end") => -1,
                    _ => 0,
                };
                if let Some(consumer) = self.consumers.last() {
                    let frame = &mut self.stack[*consumer];
                    frame.field_low = frame.field_low.min(self.field_depth);
                }
            }
            b"sectPr" => {
                if let Some(frame) = self.stack.last_mut() {
                    if frame.local == "pPr" {
                        frame.has_section = true;
                    }
                }
            }
            b"delText" | b"delInstrText" => {
                if above.record.is_some() || above.attributed {
                    return Ok(());
                }
                self.index.orphans.push(Orphan { start, node });
            }
            _ => {}
        }
        Ok(())
    }

    /// A container or row closed: its references are everything recorded
    /// since it opened, and its fields balance when the depth came back to
    /// where it started without dipping below. Its lowest depth passes to
    /// the consumer around it, so a field character updates one frame.
    fn settle_content(&mut self, frame: &IndexFrame) -> DroppedContent {
        if let Some(outer) = self.consumers.last() {
            let outer = &mut self.stack[*outer];
            outer.field_low = outer.field_low.min(frame.field_low);
        }
        DroppedContent {
            references: frame.references_from..self.index.references.len(),
            field_unbalanced: frame.field_low < frame.field_base
                || self.field_depth != frame.field_base,
        }
    }

    /// `paragraph` is the ordinal of the paragraph this closes, if any.
    fn close(&mut self, frame: IndexFrame, end: usize, paragraph: Option<usize>) {
        if let Some(ordinal) = paragraph {
            let mut marks = Vec::new();
            for entry in &frame.entries {
                let revision = &mut self.index.revisions[*entry];
                revision.paragraph_ordinal = Some(ordinal);
                if revision.context == Context::ParagraphMark {
                    marks.push(*entry);
                }
            }
            if let Some(parent) = self.stack.last_mut() {
                parent.pending_marks = marks;
            }
            return;
        }
        match frame.local.as_str() {
            "pPr" if frame.has_section => {
                for entry in &frame.entries {
                    self.index.revisions[*entry].in_section_paragraph = true;
                }
            }
            "tr" => {
                let range = (frame.first_ordinal, self.ordinals.next());
                for entry in &frame.entries {
                    let revision = &mut self.index.revisions[*entry];
                    if revision.context == Context::Row {
                        revision.row_paragraphs = Some(range);
                        revision.extent = end;
                        revision.content = frame.content.clone();
                    }
                }
            }
            _ => {}
        }
    }
}

fn take_open(open: &mut Vec<(String, String)>, id: Option<&str>) -> Option<String> {
    let position = open
        .iter()
        .rposition(|(open_id, _)| Some(open_id.as_str()) == id)?;
    Some(open.remove(position).1)
}

/// Every revision element in a part, in document order, with the facts a
/// plan decides on. Nothing under a property-change record is listed —
/// that is the original snapshot, history — but a record whose snapshot
/// holds revisions says so.
pub(crate) fn revision_index(xml: &str) -> Result<RevisionIndex, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut indexer = Indexer {
        xml,
        stack: Vec::new(),
        consumers: Vec::new(),
        index: RevisionIndex::default(),
        ordinals: wml::ParagraphOrdinals::default(),
        field_depth: 0,
        open_from: Vec::new(),
        open_to: Vec::new(),
    };
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?;
        let closed = indexer.ordinals.close(&event);
        match event {
            Event::Start(element) => {
                let local = local_name(element.name().as_ref());
                indexer.settle_marks(local == "p");
                let above = indexer.above();
                let qname = String::from_utf8_lossy(element.name().as_ref()).into_owned();
                let node = indexer.index.paths.push(above.node, qname);
                indexer.note_content(&element, before, &above, node)?;
                if consumes_content(&local) {
                    indexer.consumers.push(indexer.stack.len());
                }
                indexer.stack.push(IndexFrame {
                    local,
                    start: before,
                    node,
                    above,
                    content: DroppedContent::default(),
                    references_from: indexer.index.references.len(),
                    field_base: indexer.field_depth,
                    field_low: indexer.field_depth,
                    original_has_revisions: false,
                    has_section: false,
                    entries: Vec::new(),
                    pending_marks: Vec::new(),
                    first_ordinal: indexer.ordinals.next(),
                });
            }
            Event::Empty(element) => {
                let local = local_name(element.name().as_ref());
                // A self-closed `<w:p/>` is a paragraph that opens and
                // closes here: it holds no revision, so there is nothing
                // to number, and it settles the marks before it as any
                // paragraph does (`closed` already counted it).
                if local == "p" || !is_marker_between_paragraphs(&local) {
                    indexer.settle_marks(local == "p");
                }
                let above = indexer.above();
                let qname = String::from_utf8_lossy(element.name().as_ref()).into_owned();
                let node = indexer.index.paths.push(above.node, qname);
                indexer.note_content(&element, before, &above, node)?;
                indexer.record(
                    &element,
                    before,
                    reader.buffer_position() as usize,
                    above,
                    node,
                    None,
                )?;
            }
            Event::End(_) => {
                let mut frame = indexer
                    .stack
                    .pop()
                    .ok_or_else(|| "end tag without a start tag".to_string())?;
                if indexer.consumers.last() == Some(&indexer.stack.len()) {
                    indexer.consumers.pop();
                    frame.content = indexer.settle_content(&frame);
                }
                let start_tag = &indexer.xml[frame.start..];
                let start_element = {
                    let mut tag_reader = Reader::from_str(start_tag);
                    match tag_reader
                        .read_event()
                        .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
                    {
                        Event::Start(element) => element.into_owned(),
                        _ => return Err("expected a start tag".to_string()),
                    }
                };
                indexer.record(
                    &start_element,
                    frame.start,
                    reader.buffer_position() as usize,
                    frame.above,
                    frame.node,
                    Some(&frame),
                )?;
                indexer.close(frame, reader.buffer_position() as usize, closed);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !indexer.stack.is_empty() {
        return Err(format!(
            "the part ends with {} element(s) still open",
            indexer.stack.len()
        ));
    }
    let mut index = indexer.index;
    index.revisions.sort_by_key(|revision| revision.start);
    Ok(index)
}

fn revision_key(revision: &RevisionRef) -> DocxRevisionKey {
    DocxRevisionKey {
        start: revision.start,
        id: revision.id.clone(),
        kind: revision.kind,
    }
}

/// Public inspection uses the same index the resolver consumes, including
/// structural changes invisible in rendered text. A move appears once and
/// names all its physical members in the revision-bound identity.
pub fn tracked_changes(
    part: &str,
    xml: &str,
    revision: &DocxRevision,
) -> Result<Vec<DocxTrackedChange>, String> {
    let index = revision_index(xml)?;
    let mut move_groups: BTreeMap<&str, Vec<&RevisionRef>> = BTreeMap::new();
    for entry in &index.revisions {
        if let Some(name) = entry.move_name.as_deref() {
            move_groups.entry(name).or_default().push(entry);
        }
    }
    let mut emitted_moves = BTreeSet::new();
    let mut changes = Vec::new();
    for entry in index.revisions.iter().filter(|entry| entry.counted()) {
        let members: Vec<_> = match &entry.move_name {
            Some(name) => {
                if !emitted_moves.insert(name) {
                    continue;
                }
                move_groups[name.as_str()].clone()
            }
            None => vec![entry],
        };
        let authors: Vec<_> = members
            .iter()
            .filter_map(|member| member.author.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let dates: BTreeSet<_> = members
            .iter()
            .filter_map(|member| member.date.clone())
            .collect();
        let paragraph_ordinals: Vec<_> = members
            .iter()
            .filter_map(|member| member.paragraph_ordinal)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let description = match &entry.move_name {
            Some(name) => format!("Move {name}"),
            None => entry.kind.wire().replace('_', " "),
        };
        changes.push(DocxTrackedChange {
            identity: DocxChangeIdentity {
                revision: revision.clone(),
                part: part.to_string(),
                members: members.iter().map(|member| revision_key(member)).collect(),
            },
            author: (authors.len() == 1).then(|| authors[0].clone()),
            authors,
            date: (dates.len() == 1).then(|| dates.iter().next().unwrap().clone()),
            paragraph_ordinal: (paragraph_ordinals.len() == 1).then(|| paragraph_ordinals[0]),
            paragraph_ordinals,
            description,
        });
    }
    Ok(changes)
}

/// Which revisions an accept/reject addresses.
#[derive(Debug, Clone, Default)]
pub(crate) struct Selector<'a> {
    /// Start offset of one `w:p` in the part; `None` addresses the part.
    pub paragraph: Option<usize>,
    pub by_author: Option<&'a str>,
}

impl Selector<'_> {
    fn author_matches(&self, author: Option<&str>) -> bool {
        match self.by_author {
            None => true,
            Some(filter) => author == Some(filter),
        }
    }

    fn selects(&self, revision: &RevisionRef) -> bool {
        self.paragraph
            .is_none_or(|paragraph| revision.paragraph_start == Some(paragraph))
            && self.author_matches(revision.author.as_deref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// A container: keep its content, lose the wrapper.
    Unwrap,
    /// A container or row: lose the content, hoisting range markers.
    DropContent,
    /// A mark, marker, record or cell revision: the element goes.
    DropElement,
    /// A paragraph mark: the element goes and the paragraph joins the next.
    Merge,
    RemoveRow,
    /// A property change on reject: the outer element is rebuilt from the
    /// record's original snapshot.
    Restore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    pub action: Action,
    /// Counted under this kind when the action fires; markers carry none.
    pub kind: Option<RevisionKind>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Plan {
    pub actions: BTreeMap<usize, Planned>,
    /// `(footnote|endnote, id)` referenced only from dropped content.
    pub notes_to_remove: Vec<(&'static str, String)>,
    pub warnings: Vec<String>,
    /// Ordinals of paragraphs whose mark merges them into the next one.
    pub merges: Vec<usize>,
    /// Paragraph ordinal ranges of rows that go.
    pub removed_rows: Vec<(usize, usize)>,
    /// Counted revisions the selector leaves alone and that stay.
    pub remaining: usize,
    /// Counted revisions the selector leaves alone but a dropped container
    /// or row takes with it — gone, and not resolved by name.
    pub removed_with_content: usize,
    /// Exact review preserves this ordered set of unselected revisions.
    pub exact: Option<ExactRevisionExpectation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RevisionSignature {
    kind: RevisionKind,
    context: Context,
    element: String,
    id: Option<String>,
    author: Option<String>,
    date: Option<String>,
    move_name: Option<String>,
    /// Hashes disjoint untouched subtrees, independently of the resolver.
    fingerprint: Option<String>,
}

fn revision_signature(revision: &RevisionRef) -> RevisionSignature {
    RevisionSignature {
        kind: revision.kind,
        context: revision.context,
        element: revision.element.clone(),
        id: revision.id.clone(),
        author: revision.author.clone(),
        date: revision.date.clone(),
        move_name: revision.move_name.clone(),
        fingerprint: None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ExactRevisionExpectation {
    remaining: Vec<RevisionSignature>,
}

/// Offset-independent because applying the selected change moves later
/// XML. Combine this with the existing plan-derived text postconditions.
pub(crate) fn verify_exact(
    index: &RevisionIndex,
    expected: &ExactRevisionExpectation,
    xml: &str,
) -> Result<(), String> {
    if !index.orphans.is_empty() {
        return Err("exact review left orphan deleted text".into());
    }
    let actual: Vec<_> = index
        .revisions
        .iter()
        .enumerate()
        .map(|(position, revision)| {
            let mut signature = revision_signature(revision);
            if expected
                .remaining
                .get(position)
                .is_some_and(|expected| expected.fingerprint.is_some())
            {
                signature.fingerprint = Some(format!(
                    "{:x}",
                    Sha256::digest(&xml.as_bytes()[revision.start..revision.element_end])
                ));
            }
            signature
        })
        .collect();
    if actual != expected.remaining {
        return Err(format!(
            "exact review changed an unselected revision or left a selected revision unresolved; expected {} retained revision records, reopened {}",
            expected.remaining.len(), actual.len()
        ));
    }
    Ok(())
}

fn move_members<'a>(index: &'a RevisionIndex, name: &str) -> Vec<&'a RevisionRef> {
    index
        .revisions
        .iter()
        .filter(|revision| revision.move_name.as_deref() == Some(name))
        .collect()
}

fn validate_exact_members(
    index: &RevisionIndex,
    identity: &DocxChangeIdentity,
) -> Result<BTreeSet<usize>, String> {
    let mut selected = Vec::with_capacity(identity.members.len());
    for member in &identity.members {
        let revision = index
            .revisions
            .binary_search_by_key(&member.start, |revision| revision.start)
            .ok()
            .map(|position| &index.revisions[position])
            .filter(|revision| revision_key(revision) == *member)
            .ok_or("the tracked change identity no longer matches this part; inspect again")?;
        selected.push(revision);
    }
    let representative = selected
        .iter()
        .find(|revision| revision.counted())
        .ok_or("a tracked change identity must name a counted revision, not only range markers")?;
    let canonical = match representative.move_name.as_deref() {
        Some(name) => {
            let group = move_members(index, name);
            // A complete Word move has one range on each side. Multiple
            // containers/marks within those ranges are a single move.
            for element in MOVE_MARKERS {
                if group
                    .iter()
                    .filter(|revision| revision.element == element)
                    .count()
                    != 1
                {
                    return Err(format!("move {name:?} does not have one complete source/destination range pair; resolve it in Word"));
                }
            }
            for kind in [RevisionKind::MoveSource, RevisionKind::MoveDestination] {
                if !group.iter().any(|revision| {
                    revision.counted()
                        && matches!(
                            (kind, revision.kind),
                            (
                                RevisionKind::MoveSource,
                                RevisionKind::MoveSource | RevisionKind::ParagraphMarkMoveSource
                            ) | (
                                RevisionKind::MoveDestination,
                                RevisionKind::MoveDestination
                                    | RevisionKind::ParagraphMarkMoveDestination
                            )
                        )
                }) {
                    return Err(format!(
                        "move {name:?} is missing tracked content on one side; resolve it in Word"
                    ));
                }
            }
            group
        }
        None => {
            if matches!(
                representative.kind,
                RevisionKind::MoveSource
                    | RevisionKind::MoveDestination
                    | RevisionKind::ParagraphMarkMoveSource
                    | RevisionKind::ParagraphMarkMoveDestination
            ) {
                return Err(
                    "the tracked move has no complete paired range; resolve it in Word".into(),
                );
            }
            vec![*representative]
        }
    };
    let canonical_keys: Vec<_> = canonical
        .iter()
        .map(|revision| revision_key(revision))
        .collect();
    if identity.members != canonical_keys {
        return Err("the identity must name exactly one change and every member of its move pair; inspect again".into());
    }
    Ok(canonical.iter().map(|revision| revision.start).collect())
}

fn ancestor(index: &RevisionIndex, node: usize, local: &str) -> Option<usize> {
    let mut node = Some(node);
    while let Some(current) = node {
        let (parent, name) = &index.paths.0[current];
        if local_name(name.as_bytes()) == local {
            return Some(current);
        }
        node = *parent;
    }
    None
}

fn subtree_ends(paths: &Paths) -> Vec<usize> {
    // Nodes are recorded in preorder. Propagating each subtree's end to
    // its parent makes containment O(1), even thousands of levels deep.
    let mut ends: Vec<_> = (1..=paths.0.len()).collect();
    for node in (0..paths.0.len()).rev() {
        if let Some(parent) = paths.0[node].0 {
            ends[parent] = ends[parent].max(ends[node]);
        }
    }
    ends
}

/// Build the ordinary deep resolver plan with an explicit member set,
/// then reject any structural side effect that would consume another
/// tracked change. An exact action never broadens to an author/paragraph.
pub(crate) fn plan_exact(
    index: &RevisionIndex,
    verb: DocxReviewVerb,
    identity: &DocxChangeIdentity,
    part: &str,
    current_revision: &DocxRevision,
    xml: &str,
) -> Result<Plan, Vec<String>> {
    if identity.revision != *current_revision || identity.part != part {
        return Err(vec![
            "the tracked change belongs to a different document revision or part; inspect again"
                .into(),
        ]);
    }
    let selected = validate_exact_members(index, identity).map_err(|error| vec![error])?;
    let mut plan = plan_selected(index, verb, &Selector::default(), Some(&selected))?;
    let mut dropped_roots = BTreeSet::new();
    let mut removed_rows = BTreeSet::new();
    for revision in &index.revisions {
        let Some(action) = plan
            .actions
            .get(&revision.start)
            .map(|planned| planned.action)
        else {
            continue;
        };
        let root = match action {
            Action::DropContent => Some(revision.node),
            Action::RemoveRow => {
                let row = ancestor(index, revision.node, "tr");
                removed_rows.extend(row);
                row
            }
            Action::Restore => index.paths.0[revision.node].0,
            Action::Merge => ancestor(index, revision.node, "pPr"),
            Action::Unwrap | Action::DropElement => None,
        };
        dropped_roots.extend(root);
    }
    // Dropping a table's last row also drops table-level property changes.
    for row in &removed_rows {
        if let Some(table) = ancestor(index, *row, "tbl") {
            let rows: Vec<_> = index
                .paths
                .0
                .iter()
                .enumerate()
                .filter(|(_, (parent, name))| {
                    *parent == Some(table) && local_name(name.as_bytes()) == "tr"
                })
                .map(|(node, _)| node)
                .collect();
            if !rows.is_empty() && rows.iter().all(|row| removed_rows.contains(row)) {
                dropped_roots.insert(table);
            }
        }
    }
    let ends = subtree_ends(&index.paths);
    let collateral: Vec<_> = index
        .revisions
        .iter()
        .filter(|revision| {
            !selected.contains(&revision.start)
                && dropped_roots
                    .iter()
                    .any(|root| revision.node >= *root && revision.node < ends[*root])
        })
        .map(|revision| {
            format!(
                "resolving this exact change would also remove {}; resolve that change first",
                revision.describe(&index.paths)
            )
        })
        .collect();
    if !collateral.is_empty() {
        return Err(collateral);
    }
    let mut hashed_until = 0;
    let remaining = index
        .revisions
        .iter()
        .filter(|revision| !selected.contains(&revision.start))
        .map(|revision| {
            let mut signature = revision_signature(revision);
            if revision.start >= hashed_until
                && selected
                    .range(revision.start..revision.element_end)
                    .next()
                    .is_none()
            {
                signature.fingerprint = Some(format!(
                    "{:x}",
                    Sha256::digest(&xml.as_bytes()[revision.start..revision.element_end])
                ));
                hashed_until = revision.element_end;
            }
            signature
        })
        .collect();
    plan.exact = Some(ExactRevisionExpectation { remaining });
    Ok(plan)
}

/// Refuse dropping `revision` when its content holds a comment reference
/// or an unbalanced field. `within_dropped`: it sits inside content already
/// dropped, whose references held no comment, so they are not read again
/// (nested containers would read them once per level); field balance
/// differs per container and is always read.
fn dropped_content_refusals(
    revision: &RevisionRef,
    index: &RevisionIndex,
    within_dropped: bool,
    refusals: &mut Vec<String>,
) -> bool {
    let mut ok = true;
    let references = if within_dropped {
        &[][..]
    } else {
        index.references(&revision.content)
    };
    for reference in references {
        let ContentReference::Comment(id) = reference else {
            continue;
        };
        refusals.push(format!(
            "{}: dropping its content would remove comment reference {id}; delete the comment \
             in Word first",
            revision.describe(&index.paths)
        ));
        ok = false;
    }
    if revision.content.field_unbalanced {
        refusals.push(format!(
            "{}: its content holds an unbalanced complex field (w:fldChar); resolve it in Word",
            revision.describe(&index.paths)
        ));
        ok = false;
    }
    ok
}

/// Decide one action per selected revision. Every refusal is collected;
/// `Err` carries all of them and nothing else is reported.
pub(crate) fn plan(
    index: &RevisionIndex,
    verb: DocxReviewVerb,
    selector: &Selector<'_>,
) -> Result<Plan, Vec<String>> {
    plan_selected(index, verb, selector, None)
}

fn plan_selected(
    index: &RevisionIndex,
    verb: DocxReviewVerb,
    selector: &Selector<'_>,
    exact: Option<&BTreeSet<usize>>,
) -> Result<Plan, Vec<String>> {
    use DocxReviewVerb::{Accept, Reject};
    let mut plan = Plan::default();
    let mut refusals = Vec::new();
    // Precompute subtree paragraph counts once; nested paragraphs need safe
    // structural boundaries but ordinary documents keep linear planning cost.
    let subtree_end = subtree_ends(&index.paths);
    let mut paragraph_prefix = vec![0usize];
    let mut paragraph_depth = vec![0usize; index.paths.0.len()];
    for (node, (parent, name)) in index.paths.0.iter().enumerate() {
        let is_paragraph = usize::from(local_name(name.as_bytes()) == "p");
        paragraph_prefix.push(paragraph_prefix[node] + is_paragraph);
        paragraph_depth[node] = parent.map_or(0, |parent| paragraph_depth[parent]) + is_paragraph;
    }
    let has_nested = paragraph_depth.iter().any(|depth| *depth > 1);
    let contains_paragraph =
        |node: usize| paragraph_prefix[subtree_end[node]] > paragraph_prefix[node + 1];
    let mut selected: Vec<bool> = index
        .revisions
        .iter()
        .map(|revision| {
            exact.map_or_else(
                || selector.selects(revision),
                |members| members.contains(&revision.start),
            )
        })
        .collect();

    // A move is one revision: every container, mark and marker sharing the
    // name goes together or not at all. End markers have no author of
    // their own and follow their start.
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (position, revision) in index.revisions.iter().enumerate() {
        if let Some(name) = revision.move_name.as_deref() {
            groups.entry(name).or_default().push(position);
        }
    }
    for (name, members) in &groups {
        let votes: Vec<usize> = members
            .iter()
            .copied()
            .filter(|position| {
                let revision = &index.revisions[*position];
                !(revision.context == Context::MoveMarker && revision.element.ends_with("End"))
            })
            .collect();
        let chosen = votes.iter().filter(|position| selected[**position]).count();
        if chosen == 0 {
            for position in members {
                selected[*position] = false;
            }
            continue;
        }
        if chosen == votes.len() {
            for position in members {
                selected[*position] = true;
            }
            continue;
        }
        let parts = members
            .iter()
            .map(|position| index.revisions[*position].describe(&index.paths))
            .collect::<Vec<_>>()
            .join(", ");
        refusals.push(format!(
            "move {name:?} is one change but the selection covers only part of it ({parts}); \
             scope the whole document and match every author it carries"
        ));
        for position in members {
            selected[*position] = false;
        }
    }

    // A grid change carries no author: it follows the other property
    // revisions of its table under an author filter.
    for (position, revision) in index.revisions.iter().enumerate() {
        let in_scope = selector
            .paragraph
            .is_none_or(|paragraph| revision.paragraph_start == Some(paragraph));
        if revision.kind != RevisionKind::TableGridChange
            || revision.context != Context::PropertyChange
            || selector.by_author.is_none()
            || !in_scope
        {
            continue;
        }
        let others: Vec<&RevisionRef> = index
            .revisions
            .iter()
            .filter(|other| {
                other.kind.is_property_change()
                    && other.kind != RevisionKind::TableGridChange
                    && other.table_start == revision.table_start
            })
            .collect();
        let matching = others
            .iter()
            .filter(|other| selector.author_matches(other.author.as_deref()))
            .count();
        selected[position] = if others.is_empty() || matching == 0 {
            false
        } else if matching == others.len() {
            true
        } else {
            refusals.push(format!(
                "{}: the table's other property changes carry mixed authors, so an author \
                 filter cannot say whose grid change this is; resolve the table without a filter",
                revision.describe(&index.paths)
            ));
            false
        };
    }

    // Elements nest, and the index is in start order: an unselected
    // revision that starts inside the last dropped span so far is inside it.
    let mut dropped_until = 0usize;
    for (position, revision) in index.revisions.iter().enumerate() {
        if !selected[position] {
            if revision.counted() {
                if revision.start < dropped_until {
                    plan.removed_with_content += 1;
                } else {
                    plan.remaining += 1;
                }
            }
            continue;
        }
        if revision.in_math {
            refusals.push(format!(
                "{}: math revisions are not supported",
                revision.describe(&index.paths)
            ));
            continue;
        }
        let paired = revision.move_name.is_some();
        let count = |plan: &mut Plan, action: Action| {
            plan.actions.insert(
                revision.start,
                Planned {
                    action,
                    kind: Some(revision.kind),
                },
            );
        };
        let drops = |dropped_until: &mut usize| {
            *dropped_until = (*dropped_until).max(revision.extent);
        };
        match revision.context {
            Context::Unexpected => refusals.push(format!(
                "{}: the schema gives a revision no meaning in this context",
                revision.describe(&index.paths)
            )),
            Context::MoveMarker => {
                if !paired {
                    plan.warnings.push(format!(
                        "{} has no matching move range and was dropped",
                        revision.describe(&index.paths)
                    ));
                }
                plan.actions.insert(
                    revision.start,
                    Planned {
                        action: Action::DropElement,
                        kind: None,
                    },
                );
            }
            Context::RunContainer => {
                // An unpaired moveFrom/moveTo already resolves as the
                // deletion/insertion this table gives it; only the warning
                // is added.
                let removes = match (revision.element.as_str(), verb) {
                    ("ins" | "moveTo", Accept) => false,
                    ("ins" | "moveTo", Reject) => true,
                    (_, Accept) => true,
                    (_, Reject) => false,
                };
                if !paired && revision.kind == RevisionKind::MoveSource {
                    plan.warnings.push(format!(
                        "{} has no move range and was resolved as a deletion",
                        revision.describe(&index.paths)
                    ));
                } else if !paired && revision.kind == RevisionKind::MoveDestination {
                    plan.warnings.push(format!(
                        "{} has no move range and was resolved as an insertion",
                        revision.describe(&index.paths)
                    ));
                }
                if removes {
                    if contains_paragraph(revision.node) {
                        refusals.push(format!("{}: removing this revision would remove nested text-box paragraphs; resolve it in Word", revision.describe(&index.paths)));
                        continue;
                    }
                    // Inside a span already dropped, its references were
                    // checked and its notes listed with that span's.
                    let within_dropped = revision.start < dropped_until;
                    if !dropped_content_refusals(revision, index, within_dropped, &mut refusals) {
                        continue;
                    }
                    if !within_dropped {
                        plan.notes_to_remove.extend(index.notes(&revision.content));
                    }
                    drops(&mut dropped_until);
                    count(&mut plan, Action::DropContent);
                } else {
                    count(&mut plan, Action::Unwrap);
                }
            }
            Context::ParagraphMark => {
                let merges = matches!(
                    (revision.element.as_str(), verb),
                    ("del" | "moveFrom", Accept) | ("ins" | "moveTo", Reject)
                );
                if !merges {
                    count(&mut plan, Action::DropElement);
                    continue;
                }
                if selector.paragraph.is_some() {
                    refusals.push(format!(
                        "{}: joining the paragraph to the next one needs its parent, so \
                         paragraph-scoped review cannot resolve this mark. Resolve the exact \
                         revision identity instead; re-inspect after resolving any contained \
                         changes. Whole-document scope affects every matching revision and \
                         must only be used when that wider review is intended",
                        revision.describe(&index.paths)
                    ));
                    continue;
                }
                // A text-box paragraph merges with the paragraph after it
                // in the same box, as a body paragraph does (the pending
                // merge lives on the shared parent, and postorder makes that
                // sibling the next ordinal). The last one in a box has no
                // sibling to join, and a paragraph holding a box, or
                // followed by one, would pull the box's paragraphs along.
                let nested_paragraph = has_nested
                    && ancestor(index, revision.node, "p").is_some_and(|paragraph| {
                        (paragraph_depth[paragraph] > 1 && !revision.next_is_paragraph)
                            || contains_paragraph(paragraph)
                            || index
                                .paths
                                .0
                                .iter()
                                .enumerate()
                                .skip(subtree_end[paragraph])
                                .find(|(_, (parent, name))| {
                                    *parent == index.paths.0[paragraph].0
                                        && local_name(name.as_bytes()) == "p"
                                })
                                .is_some_and(|(next, _)| contains_paragraph(next))
                    });
                if nested_paragraph {
                    refusals.push(format!("{}: joining paragraphs involving nested text-box content is not yet supported; resolve this paragraph mark in Word", revision.describe(&index.paths)));
                    continue;
                }
                if revision.in_section_paragraph {
                    refusals.push(format!(
                        "{}: the paragraph carries section properties, which a merge would \
                         lose; resolve it in Word",
                        revision.describe(&index.paths)
                    ));
                    continue;
                }
                let Some(ordinal) = revision.paragraph_ordinal else {
                    refusals.push(format!(
                        "{}: this revision has no paragraph identity",
                        revision.describe(&index.paths)
                    ));
                    continue;
                };
                if revision.next_is_paragraph {
                    plan.merges.push(ordinal);
                }
                count(&mut plan, Action::Merge);
            }
            Context::Row => {
                let removes = matches!(
                    (revision.element.as_str(), verb),
                    ("del", Accept) | ("ins", Reject)
                );
                if !removes {
                    count(&mut plan, Action::DropElement);
                    continue;
                }
                let within_dropped = revision.start < dropped_until;
                if !dropped_content_refusals(revision, index, within_dropped, &mut refusals) {
                    continue;
                }
                if !within_dropped {
                    plan.notes_to_remove.extend(index.notes(&revision.content));
                }
                if let Some(range) = revision.row_paragraphs {
                    plan.removed_rows.push(range);
                }
                drops(&mut dropped_until);
                count(&mut plan, Action::RemoveRow);
            }
            Context::Cell => {
                let drops = matches!(
                    (revision.element.as_str(), verb),
                    ("cellIns" | "cellMerge", Accept) | ("cellDel", Reject)
                );
                if drops {
                    count(&mut plan, Action::DropElement);
                } else {
                    refusals.push(format!(
                        "{}: {} a cell {} would have to restructure the table; resolve it in \
                         Word",
                        revision.describe(&index.paths),
                        match verb {
                            Accept => "accepting",
                            Reject => "rejecting",
                        },
                        match revision.element.as_str() {
                            "cellIns" => "insertion",
                            "cellDel" => "deletion",
                            _ => "merge",
                        }
                    ));
                }
            }
            Context::PropertyChange => {
                if revision.original_has_revisions {
                    refusals.push(format!(
                        "{}: its original snapshot itself contains revisions; resolve it in Word",
                        revision.describe(&index.paths)
                    ));
                    continue;
                }
                match (revision.kind, verb) {
                    (_, Accept) => count(&mut plan, Action::DropElement),
                    (RevisionKind::NumberingChange, Reject) => refusals.push(format!(
                        "{}: a numbering change records only the previous display text, not \
                         the numbering to restore; reject it in Word",
                        revision.describe(&index.paths)
                    )),
                    (_, Reject) => count(&mut plan, Action::Restore),
                }
            }
        }
    }
    // An orphan anywhere in the part is refused under any scope or author
    // filter: the document is already inconsistent there, and the verifier
    // flags every orphan in a part it reopens, so applying first would only
    // report the same defect as a failed check.
    for orphan in &index.orphans {
        refusals.push(format!(
            "w:delText at {} (byte {}) has no enclosing w:del or w:moveFrom; repair the \
             document in Word",
            index.paths.of(orphan.node),
            orphan.start
        ));
    }
    refusals.dedup();
    if refusals.is_empty() {
        Ok(plan)
    } else {
        Err(refusals)
    }
}

/// What one pass over a part produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Resolution {
    pub xml: String,
    pub changed: bool,
    pub resolved: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
    pub merged_paragraph_ordinals: Vec<usize>,
    pub removed_paragraph_ordinals: Vec<usize>,
    /// Every paragraph whose XML this pass rewrote, merge survivors
    /// included, so an earlier step's expectation stops comparing them.
    pub changed_paragraph_ordinals: Vec<usize>,
    pub removed_rows: usize,
    pub removed_tables: usize,
}

/// A merged-away paragraph waiting for the sibling `w:p` it joins.
///
/// The merge follows ECMA-376 §17.13.5.15: the paragraph whose mark is
/// deleted combines with the FOLLOWING paragraph, so the survivor's `w:p`
/// element, attributes and `w:pPr` are kept and this paragraph's content
/// is prepended after them.
///
/// Word agrees, and that is measured rather than assumed. Hand-tested
/// 2026-09-10 in Word 365 on macOS against `01-merge` (a Heading 1 whose
/// mark is deleted followed by a Quote, with unmarked control paragraphs
/// on the same page proving Word binds our styles at all): Word drew the
/// joined line as the Quote — the FOLLOWING paragraph's properties — both
/// in its own markup view and after Accept All, and did the same for the
/// mirror case where an inserted mark is merged by Reject All. No
/// character is inserted at the join, in Word or here.
struct Pending {
    /// The whole paragraph with its mark dropped — what stays if nothing
    /// follows it.
    xml: String,
    /// Its content without `w:pPr` — what the next paragraph takes.
    content: String,
    ordinal: usize,
    preceded_by_paragraph: bool,
    /// Source offset just past the paragraph, and the output position it
    /// was emitted (as nothing) at: markers between it and the paragraph
    /// it joins sit between the two.
    end: usize,
    out_at: usize,
}

/// One open element of the resolve pass. The rebuilt part grows in ONE
/// output buffer (`Resolver::out`); a frame only remembers where its own
/// content begins there once something inside it was rewritten, so an
/// untouched ancestor costs nothing at close — per-frame buffers made a
/// deep nest of dirty containers copy the accumulated output once per
/// level.
struct Frame {
    local: String,
    qname: String,
    start: usize,
    content_start: usize,
    /// Position in `Resolver::out` of `content_start`, set by the first
    /// rewrite inside this frame; `None` while the frame is untouched.
    out_start: Option<usize>,
    /// `w:p`: its mark says join the next paragraph.
    merge: bool,
    /// `w:tr`: its mark says the row goes.
    remove_row: bool,
    /// A property element whose change record was rejected: the original
    /// children to restore.
    rebuild: Option<String>,
    pending: Option<Pending>,
    /// Paragraph children emitted (not merged away or dropped).
    surviving_paragraphs: usize,
    /// `w:tbl`: rows seen and rows removed.
    rows: usize,
    rows_removed: usize,
    /// `w:tr`: the reader ordinal of its first paragraph.
    first_ordinal: usize,
    /// Stack positions of the nearest `w:p`, `w:tr` and revision
    /// container above this frame, settled at open so no rule scans the
    /// stack (the index walk's `Above` has the same reason).
    paragraph_above: Option<usize>,
    row_above: Option<usize>,
    container_above: Option<usize>,
}

impl Frame {
    /// Output position of the frame's start tag, once it is dirty: the
    /// tag was copied verbatim right before the content.
    fn out_start_tag(&self) -> Option<usize> {
        self.out_start
            .map(|out_start| out_start - (self.content_start - self.start))
    }
}

struct Resolver<'a> {
    src: &'a str,
    plan: &'a Plan,
    stack: Vec<Frame>,
    resolution: Resolution,
    ordinals: wml::ParagraphOrdinals,
    /// The rebuilt part so far; empty and unused until the first rewrite.
    out: String,
    /// Source offset up to which `out` is complete.
    emitted_to: usize,
    dirty: bool,
}

impl<'a> Resolver<'a> {
    fn planned(&self, start: usize) -> Option<&'a Planned> {
        self.plan.actions.get(&start)
    }

    fn fire(&mut self, planned: &Planned) {
        self.resolution.changed = true;
        if let Some(kind) = planned.kind {
            *self
                .resolution
                .resolved
                .entry(kind.wire().to_string())
                .or_default() += 1;
        }
    }

    /// Where an element opening now sits: the nearest `w:p`, `w:tr` and
    /// container, either the stack top itself or what it inherited.
    fn nearest_above(&self) -> (Option<usize>, Option<usize>, Option<usize>) {
        let Some(parent) = self.stack.last() else {
            return (None, None, None);
        };
        let position = self.stack.len() - 1;
        let local = parent.local.as_str();
        (
            if local == "p" {
                Some(position)
            } else {
                parent.paragraph_above
            },
            if local == "tr" {
                Some(position)
            } else {
                parent.row_above
            },
            if CONTAINERS.contains(&local) {
                Some(position)
            } else {
                parent.container_above
            },
        )
    }

    /// A mark's action lands on an ancestor: a merge on its paragraph, a
    /// row removal on its row.
    fn flag_ancestor(&mut self, action: Action, above: (Option<usize>, Option<usize>)) {
        let (paragraph, row) = above;
        match action {
            Action::Merge => {
                if let Some(position) = paragraph {
                    self.stack[position].merge = true;
                }
            }
            Action::RemoveRow => {
                if let Some(position) = row {
                    self.stack[position].remove_row = true;
                }
            }
            _ => {}
        }
    }

    /// A `w:delText` is renamed back to `w:t` only for the nearest
    /// container, and only when that container is unwrapped.
    fn renames_deleted_text(&self, container_above: Option<usize>) -> bool {
        container_above.is_some_and(|position| {
            let container = &self.stack[position];
            matches!(container.local.as_str(), "del" | "moveFrom")
                && self
                    .planned(container.start)
                    .is_some_and(|planned| planned.action == Action::Unwrap)
        })
    }

    /// Place a child's replacement over `[child_start, child_end)` of the
    /// source, copying everything not yet emitted before it. The stack top
    /// learns where its content begins in `out` if it did not know: no
    /// rewrite happened inside it before, so `out` is complete only up to
    /// a point at or before its content.
    fn emit(&mut self, child_start: usize, child_end: usize, replacement: &str) {
        self.dirty = true;
        if let Some(parent) = self.stack.last_mut() {
            if parent.out_start.is_none() {
                // `out` ends at `emitted_to`; the parent's content start is
                // either already copied verbatim behind that point (a child
                // was cut back) or lies ahead in the slice copied below.
                debug_assert!(self.out.len() + parent.content_start >= self.emitted_to);
                parent.out_start = Some((self.out.len() + parent.content_start) - self.emitted_to);
            }
        }
        self.out.push_str(&self.src[self.emitted_to..child_start]);
        self.out.push_str(replacement);
        self.emitted_to = child_end;
    }

    /// A frame closing untouched-by-replacement but rewritten inside: its
    /// output stays where it is, and the parent inherits the position of
    /// its own content, which was copied verbatim ahead of it.
    fn pass_through(&mut self, frame: &Frame) {
        let Some(out_start) = frame.out_start else {
            return;
        };
        if let Some(parent) = self.stack.last_mut() {
            if parent.out_start.is_none() {
                parent.out_start = Some(out_start - (frame.content_start - parent.content_start));
            }
        }
    }

    /// A frame's content as it stands: rewritten children from `out`, the
    /// rest from the source.
    fn content<'s>(&'s self, frame: &Frame, end_tag_start: usize) -> std::borrow::Cow<'s, str> {
        match frame.out_start {
            Some(out_start) => {
                let mut content = self.out[out_start..].to_string();
                content.push_str(&self.src[self.emitted_to..end_tag_start]);
                content.into()
            }
            None => self.src[frame.content_start..end_tag_start].into(),
        }
    }

    /// Replace a closed frame's whole element with `replacement`: whatever
    /// its children emitted is cut back first.
    fn replace(&mut self, frame: &Frame, end: usize, replacement: &str) {
        if let Some(out_start_tag) = frame.out_start_tag() {
            self.out.truncate(out_start_tag);
            self.emitted_to = frame.start;
        }
        self.emit(frame.start, end, replacement);
    }

    /// The pending paragraph of the current parent has no `w:p` after it:
    /// drop it when it resolved to nothing and another paragraph precedes
    /// it, otherwise keep it with its mark resolved and say so, unless a
    /// row around it goes too (a rejected inserted row, an accepted deleted
    /// one), taking the paragraph with it.
    fn flush_pending(&mut self) {
        let Some(parent) = self.stack.last_mut() else {
            return;
        };
        let Some(pending) = parent.pending.take() else {
            return;
        };
        if pending.content.trim().is_empty() && pending.preceded_by_paragraph {
            self.resolution
                .removed_paragraph_ordinals
                .push(pending.ordinal);
            return;
        }
        parent.surviving_paragraphs += 1;
        // Back where the paragraph stood: markers emitted after it stay
        // after it.
        self.out.insert_str(pending.out_at, &pending.xml);
        let within = parent.local.clone();
        if self.row_goes() {
            return;
        }
        self.resolution.warnings.push(format!(
            "paragraph {} has no paragraph after it in w:{within} to join; its mark was \
             resolved and the paragraph kept",
            pending.ordinal
        ));
    }

    /// Whether a row around the stack top is removed when it closes,
    /// following the rows' own links outward (nested tables), never the
    /// whole stack.
    fn row_goes(&self) -> bool {
        let Some(top) = self.stack.last() else {
            return false;
        };
        let mut row = if top.local == "tr" {
            Some(self.stack.len() - 1)
        } else {
            top.row_above
        };
        while let Some(position) = row {
            if self.stack[position].remove_row {
                return true;
            }
            row = self.stack[position].row_above;
        }
        false
    }

    /// What stands between a pending paragraph and the paragraph closing
    /// now (range markers, proofing marks), as resolved so far; `out` and
    /// `emitted_to` are left at the pending paragraph's end so the joined
    /// paragraph replaces the whole stretch.
    fn take_between(&mut self, pending: &Pending, frame: &Frame) -> String {
        let out_start_tag = match frame.out_start_tag() {
            Some(position) => position,
            None => {
                self.out.push_str(&self.src[self.emitted_to..frame.start]);
                self.out.len()
            }
        };
        let between = self.out[pending.out_at..out_start_tag].to_string();
        self.out.truncate(pending.out_at);
        self.emitted_to = pending.end;
        between
    }

    /// `paragraph` is the ordinal of the paragraph this closes, if any.
    fn close(
        &mut self,
        frame: Frame,
        end_tag_start: usize,
        end: usize,
        paragraph: Option<usize>,
    ) -> Result<(), String> {
        let src = self.src;
        let parent_local = self.stack.last().map(|parent| parent.local.clone());
        let mut replacement: Option<String> = None;
        let mut removed_row = false;
        if let Some(planned) = self.planned(frame.start) {
            replacement = Some(match planned.action {
                // Its start tag went when it opened; its content stands.
                Action::Unwrap => {
                    self.fire(planned);
                    self.emit(end_tag_start, end, "");
                    return Ok(());
                }
                Action::DropContent => hoist_markers(&self.content(&frame, end_tag_start))?,
                Action::DropElement | Action::Merge | Action::RemoveRow => String::new(),
                Action::Restore => {
                    let original = original_children(&src[frame.start..end])?;
                    if let Some(parent) = self.stack.last_mut() {
                        parent.rebuild = Some(original);
                    }
                    String::new()
                }
            });
            self.fire(planned);
            self.flag_ancestor(planned.action, (frame.paragraph_above, frame.row_above));
        } else if frame.local == "tr" && frame.remove_row {
            replacement = Some(hoist_markers(&self.content(&frame, end_tag_start))?);
            removed_row = true;
        } else if matches!(frame.local.as_str(), "delText" | "delInstrText") {
            if self.renames_deleted_text(frame.container_above) {
                let attributes = &src[frame.start + 1 + frame.qname.len()..frame.content_start - 1];
                let tag = renamed_text_tag(&frame.qname);
                replacement = Some(format!(
                    "<{tag}{attributes}>{}</{tag}>",
                    &src[frame.content_start..end_tag_start]
                ));
                self.resolution.changed = true;
            }
        } else if let Some(original) = frame.rebuild.as_deref() {
            let content = self.content(&frame, end_tag_start);
            replacement = Some(format!(
                "{}{}{}",
                &src[frame.start..frame.content_start],
                rebuild_properties(&frame.local, parent_local.as_deref(), &content, original)?,
                &src[end_tag_start..end]
            ));
        } else if frame.local == "tbl" && frame.rows > 0 && frame.rows == frame.rows_removed {
            replacement = Some(hoist_markers(&self.content(&frame, end_tag_start))?);
            self.resolution.removed_tables += 1;
            self.resolution.warnings.push(format!(
                "a table lost every row and was dropped (w:tbl at byte {})",
                frame.start
            ));
        }

        if removed_row {
            self.resolution.removed_rows += 1;
            self.resolution
                .removed_paragraph_ordinals
                .extend(frame.first_ordinal..self.ordinals.next());
            if let Some(parent) = self.stack.last_mut() {
                parent.rows_removed += 1;
            }
        }

        if let Some(ordinal) = paragraph {
            if self.stack.is_empty() {
                return Ok(());
            }
            let has_pending = self
                .stack
                .last()
                .is_some_and(|parent| parent.pending.is_some());
            if replacement.is_some() || frame.out_start.is_some() || has_pending || frame.merge {
                self.resolution.changed_paragraph_ordinals.push(ordinal);
            }
            if has_pending || frame.merge {
                let xml = match replacement {
                    Some(replacement) => replacement,
                    None => format!(
                        "{}{}{}",
                        &src[frame.start..frame.content_start],
                        self.content(&frame, end_tag_start),
                        &src[end_tag_start..end]
                    ),
                };
                let (head, own, tail) = split_paragraph(&xml)?;
                let mut content = String::new();
                let pending = self
                    .stack
                    .last_mut()
                    .and_then(|parent| parent.pending.take());
                let from = match pending {
                    Some(pending) => {
                        self.resolution
                            .merged_paragraph_ordinals
                            .push(pending.ordinal);
                        content.push_str(&pending.content);
                        // Range markers between the two paragraphs land
                        // inside the joined one, after the first's content,
                        // where the text they bracketed still is. Bare
                        // whitespace stays between the paragraphs.
                        let between = self.take_between(&pending, &frame);
                        if between.trim().is_empty() {
                            self.out.push_str(&between);
                            self.emitted_to = frame.start;
                            frame.start
                        } else {
                            content.push_str(&between);
                            pending.end
                        }
                    }
                    None => {
                        if let Some(out_start_tag) = frame.out_start_tag() {
                            self.out.truncate(out_start_tag);
                            self.emitted_to = frame.start;
                        }
                        frame.start
                    }
                };
                content.push_str(&own);
                let joined = format!("{head}{content}{tail}");
                let preceded_by_paragraph = self
                    .stack
                    .last()
                    .is_some_and(|parent| parent.surviving_paragraphs > 0);
                if frame.merge {
                    self.emit(from, end, "");
                    let out_at = self.out.len();
                    if let Some(parent) = self.stack.last_mut() {
                        parent.pending = Some(Pending {
                            xml: joined,
                            content,
                            ordinal,
                            preceded_by_paragraph,
                            end,
                            out_at,
                        });
                    }
                } else {
                    self.emit(from, end, &joined);
                    if let Some(parent) = self.stack.last_mut() {
                        parent.surviving_paragraphs += 1;
                    }
                }
            } else {
                match replacement {
                    Some(replacement) => self.replace(&frame, end, &replacement),
                    None => self.pass_through(&frame),
                }
                if let Some(parent) = self.stack.last_mut() {
                    parent.surviving_paragraphs += 1;
                }
            }
            return Ok(());
        }

        match replacement {
            Some(replacement) => self.replace(&frame, end, &replacement),
            None => self.pass_through(&frame),
        }
        Ok(())
    }
}

fn renamed_text_tag(qname: &str) -> String {
    let (prefix, local) = qname
        .rsplit_once(':')
        .map(|(prefix, local)| (format!("{prefix}:"), local))
        .unwrap_or_else(|| (String::new(), qname));
    format!(
        "{prefix}{}",
        if local == "delInstrText" {
            "instrText"
        } else {
            "t"
        }
    )
}

/// `(start tag + pPr, content, end tag)` of a paragraph's XML; a
/// self-closed paragraph is opened first, since content is about to go in.
fn split_paragraph(xml: &str) -> Result<(String, String, String), String> {
    let xml = wml::opened(xml);
    let xml: &str = &xml;
    let open_end = wml::open_tag_end(xml);
    let close_start = wml::close_tag_start(xml);
    let content_start = wml::child_spans(xml)?
        .iter()
        .find(|child| child.name == "pPr")
        .map(|child| child.span.end)
        .unwrap_or(open_end);
    Ok((
        xml[..content_start].to_string(),
        xml[content_start..close_start].to_string(),
        xml[close_start..].to_string(),
    ))
}

/// The inner XML of a change record's snapshot: the children of its one
/// child element (`w:rPrChange/w:rPr/*`).
fn original_children(record: &str) -> Result<String, String> {
    if record.ends_with("/>") {
        return Ok(String::new());
    }
    let Some(snapshot) = wml::child_spans(record)?.into_iter().next() else {
        return Ok(String::new());
    };
    let snapshot = &record[snapshot.span.start..snapshot.span.end];
    if snapshot.ends_with("/>") {
        return Ok(String::new());
    }
    Ok(snapshot[wml::open_tag_end(snapshot)..wml::close_tag_start(snapshot)].to_string())
}

/// Rebuild a property element from a rejected record's original children,
/// keeping what the outer element still carries in schema order.
fn rebuild_properties(
    local: &str,
    parent: Option<&str>,
    content: &str,
    original: &str,
) -> Result<String, String> {
    let children = wml::fragment_spans(content)?;
    let keep = |names: &[&str]| -> String {
        children
            .iter()
            .filter(|child| names.contains(&child.name.as_str()))
            .map(|child| &content[child.span.start..child.span.end])
            .collect()
    };
    Ok(match local {
        // CT_ParaRPr: the mark's ins/del/moveFrom/moveTo lead.
        "rPr" if parent == Some("pPr") => format!("{}{original}", keep(&CONTAINERS)),
        "rPr" | "tblPr" | "tblPrEx" | "tblGrid" => original.to_string(),
        "pPr" => format!("{original}{}{}", keep(&["rPr"]), keep(&["sectPr"])),
        "sectPr" => format!(
            "{}{original}",
            keep(&["headerReference", "footerReference"])
        ),
        "trPr" => format!("{original}{}", keep(&["ins", "del"])),
        "tcPr" => format!("{original}{}", keep(&CELL_MARKS)),
        other => return Err(format!("no property rule for w:{other}")),
    })
}

/// Range markup inside dropped content, in document order, as its own
/// tags; everything else — runs, proofing marks, nested containers — is
/// gone.
fn hoist_markers(content: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(content);
    reader.config_mut().trim_text(false);
    let mut hoisted = String::new();
    let mut open: Vec<(bool, usize)> = Vec::new();
    loop {
        let before = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) => {
                let local = local_name(element.name().as_ref());
                open.push((HOISTED.contains(&local.as_str()), before));
            }
            Event::End(_) => {
                if let Some((true, start)) = open.pop() {
                    hoisted.push_str(&content[start..reader.buffer_position() as usize]);
                }
            }
            Event::Empty(element) => {
                let local = local_name(element.name().as_ref());
                if HOISTED.contains(&local.as_str()) {
                    hoisted.push_str(&content[before..reader.buffer_position() as usize]);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(hoisted)
}

/// Run a plan over the part it was computed for.
pub(crate) fn resolve(xml: &str, plan: &Plan) -> Result<Resolution, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut resolver = Resolver {
        src: xml,
        plan,
        stack: vec![Frame {
            local: String::new(),
            qname: String::new(),
            start: 0,
            content_start: 0,
            out_start: None,
            merge: false,
            remove_row: false,
            rebuild: None,
            pending: None,
            surviving_paragraphs: 0,
            rows: 0,
            rows_removed: 0,
            first_ordinal: 0,
            paragraph_above: None,
            row_above: None,
            container_above: None,
        }],
        resolution: Resolution::default(),
        ordinals: wml::ParagraphOrdinals::default(),
        out: String::new(),
        emitted_to: 0,
        dirty: false,
    };
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?;
        let closed = resolver.ordinals.close(&event);
        match event {
            Event::Start(element) => {
                let local = local_name(element.name().as_ref());
                if local != "p" {
                    resolver.flush_pending();
                }
                if local == "tr" {
                    if let Some(parent) = resolver.stack.last_mut() {
                        parent.rows += 1;
                    }
                }
                let content_start = reader.buffer_position() as usize;
                let (paragraph_above, row_above, container_above) = resolver.nearest_above();
                // A container that keeps its content loses only its tags.
                // Dropping the start tag now leaves the content to be
                // copied once; cutting it back and re-emitting it at close
                // copied everything inside once per level of nesting.
                if resolver
                    .planned(before)
                    .is_some_and(|planned| planned.action == Action::Unwrap)
                {
                    resolver.emit(before, content_start, "");
                }
                resolver.stack.push(Frame {
                    local,
                    qname: String::from_utf8_lossy(element.name().as_ref()).into_owned(),
                    start: before,
                    content_start,
                    out_start: None,
                    merge: false,
                    remove_row: false,
                    rebuild: None,
                    pending: None,
                    surviving_paragraphs: 0,
                    rows: 0,
                    rows_removed: 0,
                    first_ordinal: resolver.ordinals.next(),
                    paragraph_above,
                    row_above,
                    container_above,
                });
            }
            Event::Empty(element) => {
                let local = local_name(element.name().as_ref());
                let end = reader.buffer_position() as usize;
                let (paragraph_above, row_above, container_above) = resolver.nearest_above();
                if local == "p" {
                    // A self-closed `<w:p/>` opens and closes here: a
                    // frame with no content, closed at once, so a pending
                    // paragraph joins it as it would any next paragraph.
                    let frame = Frame {
                        local,
                        qname: String::from_utf8_lossy(element.name().as_ref()).into_owned(),
                        start: before,
                        content_start: end,
                        out_start: None,
                        merge: false,
                        remove_row: false,
                        rebuild: None,
                        pending: None,
                        surviving_paragraphs: 0,
                        rows: 0,
                        rows_removed: 0,
                        first_ordinal: resolver.ordinals.next(),
                        paragraph_above,
                        row_above,
                        container_above,
                    };
                    resolver.close(frame, end, end, closed)?;
                    continue;
                }
                if !is_marker_between_paragraphs(&local) {
                    resolver.flush_pending();
                }
                let mut replacement: Option<String> = None;
                if let Some(planned) = resolver.planned(before) {
                    replacement = Some(match planned.action {
                        Action::Restore => {
                            if let Some(parent) = resolver.stack.last_mut() {
                                parent.rebuild = Some(String::new());
                            }
                            String::new()
                        }
                        _ => String::new(),
                    });
                    resolver.fire(planned);
                    resolver.flag_ancestor(planned.action, (paragraph_above, row_above));
                } else if matches!(local.as_str(), "delText" | "delInstrText")
                    && resolver.renames_deleted_text(container_above)
                {
                    let qname = String::from_utf8_lossy(element.name().as_ref()).into_owned();
                    let attributes = &xml[before + 1 + qname.len()..end - 2];
                    replacement = Some(format!("<{}{attributes}/>", renamed_text_tag(&qname)));
                    resolver.resolution.changed = true;
                }
                if let Some(replacement) = replacement {
                    resolver.emit(before, end, &replacement);
                }
            }
            Event::End(_) => {
                resolver.flush_pending();
                let frame = resolver
                    .stack
                    .pop()
                    .ok_or_else(|| "end tag without a start tag".to_string())?;
                resolver.close(frame, before, reader.buffer_position() as usize, closed)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if resolver.stack.len() != 1 {
        return Err(format!(
            "the part ends with {} element(s) still open",
            resolver.stack.len() - 1
        ));
    }
    resolver.flush_pending();
    let mut resolution = resolver.resolution;
    resolution.xml = if resolver.dirty {
        let mut out = resolver.out;
        out.push_str(&xml[resolver.emitted_to..]);
        out
    } else {
        xml.to_string()
    };
    resolution.merged_paragraph_ordinals.sort_unstable();
    resolution.removed_paragraph_ordinals.sort_unstable();
    resolution.removed_paragraph_ordinals.dedup();
    resolution.changed_paragraph_ordinals.sort_unstable();
    resolution.changed_paragraph_ordinals.dedup();
    Ok(resolution)
}

/// The text the reader would concatenate for each surviving paragraph of a
/// part once `plan` has run — computed from the source XML and the plan
/// alone, never from the resolver, so the reopened document is checked
/// against an independent expectation. `removed` are further ordinals the
/// caller knows will go: a cascaded note's paragraphs, and the ones the
/// resolver dropped as empty (which the caller has checked really were).
pub(crate) fn expected_texts(
    xml: &str,
    plan: &Plan,
    removed: &BTreeSet<usize>,
) -> Result<Vec<(usize, String)>, String> {
    let spans = wml::paragraph_spans(xml)?;
    let dropping: BTreeSet<usize> = plan
        .actions
        .iter()
        .filter(|(_, planned)| matches!(planned.action, Action::DropContent | Action::RemoveRow))
        .map(|(start, _)| *start)
        .collect();
    let mut texts: Vec<String> = Vec::with_capacity(spans.len());
    for span in &spans {
        let paragraph = &xml[span.start..span.end];
        let mut text = String::new();
        for run in wml::run_spans(paragraph)? {
            if !run.recorded {
                continue;
            }
            let dropped = run
                .parents
                .iter()
                .any(|parent| dropping.contains(&(span.start + parent.start)));
            if !dropped {
                text.push_str(&run.text);
            }
        }
        texts.push(text);
    }
    let mut gone: BTreeSet<usize> = removed.clone();
    for (first, end) in &plan.removed_rows {
        gone.extend(*first..*end);
    }
    let mut merges = plan.merges.clone();
    merges.sort_unstable();
    for ordinal in merges {
        if ordinal + 1 < texts.len() {
            let carried = std::mem::take(&mut texts[ordinal]);
            texts[ordinal + 1].insert_str(0, &carried);
            gone.insert(ordinal);
        }
    }
    Ok(texts
        .into_iter()
        .enumerate()
        .filter(|(ordinal, _)| !gone.contains(ordinal))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    fn body(inner: &str) -> String {
        format!(r#"<w:document {W}><w:body>{inner}<w:sectPr/></w:body></w:document>"#)
    }

    fn run_plan(
        xml: &str,
        verb: DocxReviewVerb,
        by_author: Option<&str>,
    ) -> Result<Plan, Vec<String>> {
        let index = revision_index(xml).unwrap();
        plan(
            &index,
            verb,
            &Selector {
                paragraph: None,
                by_author,
            },
        )
    }

    fn apply(xml: &str, verb: DocxReviewVerb) -> Resolution {
        let plan = run_plan(xml, verb, None).unwrap_or_else(|refusals| panic!("{refusals:?}"));
        resolve(xml, &plan).unwrap()
    }

    fn apply_by(xml: &str, verb: DocxReviewVerb, author: &str) -> Resolution {
        let plan =
            run_plan(xml, verb, Some(author)).unwrap_or_else(|refusals| panic!("{refusals:?}"));
        resolve(xml, &plan).unwrap()
    }

    fn refusals(xml: &str, verb: DocxReviewVerb) -> Vec<String> {
        run_plan(xml, verb, None).err().unwrap_or_default()
    }

    fn inner_body(xml: &str) -> &str {
        let start = xml.find("<w:body>").unwrap() + "<w:body>".len();
        let end = xml.find("<w:sectPr/></w:body>").unwrap();
        &xml[start..end]
    }

    use DocxReviewVerb::{Accept, Reject};

    // H1: a paragraph-mark deletion in Word's shape.
    #[test]
    fn a_deleted_paragraph_mark_joins_the_next_paragraph_on_accept_and_stays_on_reject() {
        let xml = body(
            r#"<w:p><w:pPr><w:pStyle w:val="A"/><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>First</w:t></w:r></w:p><w:p w14:paraId="B"><w:pPr><w:pStyle w:val="B"/></w:pPr><w:r><w:t>Second</w:t></w:r></w:p>"#,
        );
        let accepted = apply(&xml, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:p w14:paraId="B"><w:pPr><w:pStyle w:val="B"/></w:pPr><w:r><w:t>First</w:t></w:r><w:r><w:t>Second</w:t></w:r></w:p>"#
        );
        assert_eq!(accepted.merged_paragraph_ordinals, vec![0]);
        assert_eq!(accepted.resolved["paragraph_mark_deletion"], 1);
        let rejected = apply(&xml, Reject);
        assert_eq!(
            inner_body(&rejected.xml),
            r#"<w:p><w:pPr><w:pStyle w:val="A"/><w:rPr></w:rPr></w:pPr><w:r><w:t>First</w:t></w:r></w:p><w:p w14:paraId="B"><w:pPr><w:pStyle w:val="B"/></w:pPr><w:r><w:t>Second</w:t></w:r></w:p>"#
        );
        assert!(rejected.merged_paragraph_ordinals.is_empty());
    }

    // H2: Word's split shape (ins on the FIRST paragraph's mark) and a chain.
    #[test]
    fn an_inserted_paragraph_mark_is_dropped_on_accept_and_merges_on_reject_including_chains() {
        let split = body(
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>One</w:t></w:r></w:p><w:p><w:ins w:id="2" w:author="R"><w:r><w:t>Two</w:t></w:r></w:ins></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply(&split, Accept).xml),
            r#"<w:p><w:pPr><w:rPr></w:rPr></w:pPr><w:r><w:t>One</w:t></w:r></w:p><w:p><w:r><w:t>Two</w:t></w:r></w:p>"#
        );
        let rejected = apply(&split, Reject);
        assert_eq!(
            inner_body(&rejected.xml),
            r#"<w:p><w:r><w:t>One</w:t></w:r></w:p>"#
        );
        assert_eq!(rejected.merged_paragraph_ordinals, vec![0]);
        let chain = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p><w:p><w:pPr><w:rPr><w:del w:id="2" w:author="R"/></w:rPr></w:pPr><w:r><w:t>B</w:t></w:r></w:p><w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:t>C</w:t></w:r></w:p>"#,
        );
        let accepted = apply(&chain, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:t>A</w:t></w:r><w:r><w:t>B</w:t></w:r><w:r><w:t>C</w:t></w:r></w:p>"#
        );
        assert_eq!(accepted.merged_paragraph_ordinals, vec![0, 1]);
    }

    // H3: nothing follows the paragraph.
    #[test]
    fn a_mark_removal_with_no_following_paragraph_drops_or_keeps_by_content() {
        let last_and_empty = body(
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:del w:id="2" w:author="R"><w:r><w:delText>gone</w:delText></w:r></w:del></w:p>"#,
        );
        let accepted = apply(&last_and_empty, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p>"#
        );
        assert_eq!(accepted.removed_paragraph_ordinals, vec![1]);
        assert!(accepted.warnings.is_empty());

        let with_bookmark = body(
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:bookmarkStart w:id="3" w:name="k"/><w:bookmarkEnd w:id="3"/></w:p>"#,
        );
        let accepted = apply(&with_bookmark, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr></w:rPr></w:pPr><w:bookmarkStart w:id="3" w:name="k"/><w:bookmarkEnd w:id="3"/></w:p>"#
        );
        assert!(accepted.removed_paragraph_ordinals.is_empty());
        assert_eq!(accepted.warnings.len(), 1);
        assert!(
            accepted.warnings[0].contains("paragraph 1"),
            "{:?}",
            accepted.warnings
        );
        assert!(accepted.warnings[0].contains("w:body"));

        let cell = body(
            r#"<w:tbl><w:tr><w:tc><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:del w:id="2" w:author="R"><w:r><w:delText>x</w:delText></w:r></w:del></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let accepted = apply(&cell, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:tbl><w:tr><w:tc><w:p><w:pPr><w:rPr></w:rPr></w:pPr></w:p></w:tc></w:tr></w:tbl>"#
        );
        assert!(accepted.warnings[0].contains("w:tc"));

        let before_table = body(
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>Text</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let accepted = apply(&before_table, Accept);
        assert!(inner_body(&accepted.xml).starts_with(
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr></w:rPr></w:pPr><w:r><w:t>Text</w:t></w:r></w:p><w:tbl>"#
        ));
        assert_eq!(accepted.warnings.len(), 1);

        let section = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr><w:sectPr><w:type w:val="nextPage"/></w:sectPr></w:pPr><w:r><w:t>Text</w:t></w:r></w:p><w:p><w:r><w:t>Next</w:t></w:r></w:p>"#,
        );
        let refused = refusals(&section, Accept);
        assert_eq!(refused.len(), 1);
        assert!(refused[0].contains("section properties"), "{refused:?}");

        let index = revision_index(&last_and_empty).unwrap();
        let paragraph = index.revisions[0].paragraph_start.unwrap();
        let error = plan(
            &index,
            Accept,
            &Selector {
                paragraph: Some(paragraph),
                by_author: None,
            },
        )
        .unwrap_err();
        assert!(error[0].contains("exact revision identity"), "{error:?}");
        // The other two mark cases are fine within a paragraph slice.
        let index = revision_index(&split_for_scope()).unwrap();
        let paragraph = index.revisions[0].paragraph_start.unwrap();
        let scoped = plan(
            &index,
            Accept,
            &Selector {
                paragraph: Some(paragraph),
                by_author: None,
            },
        )
        .unwrap();
        assert_eq!(scoped.actions.len(), 1);
    }

    fn split_for_scope() -> String {
        body(
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>One</w:t></w:r></w:p><w:p><w:r><w:t>Two</w:t></w:r></w:p>"#,
        )
    }

    // H4: run property change.
    #[test]
    fn a_run_property_change_is_dropped_on_accept_and_restored_on_reject() {
        let xml = body(
            r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="1" w:author="R" w:date="2026-09-08T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply(&xml, Accept).xml),
            r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>x</w:t></w:r></w:p>"#
        );
        let rejected = apply(&xml, Reject);
        assert_eq!(
            inner_body(&rejected.xml),
            r#"<w:p><w:r><w:rPr><w:i/></w:rPr><w:t>x</w:t></w:r></w:p>"#
        );
        assert_eq!(rejected.resolved["run_property_change"], 1);
        let untouched = apply_by(&xml, Accept, "Nobody");
        assert!(!untouched.changed);
        assert_eq!(untouched.xml, xml);
    }

    // H5: paragraph property change keeps rPr and sectPr; mark order.
    #[test]
    fn a_paragraph_property_change_rebuilds_ppr_in_schema_order() {
        let xml = body(
            r#"<w:p><w:pPr><w:jc w:val="center"/><w:rPr><w:b/></w:rPr><w:sectPr><w:type w:val="nextPage"/></w:sectPr><w:pPrChange w:id="1" w:author="R"><w:pPr><w:jc w:val="left"/><w:ind w:left="1"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply(&xml, Reject).xml),
            r#"<w:p><w:pPr><w:jc w:val="left"/><w:ind w:left="1"/><w:rPr><w:b/></w:rPr><w:sectPr><w:type w:val="nextPage"/></w:sectPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#
        );
        assert_eq!(
            inner_body(&apply(&xml, Accept).xml),
            r#"<w:p><w:pPr><w:jc w:val="center"/><w:rPr><w:b/></w:rPr><w:sectPr><w:type w:val="nextPage"/></w:sectPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#
        );
        let mark = body(
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="A"/><w:b/><w:rPrChange w:id="2" w:author="R"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply_by(&mark, Reject, "R").xml),
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="A"/><w:i/></w:rPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#
        );
        let history = body(
            r#"<w:p><w:pPr><w:pPrChange w:id="1" w:author="R"><w:pPr><w:rPr><w:ins w:id="2" w:author="R"/></w:rPr></w:pPr></w:pPrChange></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        );
        for verb in [Accept, Reject] {
            let refused = refusals(&history, verb);
            assert_eq!(refused.len(), 1, "{refused:?}");
            assert!(refused[0].contains("original snapshot"), "{refused:?}");
        }
    }

    // H6: section property change keeps header references first.
    #[test]
    fn a_section_property_change_keeps_header_references_first() {
        let xml = body(
            r#"<w:p><w:r><w:t>x</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rId1"/><w:pgSz w:w="1"/><w:sectPrChange w:id="1" w:author="R"><w:sectPr><w:pgSz w:w="2"/></w:sectPr></w:sectPrChange></w:sectPr>"#,
        )
        .replace("<w:sectPr/></w:body>", "</w:body>");
        let rejected = apply(&xml, Reject);
        assert!(
            rejected.xml.contains(
                r#"<w:sectPr><w:headerReference w:type="default" r:id="rId1"/><w:pgSz w:w="2"/></w:sectPr>"#
            ),
            "{}",
            rejected.xml
        );
        assert!(apply(&xml, Accept)
            .xml
            .contains(r#"<w:sectPr><w:headerReference w:type="default" r:id="rId1"/><w:pgSz w:w="1"/></w:sectPr>"#));
    }

    fn move_document() -> String {
        body(
            r#"<w:p><w:moveFromRangeStart w:id="10" w:name="m1" w:author="R"/><w:moveFrom w:id="11" w:author="R"><w:r><w:t>moved</w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="10"/><w:r><w:t> stays</w:t></w:r></w:p><w:p><w:moveToRangeStart w:id="12" w:name="m1" w:author="R"/><w:moveTo w:id="13" w:author="R"><w:r><w:t>moved</w:t></w:r></w:moveTo><w:moveToRangeEnd w:id="12"/></w:p>"#,
        )
    }

    // H7: moves.
    #[test]
    fn a_move_resolves_as_one_change_or_is_refused() {
        let xml = move_document();
        let accepted = apply(&xml, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:p><w:r><w:t> stays</w:t></w:r></w:p><w:p><w:r><w:t>moved</w:t></w:r></w:p>"#
        );
        assert_eq!(accepted.resolved["move_source"], 1);
        assert_eq!(accepted.resolved["move_destination"], 1);
        assert_eq!(
            inner_body(&apply(&xml, Reject).xml),
            r#"<w:p><w:r><w:t>moved</w:t></w:r><w:r><w:t> stays</w:t></w:r></w:p><w:p></w:p>"#
        );
        let index = revision_index(&xml).unwrap();
        assert_eq!(index.counted(), 2, "markers are not counted");
        let first = index.revisions[0].paragraph_start.unwrap();
        let error = plan(
            &index,
            Accept,
            &Selector {
                paragraph: Some(first),
                by_author: None,
            },
        )
        .unwrap_err();
        assert!(error[0].contains("move \"m1\""), "{error:?}");
        let mismatched = xml.replace(
            r#"<w:moveTo w:id="13" w:author="R">"#,
            r#"<w:moveTo w:id="13" w:author="E">"#,
        );
        let error = run_plan(&mismatched, Accept, Some("R")).unwrap_err();
        assert!(error[0].contains("move \"m1\""), "{error:?}");
        let unpaired = body(
            r#"<w:p><w:moveFrom w:id="11" w:author="R"><w:r><w:t>moved</w:t></w:r></w:moveFrom></w:p>"#,
        );
        let plan = run_plan(&unpaired, Accept, None).unwrap();
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].contains("deletion"), "{:?}", plan.warnings);
        assert_eq!(
            inner_body(&resolve(&unpaired, &plan).unwrap().xml),
            "<w:p></w:p>"
        );
    }

    // H8: nested ins(A) > del(B), six verb × filter cases.
    #[test]
    fn nested_revisions_resolve_inner_first_by_verb_and_author() {
        let xml = body(
            r#"<w:p><w:ins w:id="1" w:author="A"><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#,
        );
        let cases: [(DocxReviewVerb, Option<&str>, &str); 6] = [
            (Accept, None, r#"<w:p><w:r><w:t>new</w:t></w:r></w:p>"#),
            (
                Accept,
                Some("A"),
                r#"<w:p><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:p>"#,
            ),
            (
                Accept,
                Some("B"),
                r#"<w:p><w:ins w:id="1" w:author="A"><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#,
            ),
            (Reject, None, r#"<w:p></w:p>"#),
            (Reject, Some("A"), r#"<w:p></w:p>"#),
            (
                Reject,
                Some("B"),
                r#"<w:p><w:ins w:id="1" w:author="A"><w:r><w:t>old</w:t></w:r><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#,
            ),
        ];
        for (verb, author, expected) in cases {
            let resolution = match author {
                None => apply(&xml, verb),
                Some(author) => apply_by(&xml, verb, author),
            };
            assert_eq!(
                inner_body(&resolution.xml),
                expected,
                "{verb:?} by {author:?}"
            );
        }
    }

    // H8b: a revision the selector skipped but a dropped container took.
    #[test]
    fn a_revision_removed_with_dropped_content_is_counted_apart_from_remaining() {
        let xml = body(
            r#"<w:p><w:ins w:id="1" w:author="A"><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#,
        );
        let plan = run_plan(&xml, Reject, Some("A")).unwrap();
        assert_eq!((plan.remaining, plan.removed_with_content), (0, 1));
        assert_eq!(
            inner_body(&resolve(&xml, &plan).unwrap().xml),
            "<w:p></w:p>"
        );
        // Accepting A's insertion keeps B's deletion: remaining, not removed.
        let plan = run_plan(&xml, Accept, Some("A")).unwrap();
        assert_eq!((plan.remaining, plan.removed_with_content), (1, 0));
        // A row deletion takes the insertion inside it.
        let row = table(
            r#"<w:tr><w:trPr><w:del w:id="1" w:author="A"/></w:trPr><w:tc><w:p><w:ins w:id="2" w:author="B"><w:r><w:t>x</w:t></w:r></w:ins></w:p></w:tc></w:tr>"#,
        );
        let plan = run_plan(&row, Accept, Some("A")).unwrap();
        assert_eq!((plan.remaining, plan.removed_with_content), (0, 1));
        assert!(revision_index(&resolve(&row, &plan).unwrap().xml)
            .unwrap()
            .is_empty());
    }

    // H9: hoisting.
    #[test]
    fn dropped_content_hoists_range_markers_and_discards_proofing_marks() {
        let xml = body(
            r#"<w:p><w:del w:id="1" w:author="R"><w:r><w:delText>a</w:delText></w:r><w:bookmarkStart w:id="5" w:name="k"/><w:proofErr w:type="spellStart"/><w:r><w:delText>b</w:delText></w:r><w:commentRangeEnd w:id="0"/><w:bookmarkEnd w:id="5"/></w:del></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply(&xml, Accept).xml),
            r#"<w:p><w:bookmarkStart w:id="5" w:name="k"/><w:commentRangeEnd w:id="0"/><w:bookmarkEnd w:id="5"/></w:p>"#
        );
    }

    // H10: refusals in dropped content, all listed at once.
    #[test]
    fn dropped_content_refuses_comment_references_unbalanced_fields_and_math_together() {
        let xml = body(
            r#"<w:p><w:del w:id="1" w:author="R"><w:r><w:commentReference w:id="7"/></w:r></w:del><w:del w:id="2" w:author="R"><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:del><m:oMath><w:del w:id="3" w:author="R"><w:r><w:delText>x</w:delText></w:r></w:del></m:oMath></w:p>"#,
        );
        let refused = refusals(&xml, Accept);
        assert_eq!(refused.len(), 3, "{refused:?}");
        assert!(refused[0].contains("comment reference 7") && refused[0].contains("Word first"));
        assert!(refused[1].contains("unbalanced"));
        assert!(refused[2].contains("math revisions are not supported"));
        let balanced = body(
            r#"<w:p><w:del w:id="1" w:author="R"><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:delInstrText> PAGE </w:delInstrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:del></w:p>"#,
        );
        assert_eq!(inner_body(&apply(&balanced, Accept).xml), "<w:p></w:p>");
        assert_eq!(
            inner_body(&apply(&balanced, Reject).xml),
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
        );
        let footnoted = body(
            r#"<w:p><w:del w:id="1" w:author="R"><w:r><w:footnoteReference w:id="3"/></w:r></w:del></w:p>"#,
        );
        let plan = run_plan(&footnoted, Accept, None).unwrap();
        assert_eq!(plan.notes_to_remove, vec![("footnote", "3".to_string())]);
    }

    /// Nested containers share one reference list. Each keeps the range of
    /// its own content, and a field that dips below an outer container's
    /// starting depth inside an inner one unbalances both.
    #[test]
    fn nested_containers_keep_their_own_references_and_field_balance() {
        let xml = body(
            r#"<w:p><w:del w:id="1" w:author="R"><w:r><w:commentReference w:id="7"/></w:r><w:ins w:id="2" w:author="S"><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:footnoteReference w:id="3"/></w:r></w:ins><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:del><w:ins w:id="4" w:author="S"><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:ins><w:r><w:endnoteReference w:id="5"/></w:r></w:p>"#,
        );
        let index = revision_index(&xml).unwrap();
        let content = |id: &str| {
            let revision = index
                .revisions
                .iter()
                .find(|revision| revision.id.as_deref() == Some(id))
                .unwrap();
            (
                index.references(&revision.content).to_vec(),
                revision.content.field_unbalanced,
            )
        };
        let comment = ContentReference::Comment("7".into());
        let footnote = ContentReference::Note("footnote", "3".into());
        assert_eq!(content("1"), (vec![comment, footnote.clone()], true));
        assert_eq!(content("2"), (vec![footnote], true));
        assert_eq!(content("4"), (vec![], false));
        // Outside every container and row: never a dropped reference.
        assert_eq!(index.references.len(), 2);

        // Inside an insertion a rejection drops, an inner one is still
        // checked for its own field balance.
        let xml = body(
            r#"<w:p><w:ins w:id="1" w:author="R"><w:ins w:id="2" w:author="R"><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:ins><w:r><w:fldChar w:fldCharType="end"/></w:r></w:ins></w:p>"#,
        );
        let refused = refusals(&xml, Reject);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(
            refused[0].contains("id 2") && refused[0].contains("unbalanced"),
            "{refused:?}"
        );
    }

    // H11: containers without rules pass through.
    #[test]
    fn hyperlinks_content_controls_and_fields_pass_through_around_resolved_content() {
        let xml = body(
            r#"<w:p><w:hyperlink r:id="r1"><w:r><w:t>link </w:t></w:r><w:ins w:id="1" w:author="R"><w:r><w:t>added</w:t></w:r></w:ins></w:hyperlink><w:hyperlink r:id="r2"><w:ins w:id="2" w:author="R"><w:r><w:t>only</w:t></w:r></w:ins></w:hyperlink><w:fldSimple w:instr=" PAGE "><w:del w:id="3" w:author="R"><w:r><w:delText>1</w:delText></w:r></w:del></w:fldSimple></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply(&xml, Accept).xml),
            r#"<w:p><w:hyperlink r:id="r1"><w:r><w:t>link </w:t></w:r><w:r><w:t>added</w:t></w:r></w:hyperlink><w:hyperlink r:id="r2"><w:r><w:t>only</w:t></w:r></w:hyperlink><w:fldSimple w:instr=" PAGE "></w:fldSimple></w:p>"#
        );
        assert_eq!(
            inner_body(&apply(&xml, Reject).xml),
            r#"<w:p><w:hyperlink r:id="r1"><w:r><w:t>link </w:t></w:r></w:hyperlink><w:hyperlink r:id="r2"></w:hyperlink><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>"#
        );
        let sdt = body(
            r#"<w:sdt><w:sdtContent><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r></w:p></w:sdtContent></w:sdt>"#,
        );
        assert_eq!(
            inner_body(&apply(&sdt, Accept).xml),
            r#"<w:sdt><w:sdtContent><w:p><w:r><w:t>A</w:t></w:r><w:r><w:t>B</w:t></w:r></w:p></w:sdtContent></w:sdt>"#
        );
    }

    // H11b: markers between two paragraphs a mark merge joins.
    #[test]
    fn markers_between_merged_paragraphs_land_inside_the_joined_paragraph_after_the_first() {
        let xml = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p><w:bookmarkStart w:id="3" w:name="k"/><w:proofErr w:type="spellStart"/><w:p><w:r><w:t>B</w:t></w:r></w:p><w:bookmarkEnd w:id="3"/>"#,
        );
        let accepted = apply(&xml, Accept);
        assert_eq!(
            inner_body(&accepted.xml),
            r#"<w:p><w:r><w:t>A</w:t></w:r><w:bookmarkStart w:id="3" w:name="k"/><w:proofErr w:type="spellStart"/><w:r><w:t>B</w:t></w:r></w:p><w:bookmarkEnd w:id="3"/>"#
        );
        assert_eq!(accepted.merged_paragraph_ordinals, vec![0]);
        // A chain carries the markers of every join, and a marker the
        // same pass drops (a move range end) is not carried.
        let chain = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p><w:commentRangeStart w:id="0"/><w:p><w:pPr><w:rPr><w:del w:id="2" w:author="R"/></w:rPr></w:pPr><w:r><w:t>B</w:t></w:r></w:p><w:commentRangeEnd w:id="0"/><w:p><w:r><w:t>C</w:t></w:r></w:p>"#,
        );
        assert_eq!(
            inner_body(&apply(&chain, Accept).xml),
            r#"<w:p><w:r><w:t>A</w:t></w:r><w:commentRangeStart w:id="0"/><w:r><w:t>B</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:t>C</w:t></w:r></w:p>"#
        );
        // Whitespace alone between the paragraphs is not moved inside.
        let spaced = xml.replace(
            r#"</w:p><w:bookmarkStart w:id="3" w:name="k"/><w:proofErr w:type="spellStart"/><w:p>"#,
            "</w:p>\n<w:p>",
        );
        assert_eq!(
            inner_body(&apply(&spaced, Accept).xml),
            "\n<w:p><w:r><w:t>A</w:t></w:r><w:r><w:t>B</w:t></w:r></w:p><w:bookmarkEnd w:id=\"3\"/>"
        );
        // The pending paragraph nothing follows is kept where it stood,
        // before the markers after it.
        let last = body(
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>Text</w:t></w:r></w:p><w:bookmarkStart w:id="3" w:name="k"/><w:bookmarkEnd w:id="3"/>"#,
        );
        assert_eq!(
            inner_body(&apply(&last, Accept).xml),
            r#"<w:p><w:r><w:t>Keep</w:t></w:r></w:p><w:p><w:pPr><w:rPr></w:rPr></w:pPr><w:r><w:t>Text</w:t></w:r></w:p><w:bookmarkStart w:id="3" w:name="k"/><w:bookmarkEnd w:id="3"/>"#
        );
    }

    fn table(rows: &str) -> String {
        body(&format!(
            r#"<w:p><w:r><w:t>before</w:t></w:r></w:p><w:tbl><w:tblPr><w:tblW w:w="1"/></w:tblPr><w:tblGrid><w:gridCol w:w="1"/></w:tblGrid>{rows}</w:tbl>"#
        ))
    }

    // H12: tables.
    #[test]
    fn row_and_cell_revisions_resolve_or_refuse_by_verb() {
        let deleted_row = table(
            r#"<w:tr><w:tc><w:p><w:r><w:t>keep</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:trPr><w:del w:id="1" w:author="R"/></w:trPr><w:tc><w:p><w:r><w:delText>gone</w:delText></w:r></w:p></w:tc></w:tr>"#,
        );
        // Deleted text with only the row mark and no w:del around it is an
        // orphan to the index: the row's deletion does not attribute runs.
        let index = revision_index(&deleted_row).unwrap();
        assert_eq!(index.orphans.len(), 1);
        let deleted_row = deleted_row.replace(
            "<w:r><w:delText>gone</w:delText></w:r>",
            r#"<w:del w:id="2" w:author="R"><w:r><w:delText>gone</w:delText></w:r></w:del>"#,
        );
        let accepted = apply(&deleted_row, Accept);
        assert!(
            accepted.xml.contains(
                r#"<w:tbl><w:tblPr><w:tblW w:w="1"/></w:tblPr><w:tblGrid><w:gridCol w:w="1"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>keep</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
            ),
            "{}",
            accepted.xml
        );
        assert_eq!(accepted.removed_rows, 1);
        assert_eq!(accepted.removed_paragraph_ordinals, vec![2]);
        assert_eq!(accepted.resolved["row_deletion"], 1);
        let rejected = apply(&deleted_row, Reject);
        assert!(rejected.xml.contains(r#"<w:tr><w:trPr></w:trPr><w:tc><w:p><w:r><w:t>gone</w:t></w:r></w:p></w:tc></w:tr>"#), "{}", rejected.xml);

        let inserted_row = table(
            r#"<w:tr><w:trPr><w:ins w:id="1" w:author="R"/></w:trPr><w:tc><w:p><w:r><w:t>new</w:t></w:r></w:p></w:tc></w:tr>"#,
        );
        let rejected = apply(&inserted_row, Reject);
        assert_eq!(
            inner_body(&rejected.xml),
            r#"<w:p><w:r><w:t>before</w:t></w:r></w:p>"#
        );
        assert_eq!(rejected.removed_tables, 1);
        assert!(rejected.warnings[0].contains("every row"));
        assert!(apply(&inserted_row, Accept)
            .xml
            .contains("<w:tr><w:trPr></w:trPr>"));

        let cells = table(
            r#"<w:tr><w:tc><w:tcPr><w:cellIns w:id="1" w:author="R"/></w:tcPr><w:p><w:r><w:t>i</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:cellDel w:id="2" w:author="R"/></w:tcPr><w:p><w:r><w:t>d</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:cellMerge w:id="3" w:author="R"/></w:tcPr><w:p><w:r><w:t>m</w:t></w:r></w:p></w:tc></w:tr>"#,
        );
        let refused = refusals(&cells, Accept);
        assert_eq!(refused.len(), 1);
        assert!(refused[0].contains("cellDel") && refused[0].contains("deletion"));
        let refused = refusals(&cells, Reject);
        assert_eq!(refused.len(), 2, "{refused:?}");
        let only_ins = cells
            .replace(r#"<w:cellDel w:id="2" w:author="R"/>"#, "")
            .replace(r#"<w:cellMerge w:id="3" w:author="R"/>"#, "");
        assert!(apply(&only_ins, Accept).xml.contains("<w:tcPr></w:tcPr>"));

        let changes = body(
            r#"<w:tbl><w:tblPr><w:tblW w:w="1"/><w:tblPrChange w:id="1" w:author="R"><w:tblPr><w:tblW w:w="2"/></w:tblPr></w:tblPrChange></w:tblPr><w:tblGrid><w:gridCol w:w="1"/><w:tblGridChange w:id="2"><w:tblGrid><w:gridCol w:w="2"/></w:tblGrid></w:tblGridChange></w:tblGrid><w:tr><w:tblPrEx><w:tblW w:w="3"/><w:tblPrExChange w:id="3" w:author="R"><w:tblPrEx><w:tblW w:w="4"/></w:tblPrEx></w:tblPrExChange></w:tblPrEx><w:trPr><w:trHeight w:val="1"/><w:ins w:id="4" w:author="A"/><w:trPrChange w:id="5" w:author="R"><w:trPr><w:trHeight w:val="2"/></w:trPr></w:trPrChange></w:trPr><w:tc><w:tcPr><w:tcW w:w="1"/><w:cellIns w:id="6" w:author="A"/><w:tcPrChange w:id="7" w:author="R"><w:tcPr><w:tcW w:w="2"/></w:tcPr></w:tcPrChange></w:tcPr><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        assert_eq!(
            inner_body(&apply_by(&changes, Accept, "R").xml),
            r#"<w:tbl><w:tblPr><w:tblW w:w="1"/></w:tblPr><w:tblGrid><w:gridCol w:w="1"/></w:tblGrid><w:tr><w:tblPrEx><w:tblW w:w="3"/></w:tblPrEx><w:trPr><w:trHeight w:val="1"/><w:ins w:id="4" w:author="A"/></w:trPr><w:tc><w:tcPr><w:tcW w:w="1"/><w:cellIns w:id="6" w:author="A"/></w:tcPr><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
        );
        assert_eq!(
            inner_body(&apply_by(&changes, Reject, "R").xml),
            r#"<w:tbl><w:tblPr><w:tblW w:w="2"/></w:tblPr><w:tblGrid><w:gridCol w:w="2"/></w:tblGrid><w:tr><w:tblPrEx><w:tblW w:w="4"/></w:tblPrEx><w:trPr><w:trHeight w:val="2"/><w:ins w:id="4" w:author="A"/></w:trPr><w:tc><w:tcPr><w:tcW w:w="2"/><w:cellIns w:id="6" w:author="A"/></w:tcPr><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
        );
        // The grid change follows the table's authored property changes.
        let by_a = run_plan(&changes, Accept, Some("A")).unwrap();
        assert!(!by_a
            .actions
            .keys()
            .any(|start| changes[*start..].starts_with("<w:tblGridChange")));
        let mixed = changes.replace(
            r#"<w:tcPrChange w:id="7" w:author="R">"#,
            r#"<w:tcPrChange w:id="7" w:author="A">"#,
        );
        let error = run_plan(&mixed, Accept, Some("R")).unwrap_err();
        assert!(
            error[0].contains("tblGridChange") && error[0].contains("mixed authors"),
            "{error:?}"
        );
        let no_filter = apply(&changes, Accept);
        assert_eq!(no_filter.resolved["table_grid_change"], 1);
        assert_eq!(no_filter.resolved["table_property_change"], 2);
    }

    // H13: numbering change.
    #[test]
    fn a_numbering_change_is_dropped_on_accept_and_refused_on_reject() {
        let xml = body(
            r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/><w:numberingChange w:id="1" w:author="R" w:original="2."/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        );
        assert!(apply(&xml, Accept)
            .xml
            .contains(r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#));
        let refused = refusals(&xml, Reject);
        assert!(refused[0].contains("previous display text"), "{refused:?}");
    }

    // H14: unexpected context.
    #[test]
    fn a_revision_where_the_schema_gives_none_is_refused_by_path() {
        let xml = body(
            r#"<w:tbl><w:tr><w:tc><w:tcPr><w:del w:id="1" w:author="R"/></w:tcPr><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let refused = refusals(&xml, Accept);
        assert_eq!(refused.len(), 1);
        assert!(
            refused[0].contains("w:document/w:body/w:tbl/w:tr/w:tc/w:tcPr/w:del"),
            "{refused:?}"
        );
        assert_eq!(revision_index(&xml).unwrap().counted(), 1);
    }

    // H15: byte identity outside the rewritten element.
    #[test]
    fn everything_outside_the_rewritten_paragraph_is_byte_identical() {
        let prefix = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="w" xmlns:w14="w14">
  <!-- comment --><w:body>
    <w:p w14:paraId="1"><w:r><w:t xml:space="preserve">first  </w:t></w:r></w:p>
    "#;
        let changed =
            r#"<w:p><w:ins w:id="1" w:author="R"><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#;
        let suffix = r#"
    <w:p><w:r><w:t>last &amp; more</w:t></w:r></w:p><![CDATA[keep]]>
  <w:sectPr/></w:body></w:document>
"#;
        let xml = format!("{prefix}{changed}{suffix}");
        let resolution = apply(&xml, Accept);
        assert_eq!(
            resolution.xml,
            format!("{prefix}<w:p><w:r><w:t>new</w:t></w:r></w:p>{suffix}")
        );
    }

    // H16: idempotence.
    #[test]
    fn resolving_the_output_again_changes_nothing() {
        let xml = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:del w:id="2" w:author="R"><w:r><w:delText>a</w:delText></w:r></w:del></w:p><w:p><w:ins w:id="3" w:author="R"><w:r><w:t>b</w:t></w:r></w:ins></w:p>"#,
        );
        let once = apply(&xml, Accept);
        assert!(once.changed);
        let index = revision_index(&once.xml).unwrap();
        assert!(index.is_empty(), "{index:?}");
        let again = apply(&once.xml, Accept);
        assert!(!again.changed);
        assert_eq!(again.xml, once.xml);
        assert!(again.resolved.is_empty());
    }

    // H20: orphan delText.
    #[test]
    fn deleted_text_outside_a_deletion_is_an_orphan() {
        let xml = body(r#"<w:p><w:r><w:delText>lost</w:delText></w:r></w:p>"#);
        let index = revision_index(&xml).unwrap();
        assert_eq!(index.orphans.len(), 1);
        assert!(index
            .paths
            .of(index.orphans[0].node)
            .ends_with("w:p/w:r/w:delText"));
        assert!(index.orphans[0].start > 0);
        let refused = refusals(&xml, Accept);
        assert!(refused[0].contains("no enclosing w:del"), "{refused:?}");
        let inside = body(
            r#"<w:p><w:ins w:id="1" w:author="A"><w:del w:id="2" w:author="B"><w:r><w:delText>ok</w:delText></w:r></w:del></w:ins></w:p>"#,
        );
        assert!(revision_index(&inside).unwrap().orphans.is_empty());
        // The refusal does not depend on the author filter: the verifier
        // would flag the orphan after the write either way.
        let with_insertion = body(
            r#"<w:p><w:r><w:delText>lost</w:delText></w:r></w:p><w:p><w:ins w:id="1" w:author="R"><w:r><w:t>x</w:t></w:r></w:ins></w:p>"#,
        );
        let refused = run_plan(&with_insertion, Accept, Some("R")).unwrap_err();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("no enclosing w:del"), "{refused:?}");
        // Nor on the paragraph scope: the verifier flags every orphan in
        // the part it reopens, so a scoped review that skipped it would
        // apply, write and then report the same defect as a failed check.
        let index = revision_index(&with_insertion).unwrap();
        let refused = plan(
            &index,
            Accept,
            &Selector {
                paragraph: index.revisions[0].paragraph_start,
                by_author: Some("R"),
            },
        )
        .unwrap_err();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("no enclosing w:del"), "{refused:?}");
    }

    #[test]
    fn expected_texts_follow_the_plan_not_the_resolver() {
        let xml = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="R"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r><w:del w:id="2" w:author="R"><w:r><w:delText>x</w:delText></w:r></w:del></w:p><w:p><w:ins w:id="3" w:author="R"><w:r><w:t>B</w:t></w:r></w:ins></w:p><w:tbl><w:tr><w:trPr><w:del w:id="4" w:author="R"/></w:trPr><w:tc><w:p><w:del w:id="5" w:author="R"><w:r><w:delText>row</w:delText></w:r></w:del></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let plan = run_plan(&xml, Accept, None).unwrap();
        assert_eq!(
            expected_texts(&xml, &plan, &BTreeSet::new()).unwrap(),
            vec![(1, "AB".to_string())]
        );
        let plan = run_plan(&xml, Reject, None).unwrap();
        assert_eq!(
            expected_texts(&xml, &plan, &BTreeSet::new()).unwrap(),
            vec![
                (0, "Ax".to_string()),
                (1, String::new()),
                (2, "row".to_string())
            ]
        );
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use std::time::{Duration, Instant};

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    /// `depth` block content controls wrapping one paragraph that holds
    /// `revisions` insertions, each referencing a footnote — the shape a
    /// crafted document uses to make every per-ancestor loop pay.
    fn nested(depth: usize, revisions: usize) -> String {
        let mut xml = format!(r#"<w:document {W}><w:body>"#);
        for _ in 0..depth {
            xml.push_str("<w:sdt><w:sdtPr/><w:sdtContent>");
        }
        xml.push_str("<w:p><w:hyperlink r:id=\"r1\">");
        for id in 0..revisions {
            xml.push_str(&format!(
                r#"<w:ins w:id="{id}" w:author="A"><w:r><w:footnoteReference w:id="{id}"/></w:r><w:r><w:t>x</w:t></w:r></w:ins>"#
            ));
        }
        xml.push_str("</w:hyperlink></w:p>");
        for _ in 0..depth {
            xml.push_str("</w:sdtContent></w:sdt>");
        }
        xml.push_str("<w:sectPr/></w:body></w:document>");
        xml
    }

    /// `depth` insertions nested one inside another, each holding a
    /// footnote reference, a whole field and a line of text: every
    /// container's content takes in everything beneath it.
    fn nested_containers(depth: usize) -> String {
        let text = "x".repeat(200);
        let mut xml = format!(r#"<w:document {W}><w:body><w:p>"#);
        for id in 0..depth {
            xml.push_str(&format!(
                r#"<w:ins w:id="{id}" w:author="A"><w:r><w:footnoteReference w:id="{id}"/></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t>{text}</w:t></w:r>"#
            ));
        }
        xml.push_str(&"</w:ins>".repeat(depth));
        xml.push_str("</w:p><w:sectPr/></w:body></w:document>");
        xml
    }

    /// `paragraphs` body paragraphs, each holding one insertion: the shape
    /// of a long reviewed document, where per-paragraph work adds up.
    fn flat(paragraphs: usize) -> String {
        let mut xml = format!(r#"<w:document {W}><w:body>"#);
        for id in 0..paragraphs {
            xml.push_str(&format!(
                r#"<w:p><w:r><w:t>Paragraph {id} keeps its text.</w:t></w:r><w:ins w:id="{id}" w:author="A"><w:r><w:t> One inserted sentence.</w:t></w:r></w:ins></w:p>"#
            ));
        }
        xml.push_str("<w:sectPr/></w:body></w:document>");
        xml
    }

    const PHASES: [&str; 3] = ["index", "plan", "resolve"];

    /// One document 16x the size costs about as much as sixteen small ones
    /// when every phase is linear, and 16x that when a phase is quadratic,
    /// such as a per-ancestor loop once per revision (depth x revisions) or
    /// a rescan once per paragraph, so 4x separates the two.
    const SCALE: usize = 16;

    /// Calls per 8k span, by phase; the 500 span makes SCALE times as many.
    /// A busy machine's time slicing slows two spans alike only when each
    /// runs unbroken and lasts many scheduler quanta: a short run escapes
    /// the preemption a long one cannot (82ms became 425ms under parallel
    /// builds). Plan lasts ~10ms at 8k, about one quantum: under 20 busy
    /// loops one 8k call read up to 3.9x sixteen 500 calls, and eight,
    /// which last about as long as index and resolve, read at most 1.4x.
    const CALLS: [usize; 3] = [1, 8, 1];

    /// `make(n)` at n = 500 against n = 8,000. Each round times each phase
    /// as one span per size, small then large, back to back, and each span
    /// keeps its fastest of five rounds.
    fn assert_linear(shape: &str, make: impl Fn(usize) -> String, verb: DocxReviewVerb) {
        const ROUNDS: usize = 5;
        let sizes = [(500, SCALE), (500 * SCALE, 1)].map(|(n, documents)| {
            let xml = make(n);
            let index = revision_index(&xml).unwrap();
            let plan = plan(&index, verb, &Selector::default()).unwrap();
            let resolution = resolve(&xml, &plan).unwrap();
            assert_eq!(resolution.resolved["run_insertion"], plan.actions.len());
            (xml, index, plan, documents)
        });
        let mut best = [[Duration::MAX; 3]; 2];
        for _ in 0..ROUNDS {
            for (phase, calls) in CALLS.into_iter().enumerate() {
                for (size, (xml, index, planned, documents)) in sizes.iter().enumerate() {
                    let started = Instant::now();
                    for _ in 0..calls * documents {
                        match phase {
                            0 => drop(revision_index(xml).unwrap()),
                            1 => drop(plan(index, verb, &Selector::default()).unwrap()),
                            _ => drop(resolve(xml, planned).unwrap()),
                        }
                    }
                    best[size][phase] = best[size][phase].min(started.elapsed());
                }
            }
        }
        eprintln!(
            "GlassDocx {shape} ({verb:?}), best of {ROUNDS} {PHASES:?} x {CALLS:?} calls: {SCALE} x 500 {:?}; 8k {:?}",
            best[0], best[1]
        );
        for (phase, name) in PHASES.iter().enumerate() {
            let (small, large) = (best[0][phase], best[1][phase]);
            assert!(
                large < small * 4,
                "{shape} ({verb:?}) {name}: {} 8k call(s) took {large:?}; {} 500 calls took {small:?}",
                CALLS[phase],
                CALLS[phase] * SCALE
            );
        }
    }

    #[test]
    fn deep_nesting_with_many_revisions_resolves_in_linear_time() {
        assert_linear("deep nesting", |n| nested(n, n), DocxReviewVerb::Accept);
    }

    /// The 2026-09 archive measured 4k nested containers at about 0.8 s to
    /// index: every reference and field character was copied into each
    /// open container. Accepting unwraps every level, which once copied
    /// everything inside once per level; rejecting drops every level, which
    /// once listed and checked every note once per level.
    #[test]
    fn nested_revision_containers_resolve_in_linear_time() {
        for verb in [DocxReviewVerb::Accept, DocxReviewVerb::Reject] {
            assert_linear("nested containers", nested_containers, verb);
        }
    }

    /// The nested shapes hold one paragraph, so a phase that rescans the
    /// part once per paragraph passed them: a prefix recount at every
    /// paragraph close in `resolve` added about 190ms to a tracked insert
    /// and accept in the 1,400-paragraph long.docx.
    #[test]
    fn many_paragraphs_with_revisions_resolve_in_linear_time() {
        assert_linear("flat paragraphs", flat, DocxReviewVerb::Accept);
    }
}

#[cfg(test)]
mod exact_tests {
    use super::*;

    const PART: &str = "word/document.xml";

    fn body(inner: &str) -> String {
        format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{inner}</w:body></w:document>"#
        )
    }

    fn identities(xml: &str) -> Vec<DocxTrackedChange> {
        tracked_changes(PART, xml, &DocxRevision::of(xml.as_bytes())).unwrap()
    }

    fn exact(xml: &str, change: usize, verb: DocxReviewVerb) -> Result<Plan, Vec<String>> {
        let changes = identities(xml);
        plan_exact(
            &revision_index(xml).unwrap(),
            verb,
            &changes[change].identity,
            PART,
            &DocxRevision::of(xml.as_bytes()),
            xml,
        )
    }

    fn apply(xml: &str, change: usize, verb: DocxReviewVerb) -> Resolution {
        let plan = exact(xml, change, verb).unwrap();
        let resolution = resolve(xml, &plan).unwrap();
        verify_exact(
            &revision_index(&resolution.xml).unwrap(),
            plan.exact.as_ref().unwrap(),
            &resolution.xml,
        )
        .unwrap();
        resolution
    }

    #[test]
    fn exact_selection_disambiguates_repeated_ids_and_checks_the_surviving_subtree() {
        let first = r#"<w:ins w:id="7" w:author="A"><w:r><w:t>First</w:t></w:r></w:ins>"#;
        let second = r#"<w:ins w:id="7" w:author="A"><w:r><w:t>Second</w:t></w:r></w:ins>"#;
        let xml = body(&format!("<w:p>{first}{second}</w:p>"));
        let changes = identities(&xml);
        assert_eq!(changes.len(), 2);
        assert_ne!(changes[0].identity, changes[1].identity);
        let accepted = apply(&xml, 1, DocxReviewVerb::Accept);
        assert_eq!(
            accepted.xml,
            xml.replace(second, "<w:r><w:t>Second</w:t></w:r>")
        );
        let plan = exact(&xml, 1, DocxReviewVerb::Accept).unwrap();
        let wrong = xml.replace(first, "<w:r><w:t>First</w:t></w:r>");
        assert!(
            verify_exact(
                &revision_index(&wrong).unwrap(),
                plan.exact.as_ref().unwrap(),
                &wrong
            )
            .is_err(),
            "same id/kind/author and same reading text must not hide accepting the wrong sibling"
        );
    }

    #[test]
    fn exact_identity_is_revision_part_kind_and_offset_guarded() {
        let xml = body(r#"<w:p><w:ins w:id="1"><w:r><w:t>One</w:t></w:r></w:ins></w:p>"#);
        let index = revision_index(&xml).unwrap();
        let original = identities(&xml)[0].identity.clone();
        for identity in [
            DocxChangeIdentity {
                revision: DocxRevision::of(b"stale"),
                ..original.clone()
            },
            DocxChangeIdentity {
                part: "word/header1.xml".into(),
                ..original.clone()
            },
            DocxChangeIdentity {
                members: vec![],
                ..original.clone()
            },
            DocxChangeIdentity {
                members: vec![DocxRevisionKey {
                    start: 0,
                    ..original.members[0].clone()
                }],
                ..original.clone()
            },
            DocxChangeIdentity {
                members: vec![DocxRevisionKey {
                    kind: RevisionKind::RunDeletion,
                    ..original.members[0].clone()
                }],
                ..original.clone()
            },
            DocxChangeIdentity {
                members: vec![original.members[0].clone(), original.members[0].clone()],
                ..original.clone()
            },
        ] {
            assert!(plan_exact(
                &index,
                DocxReviewVerb::Accept,
                &identity,
                PART,
                &original.revision,
                &xml
            )
            .is_err());
        }
        let encoded = serde_json::to_value(&original).unwrap();
        assert_eq!(
            serde_json::from_value::<DocxChangeIdentity>(encoded.clone()).unwrap(),
            original
        );
        let mut typo = encoded;
        typo["unexpected"] = true.into();
        assert!(serde_json::from_value::<DocxChangeIdentity>(typo).is_err());
    }

    #[test]
    fn exact_nested_review_keeps_other_changes_and_refuses_collateral_deletion() {
        let xml = body(
            r#"<w:p><w:ins w:id="1" w:author="A"><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#,
        );
        let accepted_outer = apply(&xml, 0, DocxReviewVerb::Accept);
        assert_eq!(
            revision_index(&accepted_outer.xml).unwrap().revisions[0]
                .id
                .as_deref(),
            Some("2")
        );
        let rejected_inner = apply(&xml, 1, DocxReviewVerb::Reject);
        assert!(rejected_inner.xml.contains("<w:t>old</w:t>"));
        assert_eq!(
            revision_index(&rejected_inner.xml).unwrap().revisions[0]
                .id
                .as_deref(),
            Some("1")
        );
        let error = exact(&xml, 0, DocxReviewVerb::Reject)
            .unwrap_err()
            .join(" ");
        assert!(
            error.contains("also remove") && error.contains("id 2"),
            "{error}"
        );
    }

    fn move_xml() -> String {
        body(
            r#"<w:p><w:moveFromRangeStart w:id="10" w:name="move-a" w:author="A"/><w:moveFrom w:id="11" w:author="A"><w:r><w:delText>Moved</w:delText></w:r></w:moveFrom><w:moveFromRangeEnd w:id="10"/></w:p><w:p><w:moveToRangeStart w:id="12" w:name="move-a" w:author="B"/><w:moveTo w:id="13" w:author="B"><w:r><w:t>Moved</w:t></w:r></w:moveTo><w:moveToRangeEnd w:id="12"/><w:ins w:id="14" w:author="B"><w:r><w:t>Other</w:t></w:r></w:ins></w:p>"#,
        )
    }

    #[test]
    fn exact_moves_name_and_resolve_the_whole_pair_without_author_widening() {
        let xml = move_xml();
        let changes = identities(&xml);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].identity.members.len(), 6);
        assert_eq!(changes[0].authors, ["A", "B"]);
        assert_eq!(changes[0].paragraph_ordinals, [0, 1]);
        for verb in [DocxReviewVerb::Accept, DocxReviewVerb::Reject] {
            let resolved = apply(&xml, 0, verb);
            let remaining = revision_index(&resolved.xml).unwrap();
            assert_eq!(remaining.revisions.len(), 1);
            assert_eq!(remaining.revisions[0].id.as_deref(), Some("14"));
            assert!(!resolved.xml.contains("moveFrom") && !resolved.xml.contains("moveTo"));
        }
        let mut partial = changes[0].identity.clone();
        partial.members.remove(0);
        assert!(plan_exact(
            &revision_index(&xml).unwrap(),
            DocxReviewVerb::Accept,
            &partial,
            PART,
            &partial.revision,
            &xml
        )
        .unwrap_err()
        .join(" ")
        .contains("every member"));
        let unpaired = xml.replace(r#"<w:moveToRangeEnd w:id="12"/>"#, "");
        assert!(exact(&unpaired, 0, DocxReviewVerb::Accept)
            .unwrap_err()
            .join(" ")
            .contains("complete"));
    }

    #[test]
    fn exact_paragraph_mark_merges_without_resolving_the_neighbors_change() {
        let xml = body(
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr><w:ins w:id="2"><w:r><w:t>B</w:t></w:r></w:ins></w:p>"#,
        );
        let merged = apply(&xml, 0, DocxReviewVerb::Accept);
        assert_eq!(merged.merged_paragraph_ordinals, [0]);
        assert!(merged.xml.contains(r#"<w:pStyle w:val="Quote"/>"#));
        assert_eq!(
            revision_index(&merged.xml).unwrap().revisions[0]
                .id
                .as_deref(),
            Some("2")
        );
        let collision = xml.replace(
            "</w:rPr></w:pPr>",
            r#"</w:rPr><w:pPrChange w:id="3"><w:pPr/></w:pPrChange></w:pPr>"#,
        );
        assert!(exact(&collision, 0, DocxReviewVerb::Accept)
            .unwrap_err()
            .join(" ")
            .contains("also remove"));
    }

    #[test]
    fn exact_structural_changes_preserve_unrelated_table_revisions() {
        let xml = body(
            r#"<w:tbl><w:tblPr><w:tblPrChange w:id="1"><w:tblPr/></w:tblPrChange></w:tblPr><w:tblGrid><w:gridCol w:w="100"/><w:tblGridChange w:id="2"><w:tblGrid><w:gridCol w:w="80"/></w:tblGrid></w:tblGridChange></w:tblGrid><w:tr><w:trPr><w:del w:id="3"/></w:trPr><w:tc><w:p><w:r><w:t>Row</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let restored = apply(&xml, 1, DocxReviewVerb::Reject);
        assert!(restored.xml.contains(r#"<w:gridCol w:w="80"/>"#));
        let remaining = revision_index(&restored.xml).unwrap();
        assert_eq!(
            remaining
                .revisions
                .iter()
                .filter_map(|change| change.id.as_deref())
                .collect::<Vec<_>>(),
            ["1", "3"]
        );
        let refused = exact(&xml, 2, DocxReviewVerb::Accept)
            .unwrap_err()
            .join(" ");
        assert!(
            refused.contains("id 1") && refused.contains("id 2"),
            "{refused}"
        );
        let kept_row = apply(&xml, 2, DocxReviewVerb::Reject);
        assert_eq!(revision_index(&kept_row.xml).unwrap().counted(), 2);
    }

    #[test]
    fn exact_property_restore_refuses_to_erase_another_current_revision() {
        let xml = body(
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="2"/></w:rPr><w:pPrChange w:id="1"><w:pPr><w:pStyle w:val="Quote"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Text</w:t></w:r></w:p>"#,
        );
        assert!(exact(&xml, 1, DocxReviewVerb::Reject)
            .unwrap_err()
            .join(" ")
            .contains("id 2"));
        let accepted = apply(&xml, 1, DocxReviewVerb::Accept);
        assert_eq!(revision_index(&accepted.xml).unwrap().counted(), 1);
    }

    #[test]
    fn public_exact_index_covers_every_corpus_revision_and_grouped_moves() {
        for name in ["report.docx", "review.docx"] {
            let source = std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("fixtures/docx")
                    .join(name),
            )
            .unwrap();
            let document = super::super::DocxDocument::open(source).unwrap();
            for (part, xml) in document.semantic_parts().unwrap() {
                let index = revision_index(&xml).unwrap();
                let changes = tracked_changes(&part, &xml, document.revision()).unwrap();
                let members: BTreeSet<_> = changes
                    .iter()
                    .flat_map(|change| change.identity.members.iter().map(|key| key.start))
                    .collect();
                for entry in index.revisions.iter().filter(|entry| entry.counted()) {
                    assert!(
                        members.contains(&entry.start),
                        "{name}: {part}: {}",
                        entry.element
                    );
                    assert_eq!(serde_json::to_value(entry.kind).unwrap(), entry.kind.wire());
                }
                for change in changes {
                    for verb in [DocxReviewVerb::Accept, DocxReviewVerb::Reject] {
                        if let Ok(plan) = plan_exact(
                            &index,
                            verb,
                            &change.identity,
                            &part,
                            document.revision(),
                            &xml,
                        ) {
                            let resolution = resolve(&xml, &plan).unwrap();
                            verify_exact(
                                &revision_index(&resolution.xml).unwrap(),
                                plan.exact.as_ref().unwrap(),
                                &resolution.xml,
                            )
                            .unwrap_or_else(|error| {
                                panic!("{name}/{part} {:?}/{verb:?}: {error}", change.identity)
                            });
                        }
                    }
                }
            }
        }
    }
}
