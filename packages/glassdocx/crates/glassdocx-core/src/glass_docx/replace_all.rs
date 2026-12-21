//! Find and replace across the main document: `replace_all_text`.
//!
//! One operation, so a Replace All is one verified step however many
//! paragraphs it touches (a transaction cannot address one paragraph twice).
//! Matches are found in each paragraph's run text, the Unicode-scalar axis
//! `replace_text_range` uses, and each one is written by the same range
//! primitive, right to left, so earlier offsets hold. A match the range
//! rules refuse (field content, a hyperlink boundary, a tracked change, a
//! picture, a note or comment reference inside a link or tracked change) is
//! skipped and named in a warning, never forced. A note or comment
//! reference between a match's runs moves after the replacement (before it
//! when tracked), as the primitive moves it, and that is a warning too.
//! Headers, footers, notes and comments are not searched. The replacement
//! is written as given: Word's Replace All with Match case off gives "Cat"
//! -> "Dog" and "CAT" -> "DOG" for a replacement typed "dog" (Word for Mac
//! 16.113, 2026-09-29); this writes "dog" in both.
//!
//! Text a reader does not show is not searched: a tracked deletion, a
//! tracked move's old place (`w:moveFrom`) and a field's instruction
//! (`w:instrText`, which the read model counts as run text). A match that
//! runs across one is skipped. Non-breaking hyphens, soft hyphens and
//! positional tabs occupy their visible character positions. Both copies
//! of a text box Word saved twice take the
//! same replacements, or neither does.

use serde::{Deserialize, Serialize};

use super::alternate_content;
use super::wml::{self, Actor, Span};
use super::{DocxAnchor, DocxChange, DocxChangeKind, DocxDescriptor, DocxParagraph};

#[cfg(test)]
#[path = "replace_all_tests.rs"]
mod tests;

const MAIN_PART: &str = "word/document.xml";
/// The most Unicode scalars `find` and `replace` may each hold.
const MAX_TEXT_CHARS: usize = 512;
/// Matches a step may replace when the caller names no cap.
const DEFAULT_MAX_REPLACEMENTS: usize = 1_000;
/// The largest cap a caller may name.
const MAX_REPLACEMENTS: usize = 10_000;
/// Skipped matches, and replacements that moved a reference, each named in
/// a warning up to this many; the rest of each are counted in one more.
const LISTED_NOTES: usize = 20;

/// What a `replace_all_text` step did, counted in matches.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxReplacements {
    pub replaced: usize,
    /// Matches found but left as they were: the first 20 are named in the
    /// step's warnings, the rest counted in one more.
    pub skipped: usize,
}

/// The operation's fields, borrowed.
pub(super) struct Request<'a> {
    pub find: &'a str,
    pub replace: &'a str,
    pub match_case: bool,
    pub whole_word: bool,
    pub scope: Option<&'a DocxAnchor>,
    pub max_replacements: Option<usize>,
}

pub(super) struct Applied {
    pub xml: String,
    pub warnings: Vec<String>,
    pub expectation: ReplaceAllExpectation,
}

/// What the reopened document must show: each touched paragraph's run text,
/// and each replacement where it now sits.
pub(super) struct ReplaceAllExpectation {
    paragraphs: Vec<ExpectedParagraph>,
    /// Tracked: the author the deletions and insertions are by.
    author: Option<String>,
    /// Paragraphs replaced in, a text box's legacy copy not counted.
    touched: usize,
    pub counts: DocxReplacements,
}

struct ExpectedParagraph {
    part_ordinal: usize,
    full_text: String,
    /// `(start, deleted, inserted)` in the edited run text, in scalars.
    hits: Vec<(usize, usize, usize)>,
    /// The primary copy of a twice-saved text box: its twin must match.
    mirrored: bool,
}

impl ReplaceAllExpectation {
    pub fn part_ordinals(&self) -> impl Iterator<Item = usize> + '_ {
        self.paragraphs
            .iter()
            .map(|paragraph| paragraph.part_ordinal)
    }
}

/// A match in one paragraph's run text: `[start, end)` and the text there.
struct Match {
    start: usize,
    end: usize,
    text: String,
}

/// A paragraph with matches, and its legacy twin when it has one.
struct Unit {
    members: Vec<Member>,
    matches: Vec<Match>,
}

struct Member {
    part_ordinal: usize,
    /// Index into the spans kept current as the part is edited.
    slot: usize,
    mirrored: bool,
}

