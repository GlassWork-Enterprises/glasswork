//! Tracked pictures: `insert_image` and `replace_image` with Track Changes
//! on, in the shapes Word for Mac wrote for the same edits
//! (`fixtures/docx/native-word/picture-tracked-*.docx`: Word's scripted
//! insertion and deletion of a picture; its Insert Picture and Change
//! Picture commands are unchecked). An inserted
//! picture is a new paragraph whose mark is an insertion and whose drawing
//! run sits in `w:ins`; a changed picture is its old run in `w:del`
//! followed by the new run in `w:ins`, in the same paragraph. Tracked
//! tables are written by `tables`, tracked notes by `insert_note` with
//! `document_parts::with_note`; this module checks a tracked note on
//! reopen.

use super::create_images::{self, DocxImageSpec};
use super::wml::{self, Actor, Span};
use super::{DocxChangeKind, DocxParagraph};

/// A new paragraph holding one inline picture, recorded as inserted by
/// `actor`: its mark and its run.
pub(super) fn image_paragraph(
    image: &DocxImageSpec,
    id: usize,
    relation: &str,
    actor: &Actor<'_>,
    next_id: &mut usize,
) -> String {
    let mark = inserted_mark(actor, next_id);
    let insertion = wml::change_open("ins", actor, take(next_id));
    format!(
        "<w:p><w:pPr>{}<w:rPr>{mark}</w:rPr></w:pPr>{insertion}<w:r>{}</w:r></w:ins></w:p>",
        create_images::IMAGE_PARAGRAPH_SPACING,
        create_images::drawing(image, id, relation)
    )
}

/// A tracked picture swap in `part`: the span of the run of `paragraph`
/// that holds `frame` (both spans of `part`), and what replaces it: that run
/// in `w:del`, then a copy with `frame` written as `replacement` in `w:ins`,
/// both by `actor`, each taking an id past the part's. The run must be a
/// direct child of the paragraph holding nothing but its properties and the
/// one picture, so the deletion removes no text and no other object. The
/// copy keeps the run's formatting but not its `w:rPrChange`: the new
/// picture's formatting is part of the author's insertion, and a copied
/// record would repeat its revision id and credit its author with
/// formatting a picture they never saw.
pub(super) fn replaced_run(
    part: &str,
    paragraph: Span,
    frame: Span,
    replacement: &str,
    actor: &Actor<'_>,
) -> Result<(Span, String), String> {
    let run = wml::child_spans(&part[paragraph.start..paragraph.end])?
        .into_iter()
        .map(|child| wml::Child {
            name: child.name,
            span: Span {
                start: paragraph.start + child.span.start,
                end: paragraph.start + child.span.end,
            },
        })
        .find(|child| child.span.start <= frame.start && frame.end <= child.span.end)
        .filter(|child| child.name == "r")
        .ok_or(
            "a tracked replace_image needs the picture's run directly in its paragraph, not \
             inside a link, a content control or another tracked change; turn off Track \
             Changes to replace it",
        )?
        .span;
    let xml = &part[run.start..run.end];
    let children = wml::child_spans(xml)?;
    let objects: Vec<_> = children
        .iter()
        .filter(|child| !matches!(child.name.as_str(), "rPr" | "lastRenderedPageBreak"))
        .collect();
    if objects.len() != 1 || xml.contains("txbxContent") {
        return Err(
            "a tracked replace_image deletes the picture's whole run, and this run holds text \
             or another object beside the picture; turn off Track Changes to replace it"
                .into(),
        );
    }
    let mut next_id = wml::next_id(&[part])?;
    let deletion = wml::change_open("del", actor, take(&mut next_id));
    let insertion = wml::change_open("ins", actor, take(&mut next_id));
    let (at, end) = (frame.start - run.start, frame.end - run.start);
    let head = match property_change(xml, &children)? {
        Some(change) => format!("{}{}", &xml[..change.start], &xml[change.end..at]),
        None => xml[..at].to_string(),
    };
    Ok((
        run,
        format!(
            "{deletion}{xml}</w:del>{insertion}{head}{replacement}{}</w:ins>",
            &xml[end..]
        ),
    ))
}

/// The span, in `run`, of its `w:rPr/w:rPrChange`, if it has one.
fn property_change(run: &str, children: &[wml::Child]) -> Result<Option<Span>, String> {
    let Some(properties) = children.iter().find(|child| child.name == "rPr") else {
        return Ok(None);
    };
    let at = properties.span.start;
    Ok(wml::child_spans(&run[at..properties.span.end])?
        .into_iter()
        .find(|child| child.name == "rPrChange")
        .map(|child| Span {
            start: at + child.span.start,
            end: at + child.span.end,
        }))
}

/// What a tracked picture step promises its paragraph on reopen.
pub(super) struct Attribution {
    pub author: String,
    /// The new picture's relationship: its `r:embed` sits in an insertion
    /// by `author`. `stage_image` always adds a new one, so it names only
    /// the new picture.
    pub relation: String,
    /// A swap: the old picture's element, verbatim, sits in a deletion by
    /// `author`.
    pub deleted: Option<String>,
    /// A new paragraph: its mark is an insertion by `author`.
    pub mark_inserted: bool,
}

