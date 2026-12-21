//! Pasting formatted text at a caret: `insert_formatted_text`.
//!
//! One operation, because a transaction cannot address one paragraph twice
//! and a generated paragraph id changes with its text: typing the text and
//! formatting its pieces in later steps could not be verified. The runs are
//! placed by `insert_text`'s caret rules, consecutively, each in the face of
//! the character to the left of the caret (the text it continues) with its
//! own `format` written over that face as direct formatting; a property the
//! format leaves out keeps the face's value. That is Word's Merge Formatting
//! paste for the properties the format names. Tracked, one `w:ins` holds
//! every run, which is how a tracked `insert_text` is written: new text
//! carries its formatting, and no formatting change is recorded for it.

use serde::{Deserialize, Serialize};

use super::wml::{self, Actor, DocxRunFormat};
use super::{DocxAnchor, DocxChangeKind, DocxDescriptor, DocxParagraph};

#[cfg(test)]
#[path = "formatted_text_tests.rs"]
mod tests;

/// The most runs one step may paste.
pub(super) const MAX_RUNS: usize = 200;
/// The most text one step may paste, in Unicode scalars across its runs.
pub(super) const MAX_CHARS: usize = 20_000;

/// One pasted run: its text (tabs and line breaks allowed, no other control
/// character) and the formatting written over the face at the caret.
/// `format` absent or `{}` takes the face as it is.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxTextRun {
    pub text: String,
    #[serde(default)]
    pub format: DocxRunFormat,
}

/// What a step wrote: the paragraph, and what the reopened file must show.
pub(super) struct Applied {
    pub xml: String,
    pub expectation: Expectation,
}

/// One `insert_formatted_text` step's promise, pinned to the paragraph it
/// edited, which later steps may move.
#[derive(Debug, Clone)]
pub(super) struct Expectation {
    pub part: String,
    pub part_ordinal: usize,
    /// The recorded run holding the first pasted run.
    run_index: usize,
    runs: Vec<DocxTextRun>,
    full_text: String,
    /// Tracked: the author of the insertion holding every pasted run.
    author: Option<String>,
}

/// Refuse runs the step would not write as asked, before anything is.
fn validate(runs: &[DocxTextRun]) -> Result<(), String> {
    if runs.is_empty() || runs.len() > MAX_RUNS {
        return Err(format!(
            "insert_formatted_text takes 1 to {MAX_RUNS} runs; got {}",
            runs.len()
        ));
    }
    let mut total = 0;
    for (index, run) in runs.iter().enumerate() {
        if run.text.is_empty() {
            return Err(format!(
                "run {} has no text; leave it out or merge it with its neighbour",
                index + 1
            ));
        }
        if run
            .text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
        {
            return Err(format!(
                "run {} holds a control character; text may hold tabs and line breaks only",
                index + 1
            ));
        }
        run.format
            .validate()
            .map_err(|error| format!("run {}: {error}", index + 1))?;
        total += run.text.chars().count();
    }
    if total > MAX_CHARS {
        return Err(format!(
            "insert_formatted_text pastes at most {MAX_CHARS} characters in one step; got \
             {total}"
        ));
    }
    Ok(())
}

/// Paste `runs` at the caret `offset` of `paragraph`, whose XML is
/// `paragraph_xml`, the `part_ordinal`th paragraph of `part`.
/// `after_objects` is `insert_text`'s.
#[allow(clippy::too_many_arguments)]
pub(super) fn insert(
    paragraph_xml: &str,
    paragraph: &DocxParagraph,
    part: &str,
    part_ordinal: usize,
    offset: usize,
    runs: &[DocxTextRun],
    after_objects: Option<usize>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<Applied, String> {
    validate(runs)?;
    let author = tracked.as_ref().map(|(actor, _)| actor.author.to_string());
    let texts: Vec<&str> = runs.iter().map(|run| run.text.as_str()).collect();
    let mut failure = None;
    let inserted = wml::insert_runs_at(
        paragraph_xml,
        offset,
        &texts,
        after_objects,
        tracked,
        |face| {
            runs.iter()
                .map(|run| {
                    let plain = wml::run_xml(&run.text, face, "t");
                    if run.format.is_empty() {
                        return plain;
                    }
                    wml::with_run_format(&plain, &run.format).unwrap_or_else(|error| {
                        failure.get_or_insert(error);
                        String::new()
                    })
                })
                .collect()
        },
    );
    if let Some(error) = failure {
        return Err(error);
    }
    let inserted = inserted?;
    let original: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    let head: String = original.chars().take(offset).collect();
    let tail: String = original.chars().skip(offset).collect();
    Ok(Applied {
        xml: inserted.xml,
        expectation: Expectation {
            part: part.to_string(),
            part_ordinal,
            run_index: inserted.run_index,
            full_text: format!("{head}{}{tail}", texts.concat()),
            runs: runs.to_vec(),
            author,
        },
    })
}

/// The reopened paragraph reads the pasted text at the caret, and each
/// pasted run is a run of its own there with its text and its format;
/// tracked, each is an insertion by the step's author, and untracked, none
/// is a change.
pub(super) fn check(
    expectation: &Expectation,
    reopened: &DocxDescriptor,
) -> (bool, Option<DocxAnchor>, String) {
    let Some(paragraph) = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == expectation.part)
        .nth(expectation.part_ordinal)
    else {
        return (false, None, "paragraph is missing after save".into());
    };
    let read: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    let count = expectation.runs.len();
    let placed = paragraph
        .runs
        .iter()
        .skip(expectation.run_index)
        .take(count);
    let matched = placed
        .zip(&expectation.runs)
        .filter(|(run, pasted)| {
            run.text == pasted.text
                && pasted.format.carried_by(std::slice::from_ref(*run))
                && match &expectation.author {
                    Some(author) => run.change.as_ref().is_some_and(|change| {
                        change.kind == DocxChangeKind::Inserted
                            && change.author.as_deref() == Some(author.as_str())
                    }),
                    None => run.change.is_none(),
                }
        })
        .count();
    (
        read == expectation.full_text && matched == count,
        Some(DocxAnchor {
            run_start: Some(expectation.run_index),
            run_end: Some(expectation.run_index + count),
            ..paragraph.anchor.clone()
        }),
        format!(
            "runs read {read:?}; {matched} of the {count} pasted runs from run {} read their \
             text with their format{}",
            expectation.run_index,
            match &expectation.author {
                Some(author) => format!(", each inserted by {author}"),
                None => ", none of them a change".to_string(),
            }
        ),
    )
}
