//! Page, column and section breaks: `insert_break`, Word's Layout > Breaks.
//!
//! A page or column break is one run holding `w:br` at the caret, which the
//! reader reads as "\n" like a line break; only the run's markup tells them
//! apart, so the receipt check reads the markup. A section break splits the
//! paragraph at the caret and ends a new section at the first half: that
//! half's paragraph mark gets a copy of the section properties that governed
//! the paragraph, so the new section keeps its page, its start and its
//! header and footer references, and the original properties, now ending
//! the second half's section, lose those references (the section draws the
//! same headers by inheritance, Word's Link to Previous) and take the
//! requested start (`w:type`). OOXML records the type of a section break on
//! the section that FOLLOWS it (ECMA-376 17.6.22).

use serde::{Deserialize, Serialize};

use super::package::Package;
use super::sections::{self, DocxSectionStart};
use super::wml::{self, document_parts as parts, Actor, DocxPageSetup};
use super::{DocxAnchor, DocxDescriptor, DocxParagraph, DocxPartKind};

#[cfg(test)]
#[path = "breaks_tests.rs"]
mod tests;

const MAIN_PART: &str = "word/document.xml";

/// What `insert_break` places at the caret.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxBreakKind {
    /// `w:br w:type="page"`: what follows starts a new page. The paragraph
    /// stays one paragraph.
    Page,
    /// `w:br w:type="column"`: what follows starts the next column.
    Column,
    /// The paragraph splits and a new section starts on the next page.
    SectionNextPage,
    /// A new section starts on the same page.
    SectionContinuous,
    /// A new section starts on the next even page.
    SectionEvenPage,
    /// A new section starts on the next odd page.
    SectionOddPage,
}

impl DocxBreakKind {
    /// The start a section break gives the section after it, and its
    /// `w:type` value; `None` for a page or column break.
    fn section_start(self) -> Option<(DocxSectionStart, &'static str)> {
        match self {
            Self::Page | Self::Column => None,
            Self::SectionNextPage => Some((DocxSectionStart::NextPage, "nextPage")),
            Self::SectionContinuous => Some((DocxSectionStart::Continuous, "continuous")),
            Self::SectionEvenPage => Some((DocxSectionStart::EvenPage, "evenPage")),
            Self::SectionOddPage => Some((DocxSectionStart::OddPage, "oddPage")),
        }
    }

    pub(super) fn is_section(self) -> bool {
        self.section_start().is_some()
    }

    /// The `w:br` type and the reader's name for what the run holds.
    fn run_break(self) -> (&'static str, &'static str) {
        match self {
            Self::Column => ("column", "a column break"),
            _ => ("page", "a page break"),
        }
    }
}

/// What a step wrote: the main part, and what the reopened file must show.
pub(super) struct Applied {
    pub xml: String,
    pub expectation: Expectation,
    /// A section break adds the paragraph after `part_ordinal`.
    pub adds_paragraph: bool,
}

/// One `insert_break` step's promise, pinned to the paragraph it edited
/// (the first half of a section break), which later steps may move.
#[derive(Debug, Clone)]
pub(super) struct Expectation {
    pub part_ordinal: usize,
    shape: Shape,
}

#[derive(Debug, Clone)]
enum Shape {
    /// The paragraph reads `full_text`, and its recorded run `run_index`
    /// holds the break, inside the author's insertion when tracked.
    Run {
        kind: DocxBreakKind,
        full_text: String,
        run_index: usize,
        page_breaks: usize,
        author: Option<String>,
    },
    /// The paragraph and the next one read the two halves; the first ends a
    /// section that starts as the original did, the next section starts as
    /// requested, and both declare the original page and draw its headers
    /// and footers.
    Section {
        first_text: String,
        second_text: String,
        start: DocxSectionStart,
        original: Box<Drawn>,
    },
}

/// What a section is and draws, compared on both sides of a new break.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Drawn {
    start: DocxSectionStart,
    page: DocxPageSetup,
    title_page: bool,
    /// The part each variant draws, `default`, `first`, `even` in order.
    headers: Vec<Option<String>>,
    footers: Vec<Option<String>>,
}

