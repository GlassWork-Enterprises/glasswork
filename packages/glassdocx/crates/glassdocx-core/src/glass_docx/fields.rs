//! Field insertion: `insert_field`, Word's Insert > Field for the fields
//! whose result does not depend on pagination, and Insert > Page Number.
//!
//! A field is written complex, as Word writes `REF` and a tracked `DATE`:
//! a begin run, the instruction in `w:instrText`, a separate run, the
//! result, and an end run, each in the face of the character to the left of
//! the caret. The reader counts `w:instrText` as run text, so the
//! paragraph's run text gains the instruction AND the result; the
//! GlassWork pages show only the result, so the paragraph turns read-only
//! there. Tracked, one `w:ins` holds all five runs, so the field is
//! accepted or rejected whole. The result is the field's cached value:
//! GlassDocx never recomputes it and never asks Word to
//! (`w:updateFields` is left alone). The core has no clock, so a `date`
//! result is the host's; a `doc_property` result is the property as the
//! package stores it, and a `ref` result the text the bookmark marks. The
//! receipt reads a `doc_property` or `ref` source again in the saved file,
//! so a later step that changes it fails verification.
//! `page_number` writes PAGE, and with its count " of " and NUMPAGES, in
//! one step: a paragraph holding a field is read-only to GlassWork's
//! typing, so "Page X of Y" could not be typed around two fields. Their
//! results are "1", as every application recomputes them when it lays out
//! pages. PAGEREF, TOC and the other layout-dependent fields are not
//! kinds: a cross-reference to a page or a table of contents would need
//! Word's pagination.

use serde::{Deserialize, Serialize};

use super::notes_fields::{self, DocxFieldForm, DocxFieldKind};
use super::package::Package;
use super::wml::{self, Actor};
use super::{DocxAnchor, DocxDescriptor, DocxParagraph, DocxPartKind};

#[cfg(test)]
#[path = "fields_tests.rs"]
mod tests;

const MAIN_PART: &str = "word/document.xml";
const CORE_PROPERTIES: &str = "docProps/core.xml";
const APP_PROPERTIES: &str = "docProps/app.xml";
/// The longest result a field may hold, in Unicode scalars.
const MAX_RESULT_CHARS: usize = 4000;
/// The longest date picture `\@` may hold, in Unicode scalars.
const MAX_DATE_FORMAT_CHARS: usize = 64;
/// Every `insert_field` step says what its result is and what its text now
/// reads.
const RESULT_WARNING: &str = "Word recalculates this field when it updates fields; \
     until then it shows the value saved here. The paragraph's text now includes the field \
     code, before the result.";
const PAGE_WARNING: &str = "Word shows each page's own number (and the page count) as it \
     lays out pages; the value saved here is 1. The paragraph's text now includes the field \
     code, before each result.";

/// What `insert_field` writes, tagged by `kind`.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxFieldSpec {
    /// `DATE \@ "format"`. `format` is a Word date picture: `d`-`dddd`,
    /// `M`-`MMMM`, `yy`, `yyyy`, `h`/`hh`, `H`/`HH`, `m`/`mm`, `s`/`ss`,
    /// `AM/PM`, `am/pm`, the separators space `,` `.` `-` `/` `:` and
    /// 'quoted' text. The core has no clock: `result` is the date the host
    /// formatted with it, which Word replaces when it updates the field.
    Date { format: String, result: String },
    /// `DOCPROPERTY Name`, whose result the core reads from the package's
    /// document properties; refused when the property is missing or blank.
    DocProperty { name: DocxDocumentProperty },
    /// `REF bookmark \h`, whose result the core reads from the text the
    /// bookmark marks: one paragraph of the main document, plain text (no
    /// field, tracked change, picture or note inside), not around the
    /// caret.
    Ref { bookmark: String },
    /// `PAGE`, the number of the page it shows on, as Word's Insert > Page
    /// Number writes it: in a header or footer it numbers every page.
    /// With `page_count`, then " of " and `NUMPAGES`, the document's page
    /// count (Page X of Y), in the same step and face. Both results are
    /// saved as "1"; applications recompute them as they lay out pages.
    PageNumber {
        #[serde(default)]
        page_count: bool,
    },
}

