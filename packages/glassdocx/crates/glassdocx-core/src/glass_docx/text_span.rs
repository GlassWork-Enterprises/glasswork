//! Typing over, deleting or pasting across paragraphs: `replace_text_span`.
//!
//! One operation, because a transaction cannot address one paragraph twice
//! and a generated paragraph id changes with its text: a span edit chained
//! from range, delete and join steps could not be verified. The selection
//! runs from a caret in the first paragraph to a caret in a later one of
//! the main body; `text` replaces it, and what is left becomes one
//! paragraph: the first paragraph's head, the text, and the last
//! paragraph's tail.
//!
//! That paragraph looks as Word for Mac 16.113.3 left it when a person
//! typed over such a selection (2026-09-30, `native-word/span-type.docx`
//! and `span-tracked-type.docx`): the FIRST paragraph's paragraph
//! properties, and the LAST paragraph's mark formatting (`w:pPr/w:rPr`),
//! since the last mark is the one that survives. Tracked, Word's own shape
//! is written: the first paragraph's selected text and its mark are
//! deletions, each middle paragraph's text and mark are deletions, and the
//! last paragraph takes the first one's properties with a `w:pPrChange`
//! keeping its own, its selected head a deletion followed by the text as an
//! insertion. Accepting all of it gives the untracked result; rejecting it
//! gives back every paragraph as it was. Word's untracked Backspace over
//! such a selection leaves the last paragraph's tail a paragraph of its own
//! (and its object model's `Range.Text = ""` keeps the last paragraph's
//! properties); this operation always joins, as Word's typing does and as
//! Word's tracked Backspace does once accepted.

use serde::{Deserialize, Serialize};

use super::wml::{self, Actor, DocxAlignment, Span};
use super::{DocxAnchor, DocxChangeKind, DocxDescriptor, DocxParagraph, DocxParagraphLayout};

#[cfg(test)]
#[path = "text_span_tests.rs"]
mod tests;

const MAIN_PART: &str = "word/document.xml";

/// One end of a span: a paragraph (a whole-paragraph anchor with its
/// `paragraph_id`) and a caret `offset` in Unicode scalars of its run text.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxTextPoint {
    pub anchor: DocxAnchor,
    pub offset: usize,
}

/// A span end the caller located: its paragraph's main-part ordinal and
/// the caret offset there.
pub(super) struct End {
    pub part_ordinal: usize,
    pub offset: usize,
}

pub(super) struct Applied {
    /// The whole main part, rewritten.
    pub xml: String,
    pub expectation: Expectation,
    /// Paragraphs the edit removed from the part (untracked joins).
    pub removed: usize,
    pub warnings: Vec<String>,
}

/// What the reopened document must show.
pub(super) struct Expectation {
    /// The first paragraph of the span, in the main part.
    pub part_ordinal: usize,
    shape: Shape,
}

impl Expectation {
    /// A later step added (`delta` 1) or removed (-1) the main-part
    /// paragraph at `at`: the body's paragraph count and the span's first
    /// paragraph follow. False when that paragraph is one this expectation
    /// reads (the joined paragraph, or one inside a tracked span): the
    /// step can no longer be checked where it was applied.
    pub(super) fn shift(&mut self, at: usize, delta: isize) -> bool {
        let first = self.part_ordinal;
        let length = match &mut self.shape {
            Shape::Joined { count, .. } => {
                *count = count.saturating_add_signed(delta);
                1
            }
            Shape::Tracked { paragraphs, .. } => paragraphs.len(),
        };
        let inside = if delta > 0 {
            at > first && at < first + length
        } else {
            at >= first && at < first + length
        };
        if inside {
            return false;
        }
        if (delta > 0 && at <= first) || (delta < 0 && at < first) {
            self.part_ordinal = first.saturating_add_signed(delta);
        }
        true
    }
}

enum Shape {
    /// One paragraph reading `text`, `count` paragraphs in the part, and
    /// the first paragraph's look.
    Joined {
        text: String,
        count: usize,
        look: Look,
    },
    /// Every paragraph of the span still there, with the author's changes
    /// where the step put them; the last one looks like the first did.
    Tracked {
        author: String,
        paragraphs: Vec<Marked>,
        look: Look,
        property_change: bool,
    },
}

