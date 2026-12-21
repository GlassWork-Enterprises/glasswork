//! WordprocessingML editing primitives: locate a paragraph by the same walk
//! the reader uses, rebuild its runs, wrap review markup, and wire the
//! comments part into the package.
//!
//! Everything here works on part XML as text, spliced at byte ranges that
//! quick-xml reports, so an edit rewrites exactly one element and the rest
//! of the part — namespaces, unknown elements, whitespace — passes through
//! untouched. The one rule: operations address a paragraph by its ordinal
//! within a part, so [`paragraph_spans`] numbers paragraphs with the same
//! [`ParagraphOrdinals`] the reader and the review walks use.

use quick_xml::events::Event;
use quick_xml::Reader;

#[path = "text_ranges.rs"]
mod text_ranges;
pub(super) use text_ranges::{
    add_comment_text_range_markup, format_text_range, insert_run_at, insert_runs_at,
    insert_text_at, link_text_range, quoted_scalars, set_text_range_text,
};

#[path = "formatting.rs"]
mod formatting;
pub(super) use formatting::{
    format_paragraph, format_run_range, with_new_list, with_run_format, NewListLevels,
    ParagraphProperties, LIST_LEVELS,
};
pub use formatting::{
    DocxAlignment, DocxHighlight, DocxIndent, DocxLineSpacing, DocxListKind, DocxParagraphFormat,
    DocxRunFormat, DocxSpacing, DocxVerticalAlign,
};

#[path = "document_parts.rs"]
pub(super) mod document_parts;
pub use document_parts::{
    DocxHeaderFooterKind, DocxHeaderFooterVariant, DocxNoteKind, DocxOrientation, DocxPageMargins,
    DocxPageSetup, DocxPageSize,
};

#[path = "paragraph_structure.rs"]
mod paragraph_structure;
pub(super) use paragraph_structure::{
    join_paragraphs, join_refusal, mark_paragraph_end_deleted, properties_of, recorded_text,
    split_paragraph, with_mark_revision,
};

/// Byte offset just past the element whose start tag begins at `start`.
fn element_end(xml: &str, start: usize) -> Result<usize, String> {
    let mut reader = Reader::from_str(&xml[start..]);
    reader.config_mut().trim_text(false);
    let mut depth = 0usize;
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(_) => depth += 1,
            Event::Empty(_) if depth == 0 => return Ok(start + reader.buffer_position() as usize),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(start + reader.buffer_position() as usize);
                }
            }
            Event::Eof => return Err("an element is not closed".into()),
            _ => {}
        }
    }
}

/// The face Word gives a new empty paragraph cloned from `paragraph` (a row
/// inserted beside it): its mark's run properties, else its first plain
/// run's, without revision records. Word for Mac 16.113 gave the cells of a
/// row inserted below a bold header row a bold mark (2026-09-29).
pub(crate) fn cloned_paragraph_face(paragraph: &str) -> Option<String> {
    paragraph_mark_face(paragraph).or_else(|| {
        let children = child_spans(paragraph).ok()?;
        face_without_history(&first_run_properties(paragraph, &children)?)
    })
}

/// The face Word gives text typed into an empty paragraph: the run
/// properties of its paragraph mark (`w:pPr/w:rPr`), without revision
/// records. Re-tagged as a run's own `w:rPr`.
fn paragraph_mark_face(paragraph: &str) -> Option<String> {
    let children = child_spans(paragraph).ok()?;
    let properties = children.iter().find(|child| child.name == "pPr")?;
    let properties = &paragraph[properties.span.start..properties.span.end];
    let mark = child_spans(properties)
        .ok()?
        .into_iter()
        .find(|child| child.name == "rPr")?;
    face_without_history(&properties[mark.span.start..mark.span.end])
}

/// Byte range of one element in its part, start tag through end tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: usize,
    pub end: usize,
}

/// Who is making a tracked change, as WordprocessingML records it.
#[derive(Debug, Clone)]
pub(crate) struct Actor<'a> {
    pub author: &'a str,
    pub date: Option<&'a str>,
}

/// The paragraph numbering of a part, shared by every walk that names a
/// paragraph by ordinal: the reader (`mod.rs`), [`paragraph_spans`], the
/// review index and the review resolver. Every `w:p`, under any prefix,
/// takes the next ordinal when it closes, so the paragraphs of a text box
/// come before the paragraph holding it. A self-closed `<w:p/>` (how Word
/// saves an empty paragraph without properties: an empty table cell, the
/// paragraph it adds after a table) opens and closes at once and takes
/// its ordinal there. Each walk passes every event through
/// [`Self::close`]; `paragraph_walk_tests` checks the four agree on the
/// whole corpus.
#[derive(Debug, Default)]
pub(crate) struct ParagraphOrdinals {
    next: usize,
}

impl ParagraphOrdinals {
    /// The ordinal of the paragraph `event` closes, if it closes one.
    pub(crate) fn close(&mut self, event: &Event<'_>) -> Option<usize> {
        let closes = match event {
            Event::End(element) => element.local_name().as_ref() == b"p",
            Event::Empty(element) => element.local_name().as_ref() == b"p",
            _ => false,
        };
        if !closes {
            return None;
        }
        self.next += 1;
        Some(self.next - 1)
    }

    /// The ordinal the next paragraph to close will take.
    pub(crate) fn next(&self) -> usize {
        self.next
    }
}

/// Every `w:p`, indexed by its [`ParagraphOrdinals`] ordinal. A
/// self-closed paragraph's span is its one tag; [`opened`] gives writers
/// the same paragraph with a body to write into.
pub(crate) fn paragraph_spans(xml: &str) -> Result<Vec<Span>, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut ordinals = ParagraphOrdinals::default();
    let mut spans = Vec::new();
    let mut open = Vec::new();
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?;
        if let Some(ordinal) = ordinals.close(&event) {
            let start = if matches!(event, Event::Empty(_)) {
                before
            } else {
                open.pop()
                    .ok_or("the paragraph XML closes a paragraph it never opened")?
            };
            debug_assert_eq!(ordinal, spans.len());
            spans.push(Span {
                start,
                end: reader.buffer_position() as usize,
            });
            continue;
        }
        match event {
            Event::Start(element) if element.local_name().as_ref() == b"p" => open.push(before),
            Event::Eof => break,
            _ => {}
        }
    }
    if !open.is_empty() {
        return Err("the paragraph XML ends with paragraph elements still open".into());
    }
    Ok(spans)
}

/// A paragraph owns only its direct text. Mask nested paragraphs while retaining
/// byte positions so an outer picture run is kept opaque and inner runs cannot
/// replace its identity or formatting.
fn without_nested_paragraphs(xml: &str) -> Result<std::borrow::Cow<'_, str>, String> {
    let spans = paragraph_spans(xml)?;
    let Some(outer) = spans.last() else {
        return Ok(std::borrow::Cow::Borrowed(xml));
    };
    if spans.len() == 1 {
        return Ok(std::borrow::Cow::Borrowed(xml));
    }
    let mut bytes = xml.as_bytes().to_vec();
    for span in spans
        .iter()
        .filter(|span| span.start > outer.start && span.end < outer.end)
    {
        bytes[span.start..span.end].fill(b' ');
    }
    Ok(std::borrow::Cow::Owned(
        String::from_utf8(bytes).map_err(|e| e.to_string())?,
    ))
}

pub(crate) fn contains_nested_paragraphs(xml: &str) -> Result<bool, String> {
    Ok(paragraph_spans(xml)?.len() > 1)
}

/// `paragraph` with a body to write into: a self-closed `<w:p …/>` becomes
/// `<w:p …></w:p>`, attributes kept; any other paragraph is returned as it
/// is. Every writer that puts content inside a paragraph takes it through
/// here (the operations through `opened_paragraph_span`), so the rewrite
/// helpers below, which find the start tag's end and the end tag's start,
/// never see a paragraph without an end tag.
pub(crate) fn opened(paragraph: &str) -> std::borrow::Cow<'_, str> {
    let Some(tag) = paragraph.strip_suffix("/>") else {
        return std::borrow::Cow::Borrowed(paragraph);
    };
    if open_tag_end(paragraph) != paragraph.len() {
        return std::borrow::Cow::Borrowed(paragraph);
    }
    let name_end = tag[1..]
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .map_or(tag.len(), |at| at + 1);
    let name = &tag[1..name_end];
    std::borrow::Cow::Owned(format!("{tag}></{name}>"))
}

/// Open the paragraph at `span` of `xml` in place (see [`opened`]) and
/// return where it now lies.
pub(crate) fn open_in_place(xml: &mut String, span: Span) -> Span {
    let paragraph = &xml[span.start..span.end];
    let std::borrow::Cow::Owned(opened) = opened(paragraph) else {
        return span;
    };
    let end = span.start + opened.len();
    xml.replace_range(span.start..span.end, &opened);
    Span {
        start: span.start,
        end,
    }
}

/// One direct child of an element, by local name and byte range within the
/// element's own XML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Child {
    pub name: String,
    pub span: Span,
}

/// The direct children of the element that `xml` begins with.
pub(crate) fn child_spans(xml: &str) -> Result<Vec<Child>, String> {
    elements_at_depth(xml, 1)
}

/// The top-level elements of a fragment — several siblings with no root,
/// which is what a property rebuild after a rejected change works on.
pub(crate) fn fragment_spans(xml: &str) -> Result<Vec<Child>, String> {
    elements_at_depth(xml, 0)
}

fn elements_at_depth(xml: &str, target: usize) -> Result<Vec<Child>, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut children = Vec::new();
    let mut depth = 0usize;
    let mut open: Option<(String, usize)> = None;
    loop {
        let before = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) => {
                if depth == target {
                    open = Some((local_name(element.name().as_ref()), before));
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == target {
                    if let Some((name, start)) = open.take() {
                        children.push(Child {
                            name,
                            span: Span {
                                start,
                                end: reader.buffer_position() as usize,
                            },
                        });
                    }
                }
            }
            Event::Empty(element) if depth == target => children.push(Child {
                name: local_name(element.name().as_ref()),
                span: Span {
                    start: before,
                    end: reader.buffer_position() as usize,
                },
            }),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(children)
}

pub(crate) fn local_name(qualified: &[u8]) -> String {
    let local = qualified
        .rsplit(|byte| *byte == b':')
        .next()
        .unwrap_or(qualified);
    String::from_utf8_lossy(local).into_owned()
}

/// One attribute of the tag that `xml` begins with.
fn open_tag_attribute(xml: &str, name: &[u8]) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);
    match reader
        .read_event()
        .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
    {
        Event::Start(element) | Event::Empty(element) => super::attribute(&element, name),
        _ => Ok(None),
    }
}

/// One attribute of the element `xml` begins with, for callers outside this
/// module.
pub(crate) fn attribute_of(xml: &str, name: &[u8]) -> Result<Option<String>, String> {
    open_tag_attribute(xml, name)
}

/// An element open around a run: its local name and the byte offset of its
/// start tag. The offset is the identity, so two adjacent hyperlinks are two
/// containers even though they share a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Container {
    pub name: String,
    pub start: usize,
}

/// One `w:r` of a paragraph as the reader sees it, with everything an edit
/// needs to decide whether it may touch it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunSpan {
    pub span: Span,
    /// The run's own `w:rPr`, when it has one.
    pub properties: Option<Span>,
    /// Whether the reader lists this run in `DocxParagraph.runs`.
    pub recorded: bool,
    /// The reader's index for a recorded run.
    pub index: Option<usize>,
    pub text: String,
    /// Elements open when the run starts, outermost first, the paragraph
    /// itself excluded.
    pub parents: Vec<Container>,
    /// What the run carries besides text, named for a refusal message.
    pub holds: Vec<&'static str>,
    /// Complex fields open when the run starts (`w:fldChar` begin/end).
    pub field_depth: usize,
}

impl RunSpan {
    fn in_container(&self, name: &str) -> bool {
        self.parents.iter().any(|parent| parent.name == name)
    }

    /// Mirrors the reader's recording predicate exactly: text, or being
    /// inside a hyperlink or a tracked change.
    fn is_recorded(&self) -> bool {
        !self.text.is_empty()
            || self.in_container("hyperlink")
            || self
                .parents
                .iter()
                .any(|parent| matches!(parent.name.as_str(), "ins" | "del" | "moveFrom" | "moveTo"))
    }

    fn holds_any(&self, names: &[&str]) -> Option<&'static str> {
        self.holds.iter().copied().find(|held| names.contains(held))
    }

    /// Whether the run is one inline object: a note reference or a
    /// picture, shown beside the text but no part of it.
    pub(crate) fn holds_object(&self) -> bool {
        self.holds_any(OBJECT_HOLDS).is_some()
    }

    /// What a rewrite could neither replace nor move.
    fn holds_unmovable(&self) -> Option<&'static str> {
        self.holds_any(DESTROYED_HOLDS)
            .or_else(|| self.holds_any(MARK_HOLDS))
    }

    /// What a run placed right after this one would still disturb. A page
    /// or column break stays where it is, as Ctrl+Enter then typing needs;
    /// anything else unmovable (a field character, a note mark) refuses.
    fn holds_unmovable_beside(&self) -> Option<&'static str> {
        self.holds
            .iter()
            .copied()
            .filter(|held| !BREAK_HOLDS.contains(held))
            .find(|held| DESTROYED_HOLDS.contains(held) || MARK_HOLDS.contains(held))
    }
}

/// Run content a text rewrite cannot carry: replacing the run destroys it
/// and moving it changes the document, so both are refused. A page break
/// is here because the reader shows it as "\n", the same as a line break:
/// a caller handing "\n" back would get a line break and lose the page.
const DESTROYED_HOLDS: &[&str] = &[
    "an image",
    "a shape",
    "an embedded object",
    "a complex field character",
    "a page break",
    "a column break",
    "a symbol",
];
/// OOXML character tokens use the same scalar positions in the reader and
/// editor. A positional tab is one tab character; its placement metadata stays
/// in the retained token unless the caller explicitly replaces that character.
pub(crate) fn inline_character(name: &str) -> Option<char> {
    match name {
        "noBreakHyphen" => Some('\u{2011}'),
        "softHyphen" => Some('\u{ad}'),
        "ptab" => Some('\t'),
        _ => None,
    }
}