/// A built-in document property `DOCPROPERTY` can show.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxDocumentProperty {
    Title,
    Subject,
    Author,
    Keywords,
    Comments,
    Category,
    Company,
    Manager,
}

impl DocxDocumentProperty {
    /// Word's name for the property, and the part and element that hold it.
    fn source(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Title => ("Title", CORE_PROPERTIES, "title"),
            Self::Subject => ("Subject", CORE_PROPERTIES, "subject"),
            Self::Author => ("Author", CORE_PROPERTIES, "creator"),
            Self::Keywords => ("Keywords", CORE_PROPERTIES, "keywords"),
            Self::Comments => ("Comments", CORE_PROPERTIES, "description"),
            Self::Category => ("Category", CORE_PROPERTIES, "category"),
            Self::Company => ("Company", APP_PROPERTIES, "Company"),
            Self::Manager => ("Manager", APP_PROPERTIES, "Manager"),
        }
    }
}

impl DocxFieldSpec {
    /// The field code as Word writes it, a space either side; for a page
    /// number, the first of its fields.
    fn instruction(&self) -> String {
        match self {
            Self::Date { format, .. } => format!(r#" DATE \@ "{format}" "#),
            Self::DocProperty { name } => format!(" DOCPROPERTY {} ", name.source().0),
            Self::Ref { bookmark } => format!(r" REF {bookmark} \h "),
            Self::PageNumber { .. } => PAGE_INSTRUCTION.into(),
        }
    }

    fn kind(&self) -> DocxFieldKind {
        match self {
            Self::Date { .. } => DocxFieldKind::Date,
            Self::DocProperty { .. } => DocxFieldKind::DocProperty,
            Self::Ref { .. } => DocxFieldKind::Ref,
            Self::PageNumber { .. } => DocxFieldKind::Page,
        }
    }

    /// What the step writes after the first field's end run: for Page X of
    /// Y, the " of " text and the page count field.
    fn tail(&self) -> Option<(&'static str, Piece)> {
        match self {
            Self::PageNumber { page_count: true } => Some((
                OF,
                Piece {
                    kind: DocxFieldKind::NumPages,
                    instruction: NUMPAGES_INSTRUCTION.into(),
                    result: PAGINATED_RESULT.into(),
                },
            )),
            _ => None,
        }
    }

    /// The receipt's warning: what the saved result is, and what the
    /// paragraph's text now reads.
    pub(super) fn warning(&self) -> &'static str {
        match self {
            Self::PageNumber { .. } => PAGE_WARNING,
            _ => RESULT_WARNING,
        }
    }
}

const PAGE_INSTRUCTION: &str = " PAGE ";
const NUMPAGES_INSTRUCTION: &str = " NUMPAGES ";
/// Between the page number and the page count: Word's "Page X of Y".
const OF: &str = " of ";
/// The cached result of a field that depends on pagination.
const PAGINATED_RESULT: &str = "1";

/// One complex field a step wrote.
#[derive(Debug, Clone)]
struct Piece {
    kind: DocxFieldKind,
    instruction: String,
    result: String,
}

/// What a step wrote: the paragraph's part, and what the reopened file
/// must show.
pub(super) struct Applied {
    pub xml: String,
    pub expectation: Expectation,
}