fn validate(request: &Request<'_>) -> Result<usize, String> {
    let find = request.find.chars().count();
    if find == 0 || find > MAX_TEXT_CHARS {
        return Err(format!(
            "replace_all_text needs find text of 1 to {MAX_TEXT_CHARS} characters"
        ));
    }
    if request.replace.chars().count() > MAX_TEXT_CHARS {
        return Err(format!(
            "replace_all_text takes replace text of at most {MAX_TEXT_CHARS} characters"
        ));
    }
    if request
        .find
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
    {
        return Err(
            "find text may hold tabs and line breaks but no other control characters".into(),
        );
    }
    if request.replace.contains('\n') {
        return Err(
            "replace text cannot hold a line break; replace_all_text writes text within a \
             paragraph"
                .into(),
        );
    }
    if request.replace.chars().any(|c| c.is_control() && c != '\t') {
        return Err("replace text may hold tabs but no other control characters".into());
    }
    match request.max_replacements.unwrap_or(DEFAULT_MAX_REPLACEMENTS) {
        max @ 1..=MAX_REPLACEMENTS => Ok(max),
        other => Err(format!(
            "max_replacements must be 1 to {MAX_REPLACEMENTS}, not {other}"
        )),
    }
}

/// One character as a case-insensitive match compares it: its lowercase
/// when that is one character, so offsets stay one to one.
fn fold(c: char, match_case: bool) -> char {
    if match_case {
        return c;
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// The matches in one paragraph, left to right and not overlapping, and
/// the ones that run across hidden text, which cannot be replaced.
fn find_matches(
    paragraph: &str,
    request: &Request<'_>,
) -> Result<(Vec<Match>, Vec<Match>), String> {
    // (character, offset in the run text) for the text a reader shows.
    let mut visible: Vec<(char, usize)> = Vec::new();
    let mut offset = 0;
    for run in wml::run_spans(paragraph)?.iter().filter(|run| run.recorded) {
        // An instruction only sits inside a complex field.
        let hidden = run
            .parents
            .iter()
            .any(|parent| matches!(parent.name.as_str(), "del" | "moveFrom"))
            || (run.field_depth > 0
                && wml::child_spans(&paragraph[run.span.start..run.span.end])?
                    .iter()
                    .any(|child| child.name == "instrText"));
        for c in run.text.chars() {
            if !hidden {
                visible.push((c, offset));
            }
            offset += 1;
        }
    }
    let needle: Vec<char> = request
        .find
        .chars()
        .map(|c| fold(c, request.match_case))
        .collect();
    let folded: Vec<char> = visible
        .iter()
        .map(|(c, _)| fold(*c, request.match_case))
        .collect();
    let (mut found, mut across) = (Vec::new(), Vec::new());
    let mut at = 0;
    while at + needle.len() <= folded.len() {
        let end = at + needle.len();
        let bounded = !request.whole_word
            || (at
                .checked_sub(1)
                .is_none_or(|before| !is_word(visible[before].0))
                && visible.get(end).is_none_or(|(after, _)| !is_word(*after)));
        if folded[at..end] != needle[..] || !bounded {
            at += 1;
            continue;
        }
        let (first, last) = (visible[at].1, visible[end - 1].1);
        let found_match = Match {
            start: first,
            end: last + 1,
            text: visible[at..end].iter().map(|(c, _)| *c).collect(),
        };
        if last - first + 1 == needle.len() {
            found.push(found_match);
        } else {
            across.push(found_match);
        }
        at = end;
    }
    Ok((found, across))
}

/// Replace every match in the main document part `xml` (or in the scope
/// paragraph), returning the new part. Refuses — writing nothing — when the
/// matches outnumber the cap, or none could be replaced.
pub(super) fn apply(
    xml: &str,
    descriptor: &DocxDescriptor,
    request: &Request<'_>,
    tracked: Option<(&Actor<'_>, usize)>,
) -> Result<Applied, String> {
    let max = validate(request)?;
    let main: Vec<&DocxParagraph> = descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
        .collect();
    let scoped = match request.scope {
        None => None,
        Some(anchor) => Some(scope_ordinal(descriptor, &main, anchor)?),
    };
    let spans = wml::paragraph_spans(xml)?;
    if spans.len() != main.len() {
        return Err("the main document's paragraphs could not be located in its XML".into());
    }

    let mut units = Vec::new();
    // The span of every paragraph a unit edits, kept current as edits land.
    let mut positions: Vec<Span> = Vec::new();
    // (paragraph ordinal, offset, warning), sorted into reading order: the
    // matches left alone, and the replacements that moved a reference.
    let (mut skipped, mut moves): (Vec<Note>, Vec<Note>) = (Vec::new(), Vec::new());
    let mut found = 0;
    for (part_ordinal, paragraph) in main.iter().enumerate() {
        if scoped.is_some_and(|scope| scope != part_ordinal) || paragraph.is_alternate_fallback() {
            continue;
        }
        let span = spans[part_ordinal];
        let original = &xml[span.start..span.end];
        let (matches, across) = find_matches(original, request)?;
        found += matches.len() + across.len();
        for hit in across {
            skipped.push(note(
                paragraph,
                &hit,
                "skipped",
                "it runs across a tracked deletion or a field code",
            ));
        }
        if matches.is_empty() {
            continue;
        }
        let mut ordinals = vec![part_ordinal];
        if paragraph.alternate.is_some() {
            match twin(descriptor, &main, &spans, xml, part_ordinal) {
                Ok(twin) => ordinals.push(twin),
                Err(reason) => {
                    for hit in &matches {
                        skipped.push(note(paragraph, hit, "skipped", &reason));
                    }
                    continue;
                }
            }
        }
        let members = ordinals
            .into_iter()
            .enumerate()
            .map(|(position, part_ordinal)| {
                positions.push(spans[part_ordinal]);
                Member {
                    part_ordinal,
                    slot: positions.len() - 1,
                    mirrored: position == 0 && paragraph.alternate.is_some(),
                }
            })
            .collect();
        units.push(Unit { members, matches });
    }
    if found > max {
        return Err(format!(
            "replace_all_text found {found} matches of {:?}, more than max_replacements {max}; \
             narrow it with scope, match_case or whole_word, or raise max_replacements (at \
             most {MAX_REPLACEMENTS})",
            request.find
        ));
    }
    if found == 0 {
        return Err(format!(
            "replace_all_text found no match of {:?} in the main document{}",
            request.find,
            if scoped.is_some() {
                "'s scope paragraph"
            } else {
                ""
            }
        ));
    }

    // Edit the part last to first, so an edit never moves a span still to
    // be edited; a nested text box goes before the paragraph holding it.
    units.sort_by_key(|unit| {
        std::cmp::Reverse(
            unit.members
                .iter()
                .map(|member| positions[member.slot].start)
                .max(),
        )
    });
    let author = tracked.map(|(actor, _)| actor.author.to_string());
    let (actor, mut next_id) = match tracked {
        Some((actor, next_id)) => (Some(actor), next_id),
        None => (None, 0),
    };
    let mut out = xml.to_string();
    let mut expected = Vec::new();
    let (mut replaced, mut touched) = (0, 0);
    for unit in &units {
        let mut current: Vec<String> = unit
            .members
            .iter()
            .map(|member| {
                let span = positions[member.slot];
                out[span.start..span.end].to_string()
            })
            .collect();
        let paragraph = main[unit.members[0].part_ordinal];
        let mut accepted = Vec::new();
        for hit in unit.matches.iter().rev() {
            let mut trial_id = next_id;
            let attempt: Result<Vec<_>, String> = current
                .iter()
                .map(|paragraph| {
                    wml::set_text_range_text(
                        paragraph,
                        hit.start,
                        hit.end,
                        &hit.text,
                        request.replace,
                        actor.map(|actor| (actor, &mut trial_id)),
                    )
                })
                .collect();
            match attempt {
                Ok(rewrites) => {
                    // A reference the rewrite moved; a text box's copies
                    // move the same one, so it is told once.
                    for warning in &rewrites[0].warnings {
                        moves.push(note(paragraph, hit, "replaced", warning));
                    }
                    current = rewrites.into_iter().map(|rewrite| rewrite.xml).collect();
                    next_id = trial_id;
                    accepted.push(hit);
                }
                Err(reason) => skipped.push(note(paragraph, hit, "skipped", &reason)),
            }
        }
        if accepted.is_empty() {
            continue;
        }
        accepted.reverse();
        replaced += accepted.len();
        touched += 1;
        for (member, rewritten) in unit.members.iter().zip(&current) {
            let span = positions[member.slot];
            out.replace_range(span.start..span.end, rewritten);
            moved(
                &mut positions,
                member.slot,
                rewritten.len() as isize - (span.end - span.start) as isize,
            );
            expected.push(expect_paragraph(
                member,
                main[member.part_ordinal],
                &accepted,
                request.replace,
                author.is_some(),
            ));
        }
    }
    let skipped_count = skipped.len();
    if replaced == 0 {
        return Err(format!(
            "replace_all_text found {} of {:?} but could replace none: {}",
            count(found, "match", "matches"),
            request.find,
            listed(skipped, "matches were skipped").join("; ")
        ));
    }
    expected.sort_by_key(|paragraph| paragraph.part_ordinal);
    let mut warnings = listed(skipped, "matches were skipped");
    warnings.extend(listed(
        moves,
        "replacements moved a note or comment reference",
    ));
    Ok(Applied {
        xml: out,
        warnings,
        expectation: ReplaceAllExpectation {
            paragraphs: expected,
            author,
            touched,
            counts: DocxReplacements {
                replaced,
                skipped: skipped_count,
            },
        },
    })
}

/// The main-document ordinal of the scope paragraph.
fn scope_ordinal(
    descriptor: &DocxDescriptor,
    main: &[&DocxParagraph],
    anchor: &DocxAnchor,
) -> Result<usize, String> {
    if anchor.run_start.is_some() || anchor.run_end.is_some() {
        return Err(
            "replace_all_text scopes to a whole paragraph; omit run_start and run_end".into(),
        );
    }
    let resolved = super::resolve_anchor_in(descriptor, anchor)?.paragraph;
    if resolved.anchor.part != MAIN_PART {
        return Err(
            "replace_all_text searches the main document body; headers, footers, notes and \
             comments are not searched"
                .into(),
        );
    }
    if resolved.is_alternate_fallback() {
        return Err(alternate_content::legacy_copy_refusal(
            descriptor, &resolved,
        ));
    }
    main.iter()
        .position(|paragraph| paragraph.ordinal == resolved.ordinal)
        .ok_or_else(|| "the scope paragraph is not in the main document".into())
}

/// The legacy copy of a twice-saved text-box paragraph, when a replacement
/// can reach it too: paired, alike, and holding no text box of its own.
fn twin(
    descriptor: &DocxDescriptor,
    main: &[&DocxParagraph],
    spans: &[Span],
    xml: &str,
    own: usize,
) -> Result<usize, String> {
    let paragraph = main[own];
    let twin = paragraph
        .alternate
        .as_ref()
        .and_then(|alternate| alternate.twin_ordinal)
        .and_then(|ordinal| descriptor.paragraphs.get(ordinal))
        .ok_or_else(|| {
            "it is in a text box saved twice whose copies do not pair one to one".to_string()
        })?;
    alternate_content::copies_alike(paragraph, twin).map_err(|property| {
        format!("it is in a text box saved twice whose legacy copy differs (its {property})")
    })?;
    let part_ordinal = main
        .iter()
        .position(|candidate| candidate.ordinal == twin.ordinal)
        .ok_or("the text box's legacy copy is not in the main document")?;
    for span in [spans[own], spans[part_ordinal]] {
        if wml::contains_nested_paragraphs(&xml[span.start..span.end])? {
            return Err("it is in a text box saved twice that holds another text box".into());
        }
    }
    Ok(part_ordinal)
}

/// A warning about one match, keyed by where it sits in reading order.
type Note = (usize, usize, String);

fn note(paragraph: &DocxParagraph, hit: &Match, what: &str, reason: &str) -> Note {
    (
        paragraph.ordinal,
        hit.start,
        format!(
            "paragraph {}: {what} {:?} at {}..{}: {reason}",
            paragraph.ordinal, hit.text, hit.start, hit.end
        ),
    )
}

/// The first `LISTED_NOTES` notes in reading order, then one counting the
/// rest as `"{n} more {rest}"`.
fn listed(mut notes: Vec<Note>, rest: &str) -> Vec<String> {
    notes.sort();
    let total = notes.len();
    let mut warnings: Vec<String> = notes
        .into_iter()
        .take(LISTED_NOTES)
        .map(|(_, _, warning)| warning)
        .collect();
    if total > LISTED_NOTES {
        warnings.push(format!("{} more {rest}", total - LISTED_NOTES));
    }
    warnings
}

/// The span at `slot` changed length by `delta`: spans after it move, and
/// a span holding it (the paragraph around a text box) grows or shrinks.
/// Units are edited last to first, so no span after it is still to be
/// edited except one it holds, which went first.
fn moved(positions: &mut [Span], slot: usize, delta: isize) {
    let edited = positions[slot];
    for (index, span) in positions.iter_mut().enumerate() {
        if index == slot || (span.start <= edited.start && span.end >= edited.end) {
            span.end = span.end.saturating_add_signed(delta);
        } else if span.start >= edited.end {
            span.start = span.start.saturating_add_signed(delta);
            span.end = span.end.saturating_add_signed(delta);
        }
    }
}

/// The run text a paragraph must read after its accepted replacements.
fn expect_paragraph(
    member: &Member,
    paragraph: &DocxParagraph,
    accepted: &[&Match],
    replace: &str,
    tracked: bool,
) -> ExpectedParagraph {
    let text: Vec<char> = paragraph
        .runs
        .iter()
        .flat_map(|run| run.text.chars())
        .collect();
    let inserted = replace.chars().count();
    let mut full_text = String::new();
    let mut hits = Vec::new();
    let mut at = 0;
    for hit in accepted {
        full_text.extend(&text[at..hit.start]);
        let start = full_text.chars().count();
        let deleted = if tracked {
            full_text.push_str(&hit.text);
            hit.end - hit.start
        } else {
            0
        };
        full_text.push_str(replace);
        hits.push((start, deleted, inserted));
        at = hit.end;
    }
    full_text.extend(&text[at..]);
    ExpectedParagraph {
        part_ordinal: member.part_ordinal,
        full_text,
        hits,
        mirrored: member.mirrored,
    }
}

/// Every touched paragraph reads as expected on reopen, each replacement
/// plain (or, tracked, a deletion and an insertion by the author), and each
/// text box's legacy copy alike.
pub(super) fn check(
    expectation: &ReplaceAllExpectation,
    reopened: &DocxDescriptor,
) -> (bool, Option<DocxAnchor>, String) {
    let main: Vec<&DocxParagraph> = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
        .collect();
    let mut failures = Vec::new();
    for entry in &expectation.paragraphs {
        let Some(paragraph) = main.get(entry.part_ordinal) else {
            failures.push(format!("paragraph {} is missing", entry.part_ordinal));
            continue;
        };
        let chars: Vec<(char, Option<&DocxChange>)> = paragraph
            .runs
            .iter()
            .flat_map(|run| run.text.chars().map(|c| (c, run.change.as_ref())))
            .collect();
        let text: String = chars.iter().map(|(c, _)| *c).collect();
        if text != entry.full_text {
            failures.push(format!(
                "paragraph {} reads {text:?}, not {:?}",
                paragraph.ordinal, entry.full_text
            ));
            continue;
        }
        let is = |range: std::ops::Range<usize>, kind: Option<DocxChangeKind>| {
            chars.get(range).is_some_and(|slice| {
                slice.iter().all(|(_, change)| match (&kind, change) {
                    (None, None) => true,
                    (Some(kind), Some(change)) => {
                        change.kind == *kind
                            && change.author.as_deref() == expectation.author.as_deref()
                    }
                    _ => false,
                })
            })
        };
        let attributed = entry.hits.iter().all(|&(start, deleted, inserted)| {
            let inserted_at = start + deleted..start + deleted + inserted;
            match expectation.author {
                Some(_) => {
                    is(start..start + deleted, Some(DocxChangeKind::Deleted))
                        && is(inserted_at, Some(DocxChangeKind::Inserted))
                }
                None => is(inserted_at, None),
            }
        });
        if !attributed {
            failures.push(format!(
                "paragraph {}: a replacement is not {}",
                paragraph.ordinal,
                if expectation.author.is_some() {
                    "a tracked deletion and insertion by the author"
                } else {
                    "plain text"
                }
            ));
        }
        if entry.mirrored {
            if let Some(mismatch) = alternate_content::mirror_mismatch(reopened, &paragraph.anchor)
            {
                failures.push(format!("paragraph {}: {mismatch}", paragraph.ordinal));
            }
        }
    }
    let anchor = expectation
        .paragraphs
        .first()
        .and_then(|entry| main.get(entry.part_ordinal))
        .map(|paragraph| paragraph.anchor.clone());
    let counts = &expectation.counts;
    let summary = format!(
        "replaced {} in {}; skipped {}",
        count(counts.replaced, "match", "matches"),
        count(expectation.touched, "paragraph", "paragraphs"),
        counts.skipped
    );
    if failures.is_empty() {
        (true, anchor, summary)
    } else {
        (false, anchor, format!("{summary}; {}", failures.join("; ")))
    }
}

fn count(number: usize, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}