/// A positional tab's alignment, base and leader live on its element, so a
/// whole-paragraph rewrite, with no range to place the tab by, would drop
/// them; deleting the whole paragraph takes the tab with its text.
const POSITIONAL_TAB: &str = "a positional tab";

fn refused_by_rewrite(held: &str) -> bool {
    DESTROYED_HOLDS.contains(&held) || held == POSITIONAL_TAB
}

/// The breaks `insert_break` writes, each a run of its own.
const BREAK_HOLDS: &[&str] = &["a page break", "a column break"];
/// A note's own number mark or separator (Word's first run in every
/// footnote, endnote and comment paragraph): kept in place by the
/// whole-paragraph rewrite, never rewritten or moved by a range.
const MARK_HOLDS: &[&str] = &[
    "a footnote number mark",
    "an endnote number mark",
    "a comment annotation mark",
    "a note separator",
];
/// What makes a run an inline object for `insert_text`'s `after_objects`:
/// the zero-width things a reader draws beside the text, one per run. The
/// browser viewer draws exactly these (an embedded OLE object it does not).
const OBJECT_HOLDS: &[&str] = &[
    "a footnote reference",
    "an endnote reference",
    "an image",
    "a shape",
];
/// A run pointing at a note or comment: kept in place by the rewrites,
/// refused inside a range.
const REFERENCE_HOLDS: &[&str] = &[
    "a footnote reference",
    "an endnote reference",
    "a comment reference",
];