/// One `insert_field` step's promise, pinned to the paragraph it edited,
/// which later steps may move.
#[derive(Debug, Clone)]
pub(super) struct Expectation {
    pub part: String,
    pub part_ordinal: usize,
    /// The recorded run holding the first field's instruction.
    run_index: usize,
    first: Piece,
    /// Page X of Y: the " of " text and the page count field after it.
    tail: Option<(&'static str, Piece)>,
    /// The field as asked for, so the check can read its source again in
    /// the saved file: a later step may edit the bookmarked text.
    field: DocxFieldSpec,
    full_text: String,
    /// Tracked: the author of the one insertion around the field.
    author: Option<String>,
}

/// Insert `field` at the caret `offset` of `paragraph`, the
/// `part_ordinal`th of `part`: the main document, a header or a footer.
pub(super) fn insert(
    package: &Package,
    part: &str,
    paragraph: &DocxParagraph,
    part_ordinal: usize,
    offset: usize,
    field: &DocxFieldSpec,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Applied, String> {
    if !matches!(
        paragraph.part_kind,
        DocxPartKind::MainDocument | DocxPartKind::Header | DocxPartKind::Footer
    ) {
        return Err(
            "fields go in the text of the main body, a header or a footer, not a note or comment"
                .into(),
        );
    }
    let xml = package.xml(part)?;
    let span = *wml::paragraph_spans(xml)?
        .get(part_ordinal)
        .ok_or_else(|| format!("the paragraph was read but cannot be located in {part}"))?;
    let result = match field {
        DocxFieldSpec::Date { format, result } => {
            date_format(format)?;
            if result.trim().is_empty() {
                return Err(
                    "a date field needs result: the date the host formatted with format, \
                     which Word shows until it updates the field"
                        .into(),
                );
            }
            result.clone()
        }
        DocxFieldSpec::DocProperty { name } => property(package, *name)?,
        DocxFieldSpec::Ref { bookmark } => {
            let marked = bookmark_text(package.xml(MAIN_PART)?, bookmark)?;
            if part == MAIN_PART
                && marked.part_ordinal == part_ordinal
                && (marked.start..=marked.end).contains(&offset)
            {
                return Err(format!(
                    "the caret is inside or at the edge of bookmark {bookmark}; a REF field \
                     cannot sit in the text it repeats, so place it outside"
                ));
            }
            marked.text
        }
        DocxFieldSpec::PageNumber { .. } => PAGINATED_RESULT.into(),
    };
    if result.chars().count() > MAX_RESULT_CHARS
        || result
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
    {
        return Err(format!(
            "a field result holds at most {MAX_RESULT_CHARS} characters, with tabs and line \
             breaks but no other control characters"
        ));
    }
    let author = tracked.as_ref().map(|(actor, _)| actor.author.to_string());
    let first = Piece {
        kind: field.kind(),
        instruction: field.instruction(),
        result,
    };
    let tail = field.tail();
    let rewritten = wml::insert_run_at(&xml[span.start..span.end], offset, tracked, |face| {
        let character = |kind: &str| {
            format!(
                r#"<w:r>{}<w:fldChar w:fldCharType="{kind}"/></w:r>"#,
                face.unwrap_or_default()
            )
        };
        let complex = |piece: &Piece| {
            format!(
                "{}{}{}{}{}",
                character("begin"),
                wml::run_xml(&piece.instruction, face, "instrText"),
                character("separate"),
                wml::run_xml(&piece.result, face, "t"),
                character("end")
            )
        };
        let mut written = complex(&first);
        if let Some((text, piece)) = &tail {
            written.push_str(&wml::run_xml(text, face, "t"));
            written.push_str(&complex(piece));
        }
        written
    })?;
    // Read the landing place back rather than predicting it: the first run
    // with text at the caret is the instruction just placed there.
    let mut before = 0;
    let mut run_index = None;
    for run in wml::run_spans(&rewritten)?
        .iter()
        .filter(|run| run.recorded)
    {
        if before == offset && !run.text.is_empty() {
            if run.text == first.instruction {
                run_index = run.index;
            }
            break;
        }
        before += run.text.chars().count();
    }
    let run_index = run_index.ok_or("the field did not land at the caret; nothing was applied")?;
    let original: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    let head: String = original.chars().take(offset).collect();
    let rest: String = original.chars().skip(offset).collect();
    let mut inserted = format!("{}{}", first.instruction, first.result);
    if let Some((text, piece)) = &tail {
        inserted.push_str(&format!("{text}{}{}", piece.instruction, piece.result));
    }
    Ok(Applied {
        xml: format!("{}{rewritten}{}", &xml[..span.start], &xml[span.end..]),
        expectation: Expectation {
            part: part.to_string(),
            part_ordinal,
            run_index,
            full_text: format!("{head}{inserted}{rest}"),
            first,
            tail,
            field: field.clone(),
            author,
        },
    })
}

/// Refuse a date picture Word would not read as one, or that would break
/// out of its quotes.
fn date_format(format: &str) -> Result<(), String> {
    let chars: Vec<char> = format.chars().collect();
    let refuse = |why: String| {
        Err(format!(
            "date format {format:?} {why}; use Word's date picture: d-dddd, M-MMMM, yy, \
             yyyy, h/hh, H/HH, m/mm, s/ss, AM/PM or am/pm, the separators space , . - / : \
             and 'quoted' text"
        ))
    };
    if chars.is_empty() || chars.len() > MAX_DATE_FORMAT_CHARS {
        return refuse(format!("must hold 1 to {MAX_DATE_FORMAT_CHARS} characters"));
    }
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c == '\'' {
            let Some(close) = chars[at + 1..].iter().position(|&next| next == '\'') else {
                return refuse("opens a quote it does not close".into());
            };
            if chars[at + 1..at + 1 + close]
                .iter()
                .any(|&quoted| matches!(quoted, '"' | '\\') || quoted.is_control())
            {
                return refuse("quotes a double quote, backslash or control character".into());
            }
            at += close + 2;
        } else if ["AM/PM", "am/pm"]
            .iter()
            .any(|marker| chars[at..].starts_with(&marker.chars().collect::<Vec<_>>()))
        {
            at += 5;
        } else if c.is_ascii_alphabetic() {
            let count = chars[at..].iter().take_while(|&&next| next == c).count();
            let allowed = match c {
                'd' | 'M' => (1..=4).contains(&count),
                'y' => matches!(count, 2 | 4),
                'h' | 'H' | 'm' | 's' => (1..=2).contains(&count),
                _ => false,
            };
            if !allowed {
                return refuse(format!(
                    "holds {:?}, which is not a date picture token",
                    chars[at..at + count].iter().collect::<String>()
                ));
            }
            at += count;
        } else if matches!(c, ' ' | ',' | '.' | '-' | '/' | ':') {
            at += 1;
        } else {
            return refuse(format!("holds {c:?}"));
        }
    }
    Ok(())
}

/// The value of `name` as the package stores it; refused when missing or
/// blank, as Word would show an error there.
fn property(package: &Package, name: DocxDocumentProperty) -> Result<String, String> {
    let (word, part, element) = name.source();
    let value = package
        .part(part)
        .map(|bytes| {
            std::str::from_utf8(bytes)
                .map_err(|_| format!("{part} is not UTF-8"))
                .and_then(|xml| super::first_element_text(xml, element.as_bytes()))
        })
        .transpose()?
        .flatten()
        .filter(|value| !value.trim().is_empty());
    value.ok_or_else(|| {
        format!(
            "the document has no {word} property ({part} holds no {element} value) for a \
             DOCPROPERTY field to show; set it in Word's Properties dialog, or type the \
             text instead"
        )
    })
}

/// The text a bookmark marks, and where: its paragraph's ordinal in the
/// main part and its first and last caret offsets there.
struct Marked {
    part_ordinal: usize,
    start: usize,
    end: usize,
    text: String,
}

fn bookmark_text(xml: &str, name: &str) -> Result<Marked, String> {
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\'))
    {
        return Err(format!(
            "bookmark name {name:?} cannot be written in a field code; name one from \
             inspect's bookmarks"
        ));
    }
    let (start, end) = bookmark_marks(xml, name)?.ok_or_else(|| {
        format!(
            "the document body has no bookmark named {name}; inspect bookmarks for the names \
             a REF field can repeat"
        )
    })?;
    let spans = wml::paragraph_spans(xml)?;
    let within = |at: usize| {
        spans
            .iter()
            .position(|span| span.start < at && at < span.end)
    };
    let part_ordinal = match (within(start), within(end)) {
        (Some(first), Some(last)) if first == last => first,
        _ => {
            return Err(format!(
                "bookmark {name} spans more than one paragraph or sits between paragraphs; a \
                 REF field here repeats the text of one paragraph"
            ))
        }
    };
    let span = spans[part_ordinal];
    let paragraph = &xml[span.start..span.end];
    if wml::contains_nested_paragraphs(paragraph)? {
        return Err(format!(
            "bookmark {name} is in a paragraph holding a text box; a REF field here repeats \
             plain body text"
        ));
    }
    let (from, to) = (start - span.start, end - span.start);
    let mut text = String::new();
    let (mut caret, mut first, mut last) = (0, None, None);
    for run in wml::run_spans(paragraph)? {
        if run.span.start >= from && first.is_none() {
            first = Some(caret);
        }
        if run.span.start >= to && last.is_none() {
            last = Some(caret);
        }
        if (from..to).contains(&run.span.start) {
            let refusal = if run.field_depth > 0
                || run.holds.contains(&"a complex field character")
                || run.parents.iter().any(|parent| parent.name == "fldSimple")
            {
                Some("a field".to_string())
            } else if let Some(parent) = run.parents.iter().find(|parent| {
                matches!(parent.name.as_str(), "ins" | "del" | "moveFrom" | "moveTo")
            }) {
                Some(format!("a tracked change (w:{})", parent.name))
            } else {
                run.holds.first().map(|held| held.to_string())
            };
            if let Some(held) = refusal {
                return Err(format!(
                    "bookmark {name} marks {held}; a REF field here repeats plain text, so \
                     bookmark plain text or resolve it first"
                ));
            }
            text.push_str(&run.text);
        }
        if run.recorded {
            caret += run.text.chars().count();
        }
    }
    if text.is_empty() {
        return Err(format!(
            "bookmark {name} marks no text, so a REF field to it would show nothing"
        ));
    }
    Ok(Marked {
        part_ordinal,
        start: first.unwrap_or(caret),
        end: last.unwrap_or(caret),
        text,
    })
}

/// The byte offsets of the named bookmark's start and its end in the main
/// part; `None` when either is missing.
fn bookmark_marks(xml: &str, name: &str) -> Result<Option<(usize, usize)>, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut id = None;
    let mut start = 0;
    loop {
        let at = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|error| format!("Invalid XML in {MAIN_PART}: {error}"))?;
        let element = match &event {
            quick_xml::events::Event::Start(element) | quick_xml::events::Event::Empty(element) => {
                element
            }
            quick_xml::events::Event::Eof => return Ok(None),
            _ => continue,
        };
        match (element.local_name().as_ref(), &id) {
            (b"bookmarkStart", None)
                if super::attribute(element, b"name")?.as_deref() == Some(name) =>
            {
                id = super::attribute(element, b"id")?;
                if id.is_none() {
                    return Ok(None);
                }
                start = at;
            }
            (b"bookmarkEnd", Some(own))
                if super::attribute(element, b"id")?.as_ref() == Some(own) =>
            {
                return Ok(Some((start, at)));
            }
            _ => {}
        }
    }
}