impl Attribution {
    /// A swap's promise: `old` (the replaced element, verbatim) deleted and
    /// the picture `relation` names inserted, both by `author`.
    pub(super) fn swap(author: &str, relation: &str, old: &str) -> Self {
        Self {
            author: author.to_string(),
            relation: relation.to_string(),
            deleted: Some(old.to_string()),
            mark_inserted: false,
        }
    }

    /// Every way the reopened paragraph (`xml`, and its model) breaks the
    /// promise; empty when it keeps it.
    pub(super) fn failures(&self, xml: &str, paragraph: &DocxParagraph) -> Vec<String> {
        let author = Some(self.author.clone());
        let mut failures = Vec::new();
        let embed = format!(r#"r:embed="{}""#, self.relation);
        match change_holding(xml, &embed) {
            Ok(Some((DocxChangeKind::Inserted, by))) if by == author => {}
            found => failures.push(format!(
                "the new picture is not an insertion by {} ({found:?})",
                self.author
            )),
        }
        if let Some(old) = &self.deleted {
            match change_holding(xml, old) {
                Ok(Some((DocxChangeKind::Deleted, by))) if by == author => {}
                found => failures.push(format!(
                    "the old picture is not a deletion by {} ({found:?})",
                    self.author
                )),
            }
        }
        let mark = paragraph.mark_change.as_ref();
        if self.mark_inserted
            && !mark.is_some_and(|change| {
                change.kind == DocxChangeKind::Inserted && change.author == author
            })
        {
            failures.push(format!(
                "the paragraph mark is not an insertion by {}",
                self.author
            ));
        }
        failures
    }

    /// How the receipt names the attribution it verified.
    pub(super) fn detail(&self) -> String {
        if self.deleted.is_some() {
            format!(
                "old picture deleted and new one inserted by {}",
                self.author
            )
        } else {
            format!("paragraph and picture inserted by {}", self.author)
        }
    }
}

/// The tracked change (kind and author) of the direct `w:ins`/`w:del`
/// child of `paragraph` whose content holds `needle`, for receipt checks.
fn change_holding(
    paragraph: &str,
    needle: &str,
) -> Result<Option<(DocxChangeKind, Option<String>)>, String> {
    for child in wml::child_spans(paragraph)? {
        let kind = match child.name.as_str() {
            "ins" => DocxChangeKind::Inserted,
            "del" => DocxChangeKind::Deleted,
            _ => continue,
        };
        let xml = &paragraph[child.span.start..child.span.end];
        if xml.contains(needle) {
            return Ok(Some((kind, wml::attribute_of(xml, b"author")?)));
        }
    }
    Ok(None)
}

/// Every way a tracked note breaks the shape Word for Mac writes
/// (`fixtures/docx/native-word/footnote-tracked-insert.docx`) on reopen:
/// the reference at byte `reference` of `paragraph` must sit in an
/// insertion by `author`, and so must every run of `note` (its
/// `w:footnote`/`w:endnote` element). The note's paragraph marks stay
/// untracked, as Word writes them.
pub(super) fn note_failures(
    paragraph: &str,
    reference: usize,
    note: &str,
    author: &str,
) -> Result<Vec<String>, String> {
    let mut failures = Vec::new();
    let referenced = wml::run_spans(paragraph)?
        .iter()
        .find(|run| run.span.start <= reference && reference < run.span.end)
        .is_some_and(|run| inserted_by(paragraph, run, author));
    if !referenced {
        failures.push(format!(
            "the note's reference is not an insertion by {author}"
        ));
    }
    for span in wml::paragraph_spans(note)? {
        let xml = &note[span.start..span.end];
        let runs = wml::run_spans(xml)?;
        if runs.is_empty() || !runs.iter().all(|run| inserted_by(xml, run, author)) {
            failures.push(format!("the note's text is not an insertion by {author}"));
            break;
        }
    }
    Ok(failures)
}

/// Whether the tracked change nearest around `run` is an insertion by
/// `author`.
fn inserted_by(paragraph: &str, run: &wml::RunSpan, author: &str) -> bool {
    run.parents
        .iter()
        .rev()
        .find(|parent| matches!(parent.name.as_str(), "ins" | "del" | "moveFrom" | "moveTo"))
        .is_some_and(|parent| {
            parent.name == "ins"
                && wml::attribute_of(&paragraph[parent.start..], b"author")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(author)
        })
}

/// A paragraph mark's own insertion, `<w:ins …/>`, for its `w:rPr`.
fn inserted_mark(actor: &Actor<'_>, next_id: &mut usize) -> String {
    wml::change_open("ins", actor, take(next_id)).replace('>', "/>")
}

fn take(next_id: &mut usize) -> usize {
    let id = *next_id;
    *next_id += 1;
    id
}

#[cfg(test)]
#[path = "tracked_objects_tests.rs"]
mod tests;