/// One paragraph of a tracked span: its run text, the scalar range its
/// deletion covers, the range the insertion covers, and whether its mark
/// is deleted.
struct Marked {
    text: String,
    deleted: (usize, usize),
    inserted: (usize, usize),
    mark_deleted: bool,
}

/// Paragraph formatting as the read model reports it: what the joined
/// paragraph takes from the first one.
#[derive(Debug, PartialEq)]
struct Look {
    style_id: Option<String>,
    numbering: Option<(String, Option<usize>)>,
    alignment: Option<DocxAlignment>,
    layout: DocxParagraphLayout,
}

impl Look {
    fn of(paragraph: &DocxParagraph) -> Self {
        Self {
            style_id: paragraph.style_id.clone(),
            numbering: paragraph
                .numbering_id
                .clone()
                .map(|id| (id, paragraph.numbering_level)),
            alignment: paragraph.alignment,
            layout: paragraph.layout,
        }
    }
}

fn run_text(paragraph: &DocxParagraph) -> String {
    paragraph.runs.iter().map(|run| run.text.as_str()).collect()
}

fn scalars(text: &str, from: usize, to: usize) -> String {
    text.chars().skip(from).take(to - from).collect()
}

/// `w:pPr` children, without the mark's formatting, a section break or a
/// formatting change: the paragraph properties one paragraph can give
/// another.
fn base_properties(properties: Option<&str>) -> Result<String, String> {
    let Some(properties) = properties.filter(|xml| !xml.ends_with("/>")) else {
        return Ok(String::new());
    };
    Ok(wml::child_spans(properties)?
        .iter()
        .filter(|child| !matches!(child.name.as_str(), "rPr" | "sectPr" | "pPrChange"))
        .map(|child| &properties[child.span.start..child.span.end])
        .collect())
}

/// The mark formatting (`w:rPr`) of a paragraph's properties.
fn mark_properties(properties: Option<&str>) -> Result<String, String> {
    let Some(properties) = properties.filter(|xml| !xml.ends_with("/>")) else {
        return Ok(String::new());
    };
    Ok(wml::child_spans(properties)?
        .iter()
        .find(|child| child.name == "rPr")
        .map(|child| properties[child.span.start..child.span.end].to_string())
        .unwrap_or_default())
}

fn content(paragraph: &str) -> Result<String, String> {
    Ok(wml::child_spans(paragraph)?
        .iter()
        .filter(|child| child.name != "pPr")
        .map(|child| &paragraph[child.span.start..child.span.end])
        .collect())
}

/// The range markers (bookmark, comment-range and permission starts and
/// ends) of the paragraphs an untracked span removes whose other end lies
/// outside them: kept, in order, where the span joins, so a range that
/// began before the span still ends and one that ends after it still
/// begins. A range wholly inside them goes with its text.
fn surviving_markers(removed: &[&str]) -> Result<String, String> {
    let mut markers = Vec::new();
    for paragraph in removed {
        for child in wml::child_spans(paragraph)? {
            let partner = match child.name.as_str() {
                "bookmarkStart" => "bookmarkEnd",
                "bookmarkEnd" => "bookmarkStart",
                "commentRangeStart" => "commentRangeEnd",
                "commentRangeEnd" => "commentRangeStart",
                "permStart" => "permEnd",
                "permEnd" => "permStart",
                _ => continue,
            };
            let xml = &paragraph[child.span.start..child.span.end];
            markers.push((child.name, partner, wml::attribute_of(xml, b"id")?, xml));
        }
    }
    Ok(markers
        .iter()
        .filter(|(_, partner, id, _)| {
            !markers
                .iter()
                .any(|(name, _, other, _)| name == partner && other == id)
        })
        .map(|(.., xml)| *xml)
        .collect())
}

/// `paragraph` with its `w:pPr` replaced by `properties` (none when empty).
fn with_properties(paragraph: &str, properties: &str) -> Result<String, String> {
    let open = &paragraph[..wml::open_tag_end(paragraph)];
    let properties = if properties.is_empty() {
        String::new()
    } else {
        format!("<w:pPr>{properties}</w:pPr>")
    };
    Ok(format!("{open}{properties}{}</w:p>", content(paragraph)?))
}