pub(super) fn check(
    expectation: &Expectation,
    reopened: &DocxDescriptor,
    package: &Result<Package, String>,
) -> (bool, Option<DocxAnchor>, String) {
    let Some(paragraph) = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == expectation.part)
        .nth(expectation.part_ordinal)
    else {
        return (false, None, "paragraph is missing after save".into());
    };
    let anchor = Some(paragraph.anchor.clone());
    let package = match package {
        Ok(package) => package,
        Err(error) => {
            return (
                false,
                anchor,
                format!("the saved package is unreadable: {error}"),
            )
        }
    };
    let read: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    let markup = markup(package, expectation);
    let placed = markup
        .as_ref()
        .is_ok_and(|author| *author == expectation.author);
    let pieces: Vec<&Piece> = std::iter::once(&expectation.first)
        .chain(expectation.tail.as_ref().map(|(_, piece)| piece))
        .collect();
    let fields = notes_fields::read_fields(package, reopened);
    let listed = fields.as_ref().is_ok_and(|fields| {
        pieces.iter().all(|piece| {
            fields.iter().any(|field| {
                field.paragraph_ordinal == paragraph.ordinal
                    && field.form == DocxFieldForm::Complex
                    && field.kind == piece.kind
                    && field.instruction == piece.instruction.trim()
                    && field.cached_result.as_deref() == Some(piece.result.as_str())
                    && field.layout_dependent
                        == matches!(piece.kind, DocxFieldKind::Page | DocxFieldKind::NumPages)
            })
        })
    });
    // The result must still be what its source gives in the saved file: a
    // later step may have edited the bookmarked text or removed the mark.
    let (current, source) = match source_result(package, &expectation.field) {
        Ok(None) => (true, "its result is not read from the document".to_string()),
        Ok(Some(now)) => (
            now == expectation.first.result,
            format!("its source now reads {now:?}"),
        ),
        Err(error) => (false, format!("its source gives no result now: {error}")),
    };
    let described: Vec<String> = pieces
        .iter()
        .map(|piece| {
            format!(
                "a {:?} field reading {:?} with result {:?}",
                piece.kind,
                piece.instruction.trim(),
                piece.result
            )
        })
        .collect();
    (
        read == expectation.full_text && placed && listed && current,
        anchor,
        format!(
            "runs read {read:?}; the field's runs from run {} read {markup:?} (the author of \
             the insertion around them, expected {:?}); fields() lists {}: {listed}; {source}",
            expectation.run_index,
            expectation.author,
            described.join(" and ")
        ),
    )
}