impl Drawn {
    fn of(section: &sections::DocxSection) -> Self {
        let parts = |refs: &[sections::DocxHeaderFooterRef]| {
            refs.iter()
                .map(|reference| reference.part.clone())
                .collect()
        };
        Self {
            start: section.start,
            page: section.page.clone(),
            title_page: section.title_page,
            headers: parts(&section.headers),
            footers: parts(&section.footers),
        }
    }
}

/// Insert `kind` at the caret `offset` of `paragraph`, the `part_ordinal`th
/// of the main part.
pub(super) fn insert(
    package: &Package,
    descriptor: &DocxDescriptor,
    paragraph: &DocxParagraph,
    part_ordinal: usize,
    offset: usize,
    kind: DocxBreakKind,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Applied, String> {
    if paragraph.part_kind != DocxPartKind::MainDocument {
        return Err(
            "breaks go in the main document's text, not a header, footer, note or \
             comment"
                .into(),
        );
    }
    if paragraph.in_table {
        return Err(
            "the caret is in a table cell; place it in a paragraph outside the table \
             for a break (Word splits the table instead)"
                .into(),
        );
    }
    let xml = package.xml(MAIN_PART)?;
    let span = *wml::paragraph_spans(xml)?
        .get(part_ordinal)
        .ok_or("the paragraph was read but cannot be located in the main part")?;
    if paragraph.parent_paragraph_id.is_some()
        || wml::contains_nested_paragraphs(&xml[span.start..span.end])?
    {
        return Err(
            "breaks are not placed in a text box or in a paragraph holding one; \
             place the caret in body text"
                .into(),
        );
    }
    match kind.section_start() {
        None => insert_run(xml, span, paragraph, part_ordinal, offset, kind, tracked),
        Some(_) if tracked.is_some() => Err(
            "a section break is not recorded as a tracked change; insert it with Track \
             Changes off"
                .into(),
        ),
        Some((start, value)) => insert_section(
            package,
            descriptor,
            xml,
            span,
            paragraph,
            part_ordinal,
            offset,
            start,
            value,
        ),
    }
}

fn insert_run(
    xml: &str,
    span: wml::Span,
    paragraph: &DocxParagraph,
    part_ordinal: usize,
    offset: usize,
    kind: DocxBreakKind,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Applied, String> {
    let author = tracked.as_ref().map(|(actor, _)| actor.author.to_string());
    let (value, holds) = kind.run_break();
    let rewritten = wml::insert_run_at(&xml[span.start..span.end], offset, tracked, |face| {
        format!(
            r#"<w:r>{}<w:br w:type="{value}"/></w:r>"#,
            face.unwrap_or_default()
        )
    })?;
    // Read the landing place back rather than predicting it: the first run
    // with text at the caret is the one just placed there.
    let mut before = 0;
    let mut run_index = None;
    for run in wml::run_spans(&rewritten)?
        .iter()
        .filter(|run| run.recorded)
    {
        if before == offset && !run.text.is_empty() {
            if run.text == "\n" && run.holds.contains(&holds) {
                run_index = run.index;
            }
            break;
        }
        before += run.text.chars().count();
    }
    let run_index = run_index.ok_or("the break did not land at the caret; nothing was applied")?;
    let original: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    let head: String = original.chars().take(offset).collect();
    let tail: String = original.chars().skip(offset).collect();
    Ok(Applied {
        xml: format!("{}{rewritten}{}", &xml[..span.start], &xml[span.end..]),
        expectation: Expectation {
            part_ordinal,
            shape: Shape::Run {
                kind,
                full_text: format!("{head}\n{tail}"),
                run_index,
                page_breaks: paragraph.explicit_page_breaks
                    + usize::from(kind == DocxBreakKind::Page),
                author,
            },
        },
        adds_paragraph: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn insert_section(
    package: &Package,
    descriptor: &DocxDescriptor,
    xml: &str,
    span: wml::Span,
    paragraph: &DocxParagraph,
    part_ordinal: usize,
    offset: usize,
    start: DocxSectionStart,
    value: &str,
) -> Result<Applied, String> {
    let read = sections::read_sections(package, descriptor)?;
    let index = read
        .iter()
        .position(|section| {
            section
                .first_paragraph_ordinal
                .is_some_and(|first| first <= paragraph.ordinal)
                && section
                    .last_paragraph_ordinal
                    .is_some_and(|last| paragraph.ordinal <= last)
        })
        .ok_or("the paragraph is in no section")?;
    let governing = *parts::section_spans(xml)?.get(index).ok_or(
        "the paragraph's section declares no section properties (no w:sectPr ends it) to \
         copy into a new section; edit it in Word",
    )?;
    let properties = &xml[governing.start..governing.end];
    // The new section, ending at the first half: everything the section
    // declared, its references included, but not its revision history.
    let copy = without_children(properties, &["sectPrChange"])?;
    // The section after the break inherits the references from the copy.
    let following = parts::section_with(
        &without_children(properties, &["headerReference", "footerReference"])?,
        "type",
        &format!(r#"<w:type w:val="{value}"/>"#),
        true,
    )?;
    let (mut updated, mut own) = (xml.to_string(), xml[span.start..span.end].to_string());
    if span.start <= governing.start && governing.end <= span.end {
        // The paragraph ends its section: the second half keeps the mark.
        own.replace_range(
            governing.start - span.start..governing.end - span.start,
            &following,
        );
    } else if span.end <= governing.start {
        // After the paragraph, so the paragraph's span stays where it is.
        updated.replace_range(governing.start..governing.end, &following);
    } else {
        return Err("the section's properties overlap the paragraph; edit it in Word".into());
    }
    let split = wml::split_paragraph(&own, offset, None, None)?;
    let first = with_section_properties(&split.first, &copy)?;
    updated.replace_range(span.start..span.end, &format!("{first}{}", split.second));
    Ok(Applied {
        xml: updated,
        expectation: Expectation {
            part_ordinal,
            shape: Shape::Section {
                first_text: split.first_text,
                second_text: split.second_text,
                start,
                original: Box::new(Drawn::of(&read[index])),
            },
        },
        adds_paragraph: true,
    })
}

/// `section` without its direct children named in `names`.
fn without_children(section: &str, names: &[&str]) -> Result<String, String> {
    if section.ends_with("/>") {
        return Ok(section.to_string());
    }
    let kept: String = wml::child_spans(section)?
        .iter()
        .filter(|child| !names.contains(&child.name.as_str()))
        .map(|child| &section[child.span.start..child.span.end])
        .collect();
    Ok(format!(
        "{}{kept}{}",
        &section[..wml::open_tag_end(section)],
        &section[wml::close_tag_start(section)..]
    ))
}

/// `paragraph` with `section` as the last child of its properties, where
/// the schema puts `w:sectPr` once a split has left no `w:pPrChange`.
fn with_section_properties(paragraph: &str, section: &str) -> Result<String, String> {
    let properties = wml::child_spans(paragraph)?
        .into_iter()
        .find(|child| child.name == "pPr");
    Ok(match properties {
        None => {
            let at = wml::open_tag_end(paragraph);
            format!(
                "{}<w:pPr>{section}</w:pPr>{}",
                &paragraph[..at],
                &paragraph[at..]
            )
        }
        Some(child) => {
            let own = &paragraph[child.span.start..child.span.end];
            let rebuilt = if own.ends_with("/>") {
                format!("<w:pPr>{section}</w:pPr>")
            } else {
                let at = wml::close_tag_start(own);
                format!("{}{section}{}", &own[..at], &own[at..])
            };
            format!(
                "{}{rebuilt}{}",
                &paragraph[..child.span.start],
                &paragraph[child.span.end..]
            )
        }
    })
}

pub(super) fn check(
    expectation: &Expectation,
    reopened: &DocxDescriptor,
    package: &Result<Package, String>,
) -> (bool, Option<DocxAnchor>, String) {
    let main = || {
        reopened
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
    };
    let Some(paragraph) = main().nth(expectation.part_ordinal) else {
        return (false, None, "paragraph is missing after save".into());
    };
    let anchor = Some(paragraph.anchor.clone());
    let text = |paragraph: &DocxParagraph| -> String {
        paragraph.runs.iter().map(|run| run.text.as_str()).collect()
    };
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
    match &expectation.shape {
        Shape::Run {
            kind,
            full_text,
            run_index,
            page_breaks,
            author,
        } => {
            let read = text(paragraph);
            let (value, _) = kind.run_break();
            let held = run_break(package, expectation.part_ordinal, *run_index, value);
            let placed = held.as_ref().is_ok_and(|inserted_by| inserted_by == author);
            (
                read == *full_text && paragraph.explicit_page_breaks == *page_breaks && placed,
                anchor,
                format!(
                    "runs read {read:?} with {} page break(s); run {run_index} holds {held:?} \
                     (a {value} break, and the author of the insertion around it)",
                    paragraph.explicit_page_breaks
                ),
            )
        }
        Shape::Section {
            first_text,
            second_text,
            start,
            original,
        } => {
            let second = main().nth(expectation.part_ordinal + 1);
            let texts = (text(paragraph), second.map(text));
            let halves = texts.0 == *first_text && texts.1.as_deref() == Some(second_text);
            let read = match sections::read_sections(package, reopened) {
                Ok(read) => read,
                Err(error) => return (false, anchor, format!("sections unreadable: {error}")),
            };
            let at = read
                .iter()
                .position(|section| section.last_paragraph_ordinal == Some(paragraph.ordinal));
            // The section the first half ends and the one the second
            // half begins.
            let sides = at.and_then(|at| Some((&read[at], read.get(at + 1)?)));
            let begins = sides.is_some_and(|(_, next)| {
                second.map(|second| second.ordinal) == next.first_paragraph_ordinal
            });
            let drawn = sides.map(|(first, next)| (Drawn::of(first), Drawn::of(next)));
            let following = Drawn {
                start: *start,
                ..(**original).clone()
            };
            let ok = halves
                && begins
                && drawn
                    .as_ref()
                    .is_some_and(|(first, next)| **original == *first && following == *next);
            (
                ok,
                anchor,
                format!(
                    "halves read {texts:?}; the section ending at the first half and the one \
                     after read {drawn:?}, expected {original:?} then the same starting \
                     {start:?}"
                ),
            )
        }
    }
}

/// The author of the insertion around recorded run `run_index` of the
/// `part_ordinal`th main paragraph (`None` when it is in none) when that
/// run holds a break of `value`.
fn run_break(
    package: &Package,
    part_ordinal: usize,
    run_index: usize,
    value: &str,
) -> Result<Option<String>, String> {
    let xml = package.xml(MAIN_PART)?;
    let span = *wml::paragraph_spans(xml)?
        .get(part_ordinal)
        .ok_or("paragraph not in the part")?;
    let paragraph = &xml[span.start..span.end];
    let runs = wml::run_spans(paragraph)?;
    let run = runs
        .iter()
        .find(|run| run.recorded && run.index == Some(run_index))
        .ok_or("no such run")?;
    let own = &paragraph[run.span.start..run.span.end];
    let breaks = wml::child_spans(own)?
        .into_iter()
        .filter(|child| child.name == "br")
        .map(|child| wml::attribute_of(&own[child.span.start..], b"type"))
        .collect::<Result<Vec<_>, _>>()?;
    if breaks != [Some(value.to_string())] {
        return Err(format!("the run holds breaks {breaks:?}"));
    }
    match run.parents.last() {
        Some(parent) if parent.name == "ins" => {
            wml::attribute_of(&paragraph[parent.start..], b"author")
                .map(|author| author.or(Some(String::new())))
        }
        _ if run.parents.iter().any(|parent| parent.name == "ins") => {
            Err("the break is nested inside another element's insertion".into())
        }
        _ => Ok(None),
    }
}