/// Why this paragraph cannot take part in a span, if it cannot.
fn placement_refusal(paragraph: &DocxParagraph, xml: &str, which: &str) -> Result<(), String> {
    if paragraph.in_table || paragraph.table_ordinal.is_some() {
        return Err(format!(
            "{which} is in a table cell; a selection across cells or paragraphs of a table \
             cannot be replaced as one edit — edit each paragraph on its own"
        ));
    }
    if paragraph.parent_paragraph_id.is_some()
        || paragraph.alternate.is_some()
        || wml::contains_nested_paragraphs(xml)?
    {
        return Err(format!(
            "{which} is in or holds a text box; a selection reaching a text box cannot be \
             replaced as one edit — edit each paragraph on its own"
        ));
    }
    Ok(())
}

/// Replace the span from `start` to `end` in the main part `xml` with
/// `text`. `start` must be an earlier paragraph than `end`; `expected_text`
/// is the selected text, paragraphs joined with "\n".
pub(super) fn apply(
    xml: &str,
    descriptor: &DocxDescriptor,
    start: End,
    end: End,
    expected_text: &str,
    text: &str,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Applied, String> {
    if text.contains(['\n', '\r']) {
        return Err(
            "replace_text_span types text within the joined paragraph and holds no line \
             break; start a new paragraph with split_paragraph in a later transaction"
                .into(),
        );
    }
    if text.chars().any(|c| c.is_control() && c != '\t') {
        return Err("text may hold tabs but no other control characters".into());
    }
    if start.part_ordinal == end.part_ordinal {
        return Err(
            "both ends of the span are in one paragraph; use replace_text_range for a \
             selection inside one paragraph"
                .into(),
        );
    }
    if start.part_ordinal > end.part_ordinal {
        return Err("the span's start must be in a paragraph before its end".into());
    }
    let spans = wml::paragraph_spans(xml)?;
    let main: Vec<&DocxParagraph> = descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
        .collect();
    if spans.len() != main.len() {
        return Err("the main document's paragraphs could not be located in its XML".into());
    }
    let (first, last) = (start.part_ordinal, end.part_ordinal);
    let source = |ordinal: usize| &xml[spans[ordinal].start..spans[ordinal].end];
    for ordinal in first..=last {
        let which = match ordinal {
            o if o == first => "the span's first paragraph".to_string(),
            o if o == last => "the span's last paragraph".to_string(),
            o => format!("paragraph {} of the span", o - first + 1),
        };
        placement_refusal(main[ordinal], source(ordinal), &which)?;
        if ordinal > first
            && !xml[spans[ordinal - 1].end..spans[ordinal].start]
                .trim()
                .is_empty()
        {
            return Err(
                "the span's paragraphs are not directly adjacent (a table, a cell or a \
                 content-control boundary lies between two of them); they cannot be joined"
                    .into(),
            );
        }
        let properties = wml::properties_of(source(ordinal))?;
        // Every mark but the last goes; the last takes the first's
        // properties. A section break or another author's pending mark on
        // any of them would be lost or misattributed.
        wml::join_refusal(properties.as_deref(), &which)?;
        if (ordinal == first || ordinal == last)
            && properties
                .as_deref()
                .is_some_and(|properties| properties.contains("<w:pPrChange"))
        {
            return Err(format!(
                "{which} has a tracked formatting change; accept or reject it before \
                 replacing across it"
            ));
        }
    }

    let texts: Vec<String> = (first..=last).map(|o| run_text(main[o])).collect();
    let first_length = texts[0].chars().count();
    let last_length = texts[texts.len() - 1].chars().count();
    if start.offset > first_length || end.offset > last_length {
        return Err(format!(
            "the span's offsets ({} and {}) exceed its paragraphs' {first_length} and \
             {last_length} Unicode scalar values",
            start.offset, end.offset
        ));
    }
    let tail = scalars(&texts[0], start.offset, first_length);
    let head = scalars(&texts[texts.len() - 1], 0, end.offset);
    let selected = std::iter::once(tail.clone())
        .chain(texts[1..texts.len() - 1].iter().cloned())
        .chain(std::iter::once(head.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    if selected != expected_text {
        return Err(format!(
            "expected_text {} is not the text the span selects, which is {} (paragraphs \
             join with \"\\n\")",
            wml::quoted_scalars(expected_text),
            wml::quoted_scalars(&selected)
        ));
    }
    // Either end may be a paragraph Word saved self-closed: opened, so
    // the text goes inside it.
    let first_xml = wml::opened(source(first));
    let first_xml: &str = &first_xml;
    let last_xml = wml::opened(source(last));
    let last_xml: &str = &last_xml;
    let first_properties = wml::properties_of(first_xml)?;
    let last_properties = wml::properties_of(last_xml)?;
    let look = Look::of(main[first]);
    let in_first = |error: String| format!("in the span's first paragraph: {error}");
    let in_last = |error: String| format!("in the span's last paragraph: {error}");
    let mut warnings = Vec::new();
    let text_length = text.chars().count();
    // A middle paragraph goes whole, a positional tab in it with its text,
    // and with the tab its placement, as a run-range rewrite says.
    let gone = if tracked.is_some() {
        "marked deleted"
    } else {
        "removed"
    };
    for ordinal in first + 1..last {
        if wml::holds_positional_tab(source(ordinal))? {
            warnings.push(format!(
                "a positional tab in paragraph {} of the span was {gone} with its text",
                ordinal - first + 1
            ));
        }
    }

    let (replacement, expectation, removed) = match tracked {
        None => {
            for (ordinal, paragraph) in main.iter().enumerate().take(last).skip(first + 1) {
                let middle = source(ordinal);
                if let Some(what) = wml::whole_paragraph_refusal(middle)? {
                    return Err(format!(
                        "paragraph {} of the span holds {what}, which this edit would remove \
                         with it; delete or edit it on its own first",
                        ordinal - first + 1
                    ));
                }
                if let Some((kind, id)) = wml::reference_ids(middle)?.first() {
                    return Err(format!(
                        "paragraph {} of the span holds a {kind} reference ({id}), which \
                         this edit would orphan; delete the {kind} first",
                        ordinal - first + 1
                    ));
                }
                if let Some(id) = paragraph.comment_ids.first() {
                    return Err(format!(
                        "paragraph {} of the span anchors comment {id}; delete the comment \
                         first with delete_comment",
                        ordinal - first + 1
                    ));
                }
            }
            // The text goes where the selection starts: over the first
            // paragraph's selected tail, else over the last one's head,
            // else at the caret.
            let mut placed = false;
            let mut edit_first = first_xml.to_string();
            if !tail.is_empty() {
                let rewrite = wml::set_text_range_text(
                    first_xml,
                    start.offset,
                    first_length,
                    &tail,
                    text,
                    None,
                )
                .map_err(in_first)?;
                warnings.extend(rewrite.warnings);
                edit_first = rewrite.xml;
                placed = true;
            }
            let mut edit_last = last_xml.to_string();
            if !head.is_empty() {
                let typed = if placed { "" } else { text };
                let rewrite = wml::set_text_range_text(last_xml, 0, end.offset, &head, typed, None)
                    .map_err(in_last)?;
                warnings.extend(rewrite.warnings);
                edit_last = rewrite.xml;
                placed = true;
            }
            if !placed && !text.is_empty() {
                edit_first = wml::insert_text_at(first_xml, start.offset, text, None, None)
                    .map_err(in_first)?
                    .xml;
            }
            let properties = format!(
                "{}{}",
                base_properties(first_properties.as_deref())?,
                mark_properties(last_properties.as_deref())?
            );
            let removed: Vec<&str> = (first + 1..last).map(source).collect();
            let joined = with_properties(
                &format!(
                    "{}{}{}</w:p>",
                    &edit_first[..wml::close_tag_start(&edit_first)],
                    surviving_markers(&removed)?,
                    content(&edit_last)?
                ),
                &properties,
            )?;
            let expected = format!(
                "{}{text}{}",
                scalars(&texts[0], 0, start.offset),
                scalars(&texts[texts.len() - 1], end.offset, last_length)
            );
            if wml::recorded_text(&joined)? != expected {
                return Err("joining the span changed its text; nothing was applied".into());
            }
            (
                joined,
                Shape::Joined {
                    text: expected,
                    count: main.len() - (last - first),
                    look,
                },
                last - first,
            )
        }
        Some((actor, next_id)) => {
            let mut paragraphs = Vec::with_capacity(last - first + 1);
            // Document order, as Word numbers them: the first paragraph's
            // mark, then its text; each middle paragraph's; then the last's
            // formatting change, deletion and insertion.
            let mut written =
                wml::with_mark_revision(first_xml, "del", actor, *next_id).map_err(in_first)?;
            *next_id += 1;
            if !tail.is_empty() {
                let rewrite = wml::set_text_range_text(
                    &written,
                    start.offset,
                    first_length,
                    &tail,
                    "",
                    Some((actor, &mut *next_id)),
                )
                .map_err(in_first)?;
                warnings.extend(rewrite.warnings);
                written = rewrite.xml;
            }
            paragraphs.push(Marked {
                text: texts[0].clone(),
                deleted: (start.offset, first_length),
                inserted: (0, 0),
                mark_deleted: true,
            });
            for ordinal in first + 1..last {
                let middle = wml::delete_paragraph_tracked(source(ordinal), actor, next_id)
                    .map_err(|error| {
                        format!("in paragraph {} of the span: {error}", ordinal - first + 1)
                    })?;
                written.push_str(&xml[spans[ordinal - 1].end..spans[ordinal].start]);
                written.push_str(&middle);
                let length = texts[ordinal - first].chars().count();
                paragraphs.push(Marked {
                    text: texts[ordinal - first].clone(),
                    deleted: (0, length),
                    inserted: (0, 0),
                    mark_deleted: true,
                });
            }
            let old = base_properties(last_properties.as_deref())?;
            let new = base_properties(first_properties.as_deref())?;
            let property_change = old != new;
            let change = if property_change {
                let snapshot = if old.is_empty() {
                    "<w:pPr/>".to_string()
                } else {
                    format!("<w:pPr>{old}</w:pPr>")
                };
                let open = wml::change_open("pPrChange", actor, *next_id);
                *next_id += 1;
                format!("{open}{snapshot}</w:pPrChange>")
            } else {
                String::new()
            };
            let properties = format!(
                "{new}{}{change}",
                mark_properties(last_properties.as_deref())?
            );
            let mut ending = with_properties(last_xml, &properties)?;
            if !head.is_empty() {
                let rewrite = wml::set_text_range_text(
                    &ending,
                    0,
                    end.offset,
                    &head,
                    text,
                    Some((actor, &mut *next_id)),
                )
                .map_err(in_last)?;
                warnings.extend(rewrite.warnings);
                ending = rewrite.xml;
            } else if !text.is_empty() {
                ending = wml::insert_text_at(&ending, 0, text, None, Some((actor, &mut *next_id)))
                    .map_err(in_last)?
                    .xml;
            }
            written.push_str(&xml[spans[last - 1].end..spans[last].start]);
            written.push_str(&ending);
            let last_text = format!(
                "{head}{text}{}",
                scalars(&texts[texts.len() - 1], end.offset, last_length)
            );
            paragraphs.push(Marked {
                text: last_text,
                deleted: (0, end.offset),
                inserted: (end.offset, end.offset + text_length),
                mark_deleted: false,
            });
            (
                written,
                Shape::Tracked {
                    author: actor.author.to_string(),
                    paragraphs,
                    look,
                    property_change,
                },
                0,
            )
        }
    };
    let span = Span {
        start: spans[first].start,
        end: spans[last].end,
    };
    let mut rewritten = String::with_capacity(xml.len() + replacement.len());
    rewritten.push_str(&xml[..span.start]);
    rewritten.push_str(&replacement);
    rewritten.push_str(&xml[span.end..]);
    Ok(Applied {
        xml: rewritten,
        expectation: Expectation {
            part_ordinal: first,
            shape: expectation,
        },
        removed,
        warnings,
    })
}

/// The author of a paragraph's `w:pPrChange`, when it has one.
fn property_change_author(paragraph: &str) -> Result<Option<String>, String> {
    let Some(properties) = wml::properties_of(paragraph)?.filter(|xml| !xml.ends_with("/>")) else {
        return Ok(None);
    };
    match wml::child_spans(&properties)?
        .into_iter()
        .find(|child| child.name == "pPrChange")
    {
        Some(change) => {
            wml::attribute_of(&properties[change.span.start..change.span.end], b"author")
        }
        None => Ok(None),
    }
}

/// Whether the runs covering `[from, to)` of the run text are exactly
/// that range, each a change of `kind` by `author`.
fn attributed(
    paragraph: &DocxParagraph,
    (from, to): (usize, usize),
    kind: DocxChangeKind,
    author: &str,
) -> bool {
    let mut at = 0;
    let mut covered = 0;
    for run in &paragraph.runs {
        let length = run.text.chars().count();
        let (run_from, run_to) = (at, at + length);
        at = run_to;
        if length == 0 || run_to <= from || run_from >= to {
            continue;
        }
        let by_author = run
            .change
            .as_ref()
            .is_some_and(|change| change.kind == kind && change.author.as_deref() == Some(author));
        if run_from < from || run_to > to || !by_author {
            return false;
        }
        covered += length;
    }
    covered == to - from
}

pub(super) fn check(
    expectation: &Expectation,
    reopened: &DocxDescriptor,
    package: &Result<super::package::Package, String>,
) -> (bool, Option<DocxAnchor>, String) {
    let main: Vec<&DocxParagraph> = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
        .collect();
    let at = expectation.part_ordinal;
    match &expectation.shape {
        Shape::Joined { text, count, look } => {
            let Some(paragraph) = main.get(at) else {
                return (
                    false,
                    None,
                    "the joined paragraph is missing after save".into(),
                );
            };
            let read = run_text(paragraph);
            let looks = Look::of(paragraph) == *look;
            (
                read == *text && main.len() == *count && looks,
                Some(paragraph.anchor.clone()),
                format!(
                    "the joined paragraph reads {read:?} {} the first paragraph's \
                     formatting; the body has {} paragraphs, {count} expected",
                    if looks { "with" } else { "WITHOUT" },
                    main.len()
                ),
            )
        }
        Shape::Tracked {
            author,
            paragraphs,
            look,
            property_change,
        } => {
            let mut failures = Vec::new();
            for (index, expected) in paragraphs.iter().enumerate() {
                let Some(paragraph) = main.get(at + index) else {
                    failures.push(format!("paragraph {} of the span is missing", index + 1));
                    continue;
                };
                let read = run_text(paragraph);
                if read != expected.text {
                    failures.push(format!(
                        "paragraph {} reads {read:?}, not {:?}",
                        index + 1,
                        expected.text
                    ));
                }
                if !attributed(paragraph, expected.deleted, DocxChangeKind::Deleted, author) {
                    failures.push(format!(
                        "paragraph {}'s selected text is not one deletion by {author}",
                        index + 1
                    ));
                }
                if !attributed(
                    paragraph,
                    expected.inserted,
                    DocxChangeKind::Inserted,
                    author,
                ) {
                    failures.push(format!(
                        "paragraph {}'s typed text is not an insertion by {author}",
                        index + 1
                    ));
                }
                let mark = paragraph.mark_change.as_ref().is_some_and(|change| {
                    change.kind == DocxChangeKind::Deleted
                        && change.author.as_deref() == Some(author.as_str())
                });
                if mark != expected.mark_deleted {
                    failures.push(format!(
                        "paragraph {}'s mark is {}deleted by {author}",
                        index + 1,
                        if mark { "" } else { "not " }
                    ));
                }
            }
            let last = main.get(at + paragraphs.len() - 1);
            if last.is_some_and(|paragraph| Look::of(paragraph) != *look) {
                failures.push("the last paragraph does not take the first one's formatting".into());
            }
            if *property_change {
                let recorded = package
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|package| {
                        let xml = package.xml(MAIN_PART)?;
                        let spans = wml::paragraph_spans(xml)?;
                        let span = spans
                            .get(at + paragraphs.len() - 1)
                            .ok_or("the last paragraph is not in the saved part")?;
                        property_change_author(&xml[span.start..span.end])
                    })
                    .map(|found| found.as_deref() == Some(author.as_str()));
                if !recorded.as_ref().is_ok_and(|recorded| *recorded) {
                    failures.push(format!(
                        "the last paragraph does not keep its own formatting in a change by \
                         {author} ({recorded:?})"
                    ));
                }
            }
            (
                failures.is_empty(),
                last.map(|paragraph| paragraph.anchor.clone()),
                if failures.is_empty() {
                    format!(
                        "{} paragraphs: the selection deleted and the text inserted by \
                         {author}; the last paragraph takes the first one's formatting",
                        paragraphs.len()
                    )
                } else {
                    failures.join("; ")
                },
            )
        }
    }
}