/// The result `field`'s source gives in `package`: `None` for a date,
/// whose result is the host's, and a page number, which pagination gives.
fn source_result(package: &Package, field: &DocxFieldSpec) -> Result<Option<String>, String> {
    match field {
        DocxFieldSpec::Date { .. } | DocxFieldSpec::PageNumber { .. } => Ok(None),
        DocxFieldSpec::DocProperty { name } => property(package, *name).map(Some),
        DocxFieldSpec::Ref { bookmark } => {
            bookmark_text(package.xml(MAIN_PART)?, bookmark).map(|marked| Some(marked.text))
        }
    }
}

/// The author of the one insertion around the whole field (`None` when it
/// is in none) when the runs from the one before recorded run `run_index`
/// are begin, the instruction, separate, the result and end, in that
/// order — and for Page X of Y, then the " of " text and the page count's
/// five.
fn markup(package: &Package, expectation: &Expectation) -> Result<Option<String>, String> {
    let xml = package.xml(&expectation.part)?;
    let span = *wml::paragraph_spans(xml)?
        .get(expectation.part_ordinal)
        .ok_or("paragraph not in the part")?;
    let paragraph = &xml[span.start..span.end];
    let runs = wml::run_spans(paragraph)?;
    let at = runs
        .iter()
        .position(|run| run.recorded && run.index == Some(expectation.run_index))
        .ok_or("no such run")?;
    let count = if expectation.tail.is_some() { 11 } else { 5 };
    let own = at
        .checked_sub(1)
        .and_then(|first| runs.get(first..first + count))
        .ok_or("the field's runs are not all there")?;
    let character = |run: &wml::RunSpan| -> Result<Option<String>, String> {
        let xml = &paragraph[run.span.start..run.span.end];
        let children = wml::child_spans(xml)?;
        match children
            .iter()
            .filter(|child| child.name != "rPr")
            .collect::<Vec<_>>()[..]
        {
            [child] if child.name == "fldChar" => {
                wml::attribute_of(&xml[child.span.start..], b"fldCharType")
            }
            _ => Ok(None),
        }
    };
    let complex = |five: &[wml::RunSpan], piece: &Piece| -> Result<(), String> {
        for (run, kind) in [
            (&five[0], "begin"),
            (&five[2], "separate"),
            (&five[4], "end"),
        ] {
            let found = character(run)?;
            if found.as_deref() != Some(kind) {
                return Err(format!("expected the {kind} run, found {found:?}"));
            }
        }
        if five[1].text != piece.instruction || five[3].text != piece.result {
            return Err(format!(
                "the instruction and result runs read {:?} and {:?}",
                five[1].text, five[3].text
            ));
        }
        Ok(())
    };
    complex(&own[..5], &expectation.first)?;
    if let Some((text, piece)) = &expectation.tail {
        if own[5].text != *text {
            return Err(format!(
                "the run between the fields reads {:?}, not {text:?}",
                own[5].text
            ));
        }
        complex(&own[6..], piece)?;
    }
    let insertion = |run: &wml::RunSpan| {
        run.parents
            .last()
            .filter(|parent| parent.name == "ins")
            .map(|parent| parent.start)
    };
    let around = insertion(&own[0]);
    if own.iter().any(|run| insertion(run) != around) {
        return Err("the field's runs are not all in one insertion".into());
    }
    around
        .map(|start| {
            wml::attribute_of(&paragraph[start..], b"author")
                .map(|author| author.unwrap_or_default())
        })
        .transpose()
}