/// Every `w:r` in a paragraph, in reader order, walked exactly as the
/// reader walks it: text is `w:t`/`w:delText`/`w:instrText` plus tabs and
/// breaks inside the run; a run is recorded when it has text or sits in a
/// hyperlink or a tracked change; a `w:r` start always begins a fresh run
/// and a `w:r` end records the current one, so the runs nested in a
/// `w:ruby` are recorded and their wrapper is not. Nested text-box paragraphs
/// own their own runs and are masked without moving byte offsets.
pub(crate) fn run_spans(paragraph: &str) -> Result<Vec<RunSpan>, String> {
    let own = without_nested_paragraphs(paragraph)?;
    let mut reader = Reader::from_str(&own);
    reader.config_mut().trim_text(false);
    let mut runs: Vec<RunSpan> = Vec::new();
    let mut open: Vec<Container> = Vec::new();
    // The run being walked and the `open` depth it sits at.
    let mut current: Option<(RunSpan, usize)> = None;
    let mut properties_start: Option<usize> = None;
    let mut text_tag = false;
    let mut field_depth = 0usize;
    let mut recorded = 0usize;
    loop {
        let before = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) => {
                let name = local_name(element.name().as_ref());
                if open.is_empty() && name != "p" {
                    return Err(format!("expected a w:p, found w:{name}"));
                }
                if name == "p" && !open.is_empty() {
                    return Err(
                        "the paragraph contains a nested paragraph (a text box), which run \
                         edits cannot address; edit it in Word"
                            .to_string(),
                    );
                }
                match (name.as_str(), current.as_mut()) {
                    ("r", _) => {
                        // Like the reader's builder, a new run replaces one
                        // still open (w:ruby nests runs in a run).
                        properties_start = None;
                        current = Some((
                            RunSpan {
                                span: Span {
                                    start: before,
                                    end: before,
                                },
                                properties: None,
                                recorded: false,
                                index: None,
                                text: String::new(),
                                parents: open[1..].to_vec(),
                                holds: Vec::new(),
                                field_depth,
                            },
                            open.len() + 1,
                        ));
                    }
                    ("t" | "delText" | "instrText", _) => text_tag = true,
                    ("rPr", Some((_, depth))) if open.len() == *depth => {
                        properties_start = Some(before)
                    }
                    (_, Some((run, _))) => {
                        note_run_content(run, &name, &element, &mut field_depth)?
                    }
                    _ => {}
                }
                open.push(Container {
                    name,
                    start: before,
                });
            }
            Event::Empty(element) => {
                let name = local_name(element.name().as_ref());
                let end = reader.buffer_position() as usize;
                match (name.as_str(), current.as_mut()) {
                    ("r", None) if !open.is_empty() => runs.push(RunSpan {
                        span: Span { start: before, end },
                        properties: None,
                        recorded: false,
                        index: None,
                        text: String::new(),
                        parents: open[1..].to_vec(),
                        holds: Vec::new(),
                        field_depth,
                    }),
                    ("rPr", Some((run, depth))) if open.len() == *depth => {
                        run.properties = Some(Span { start: before, end })
                    }
                    (_, Some((run, _))) => {
                        note_run_content(run, &name, &element, &mut field_depth)?
                    }
                    _ => {}
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if text_tag => {
                if let Some((run, _)) = current.as_mut() {
                    run.text.push_str(
                        &super::event_text(&event)
                            .map_err(|error| format!("Invalid run text: {error}"))?,
                    );
                }
            }
            Event::CData(text) if text_tag => {
                if let Some((run, _)) = current.as_mut() {
                    run.text.push_str(&String::from_utf8_lossy(text.as_ref()));
                }
            }
            Event::End(element) => {
                let name = local_name(element.name().as_ref());
                let closed = open
                    .pop()
                    .ok_or_else(|| "end tag without a start tag".to_string())?;
                let end = reader.buffer_position() as usize;
                match name.as_str() {
                    "t" | "delText" | "instrText" => text_tag = false,
                    "rPr" => {
                        // Depth first: a w:rPrChange nests a second rPr whose
                        // close comes first, and taking the start there left
                        // the run's real rPr unrecorded.
                        if let Some((run, depth)) = current.as_mut() {
                            if open.len() == *depth {
                                if let Some(start) = properties_start.take() {
                                    run.properties = Some(Span { start, end });
                                }
                            }
                        }
                    }
                    "r" => {
                        if let Some((mut run, _)) = current.take() {
                            run.span = Span {
                                start: closed.start,
                                end,
                            };
                            run.recorded = run.is_recorded();
                            if run.recorded {
                                run.index = Some(recorded);
                                recorded += 1;
                            }
                            runs.push(run);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof if !open.is_empty() => {
                return Err(format!(
                    "the paragraph XML ends with {} element(s) still open",
                    open.len()
                ))
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(runs)
}

fn note_run_content(
    run: &mut RunSpan,
    name: &str,
    element: &quick_xml::events::BytesStart<'_>,
    field_depth: &mut usize,
) -> Result<(), String> {
    let held = match name {
        "tab" => {
            run.text.push('\t');
            return Ok(());
        }
        "noBreakHyphen" | "softHyphen" => {
            run.text
                .push(inline_character(name).expect("character token"));
            return Ok(());
        }
        "ptab" => {
            run.text.push('\t');
            POSITIONAL_TAB
        }
        "br" => {
            // The reader reads every break as "\n"; only the hold tells a
            // page or column break from a line break.
            run.text.push('\n');
            match super::attribute(element, b"type")?.as_deref() {
                Some("page") => "a page break",
                Some("column") => "a column break",
                _ => return Ok(()),
            }
        }
        "sym" => "a symbol",
        // A carriage return behaves as a line break does (ECMA-376
        // 17.3.3.4), so it is text, splits and rewrites like one, and is no
        // hold: a rewrite that spans it writes `w:br`, as LibreOffice's own
        // save does.
        "cr" => {
            run.text.push('\n');
            return Ok(());
        }
        "footnoteRef" => "a footnote number mark",
        "endnoteRef" => "an endnote number mark",
        "annotationRef" => "a comment annotation mark",
        "separator" | "continuationSeparator" => "a note separator",
        "drawing" => "an image",
        "pict" => "a shape",
        "object" => "an embedded object",
        "fldChar" => {
            match super::attribute(element, b"fldCharType")?.as_deref() {
                Some("begin") => *field_depth += 1,
                Some("end") => *field_depth = field_depth.saturating_sub(1),
                _ => {}
            }
            "a complex field character"
        }
        "footnoteReference" => "a footnote reference",
        "endnoteReference" => "an endnote reference",
        "commentReference" => "a comment reference",
        _ => return Ok(()),
    };
    if !run.holds.contains(&held) {
        run.holds.push(held);
    }
    Ok(())
}

/// What one `w:r` holds besides text, by the same rules `run_spans` uses,
/// so the whole-paragraph and run-range paths refuse the same things.
fn run_holds(run: &str) -> Result<Vec<&'static str>, String> {
    let mut reader = Reader::from_str(run);
    reader.config_mut().trim_text(false);
    let mut span = RunSpan {
        span: Span { start: 0, end: 0 },
        properties: None,
        recorded: false,
        index: None,
        text: String::new(),
        parents: Vec::new(),
        holds: Vec::new(),
        field_depth: 0,
    };
    let mut field_depth = 0usize;
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) | Event::Empty(element) => {
                let name = local_name(element.name().as_ref());
                note_run_content(&mut span, &name, &element, &mut field_depth)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(span.holds)
}

/// Note references a paragraph carries, as `(kind, id)` — what a deletion
/// of the paragraph would orphan.
pub(crate) fn reference_ids(paragraph: &str) -> Result<Vec<(&'static str, String)>, String> {
    let mut reader = Reader::from_str(paragraph);
    let mut references = Vec::new();
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) | Event::Empty(element) => {
                let kind = match element.local_name().as_ref() {
                    b"footnoteReference" => "footnote",
                    b"endnoteReference" => "endnote",
                    b"commentReference" => "comment",
                    _ => continue,
                };
                if let Some(id) = super::attribute(&element, b"id")? {
                    references.push((kind, id));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(references)
}

/// Every `w:footnote`/`w:endnote` of a notes part with its `w:id`, so a
/// cascade can remove exactly one and a verifier can see it gone.
pub(crate) fn note_spans(notes_xml: &str) -> Result<Vec<(String, Span)>, String> {
    let mut notes = Vec::new();
    for child in child_spans(notes_xml)? {
        if child.name != "footnote" && child.name != "endnote" {
            continue;
        }
        let xml = &notes_xml[child.span.start..child.span.end];
        if let Some(id) = open_tag_attribute(xml, b"id")? {
            notes.push((id, child.span));
        }
    }
    Ok(notes)
}

/// Index just past the `>` that closes the first tag in `xml`.
pub(crate) fn open_tag_end(xml: &str) -> usize {
    let mut quote: Option<u8> = None;
    for (index, byte) in xml.bytes().enumerate() {
        match (quote, byte) {
            (Some(open), value) if value == open => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return index + 1,
            _ => {}
        }
    }
    xml.len()
}

/// Where the end tag of the element that `xml` begins with starts.
pub(crate) fn close_tag_start(xml: &str) -> usize {
    xml.rfind("</").unwrap_or(xml.len())
}

/// The first character in `text` that XML 1.0 cannot hold, escaped or not:
/// a C0 control other than tab, line feed and carriage return, U+FFFE or
/// U+FFFF (a Rust string holds no lone surrogate). C1 controls and DEL are
/// legal XML. `escape_text` escapes markup only, so text that reaches it
/// unchecked can write a part no XML reader opens.
pub(crate) fn forbidden_xml_char(text: &str) -> Option<char> {
    text.chars().find(|c| {
        !matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
    })
}

pub(crate) fn escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(character),
        }
    }
    out
}

/// One run holding `text`. Newlines become line breaks and tabs become tab
/// characters; leading or trailing whitespace is preserved explicitly, the
/// way Word writes it, so nothing is trimmed on reopen.
pub(crate) fn run_xml(text: &str, run_properties: Option<&str>, text_tag: &str) -> String {
    let mut out = String::from("<w:r>");
    if let Some(properties) = run_properties {
        out.push_str(properties);
    }
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push_str("<w:br/>");
        }
        for (tab_index, piece) in line.split('\t').enumerate() {
            if tab_index > 0 {
                out.push_str("<w:tab/>");
            }
            if piece.is_empty() {
                continue;
            }
            let preserve =
                piece.starts_with(char::is_whitespace) || piece.ends_with(char::is_whitespace);
            out.push_str(&format!(
                "<w:{text_tag}{}>{}</w:{text_tag}>",
                if preserve {
                    r#" xml:space="preserve""#
                } else {
                    ""
                },
                escape_text(piece)
            ));
        }
    }
    out.push_str("</w:r>");
    out
}

/// A whole new paragraph: optional style, one run, optionally recorded as a
/// tracked insertion — both the paragraph mark and the run, the way Word
/// records a paragraph typed with Track Changes on.
pub(crate) fn paragraph_xml(
    text: &str,
    style_id: Option<&str>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> String {
    let style = style_id
        .map(|style| format!(r#"<w:pStyle w:val="{}"/>"#, escape_text(style)))
        .unwrap_or_default();
    let run = run_xml(text, None, "t");
    match tracked {
        Some((actor, next_id)) => {
            let mark = change_open("ins", actor, *next_id).replace('>', "/>");
            *next_id += 1;
            let insertion = change_open("ins", actor, *next_id);
            *next_id += 1;
            format!(
                "<w:p><w:pPr>{style}<w:rPr>{mark}</w:rPr></w:pPr>{insertion}{run}</w:ins></w:p>"
            )
        }
        None if style.is_empty() => format!("<w:p>{run}</w:p>"),
        None => format!("<w:p><w:pPr>{style}</w:pPr>{run}</w:p>"),
    }
}

pub(crate) fn change_open(tag: &str, actor: &Actor<'_>, id: usize) -> String {
    let date = actor
        .date
        .map(|date| format!(r#" w:date="{}""#, escape_text(date)))
        .unwrap_or_default();
    format!(
        r#"<w:{tag} w:id="{id}" w:author="{}"{date}>"#,
        escape_text(actor.author)
    )
}

/// How a paragraph child takes part in a text rewrite.
#[derive(Debug, PartialEq, Eq)]
enum Role {
    /// Paragraph properties and range markers: kept in place.
    Marker,
    /// Carries the text being replaced: dropped (or converted to a deletion).
    Text,
    /// A text run holding a positional tab: deleting the whole paragraph
    /// takes it with the text (tracked: inside the `w:del`); a
    /// whole-paragraph rewrite refuses it.
    PositionalTab,
    /// Would be silently destroyed by a rewrite: the edit is refused.
    Refused(&'static str),
    /// Text-bearing but not a plain run: dropped with a warning, or refused
    /// when the change must be tracked.
    Complex(&'static str),
}

fn classify(name: &str, xml: &str) -> Role {
    match name {
        "pPr" | "bookmarkStart" | "bookmarkEnd" | "commentRangeStart" | "commentRangeEnd"
        | "proofErr" | "permStart" | "permEnd" => Role::Marker,
        "r" => {
            let Ok(holds) = run_holds(xml) else {
                return Role::Refused("markup GlassDocx could not read");
            };
            let marked = holds
                .iter()
                .any(|held| REFERENCE_HOLDS.contains(held) || MARK_HOLDS.contains(held));
            if let Some(held) = holds
                .iter()
                .copied()
                .find(|held| DESTROYED_HOLDS.contains(held))
            {
                Role::Refused(held)
            } else if holds.contains(&POSITIONAL_TAB) {
                // A deletion keeps a reference or a note mark outside it, so
                // a tab in the same run could go with neither side.
                if marked {
                    Role::Refused(POSITIONAL_TAB)
                } else {
                    Role::PositionalTab
                }
            } else if marked {
                Role::Marker
            } else {
                Role::Text
            }
        }
        "hyperlink" => Role::Complex("a hyperlink"),
        "fldSimple" => Role::Complex("a field"),
        "ins" | "del" => Role::Complex("an existing tracked change"),
        "sdt" | "customXml" => Role::Refused("a content control"),
        "smartTag" | "dir" | "bdo" => Role::Complex("inline markup"),
        _ => Role::Marker,
    }
}

/// The paragraph's `w:rPr` from its first plain run, so a rewrite keeps the
/// face and size the author chose. Plain: a footnote's first run is its
/// number mark in the FootnoteReference style, and taking that restyled
/// the whole rewritten note as a superscript.
fn first_run_properties(paragraph: &str, children: &[Child]) -> Option<String> {
    // By element, not by scanning for "</w:rPr>": a `w:rPrChange` nests a
    // second `w:rPr` inside the first, and the string scan stopped at the
    // inner close tag, emitting an unbalanced fragment.
    children
        .iter()
        .map(|child| (child, &paragraph[child.span.start..child.span.end]))
        .find(|(child, xml)| child.name == "r" && classify(&child.name, xml) == Role::Text)
        .map(|(_, run)| run)
        .and_then(|run| {
            child_spans(run)
                .ok()?
                .into_iter()
                .find(|child| child.name == "rPr")
                .map(|child| run[child.span.start..child.span.end].to_string())
        })
}

/// Outcome of a paragraph rewrite: the new XML and what the rewrite had to
/// discard to do it.
#[derive(Debug)]
pub(crate) struct Rewrite {
    pub xml: String,
    pub warnings: Vec<String>,
}

/// `properties` (a `w:rPr`) without its revision records, for a run being
/// INSERTED with that face: a `w:rPrChange` is another author's formatting
/// history carrying its own `w:id`, and copying it onto the insertion
/// duplicated that id and claimed a change the new run never had (the
/// replaced run keeps its own, inside the deletion). `None` when nothing
/// but history was there.
fn face_without_history(properties: &str) -> Option<String> {
    if properties.ends_with("/>") {
        return None;
    }
    let children = child_spans(properties).ok()?;
    let is_history = |child: &Child| {
        matches!(
            child.name.as_str(),
            "rPrChange" | "ins" | "del" | "moveFrom" | "moveTo"
        )
    };
    if !children.iter().any(is_history) {
        return Some(properties.to_string());
    }
    let kept: String = children
        .iter()
        .filter(|child| !is_history(child))
        .map(|child| &properties[child.span.start..child.span.end])
        .collect();
    (!kept.is_empty()).then(|| {
        format!(
            "{}{kept}{}",
            &properties[..open_tag_end(properties)],
            &properties[close_tag_start(properties)..]
        )
    })
}

/// Replace a paragraph's text with one run, keeping its properties, marks and
/// reference runs. Tracked: the old runs become a deletion and the new text
/// an insertion by `actor`, numbered from `next_id`.
pub(crate) fn set_paragraph_text(
    paragraph: &str,
    text: &str,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Rewrite, String> {
    if contains_nested_paragraphs(paragraph)? {
        return Err("this paragraph contains nested text-box paragraphs; edit the inner text or a safe run range instead".into());
    }
    let children = child_spans(paragraph)?;
    let destroyed = |what: &str| {
        format!(
            "the paragraph contains {what}, which a text rewrite would destroy; narrow the \
             edit to a run range that leaves that run out, or split the paragraph in Word"
        )
    };
    let mut warnings = Vec::new();
    let mut dropped = Vec::new();
    let mut first_text = None;
    let mut last_text = 0;
    for (index, child) in children.iter().enumerate() {
        let xml = &paragraph[child.span.start..child.span.end];
        match classify(&child.name, xml) {
            Role::Marker => {}
            Role::Text => {
                first_text.get_or_insert(index);
                last_text = index;
            }
            Role::Refused(what) => return Err(destroyed(what)),
            Role::PositionalTab => return Err(destroyed(POSITIONAL_TAB)),
            Role::Complex(what) => {
                if tracked.is_some() {
                    return Err(format!(
                        "the paragraph contains {what}, which cannot be expressed as a tracked \
                         deletion; apply the change untracked or insert a new paragraph"
                    ));
                }
                // Dropping the container drops what it holds: a reference
                // inside it would leave its note or comment orphaned.
                if let Some((kind, id)) = reference_ids(xml)?.into_iter().next() {
                    let advice = match what {
                        "an existing tracked change" => "accept or reject the change first",
                        _ => "narrow the edit to a run range or edit in Word",
                    };
                    return Err(format!(
                        "the paragraph contains {what} holding {kind} reference {id}; replacing \
                         it would orphan the {kind} — {advice}"
                    ));
                }
                // A run inside it that a rewrite would destroy is refused
                // exactly as a direct run is, not dropped with a warning.
                let destroyed = run_spans(paragraph)?
                    .iter()
                    .filter(|run| {
                        run.span.start >= child.span.start && run.span.end <= child.span.end
                    })
                    .find_map(|run| {
                        run.holds
                            .iter()
                            .copied()
                            .find(|held| refused_by_rewrite(held))
                    });
                if let Some(held) = destroyed {
                    return Err(format!(
                        "the paragraph contains {what} holding {held}, which a text rewrite \
                         would destroy; narrow the edit to a run range that leaves that run \
                         out, or split the paragraph in Word"
                    ));
                }
                first_text.get_or_insert(index);
                last_text = index;
                if !dropped.contains(&what) {
                    dropped.push(what);
                }
            }
        }
    }
    for what in dropped {
        warnings.push(format!(
            "{what} in the paragraph was replaced along with its text"
        ));
    }
    let run_properties = first_run_properties(paragraph, &children);
    let open_end = open_tag_end(paragraph);
    let close_start = close_tag_start(paragraph);
    let mut out = String::with_capacity(paragraph.len() + text.len());
    out.push_str(&paragraph[..open_end]);
    let (before, after): (Vec<&Child>, Vec<&Child>) = match first_text {
        Some(first) => (
            children[..first].iter().collect(),
            children[last_text + 1..].iter().collect(),
        ),
        None => (
            children.iter().filter(|c| c.name == "pPr").collect(),
            children.iter().filter(|c| c.name != "pPr").collect(),
        ),
    };
    let is_marker = |child: &Child| {
        matches!(
            classify(&child.name, &paragraph[child.span.start..child.span.end]),
            Role::Marker
        )
    };
    for child in &before {
        if is_marker(child) {
            out.push_str(&paragraph[child.span.start..child.span.end]);
        }
    }
    // Markers BETWEEN the first and last text child — a comment range start,
    // a bookmark, a reference run — are kept: after the new run untracked,
    // in document order between the deletions tracked. Dropping them left
    // a commentRangeEnd with no start.
    match tracked {
        Some((actor, next_id)) => {
            if let Some(first) = first_text {
                deleted_in_order(
                    paragraph,
                    &children[first..=last_text],
                    |child| !is_marker(child),
                    actor,
                    next_id,
                    &mut out,
                );
            }
            out.push_str(&change_open("ins", actor, *next_id));
            *next_id += 1;
            let face = run_properties.as_deref().and_then(face_without_history);
            out.push_str(&run_xml(text, face.as_deref(), "t"));
            out.push_str("</w:ins>");
        }
        None => {
            out.push_str(&run_xml(text, run_properties.as_deref(), "t"));
            if let Some(first) = first_text {
                for child in children[first..=last_text].iter().filter(|c| is_marker(c)) {
                    out.push_str(&paragraph[child.span.start..child.span.end]);
                }
            }
        }
    }
    for child in &after {
        if matches!(
            classify(&child.name, &paragraph[child.span.start..child.span.end]),
            Role::Marker
        ) {
            out.push_str(&paragraph[child.span.start..child.span.end]);
        }
    }
    out.push_str(&paragraph[close_start..]);
    Ok(Rewrite { xml: out, warnings })
}

/// `children` as tracked deletions in document order: one `w:del` around
/// each maximal run of text children, everything else — range markers,
/// reference runs — left in place between them, so rejecting the deletion
/// restores the original order. One `w:del` around every text run moved a
/// mid-paragraph footnote reference after the deleted text.
fn deleted_in_order(
    paragraph: &str,
    children: &[Child],
    is_text: impl Fn(&Child) -> bool,
    actor: &Actor<'_>,
    next_id: &mut usize,
    out: &mut String,
) {
    let mut open = false;
    for child in children {
        let xml = &paragraph[child.span.start..child.span.end];
        if is_text(child) {
            if !open {
                out.push_str(&change_open("del", actor, *next_id));
                *next_id += 1;
                open = true;
            }
            out.push_str(&as_deleted_run(xml));
        } else {
            if open {
                out.push_str("</w:del>");
                open = false;
            }
            out.push_str(xml);
        }
    }
    if open {
        out.push_str("</w:del>");
    }
}

fn as_deleted_run(run: &str) -> String {
    run.replace("<w:t>", "<w:delText>")
        .replace("<w:t ", "<w:delText ")
        .replace("</w:t>", "</w:delText>")
}

/// The recorded runs `[run_start, run_end)` of a paragraph, or why the
/// range does not name any.
fn range_runs(
    spans: &[RunSpan],
    run_start: usize,
    run_end: usize,
) -> Result<Vec<&RunSpan>, String> {
    let recorded: Vec<&RunSpan> = spans.iter().filter(|run| run.recorded).collect();
    if run_end > recorded.len() {
        // The anchor resolver refuses this first; a primitive still must
        // not index past its slice.
        return Err(run_end_refusal(run_end, recorded.len()));
    }
    if run_start >= run_end {
        return Err(empty_range_refusal(run_start, run_end));
    }
    Ok(recorded[run_start..run_end].to_vec())
}

/// The one wording for an empty or inverted run range, wherever it is
/// caught.
pub(crate) fn empty_range_refusal(run_start: usize, run_end: usize) -> String {
    format!(
        "run range [{run_start}, {run_end}) is empty; ranges are half-open, so [i, i+1) is one \
         run — to remove text set the range's text to \"\""
    )
}

/// The one wording for a run range past the recorded runs, wherever it is
/// caught.
pub(crate) fn run_end_refusal(run_end: usize, count: usize) -> String {
    format!(
        "run_end {run_end} is beyond the paragraph's {count} recorded run(s); ranges are \
         half-open indices into the runs inspect lists — take the range from inspect's runs \
         for this paragraph"
    )
}

fn describe_container(paragraph: &str, container: &Container) -> String {
    let tag = &paragraph[container.start..];
    let author = open_tag_attribute(tag, b"author")
        .ok()
        .flatten()
        .map(|author| format!(" by {author}"))
        .unwrap_or_default();
    format!("{}{author}", tag_name(tag))
}

/// The name of the element `xml` starts with, as the file writes it, so a
/// refusal names what the XML shows: `m:oMath` for math, not `w:oMath`.
pub(crate) fn tag_name(xml: &str) -> &str {
    let tag = xml.strip_prefix('<').unwrap_or(xml);
    let end = tag
        .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .unwrap_or(tag.len());
    &tag[..end]
}

/// Replace exactly the recorded runs `[run_start, run_end)` with one run
/// carrying the first replaced run's `w:rPr`. Every byte outside the
/// replaced runs' own spans is untouched: bookmarks, comment marks,
/// proofing marks and formatting-only or reference runs between them stay
/// where they are. Tracked, each replaced run becomes its own `w:del` in
/// place and the new text one `w:ins` after the last of them. Anything the
/// splice cannot keep honest — media, fields, another container, an
/// existing revision — is refused by name.
pub(crate) fn set_run_range_text(
    paragraph: &str,
    run_start: usize,
    run_end: usize,
    text: &str,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Rewrite, String> {
    let spans = run_spans(paragraph)?;
    let range = range_runs(&spans, run_start, run_end)?;
    for run in &range {
        let index = run.index.unwrap_or_default();
        if let Some(held) = run.holds_unmovable() {
            return Err(format!(
                "run {index} holds {held}, which a text rewrite would destroy; narrow the range \
                 or edit it in Word"
            ));
        }
        if let Some(held) = run.holds_any(REFERENCE_HOLDS) {
            return Err(format!(
                "run {index} holds {held}; replacing it would orphan the note or comment — \
                 narrow the range to the text runs"
            ));
        }
        if run.field_depth > 0 || run.in_container("fldSimple") {
            return Err(format!(
                "run {index} is field content; fields are displayed from saved values and \
                 cannot be rewritten as text"
            ));
        }
        if run.parents != range[0].parents {
            return Err(format!(
                "the range crosses a container boundary at run {index}; edit each side of the \
                 boundary as its own range"
            ));
        }
    }
    // Innermost first: that is the container the reader reports the run
    // under, so the refusal names what inspect showed.
    for parent in range[0].parents.iter().rev() {
        let where_ = describe_container(paragraph, parent);
        match parent.name.as_str() {
            "hyperlink" => {}
            "ruby" | "rt" | "rubyBase" => {
                return Err(format!(
                    "the range is inside phonetic guide text ({where_}), which run edits \
                     cannot address; edit it in Word"
                ))
            }
            "del" => {
                return Err(format!(
                    "the range is inside a tracked deletion ({where_}); accept or reject the \
                     deletion first"
                ))
            }
            "ins" => {
                // Splicing untracked text into someone's insertion would
                // record it as theirs: mis-attribution, not a warning.
                return Err(format!(
                    "the range is inside a tracked insertion ({where_}); accept or reject the \
                     insertion first"
                ));
            }
            _ => {
                return Err(format!(
                    "the range is inside {where_}, which a run rewrite cannot preserve; edit \
                     it in Word"
                ))
            }
        }
    }
    if text.is_empty() {
        if let Some(link) = range[0].parents.iter().find(|p| p.name == "hyperlink") {
            let in_link = spans
                .iter()
                .filter(|run| run.recorded && run.parents.contains(link))
                .count();
            if in_link == range.len() {
                return Err(
                    "removing these runs would leave the hyperlink with no text; give the \
                     range replacement text or remove the link in Word"
                        .to_string(),
                );
            }
        }
    }
    let first = range[0];
    let last = range[range.len() - 1];
    let mut warnings = Vec::new();
    // Replacing a selected positional tab also replaces its placement
    // metadata. Other character tokens are ordinary text, not hidden holds.
    let removed: Vec<_> = range
        .iter()
        .filter_map(|run| run.holds_any(&[POSITIONAL_TAB]))
        .take(1)
        .collect();
    for held in &removed {
        warnings.push(format!(
            "{held} inside the range was {} with its text",
            if tracked.is_some() {
                "marked deleted"
            } else {
                "removed"
            }
        ));
    }
    for run in spans
        .iter()
        .filter(|run| !run.recorded)
        .filter(|run| run.span.start >= first.span.start && run.span.end <= last.span.end)
    {
        let before = range
            .iter()
            .rev()
            .find(|candidate| candidate.span.end <= run.span.start)
            .and_then(|candidate| candidate.index)
            .unwrap_or_default();
        if let Some(held) = run.holds_unmovable() {
            return Err(format!(
                "a run between runs {before} and {} holds {held}, which the rewrite would \
                 have to move; narrow the range",
                before + 1
            ));
        }
        if let Some(held) = run.holds_any(REFERENCE_HOLDS) {
            warnings.push(format!(
                "{held} between runs {before} and {} now {} the new text",
                before + 1,
                if tracked.is_some() {
                    "precedes"
                } else {
                    "follows"
                }
            ));
        }
    }
    let properties = first
        .properties
        .map(|span| paragraph[span.start..span.end].to_string());
    let mut out = String::with_capacity(paragraph.len() + text.len() + 256);
    out.push_str(&paragraph[..first.span.start]);
    match tracked {
        Some((actor, next_id)) => {
            for (position, run) in range.iter().enumerate() {
                if position > 0 {
                    out.push_str(&paragraph[range[position - 1].span.end..run.span.start]);
                }
                out.push_str(&change_open("del", actor, *next_id));
                *next_id += 1;
                out.push_str(&as_deleted_run(&paragraph[run.span.start..run.span.end]));
                out.push_str("</w:del>");
            }
            if !text.is_empty() {
                out.push_str(&change_open("ins", actor, *next_id));
                *next_id += 1;
                let face = properties.as_deref().and_then(face_without_history);
                out.push_str(&run_xml(text, face.as_deref(), "t"));
                out.push_str("</w:ins>");
            }
        }
        None => {
            if !text.is_empty() {
                out.push_str(&run_xml(text, properties.as_deref(), "t"));
            }
            for pair in range.windows(2) {
                out.push_str(&paragraph[pair[0].span.end..pair[1].span.start]);
            }
        }
    }
    out.push_str(&paragraph[last.span.end..]);
    Ok(Rewrite { xml: out, warnings })
}

/// Text of each run a tracked range marks deleted, in document order.
pub(crate) fn tracked_deletions(
    paragraph: &str,
    run_start: usize,
    run_end: usize,
) -> Result<Vec<String>, String> {
    let spans = run_spans(paragraph)?;
    let range = range_runs(&spans, run_start, run_end)?;
    let (first, last) = (range[0], range[range.len() - 1]);
    Ok(spans
        .iter()
        .filter(|run| run.span.start >= first.span.start && run.span.end <= last.span.end)
        .filter(|run| run.recorded)
        .map(|run| run.text.clone())
        .collect())
}

/// Anchor a comment to the recorded runs `[run_start, run_end)`: range
/// markers around them and a reference run at the paragraph's end. Both
/// ends must sit in the same container so the markers pair inside it.
pub(crate) fn add_comment_range_markup(
    paragraph: &str,
    run_start: usize,
    run_end: usize,
    comment_id: usize,
) -> Result<String, String> {
    let spans = run_spans(paragraph)?;
    let range = range_runs(&spans, run_start, run_end)?;
    let first = range[0];
    let last = range[range.len() - 1];
    if first.parents != last.parents {
        return Err(format!(
            "runs {run_start} and {} sit in different containers, so comment markers cannot \
             pair around them; comment on each container's runs separately",
            run_end - 1
        ));
    }
    for run in [first, last] {
        if run.field_depth > 0 || run.in_container("fldSimple") {
            return Err(
                "the range's ends are field content; comment on the runs around the field"
                    .to_string(),
            );
        }
    }
    for parent in first.parents.iter().rev() {
        if !matches!(parent.name.as_str(), "hyperlink" | "ins" | "del") {
            return Err(format!(
                "the range is inside {}, where GlassDocx does not place comment markers; \
                 comment on the whole paragraph instead",
                describe_container(paragraph, parent)
            ));
        }
    }
    let close_start = close_tag_start(paragraph);
    Ok(format!(
        r#"{}<w:commentRangeStart w:id="{comment_id}"/>{}<w:commentRangeEnd w:id="{comment_id}"/>{}<w:r><w:commentReference w:id="{comment_id}"/></w:r>{}"#,
        &paragraph[..first.span.start],
        &paragraph[first.span.start..last.span.end],
        &paragraph[last.span.end..close_start],
        &paragraph[close_start..]
    ))
}

/// Which recorded runs the markers of `comment_id` wrap, read back from the
/// paragraph: `None` when either marker is absent, `(k, k)` when they wrap
/// no run.
pub(crate) fn comment_range(
    paragraph: &str,
    comment_id: &str,
) -> Result<Option<(usize, usize)>, String> {
    let mut reader = Reader::from_str(paragraph);
    reader.config_mut().trim_text(false);
    let mut start = None;
    let mut end = None;
    loop {
        let before = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.local_name();
                let marker = match name.as_ref() {
                    b"commentRangeStart" => &mut start,
                    b"commentRangeEnd" => &mut end,
                    _ => continue,
                };
                if super::attribute(&element, b"id")?.as_deref() == Some(comment_id) {
                    *marker = Some(if name.as_ref() == b"commentRangeStart" {
                        before
                    } else {
                        reader.buffer_position() as usize
                    });
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let (Some(start), Some(end)) = (start, end) else {
        return Ok(None);
    };
    let spans = run_spans(paragraph)?;
    let recorded: Vec<&RunSpan> = spans.iter().filter(|run| run.recorded).collect();
    let inside: Vec<usize> = recorded
        .iter()
        .filter(|run| run.span.start >= start && run.span.end <= end)
        .filter_map(|run| run.index)
        .collect();
    Ok(Some(match (inside.first(), inside.last()) {
        (Some(first), Some(last)) => (*first, last + 1),
        _ => {
            let k = recorded.iter().filter(|run| run.span.end <= start).count();
            (k, k)
        }
    }))
}

/// What a paragraph holds besides text runs and markers — a picture, a
/// break, a field, a link, a tracked change, a content control — that
/// deleting it whole as a tracked change cannot express; `None` when it
/// holds none. A positional tab goes with its run's text.
pub(crate) fn whole_paragraph_refusal(paragraph: &str) -> Result<Option<&'static str>, String> {
    for child in child_spans(paragraph)? {
        match classify(&child.name, &paragraph[child.span.start..child.span.end]) {
            Role::Refused(what) | Role::Complex(what) => return Ok(Some(what)),
            Role::Marker | Role::Text | Role::PositionalTab => {}
        }
    }
    Ok(None)
}

/// Whether a paragraph's runs hold a positional tab: what deleting the
/// whole paragraph takes with its text.
pub(crate) fn holds_positional_tab(paragraph: &str) -> Result<bool, String> {
    Ok(run_spans(paragraph)?
        .iter()
        .any(|run| run.holds_any(&[POSITIONAL_TAB]).is_some()))
}

/// Mark a whole paragraph deleted: its runs become a deletion and its
/// paragraph mark is flagged, so Word joins it to the next paragraph on
/// accept. Untracked deletion is a plain splice by the caller.
pub(crate) fn delete_paragraph_tracked(
    paragraph: &str,
    actor: &Actor<'_>,
    next_id: &mut usize,
) -> Result<String, String> {
    if let Some(what) = whole_paragraph_refusal(paragraph)? {
        return Err(format!(
            "the paragraph contains {what}, which cannot be expressed as a tracked \
             deletion; delete it untracked or in Word"
        ));
    }
    let children = child_spans(paragraph)?;
    let mark = change_open("del", actor, *next_id).replace('>', "/>");
    *next_id += 1;
    let open_end = open_tag_end(paragraph);
    let close_start = close_tag_start(paragraph);
    let mut out = String::with_capacity(paragraph.len() + 128);
    out.push_str(&paragraph[..open_end]);
    let properties = children.iter().find(|child| child.name == "pPr");
    match properties {
        Some(child) => out.push_str(&with_paragraph_mark(
            &paragraph[child.span.start..child.span.end],
            &mark,
        )?),
        None => out.push_str(&format!("<w:pPr><w:rPr>{mark}</w:rPr></w:pPr>")),
    }
    // Reference runs (comment, footnote, endnote) stay OUTSIDE the deletion:
    // accepting a deletion that swallowed one would have to orphan the
    // comment or note it points at.
    let is_text = |child: &Child| {
        child.name == "r"
            && matches!(
                classify(&child.name, &paragraph[child.span.start..child.span.end]),
                Role::Text | Role::PositionalTab
            )
    };
    let content: Vec<Child> = children
        .iter()
        .filter(|child| child.name != "pPr")
        .cloned()
        .collect();
    deleted_in_order(paragraph, &content, is_text, actor, next_id, &mut out);
    out.push_str(&paragraph[close_start..]);
    Ok(out)
}

/// `properties` with the paragraph-mark revision `mark` (a bare `w:ins` or
/// `w:del`) in its `w:rPr`. CT_PPr allows one rPr and CT_ParaRPr orders
/// ins, del, moveFrom, moveTo before the formatting, so inside an existing
/// rPr a `w:del` goes after the `w:ins` of a mark another author inserted
/// and any other mark goes first; a second rPr made Word repair the
/// paragraph.
fn with_paragraph_mark(properties: &str, mark: &str) -> Result<String, String> {
    if properties.ends_with("/>") {
        return Ok(format!("<w:pPr><w:rPr>{mark}</w:rPr></w:pPr>"));
    }
    if let Some(existing) = child_spans(properties)?
        .into_iter()
        .find(|child| child.name == "rPr")
    {
        let run_properties = &properties[existing.span.start..existing.span.end];
        let marked = if run_properties.ends_with("/>") {
            format!("<w:rPr>{mark}</w:rPr>")
        } else {
            let after_insertion = mark
                .starts_with("<w:del")
                .then(|| child_spans(run_properties))
                .transpose()?
                .and_then(|children| children.into_iter().find(|child| child.name == "ins"))
                .map(|insertion| insertion.span.end);
            let at = after_insertion.unwrap_or_else(|| open_tag_end(run_properties));
            format!("{}{mark}{}", &run_properties[..at], &run_properties[at..])
        };
        return Ok(format!(
            "{}{marked}{}",
            &properties[..existing.span.start],
            &properties[existing.span.end..]
        ));
    }
    let insert_at = properties
        .find("<w:sectPr")
        .or_else(|| properties.find("<w:pPrChange"))
        .unwrap_or_else(|| close_tag_start(properties));
    Ok(format!(
        "{}<w:rPr>{mark}</w:rPr>{}",
        &properties[..insert_at],
        &properties[insert_at..]
    ))
}

/// Anchor a comment to the whole paragraph: range markers around its
/// content and a reference run at its end.
pub(crate) fn add_comment_markup(paragraph: &str, comment_id: usize) -> Result<String, String> {
    let children = child_spans(paragraph)?;
    let open_end = open_tag_end(paragraph);
    let close_start = close_tag_start(paragraph);
    let content_start = children
        .iter()
        .find(|child| child.name == "pPr")
        .map(|child| child.span.end)
        .unwrap_or(open_end);
    Ok(format!(
        r#"{}<w:commentRangeStart w:id="{comment_id}"/>{}<w:commentRangeEnd w:id="{comment_id}"/><w:r><w:commentReference w:id="{comment_id}"/></w:r>{}"#,
        &paragraph[..content_start],
        &paragraph[content_start..close_start],
        &paragraph[close_start..]
    ))
}

/// The comments part with one more comment appended, created if absent.
pub(crate) fn comments_part_with(
    existing: Option<&str>,
    id: usize,
    actor: &Actor<'_>,
    text: &str,
) -> String {
    let date = actor
        .date
        .map(|date| format!(r#" w:date="{}""#, escape_text(date)))
        .unwrap_or_default();
    let comment = format!(
        r#"<w:comment w:id="{id}" w:author="{}"{date}><w:p>{}</w:p></w:comment>"#,
        escape_text(actor.author),
        run_xml(text, None, "t")
    );
    match existing {
        Some(xml) if xml.contains("</w:comments>") => {
            xml.replacen("</w:comments>", &format!("{comment}</w:comments>"), 1)
        }
        _ => format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{comment}</w:comments>"#
        ),
    }
}

/// Largest `w:id` in a part, so new revision and comment ids never collide.
/// Ids are ST_DecimalNumber: a value that does not fit 32 bits is not one
/// Word wrote and is ignored (parsed as usize, `usize::MAX` made the
/// caller's `+ 1` overflow), so the result is always below `u32::MAX + 1`.
pub(crate) fn max_id(xml: &str) -> usize {
    let mut max = 0u32;
    let mut rest = xml;
    while let Some(index) = rest.find("w:id=\"") {
        let value = &rest[index + 6..];
        let end = value.find('"').unwrap_or(0);
        if let Ok(parsed) = value[..end].parse::<u32>() {
            max = max.max(parsed);
        }
        rest = &value[end..];
    }
    max as usize
}

/// The next free `w:id` across `parts`, or a refusal when the 32-bit space
/// is used up (a repaired document is the only way out). One tracked step
/// allocates a few ids by incrementing this one, so `HEADROOM` of them must
/// still fit.
pub(crate) fn next_id(parts: &[&str]) -> Result<usize, String> {
    const HEADROOM: usize = 8;
    let max = parts.iter().map(|xml| max_id(xml)).max().unwrap_or(0);
    if max.saturating_add(HEADROOM) > u32::MAX as usize {
        return Err("w:id space exhausted; repair the document in Word".to_string());
    }
    Ok(max + 1)
}

/// Every `w:styleId` with its `w:type`, for validating a requested style.
pub(crate) fn style_ids(styles_xml: &str) -> Result<Vec<(String, String)>, String> {
    let mut reader = Reader::from_str(styles_xml);
    let mut styles = Vec::new();
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid styles.xml: {error}"))?
        {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"style" =>
            {
                let mut id = None;
                let mut kind = None;
                for attribute in element.attributes().flatten() {
                    let key = local_name(attribute.key.as_ref());
                    let value = String::from_utf8_lossy(attribute.value.as_ref()).into_owned();
                    match key.as_str() {
                        "styleId" => id = Some(value),
                        "type" => kind = Some(value),
                        _ => {}
                    }
                }
                if let Some(id) = id {
                    styles.push((id, kind.unwrap_or_else(|| "paragraph".to_string())));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(styles)
}

/// Every visible paragraph style, in the part's own order. Hidden and
/// semi-hidden styles are Word's internals and are left out.
pub(crate) fn paragraph_styles(styles_xml: &str) -> Result<Vec<super::DocxParagraphStyle>, String> {
    let mut styles = Vec::new();
    for child in child_spans(styles_xml)? {
        if child.name != "style" {
            continue;
        }
        let xml = &styles_xml[child.span.start..child.span.end];
        if open_tag_attribute(xml, b"type")?
            .as_deref()
            .unwrap_or("paragraph")
            != "paragraph"
        {
            continue;
        }
        let Some(id) = open_tag_attribute(xml, b"styleId")? else {
            continue;
        };
        let (mut name, mut quick, mut hidden) = (None, false, false);
        if !xml.ends_with("/>") {
            for property in child_spans(xml)? {
                match property.name.as_str() {
                    "name" => name = open_tag_attribute(&xml[property.span.start..], b"val")?,
                    "qFormat" => quick = true,
                    "hidden" | "semiHidden" => hidden = true,
                    _ => {}
                }
            }
        }
        if !hidden {
            styles.push(super::DocxParagraphStyle {
                name: name.unwrap_or_else(|| id.clone()),
                id,
                quick,
            });
        }
    }
    Ok(styles)
}

/// Every `w:font` name in a font table, in the part's order.
pub(crate) fn font_table_names(font_table_xml: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for child in child_spans(font_table_xml)? {
        if child.name == "font" {
            if let Some(name) =
                open_tag_attribute(&font_table_xml[child.span.start..child.span.end], b"name")?
            {
                names.push(name);
            }
        }
    }
    Ok(names)
}

/// The `w:next` of the style `style_id`: the style Word gives the paragraph
/// that Enter creates after it.
pub(crate) fn next_style_id(styles_xml: &str, style_id: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(styles_xml);
    let mut inside = false;
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid styles.xml: {error}"))?
        {
            Event::Start(element) if element.local_name().as_ref() == b"style" => {
                inside = super::attribute(&element, b"styleId")?.as_deref() == Some(style_id);
            }
            Event::End(element) if element.local_name().as_ref() == b"style" => {
                if inside {
                    return Ok(None);
                }
            }
            Event::Start(element) | Event::Empty(element)
                if inside && element.local_name().as_ref() == b"next" =>
            {
                return super::attribute(&element, b"val");
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// Add a relationship of `rel_type` to `target` unless one exists; returns
/// the (possibly unchanged) part.
pub(crate) fn ensure_relationship(rels: Option<&str>, rel_type: &str, target: &str) -> String {
    let existing = rels.unwrap_or(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#,
    );
    if existing.contains(&format!(r#"Type="{rel_type}""#)) {
        return existing.to_string();
    }
    let next = 1 + existing
        .match_indices("Id=\"rId")
        .filter_map(|(index, _)| {
            let value = &existing[index + 7..];
            value[..value.find('"')?].parse::<usize>().ok()
        })
        .max()
        .unwrap_or(0);
    let relationship = format!(
        r#"<Relationship Id="rId{next}" Type="{rel_type}" Target="{}"/>"#,
        escape_text(target)
    );
    if existing.contains("</Relationships>") {
        existing.replacen(
            "</Relationships>",
            &format!("{relationship}</Relationships>"),
            1,
        )
    } else {
        existing.replacen("/>", &format!(">{relationship}</Relationships>"), 1)
    }
}

/// Add a content-type override for `part_name` unless one exists.
pub(crate) fn ensure_content_type(
    content_types: &str,
    part_name: &str,
    content_type: &str,
) -> String {
    let absolute = format!("/{}", part_name.trim_start_matches('/'));
    if content_types.contains(&format!(r#"PartName="{absolute}""#)) {
        return content_types.to_string();
    }
    let override_part =
        format!(r#"<Override PartName="{absolute}" ContentType="{content_type}"/>"#);
    content_types.replacen("</Types>", &format!("{override_part}</Types>"), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTOR: Actor<'static> = Actor {
        author: "GlassWork",
        date: Some("2026-09-07T00:00:00Z"),
    };

    #[test]
    fn opened_gives_a_self_closed_paragraph_an_end_tag_and_leaves_others_alone() {
        assert_eq!(opened("<w:p/>"), "<w:p></w:p>");
        assert_eq!(
            opened(r#"<w:p w14:paraId="A" w:rsidR="00AD0A66"/>"#),
            r#"<w:p w14:paraId="A" w:rsidR="00AD0A66"></w:p>"#
        );
        assert_eq!(
            opened("<w:p><w:r><w:t>x</w:t></w:r></w:p>"),
            "<w:p><w:r><w:t>x</w:t></w:r></w:p>"
        );
        // A paragraph whose last child is self-closed is not itself.
        assert_eq!(opened("<w:p><w:pPr/></w:p>"), "<w:p><w:pPr/></w:p>");
        let mut xml = String::from("<w:body><w:p/><w:p><w:r/></w:p></w:body>");
        let spans = paragraph_spans(&xml).unwrap();
        let opened_span = open_in_place(&mut xml, spans[0]);
        assert_eq!(xml, "<w:body><w:p></w:p><w:p><w:r/></w:p></w:body>");
        assert_eq!(&xml[opened_span.start..opened_span.end], "<w:p></w:p>");
    }

    #[test]
    fn paragraph_spans_cover_each_paragraph_exactly() {
        let xml = r#"<w:body><w:p><w:r><w:t>one</w:t></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p w14:paraId="A"><w:r><w:t>two</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/></w:body>"#;
        let spans = paragraph_spans(xml).unwrap();
        assert_eq!(spans.len(), 3);
        assert_eq!(
            &xml[spans[0].start..spans[0].end],
            "<w:p><w:r><w:t>one</w:t></w:r></w:p>"
        );
        assert!(xml[spans[1].start..spans[1].end].starts_with(r#"<w:p w14:paraId="A">"#));
        assert!(xml[spans[1].start..spans[1].end].ends_with("</w:p>"));
        // Word's self-closed empty paragraph is a paragraph: one tag.
        assert_eq!(&xml[spans[2].start..spans[2].end], "<w:p/>");
    }

    #[test]
    fn child_spans_list_direct_children_only() {
        let xml = r#"<w:p><w:pPr><w:pStyle w:val="H"/></w:pPr><w:r><w:t>a</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#;
        let children = child_spans(xml).unwrap();
        let names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["pPr", "r", "bookmarkEnd"]);
        assert_eq!(
            &xml[children[1].span.start..children[1].span.end],
            "<w:r><w:t>a</w:t></w:r>"
        );
    }

    #[test]
    fn set_paragraph_text_keeps_properties_marks_and_the_first_run_face() {
        let xml = r#"<w:p w14:paraId="X"><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:bookmarkStart w:id="3" w:name="k"/><w:r><w:rPr><w:b/></w:rPr><w:t>Old </w:t></w:r><w:r><w:t>text</w:t></w:r><w:bookmarkEnd w:id="3"/></w:p>"#;
        let rewrite = set_paragraph_text(xml, "New\ttext ", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p w14:paraId="X"><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:bookmarkStart w:id="3" w:name="k"/><w:r><w:rPr><w:b/></w:rPr><w:t>New</w:t><w:tab/><w:t xml:space="preserve">text </w:t></w:r><w:bookmarkEnd w:id="3"/></w:p>"#
        );
        assert!(rewrite.warnings.is_empty());
    }

    #[test]
    fn tracked_rewrite_deletes_old_runs_and_inserts_the_new_one() {
        let xml = r#"<w:p><w:r><w:t>Old</w:t></w:r></w:p>"#;
        let mut next_id = 5;
        let rewrite = set_paragraph_text(xml, "New", Some((&ACTOR, &mut next_id))).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:del w:id="5" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>Old</w:delText></w:r></w:del><w:ins w:id="6" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:t>New</w:t></w:r></w:ins></w:p>"#
        );
        assert_eq!(next_id, 7);
    }

    #[test]
    fn rewrites_refuse_media_and_warn_about_links() {
        let image = r#"<w:p><w:r><w:drawing/></w:r></w:p>"#;
        let error = set_paragraph_text(image, "x", None).unwrap_err();
        assert!(error.contains("image"), "{error}");
        let link = r#"<w:p><w:r><w:t>See </w:t></w:r><w:hyperlink r:id="r1"><w:r><w:t>site</w:t></w:r></w:hyperlink></w:p>"#;
        let rewrite = set_paragraph_text(link, "Plain", None).unwrap();
        assert_eq!(rewrite.xml, "<w:p><w:r><w:t>Plain</w:t></w:r></w:p>");
        assert_eq!(rewrite.warnings.len(), 1);
        assert!(rewrite.warnings[0].contains("hyperlink"));
        let mut id = 1;
        let error = set_paragraph_text(link, "Plain", Some((&ACTOR, &mut id))).unwrap_err();
        assert!(error.contains("tracked"), "{error}");
    }

    #[test]
    fn tracked_delete_flags_the_paragraph_mark_and_runs() {
        let xml = r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:t>Gone</w:t></w:r></w:p>"#;
        let mut id = 10;
        let deleted = delete_paragraph_tracked(xml, &ACTOR, &mut id).unwrap();
        assert_eq!(
            deleted,
            r#"<w:p><w:pPr><w:jc w:val="center"/><w:rPr><w:del w:id="10" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/></w:rPr></w:pPr><w:del w:id="11" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>Gone</w:delText></w:r></w:del></w:p>"#
        );
    }

    #[test]
    fn comment_markup_wraps_content_after_properties() {
        let xml = r#"<w:p><w:pPr/><w:r><w:t>Body</w:t></w:r></w:p>"#;
        assert_eq!(
            add_comment_markup(xml, 4).unwrap(),
            r#"<w:p><w:pPr/><w:commentRangeStart w:id="4"/><w:r><w:t>Body</w:t></w:r><w:commentRangeEnd w:id="4"/><w:r><w:commentReference w:id="4"/></w:r></w:p>"#
        );
    }

    #[test]
    fn package_wiring_is_idempotent() {
        let rels = ensure_relationship(None, "urn:x/comments", "comments.xml");
        assert!(rels.contains(r#"Id="rId1""#));
        assert_eq!(
            ensure_relationship(Some(&rels), "urn:x/comments", "comments.xml"),
            rels
        );
        let types =
            r#"<Types xmlns="x"><Default Extension="xml" ContentType="application/xml"/></Types>"#;
        let with = ensure_content_type(types, "word/comments.xml", "application/c");
        assert!(with.contains(r#"PartName="/word/comments.xml""#));
        assert_eq!(
            ensure_content_type(&with, "word/comments.xml", "application/c"),
            with
        );
        assert_eq!(
            max_id(r#"<w:ins w:id="7"/><w:del w:id="12"/><x w:id="bad"/>"#),
            12
        );
    }

    fn recorded_texts(paragraph: &str) -> Vec<(usize, String)> {
        run_spans(paragraph)
            .unwrap()
            .into_iter()
            .filter(|run| run.recorded)
            .map(|run| (run.index.unwrap(), run.text))
            .collect()
    }

    #[test]
    fn run_spans_walk_runs_exactly_as_the_reader_records_them() {
        let plain = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t><w:tab/><w:t>b</w:t></w:r><w:r><w:t>c</w:t></w:r></w:p>"#;
        let runs = run_spans(plain).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(
            &plain[runs[0].span.start..runs[0].span.end],
            r#"<w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t><w:tab/><w:t>b</w:t></w:r>"#
        );
        let properties = runs[0].properties.unwrap();
        assert_eq!(
            &plain[properties.start..properties.end],
            "<w:rPr><w:b/></w:rPr>"
        );
        assert_eq!(
            recorded_texts(plain),
            vec![(0, "a\tb".to_string()), (1, "c".to_string())]
        );
        assert!(runs[0].parents.is_empty());

        // Text-less runs: recorded only inside a hyperlink or a change.
        let textless = r#"<w:p><w:r><w:rPr><w:b/></w:rPr></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:br/></w:r><w:r/><w:hyperlink r:id="r1"><w:r><w:rPr/></w:r></w:hyperlink><w:del w:id="1"><w:r><w:rPr/></w:r></w:del></w:p>"#;
        let runs = run_spans(textless).unwrap();
        assert_eq!(runs.len(), 6);
        assert!(!runs[0].recorded, "rPr-only");
        assert!(!runs[1].recorded, "reference-only");
        assert_eq!(runs[1].holds, vec!["a footnote reference"]);
        assert!(runs[2].recorded, "a break is text");
        assert_eq!(runs[2].text, "\n");
        assert!(!runs[3].recorded, "empty <w:r/>");
        assert!(runs[4].recorded && runs[4].index == Some(1));
        assert_eq!(runs[4].parents[0].name, "hyperlink");
        assert!(runs[5].recorded && runs[5].index == Some(2));

        // Revisions: parents carry the innermost container, in order.
        let revised = r#"<w:p><w:ins w:id="1" w:author="A"><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#;
        let runs = run_spans(revised).unwrap();
        let names = |run: &RunSpan| {
            run.parents
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&runs[0]), vec!["ins", "del"]);
        assert_eq!(names(&runs[1]), vec!["ins"]);
        assert_eq!(runs[0].text, "old");

        // Fields: fldSimple is a parent; fldChar runs hold the character and
        // raise the depth for the runs between begin and end.
        let fields = r#"<w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> DATE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>today</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t>after</w:t></w:r></w:p>"#;
        let runs = run_spans(fields).unwrap();
        assert_eq!(names(&runs[0]), vec!["fldSimple"]);
        assert_eq!(runs[1].holds, vec!["a complex field character"]);
        assert!(!runs[1].recorded);
        assert_eq!((runs[2].text.as_str(), runs[2].field_depth), (" DATE ", 1));
        assert_eq!((runs[4].text.as_str(), runs[4].field_depth), ("today", 1));
        assert_eq!((runs[6].text.as_str(), runs[6].field_depth), ("after", 0));
        assert_eq!(recorded_texts(fields).len(), 4);

        // Adjacent hyperlinks are two containers: identity is the offset.
        let adjacent = r#"<w:p><w:hyperlink r:id="a"><w:r><w:t>1</w:t></w:r></w:hyperlink><w:hyperlink r:id="b"><w:r><w:t>2</w:t></w:r></w:hyperlink></w:p>"#;
        let runs = run_spans(adjacent).unwrap();
        assert_ne!(runs[0].parents, runs[1].parents);
        assert_eq!(runs[0].parents[0].name, runs[1].parents[0].name);

        let nested = run_spans(r#"<w:p><w:r><w:pict><w:txbxContent><w:p><w:r><w:t>x</w:t></w:r></w:p></w:txbxContent></w:pict></w:r></w:p>"#).unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].holds, vec!["a shape"]);
        assert!(!nested[0].recorded);
        assert!(nested[0].text.is_empty());
        let error = run_spans(r#"<w:p><w:r><w:t>x</w:t>"#).unwrap_err();
        assert!(error.contains("still open"), "{error}");
        let error = run_spans(r#"<w:r><w:t>x</w:t></w:r>"#).unwrap_err();
        assert!(error.contains("expected a w:p"), "{error}");
    }

    const THREE: &str = r#"<w:p w14:paraId="P"><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>one </w:t></w:r><w:bookmarkStart w:id="1" w:name="k"/><w:r><w:t>two </w:t></w:r><w:proofErr w:type="spellStart"/><w:r><w:rPr><w:i/></w:rPr><w:t>three</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#;

    #[test]
    fn set_run_range_text_splices_only_the_named_runs() {
        let rewrite = set_run_range_text(THREE, 1, 2, "TWO ", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p w14:paraId="P"><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>one </w:t></w:r><w:bookmarkStart w:id="1" w:name="k"/><w:r><w:t xml:space="preserve">TWO </w:t></w:r><w:proofErr w:type="spellStart"/><w:r><w:rPr><w:i/></w:rPr><w:t>three</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#
        );
        assert!(rewrite.warnings.is_empty());
        // A range spanning a marker keeps the marker, after the new run.
        let rewrite = set_run_range_text(THREE, 0, 2, "ONE TWO ", None).unwrap();
        let runs = run_spans(THREE).unwrap();
        assert!(rewrite.xml.starts_with(&THREE[..runs[0].span.start]));
        assert!(rewrite.xml.ends_with(&THREE[runs[1].span.end..]));
        assert_eq!(
            &rewrite.xml[runs[0].span.start..rewrite.xml.len() - (THREE.len() - runs[1].span.end)],
            r#"<w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">ONE TWO </w:t></w:r><w:bookmarkStart w:id="1" w:name="k"/>"#
        );
        // Empty text removes the runs and leaves the markers.
        let rewrite = set_run_range_text(THREE, 1, 3, "", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p w14:paraId="P"><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>one </w:t></w:r><w:bookmarkStart w:id="1" w:name="k"/><w:proofErr w:type="spellStart"/><w:bookmarkEnd w:id="1"/></w:p>"#
        );
        assert_eq!(recorded_texts(&rewrite.xml), vec![(0, "one ".to_string())]);
        // Inside a hyperlink the new run stays inside it.
        let link = r#"<w:p><w:hyperlink r:id="a"><w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr><w:t>site</w:t></w:r></w:hyperlink></w:p>"#;
        let rewrite = set_run_range_text(link, 0, 1, "web site", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:hyperlink r:id="a"><w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr><w:t>web site</w:t></w:r></w:hyperlink></w:p>"#
        );
    }

    #[test]
    fn tracked_run_range_rewrites_delete_each_run_in_place_and_insert_after_the_last() {
        let mut next_id = 20;
        let rewrite =
            set_run_range_text(THREE, 0, 2, "ONE TWO ", Some((&ACTOR, &mut next_id))).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p w14:paraId="P"><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:del w:id="20" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:rPr><w:b/></w:rPr><w:delText>one </w:delText></w:r></w:del><w:bookmarkStart w:id="1" w:name="k"/><w:del w:id="21" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>two </w:delText></w:r></w:del><w:ins w:id="22" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">ONE TWO </w:t></w:r></w:ins><w:proofErr w:type="spellStart"/><w:r><w:rPr><w:i/></w:rPr><w:t>three</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#
        );
        assert_eq!(next_id, 23);
        let inner = &rewrite.xml[open_tag_end(&rewrite.xml)..close_tag_start(&rewrite.xml)];
        assert_eq!(
            fragment_spans(inner)
                .unwrap()
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "pPr",
                "del",
                "bookmarkStart",
                "del",
                "ins",
                "proofErr",
                "r",
                "bookmarkEnd"
            ]
        );
        let texts = recorded_texts(&rewrite.xml);
        assert_eq!(
            texts
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>(),
            vec!["one ", "two ", "ONE TWO ", "three"]
        );
        // Tracked removal: deletions only, no insertion.
        let mut next_id = 1;
        let rewrite = set_run_range_text(THREE, 2, 3, "", Some((&ACTOR, &mut next_id))).unwrap();
        assert!(!rewrite.xml.contains("<w:ins"));
        assert!(rewrite.xml.contains(r#"<w:del w:id="1""#));
        assert_eq!(next_id, 2);
    }

    #[test]
    fn run_range_rewrites_report_interleaved_references_and_refuse_by_name() {
        let with_reference = r#"<w:p><w:r><w:t>a</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:t>b</w:t></w:r></w:p>"#;
        let rewrite = set_run_range_text(with_reference, 0, 2, "ab", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:r><w:t>ab</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#
        );
        assert_eq!(
            rewrite.warnings,
            vec!["a footnote reference between runs 0 and 1 now follows the new text"]
        );
        let mut id = 1;
        let tracked =
            set_run_range_text(with_reference, 0, 2, "ab", Some((&ACTOR, &mut id))).unwrap();
        assert!(tracked.warnings[0].ends_with("now precedes the new text"));

        let cases: Vec<(&str, usize, usize, &str, bool)> = vec![
            (THREE, 1, 1, "is empty", false),
            (
                THREE,
                0,
                4,
                "beyond the paragraph's 3 recorded run(s)",
                false,
            ),
            (
                r#"<w:p><w:r><w:t>x</w:t><w:drawing/></w:r></w:p>"#,
                0,
                1,
                "holds an image",
                false,
            ),
            (
                r#"<w:p><w:r><w:t>x</w:t><w:pict/></w:r></w:p>"#,
                0,
                1,
                "holds a shape",
                false,
            ),
            (
                r#"<w:p><w:r><w:t>x</w:t><w:object/></w:r></w:p>"#,
                0,
                1,
                "holds an embedded object",
                false,
            ),
            (
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/><w:t>x</w:t></w:r></w:p>"#,
                0,
                1,
                "holds a complex field character",
                false,
            ),
            (
                r#"<w:p><w:r><w:t>x</w:t><w:commentReference w:id="1"/></w:r></w:p>"#,
                0,
                1,
                "holds a comment reference",
                false,
            ),
            (
                r#"<w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>"#,
                0,
                1,
                "field content",
                false,
            ),
            (
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
                0,
                1,
                "field content",
                false,
            ),
            (
                r#"<w:p><w:r><w:t>a</w:t></w:r><w:hyperlink r:id="x"><w:r><w:t>b</w:t></w:r></w:hyperlink></w:p>"#,
                0,
                2,
                "crosses a container boundary at run 1",
                false,
            ),
            (
                r#"<w:p><w:hyperlink r:id="x"><w:r><w:t>a</w:t></w:r></w:hyperlink><w:hyperlink r:id="y"><w:r><w:t>b</w:t></w:r></w:hyperlink></w:p>"#,
                0,
                2,
                "crosses a container boundary",
                false,
            ),
            (
                r#"<w:p><w:del w:id="1" w:author="R"><w:r><w:delText>a</w:delText></w:r></w:del></w:p>"#,
                0,
                1,
                "tracked deletion (w:del by R); accept or reject",
                false,
            ),
            (
                r#"<w:p><w:ins w:id="1" w:author="R"><w:r><w:t>a</w:t></w:r></w:ins></w:p>"#,
                0,
                1,
                "tracked insertion (w:ins by R); accept or reject the insertion first",
                false,
            ),
            (
                r#"<w:p><w:ins w:id="1" w:author="R"><w:r><w:t>a</w:t></w:r></w:ins></w:p>"#,
                0,
                1,
                "tracked insertion (w:ins by R); accept or reject the insertion first",
                true,
            ),
            (
                r#"<w:p><w:sdt><w:sdtContent><w:r><w:t>a</w:t></w:r></w:sdtContent></w:sdt></w:p>"#,
                0,
                1,
                "inside w:sdtContent",
                false,
            ),
            (
                r#"<w:p><w:smartTag><w:r><w:t>a</w:t></w:r></w:smartTag></w:p>"#,
                0,
                1,
                "inside w:smartTag",
                false,
            ),
            (
                r#"<w:p><w:moveFrom w:id="1" w:author="R"><w:r><w:t>a</w:t></w:r></w:moveFrom></w:p>"#,
                0,
                1,
                "inside w:moveFrom by R",
                false,
            ),
            (
                r#"<w:p><w:r><w:t>a</w:t></w:r><w:r><w:drawing/></w:r><w:r><w:t>b</w:t></w:r></w:p>"#,
                0,
                2,
                "between runs 0 and 1 holds an image",
                false,
            ),
            (
                r#"<w:p><w:hyperlink r:id="x"><w:r><w:t>a</w:t></w:r><w:r><w:t>b</w:t></w:r></w:hyperlink></w:p>"#,
                0,
                2,
                "leave the hyperlink with no text",
                false,
            ),
        ];
        for (paragraph, start, end, expected, tracked) in cases {
            let mut id = 1;
            let error = set_run_range_text(
                paragraph,
                start,
                end,
                "",
                tracked.then_some((&ACTOR, &mut id)),
            )
            .expect_err(expected);
            assert!(error.contains(expected), "{expected:?} not in {error:?}");
        }
    }

    #[test]
    fn comment_range_markup_wraps_the_runs_and_reads_back() {
        let markup = add_comment_range_markup(THREE, 1, 3, 9).unwrap();
        assert_eq!(
            markup,
            r#"<w:p w14:paraId="P"><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>one </w:t></w:r><w:bookmarkStart w:id="1" w:name="k"/><w:commentRangeStart w:id="9"/><w:r><w:t>two </w:t></w:r><w:proofErr w:type="spellStart"/><w:r><w:rPr><w:i/></w:rPr><w:t>three</w:t></w:r><w:commentRangeEnd w:id="9"/><w:bookmarkEnd w:id="1"/><w:r><w:commentReference w:id="9"/></w:r></w:p>"#
        );
        assert_eq!(comment_range(&markup, "9").unwrap(), Some((1, 3)));
        assert_eq!(comment_range(&markup, "8").unwrap(), None);
        assert_eq!(
            recorded_texts(&markup).len(),
            3,
            "the reference run is not recorded"
        );

        let link = r#"<w:p><w:r><w:t>see </w:t></w:r><w:hyperlink r:id="a"><w:r><w:t>the</w:t></w:r><w:r><w:t> site</w:t></w:r></w:hyperlink></w:p>"#;
        let markup = add_comment_range_markup(link, 1, 3, 2).unwrap();
        assert!(markup.contains(r#"<w:hyperlink r:id="a"><w:commentRangeStart w:id="2"/><w:r><w:t>the</w:t></w:r><w:r><w:t> site</w:t></w:r><w:commentRangeEnd w:id="2"/></w:hyperlink>"#), "{markup}");
        assert_eq!(comment_range(&markup, "2").unwrap(), Some((1, 3)));
        let empty = r#"<w:p><w:r><w:t>a</w:t></w:r><w:commentRangeStart w:id="1"/><w:commentRangeEnd w:id="1"/><w:r><w:t>b</w:t></w:r></w:p>"#;
        assert_eq!(comment_range(empty, "1").unwrap(), Some((1, 1)));

        let error = add_comment_range_markup(link, 0, 2, 3).unwrap_err();
        assert!(error.contains("different containers"), "{error}");
        let error = add_comment_range_markup(
            r#"<w:p><w:sdt><w:sdtContent><w:r><w:t>a</w:t></w:r></w:sdtContent></w:sdt></w:p>"#,
            0,
            1,
            3,
        )
        .unwrap_err();
        assert!(error.contains("inside w:sdt"), "{error}");
        let error = add_comment_range_markup(
            r#"<w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>"#,
            0,
            1,
            3,
        )
        .unwrap_err();
        assert!(error.contains("field content"), "{error}");
    }

    #[test]
    fn whole_paragraph_rewrites_keep_middle_markers_and_a_changed_first_run_face() {
        // report.docx's review paragraph: a comment range opens BETWEEN two
        // text children; dropping it left a dangling commentRangeEnd.
        let reviewed = r#"<w:p><w:r><w:t xml:space="preserve">Carries: </w:t></w:r><w:commentRangeStart w:id="0"/><w:r><w:t>the figure</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="0"/></w:r></w:p>"#;
        let rewrite = set_paragraph_text(reviewed, "New", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:r><w:t>New</w:t></w:r><w:commentRangeStart w:id="0"/><w:commentRangeEnd w:id="0"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="0"/></w:r></w:p>"#
        );
        // Tracked, the marker keeps its place between the two deletions and
        // the insertion follows the last of them.
        let mut id = 1;
        let tracked = set_paragraph_text(reviewed, "New", Some((&ACTOR, &mut id))).unwrap();
        assert!(
            tracked
                .xml
                .contains(r#"</w:del><w:commentRangeStart w:id="0"/><w:del "#)
                && tracked.xml.contains(r#"</w:del><w:ins "#),
            "{}",
            tracked.xml
        );

        // A first run with an rPrChange nests a second w:rPr: the face must
        // be the whole outer element, or the fragment is unbalanced.
        let changed = r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r></w:p>"#;
        let rewrite = set_paragraph_text(changed, "y", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>y</w:t></w:r></w:p>"#
        );
        assert!(child_spans(&rewrite.xml).is_ok());
    }

    #[test]
    fn tracked_delete_keeps_reference_runs_outside_the_deletion() {
        let xml = r#"<w:p><w:r><w:t>Claim.</w:t></w:r><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="1"/></w:r></w:p>"#;
        let mut id = 1;
        let deleted = delete_paragraph_tracked(xml, &ACTOR, &mut id).unwrap();
        assert_eq!(
            deleted,
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/></w:rPr></w:pPr><w:del w:id="2" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>Claim.</w:delText></w:r></w:del><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="1"/></w:r></w:p>"#
        );
    }

    #[test]
    fn run_spans_take_the_outer_rpr_when_it_nests_an_rpr_change() {
        // The inner </w:rPr> (the rPrChange's history) closes first; taking
        // the start offset there left the outer, real rPr unrecorded.
        let changed = r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r><w:r><w:t>y</w:t></w:r></w:p>"#;
        let runs = run_spans(changed).unwrap();
        let properties = runs[0].properties.expect("the outer rPr is the run's");
        assert_eq!(
            &changed[properties.start..properties.end],
            r#"<w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr>"#
        );
        let mut id = 10;
        let rewrite = set_run_range_text(changed, 0, 1, "X", Some((&ACTOR, &mut id))).unwrap();
        assert!(
            rewrite.xml.contains(
                r#"<w:ins w:id="11" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:rPr><w:b/></w:rPr><w:t>X</w:t></w:r></w:ins>"#
            ),
            "the inserted run must carry the replaced run's face without its history: {}",
            rewrite.xml
        );
        let untracked = set_run_range_text(changed, 0, 1, "X", None).unwrap();
        assert_eq!(
            untracked.xml,
            r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>X</w:t></w:r><w:r><w:t>y</w:t></w:r></w:p>"#
        );
    }

    #[test]
    fn tracked_delete_puts_the_mark_first_in_an_existing_rpr() {
        // CT_PPr allows one rPr; CT_ParaRPr orders ins/del/moveFrom/moveTo
        // before the formatting.
        let styled = r#"<w:p><w:pPr><w:pStyle w:val="H"/><w:rPr><w:b/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p>"#;
        let mut id = 1;
        let deleted = delete_paragraph_tracked(styled, &ACTOR, &mut id).unwrap();
        assert!(
            deleted.starts_with(
                r#"<w:p><w:pPr><w:pStyle w:val="H"/><w:rPr><w:del w:id="1" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/><w:b/></w:rPr></w:pPr>"#
            ),
            "{deleted}"
        );
        let properties = child_spans(&deleted).unwrap();
        let inner =
            child_spans(&deleted[properties[0].span.start..properties[0].span.end]).unwrap();
        assert_eq!(
            inner
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            vec!["pStyle", "rPr"]
        );
        // An empty rPr and a sectPr-bearing pPr take the mark the same way.
        let empty = r#"<w:p><w:pPr><w:rPr/></w:pPr><w:r><w:t>A</w:t></w:r></w:p>"#;
        let deleted = delete_paragraph_tracked(empty, &ACTOR, &mut id).unwrap();
        assert!(
            deleted.starts_with(
                r#"<w:p><w:pPr><w:rPr><w:del w:id="3" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/></w:rPr></w:pPr>"#
            ),
            "{deleted}"
        );
        let section =
            r#"<w:p><w:pPr><w:jc w:val="left"/><w:sectPr/></w:pPr><w:r><w:t>A</w:t></w:r></w:p>"#;
        let deleted = delete_paragraph_tracked(section, &ACTOR, &mut id).unwrap();
        assert!(
            deleted.starts_with(
                r#"<w:p><w:pPr><w:jc w:val="left"/><w:rPr><w:del w:id="5" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/></w:rPr><w:sectPr/></w:pPr>"#
            ),
            "{deleted}"
        );
    }

    /// What rejecting the deletion restores: wrappers off, `delText` back
    /// to `t`, the mark gone.
    fn rejected(deleted: &str) -> String {
        let mut out = String::new();
        let mut rest = deleted;
        while let Some(start) = rest.find("<w:del ") {
            out.push_str(&rest[..start]);
            let end = rest[start..].find('>').unwrap() + start + 1;
            rest = &rest[end..];
        }
        out.push_str(rest);
        out.replace("</w:del>", "")
            .replace("<w:delText", "<w:t")
            .replace("</w:delText>", "</w:t>")
            .replace("<w:pPr><w:rPr></w:rPr></w:pPr>", "")
    }

    #[test]
    fn tracked_delete_keeps_a_mid_paragraph_reference_between_its_deletion_blocks() {
        let noted = r#"<w:p><w:r><w:t>A</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:t>B</w:t></w:r><w:bookmarkStart w:id="2" w:name="k"/><w:r><w:t>C</w:t></w:r><w:bookmarkEnd w:id="2"/></w:p>"#;
        let mut id = 1;
        let deleted = delete_paragraph_tracked(noted, &ACTOR, &mut id).unwrap();
        assert_eq!(
            deleted,
            r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/></w:rPr></w:pPr><w:del w:id="2" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>A</w:delText></w:r></w:del><w:r><w:footnoteReference w:id="1"/></w:r><w:del w:id="3" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>B</w:delText></w:r></w:del><w:bookmarkStart w:id="2" w:name="k"/><w:del w:id="4" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:delText>C</w:delText></w:r></w:del><w:bookmarkEnd w:id="2"/></w:p>"#
        );
        assert_eq!(rejected(&deleted), noted);
        // The whole-paragraph tracked rewrite deletes in document order too,
        // so rejecting it restores the original bytes around the marks.
        let mut id = 1;
        let rewrite = set_paragraph_text(noted, "New", Some((&ACTOR, &mut id))).unwrap();
        let ins_start = rewrite.xml.find("<w:ins ").unwrap();
        let ins_end = rewrite.xml.find("</w:ins>").unwrap() + "</w:ins>".len();
        let without_insertion = format!("{}{}", &rewrite.xml[..ins_start], &rewrite.xml[ins_end..]);
        assert_eq!(rejected(&without_insertion), noted, "{}", rewrite.xml);
    }

    #[test]
    fn whole_paragraph_rewrites_refuse_a_change_that_holds_a_reference() {
        // Dropping the w:del with a generic warning orphaned footnote 1.
        let noted = r#"<w:p><w:r><w:t>Body</w:t></w:r><w:del w:id="1" w:author="R"><w:r><w:footnoteReference w:id="1"/></w:r></w:del></w:p>"#;
        let error = set_paragraph_text(noted, "New", None).unwrap_err();
        assert!(
            error.contains("footnote reference 1") && error.contains("orphan"),
            "{error}"
        );
        let commented = r#"<w:p><w:r><w:t>Body</w:t></w:r><w:ins w:id="1" w:author="R"><w:r><w:commentReference w:id="0"/></w:r></w:ins></w:p>"#;
        let error = set_paragraph_text(commented, "New", None).unwrap_err();
        assert!(error.contains("comment reference 0"), "{error}");
        // A change holding only text is still dropped with the warning.
        let plain = r#"<w:p><w:r><w:t>Body</w:t></w:r><w:del w:id="1" w:author="R"><w:r><w:delText>old</w:delText></w:r></w:del></w:p>"#;
        let rewrite = set_paragraph_text(plain, "New", None).unwrap();
        assert_eq!(rewrite.warnings.len(), 1);
    }

    #[test]
    fn whole_paragraph_rewrites_keep_a_notes_own_mark_and_take_the_first_text_runs_face() {
        // Word's footnote paragraph: the number mark run, then the text.
        let note = r#"<w:p><w:pPr><w:pStyle w:val="FootnoteText"/></w:pPr><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteRef/></w:r><w:r><w:rPr><w:i/></w:rPr><w:t xml:space="preserve"> Source.</w:t></w:r></w:p>"#;
        let rewrite = set_paragraph_text(note, " Rewritten.", None).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:pPr><w:pStyle w:val="FootnoteText"/></w:pPr><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteRef/></w:r><w:r><w:rPr><w:i/></w:rPr><w:t xml:space="preserve"> Rewritten.</w:t></w:r></w:p>"#
        );
        assert!(rewrite.warnings.is_empty());
        for mark in [
            "endnoteRef",
            "annotationRef",
            "separator",
            "continuationSeparator",
        ] {
            let paragraph = format!(r#"<w:p><w:r><w:{mark}/></w:r><w:r><w:t>x</w:t></w:r></w:p>"#);
            let rewrite = set_paragraph_text(&paragraph, "y", None).unwrap();
            assert_eq!(
                rewrite.xml,
                format!(r#"<w:p><w:r><w:{mark}/></w:r><w:r><w:t>y</w:t></w:r></w:p>"#)
            );
            let runs = run_spans(&paragraph).unwrap();
            assert!(!runs[0].recorded);
            assert_eq!(runs[0].holds.len(), 1, "{mark} is a hold");
        }
    }

    #[test]
    fn runs_holding_breaks_and_symbols_are_refused_by_name() {
        let breaking = r#"<w:p><w:r><w:t>Before</w:t></w:r><w:r><w:br w:type="page"/></w:r><w:r><w:t>After</w:t></w:r></w:p>"#;
        let runs = run_spans(breaking).unwrap();
        // The reader reads the break as "\n"; the span must say what it is.
        assert_eq!(runs[1].text, "\n");
        assert_eq!(runs[1].holds, vec!["a page break"]);
        let error = set_run_range_text(breaking, 1, 2, "\n", None).unwrap_err();
        assert!(
            error.contains("run 1 holds a page break") && error.contains("narrow the range"),
            "{error}"
        );
        let error = set_run_range_text(breaking, 0, 3, "x", None).unwrap_err();
        assert!(error.contains("holds a page break"), "{error}");
        let error = set_paragraph_text(breaking, "x", None).unwrap_err();
        assert!(
            error.contains("a page break") && error.contains("split the paragraph"),
            "{error}"
        );
        // The runs around it are still editable.
        assert!(set_run_range_text(breaking, 0, 1, "x", None).is_ok());
        assert!(set_run_range_text(breaking, 2, 3, "x", None).is_ok());
        // A plain line break stays text, and so does a carriage return,
        // which ECMA-376 17.3.3.4 makes the same break.
        for element in ["<w:br/>", "<w:cr/>"] {
            let plain = format!("<w:p><w:r><w:t>a</w:t>{element}<w:t>b</w:t></w:r></w:p>");
            let runs = run_spans(&plain).unwrap();
            assert_eq!((runs[0].text.as_str(), runs[0].holds.len()), ("a\nb", 0));
            assert!(set_paragraph_text(&plain, "x", None).is_ok());
        }
        for (element, held) in [
            (r#"<w:br w:type="column"/>"#, "a column break"),
            (r#"<w:sym w:font="Wingdings" w:char="F0FC"/>"#, "a symbol"),
        ] {
            let paragraph = format!("<w:p><w:r><w:t>x</w:t>{element}</w:r></w:p>");
            assert_eq!(run_spans(&paragraph).unwrap()[0].holds, vec![held]);
            let error = set_run_range_text(&paragraph, 0, 1, "y", None).unwrap_err();
            assert!(error.contains(&format!("holds {held}")), "{error}");
            let error = set_paragraph_text(&paragraph, "y", None).unwrap_err();
            assert!(error.contains(held), "{error}");
        }
        for (element, character) in [
            ("<w:noBreakHyphen/>", '\u{2011}'),
            ("<w:softHyphen/>", '\u{ad}'),
            (
                r#"<w:ptab w:alignment="right" w:relativeTo="margin" w:leader="none"/>"#,
                '\t',
            ),
        ] {
            let paragraph = format!("<w:p><w:r><w:t>x</w:t>{element}</w:r></w:p>");
            assert_eq!(
                run_spans(&paragraph).unwrap()[0].text,
                format!("x{character}")
            );
            let rewrite = set_run_range_text(&paragraph, 0, 1, "y", None).unwrap();
            assert_eq!(rewrite.xml, "<w:p><w:r><w:t>y</w:t></w:r></w:p>");
            assert_eq!(!rewrite.warnings.is_empty(), character == '\t');
            let mut id = 10;
            let rewrite =
                set_run_range_text(&paragraph, 0, 1, "y", Some((&ACTOR, &mut id))).unwrap();
            assert!(rewrite
                .xml
                .contains(&format!("<w:delText>x</w:delText>{element}</w:r></w:del>")));
            assert_eq!(
                set_paragraph_text(&paragraph, "y", None).is_err(),
                character == '\t'
            );
            // Deleting the whole paragraph takes the token with its text
            // (tracked, inside the w:del), the positional tab included.
            assert_eq!(whole_paragraph_refusal(&paragraph).unwrap(), None);
            assert_eq!(holds_positional_tab(&paragraph).unwrap(), character == '\t');
            let deleted = delete_paragraph_tracked(&paragraph, &ACTOR, &mut id).unwrap();
            assert!(
                deleted.contains(&format!("<w:delText>x</w:delText>{element}</w:r></w:del>")),
                "{deleted}"
            );
        }
        // A positional tab: a tracked whole-paragraph rewrite still refuses
        // it, having no range to place it by; a run holding only the tab goes
        // whole; a row cloned beside it takes no face from its run, as before.
        let ptab = r#"<w:ptab w:alignment="right" w:relativeTo="margin" w:leader="none"/>"#;
        let paragraph = format!("<w:p><w:r><w:t>x</w:t>{ptab}</w:r></w:p>");
        let mut id = 10;
        let error = set_paragraph_text(&paragraph, "y", Some((&ACTOR, &mut id))).unwrap_err();
        assert!(error.contains("a positional tab"), "{error}");
        let alone = format!("<w:p><w:r>{ptab}</w:r></w:p>");
        assert_eq!(whole_paragraph_refusal(&alone).unwrap(), None);
        let deleted = delete_paragraph_tracked(&alone, &ACTOR, &mut id).unwrap();
        assert!(
            deleted.contains(&format!("<w:r>{ptab}</w:r></w:del>")),
            "{deleted}"
        );
        let bold = format!("<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>x</w:t>{ptab}</w:r></w:p>");
        assert_eq!(cloned_paragraph_face(&bold), None);
        // Beside a symbol, which no whole-paragraph edit takes, the run
        // refuses by the symbol; beside a reference, which a deletion keeps
        // outside it, by the tab.
        let symbol = format!(
            r#"<w:p><w:r><w:t>x</w:t>{ptab}<w:sym w:font="Wingdings" w:char="F0FC"/></w:r></w:p>"#
        );
        assert_eq!(whole_paragraph_refusal(&symbol).unwrap(), Some("a symbol"));
        let referenced = format!(
            r#"<w:p><w:r><w:t>x</w:t></w:r><w:r>{ptab}<w:footnoteReference w:id="1"/></w:r></w:p>"#
        );
        assert_eq!(
            whole_paragraph_refusal(&referenced).unwrap(),
            Some("a positional tab")
        );
        let error = delete_paragraph_tracked(&referenced, &ACTOR, &mut id).unwrap_err();
        assert!(error.contains("a positional tab"), "{error}");
    }

    #[test]
    fn a_tracked_insertion_takes_the_face_but_not_the_formatting_history() {
        // A w:rPrChange records another author's formatting change with its
        // own w:id; copied onto the insertion it would duplicate that id and
        // claim a history the new run never had. The deleted run keeps it.
        let changed = r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r></w:p>"#;
        let mut id = 10;
        let rewrite = set_paragraph_text(changed, "y", Some((&ACTOR, &mut id))).unwrap();
        assert_eq!(
            rewrite.xml,
            r#"<w:p><w:del w:id="10" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:rPr><w:b/><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:delText>x</w:delText></w:r></w:del><w:ins w:id="11" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:rPr><w:b/></w:rPr><w:t>y</w:t></w:r></w:ins></w:p>"#
        );
        // Nothing but history: the insertion carries no rPr at all.
        let only_history = r#"<w:p><w:r><w:rPr><w:rPrChange w:id="5" w:author="A"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r></w:p>"#;
        let mut id = 10;
        let rewrite = set_run_range_text(only_history, 0, 1, "y", Some((&ACTOR, &mut id))).unwrap();
        assert!(
            rewrite.xml.ends_with(
                r#"<w:ins w:id="11" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"><w:r><w:t>y</w:t></w:r></w:ins></w:p>"#
            ),
            "{}",
            rewrite.xml
        );
        assert_eq!(rewrite.xml.matches(r#"w:id="5""#).count(), 1);
    }

    #[test]
    fn a_container_holding_a_destroyed_run_is_refused_by_name_untracked() {
        // Untracked, a hyperlink or change is dropped with its runs; a run
        // inside it that a rewrite would destroy is refused exactly as a
        // direct run is, not reported as a warning after the fact.
        for (container, what) in [
            (r#"<w:hyperlink r:id="r1">{}</w:hyperlink>"#, "a hyperlink"),
            (
                r#"<w:ins w:id="1" w:author="A">{}</w:ins>"#,
                "an existing tracked change",
            ),
            (
                r#"<w:fldSimple w:instr=" PAGE ">{}</w:fldSimple>"#,
                "a field",
            ),
        ] {
            for (element, held) in [
                (r#"<w:br w:type="page"/>"#, "a page break"),
                (r#"<w:sym w:font="Wingdings" w:char="F0FC"/>"#, "a symbol"),
                (r#"<w:drawing/>"#, "an image"),
            ] {
                let inner = format!("<w:r><w:t>see</w:t></w:r><w:r>{element}</w:r>");
                let paragraph = format!(
                    "<w:p><w:r><w:t>Before </w:t></w:r>{}</w:p>",
                    container.replace("{}", &inner)
                );
                let error = set_paragraph_text(&paragraph, "y", None).unwrap_err();
                assert!(
                    error.contains(what) && error.contains(held) && error.contains("destroy"),
                    "{error}"
                );
            }
            // Text-only content in the same container is still dropped
            // with the warning.
            let paragraph = format!(
                "<w:p><w:r><w:t>Before </w:t></w:r>{}</w:p>",
                container.replace("{}", "<w:r><w:t>see</w:t></w:r>")
            );
            let rewrite = set_paragraph_text(&paragraph, "y", None).unwrap();
            assert_eq!(rewrite.warnings.len(), 1, "{:?}", rewrite.warnings);
        }
    }

    #[test]
    fn the_whole_paragraph_refusal_for_a_held_reference_advises_by_container_kind() {
        let reference = r#"<w:r><w:t>see</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r>"#;
        let link = format!(r#"<w:p><w:hyperlink r:id="r1">{reference}</w:hyperlink></w:p>"#);
        let error = set_paragraph_text(&link, "y", None).unwrap_err();
        assert!(
            error.contains("a hyperlink holding footnote reference 1")
                && error.contains("narrow the edit to a run range or edit in Word")
                && !error.contains("accept or reject"),
            "{error}"
        );
        let field =
            format!(r#"<w:p><w:fldSimple w:instr=" PAGE ">{reference}</w:fldSimple></w:p>"#);
        let error = set_paragraph_text(&field, "y", None).unwrap_err();
        assert!(
            error.contains("narrow the edit to a run range or edit in Word")
                && !error.contains("accept or reject"),
            "{error}"
        );
        for change in ["ins", "del"] {
            let changed =
                format!(r#"<w:p><w:{change} w:id="1" w:author="A">{reference}</w:{change}></w:p>"#);
            let error = set_paragraph_text(&changed, "y", None).unwrap_err();
            assert!(
                error.contains("an existing tracked change holding footnote reference 1")
                    && error.contains("accept or reject the change first")
                    && !error.contains("narrow the edit"),
                "{error}"
            );
        }
    }

    #[test]
    fn tracked_delete_puts_the_mark_after_an_existing_insertion_mark() {
        // CT_ParaRPr orders ins, del, moveFrom, moveTo, then the formatting:
        // a paragraph mark another author inserted takes the deletion AFTER
        // its w:ins, not before it.
        let inserted = r#"<w:p><w:pPr><w:pStyle w:val="H"/><w:rPr><w:ins w:id="1" w:author="A"/><w:b/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p>"#;
        let mut id = 7;
        let deleted = delete_paragraph_tracked(inserted, &ACTOR, &mut id).unwrap();
        assert!(
            deleted.starts_with(
                r#"<w:p><w:pPr><w:pStyle w:val="H"/><w:rPr><w:ins w:id="1" w:author="A"/><w:del w:id="7" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/><w:b/></w:rPr></w:pPr>"#
            ),
            "{deleted}"
        );
        // A mark with no formatting after it takes the deletion last.
        let bare = r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="A"/></w:rPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p>"#;
        let deleted = delete_paragraph_tracked(bare, &ACTOR, &mut id).unwrap();
        assert!(
            deleted.starts_with(
                r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="A"/><w:del w:id="9" w:author="GlassWork" w:date="2026-09-07T00:00:00Z"/></w:rPr></w:pPr>"#
            ),
            "{deleted}"
        );
    }

    #[test]
    fn run_spans_mirror_the_reader_on_nested_runs() {
        // w:ruby nests runs inside a run: the reader records the two inner
        // runs and nothing for the wrapper.
        let ruby = r#"<w:p><w:r><w:t>Before </w:t></w:r><w:r><w:ruby><w:rubyPr/><w:rt><w:r><w:t>kana</w:t></w:r></w:rt><w:rubyBase><w:r><w:t>kanji</w:t></w:r></w:rubyBase></w:ruby></w:r><w:r><w:t> after</w:t></w:r></w:p>"#;
        assert_eq!(
            recorded_texts(ruby),
            vec![
                (0, "Before ".to_string()),
                (1, "kana".to_string()),
                (2, "kanji".to_string()),
                (3, " after".to_string())
            ]
        );
        let runs = run_spans(ruby).unwrap();
        assert_eq!(runs.len(), 4, "the wrapping run records nothing");
        assert_eq!(
            runs[2]
                .parents
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec!["r", "ruby", "rubyBase"]
        );
        let rewrite = set_run_range_text(ruby, 3, 4, "AFTER", None).unwrap();
        assert!(
            rewrite
                .xml
                .ends_with("</w:ruby></w:r><w:r><w:t>AFTER</w:t></w:r></w:p>"),
            "{}",
            rewrite.xml
        );
        let error = set_run_range_text(ruby, 2, 3, "x", None).unwrap_err();
        assert!(error.contains("phonetic guide"), "{error}");
    }

    #[test]
    fn ids_are_decimal_numbers_and_the_space_can_run_out() {
        // usize::MAX parsed and then `+ 1` at the call site overflowed.
        assert_eq!(
            max_id(
                r#"<w:bookmarkStart w:id="18446744073709551615" w:name="big"/><w:ins w:id="3"/>"#
            ),
            3
        );
        assert_eq!(
            next_id(&[r#"<w:ins w:id="3"/>"#, r#"<w:comment w:id="9"/>"#]).unwrap(),
            10
        );
        assert_eq!(next_id(&["<w:body/>"]).unwrap(), 1);
        // A tracked step allocates several ids from one next_id; the
        // refusal leaves headroom so none of them leaves the 32-bit space.
        for existing in ["4294967295", "4294967294", "4294967288"] {
            let error = next_id(&[&format!(r#"<w:ins w:id="{existing}"/>"#)]).unwrap_err();
            assert!(error.contains("w:id space exhausted"), "{error}");
        }
        assert_eq!(
            next_id(&[r#"<w:ins w:id="4294967287"/>"#]).unwrap(),
            4294967288
        );
    }

    #[test]
    fn style_ids_read_type_and_id() {
        let styles = r#"<w:styles xmlns:w="w"><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style><w:style w:type="character" w:styleId="Hyperlink"/></w:styles>"#;
        assert_eq!(
            style_ids(styles).unwrap(),
            vec![
                ("Heading1".to_string(), "paragraph".to_string()),
                ("Hyperlink".to_string(), "character".to_string())
            ]
        );
    }
}
