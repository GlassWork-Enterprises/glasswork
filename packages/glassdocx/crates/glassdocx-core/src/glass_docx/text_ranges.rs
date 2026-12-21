//! Precise character selections over the retained run model. The host resolves
//! a revision-guarded paragraph identity; these primitives additionally guard
//! the selected text, split safe boundary runs, then reuse the run operations.

use super::{Actor, RunSpan};
use quick_xml::events::Event;
use quick_xml::Reader;

/// The exact run interval after splitting, for comment verification on reopen.
pub(in crate::glass_docx) struct TextRangeComment {
    pub xml: String,
    pub run_start: usize,
    pub run_end: usize,
}

#[derive(Debug)]
pub(in crate::glass_docx) struct TextRangeRewrite {
    pub xml: String,
    pub warnings: Vec<String>,
    pub run_start: usize,
    pub deleted: Vec<String>,
}

struct PreparedRange {
    xml: String,
    run_start: usize,
    run_end: usize,
}

/// Replace a nonempty `[start, end)` selection in Unicode scalar values of
/// `DocxParagraph.runs.iter().map(|run| run.text).collect::<String>()`.
/// Offsets are not UTF-8 bytes, UTF-16 units, graphemes, or rendered DOM offsets.
/// The caller must resolve the paragraph anchor strictly and guard its revision.
pub(in crate::glass_docx) fn set_text_range_text(
    paragraph: &str,
    start: usize,
    end: usize,
    expected_text: &str,
    text: &str,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<TextRangeRewrite, String> {
    let prepared = prepare_range(paragraph, start, end, expected_text)?;
    let deleted = super::tracked_deletions(&prepared.xml, prepared.run_start, prepared.run_end)?;
    // One deletion per deleted run plus one insertion. Check the complete
    // demand before the existing primitive consumes any revision IDs.
    if let Some((_, next_id)) = &tracked {
        let needed = deleted.len() + usize::from(!text.is_empty());
        if (**next_id)
            .checked_add(needed)
            .is_none_or(|next| next > u32::MAX as usize)
        {
            return Err("w:id space exhausted; repair the document in Word".into());
        }
    }
    let rewrite = super::set_run_range_text(
        &prepared.xml,
        prepared.run_start,
        prepared.run_end,
        text,
        tracked,
    )?;
    Ok(TextRangeRewrite {
        xml: rewrite.xml,
        warnings: rewrite.warnings,
        run_start: prepared.run_start,
        deleted,
    })
}

/// Place comment markers around the exact selected characters, not their
/// original whole runs. Unselected text remains outside the new markers.
pub(in crate::glass_docx) fn add_comment_text_range_markup(
    paragraph: &str,
    start: usize,
    end: usize,
    expected_text: &str,
    comment_id: usize,
) -> Result<TextRangeComment, String> {
    if comment_id > u32::MAX as usize {
        return Err("comment id exceeds the supported OOXML id space".into());
    }
    let prepared = prepare_range(paragraph, start, end, expected_text)?;
    Ok(TextRangeComment {
        xml: super::add_comment_range_markup(
            &prepared.xml,
            prepared.run_start,
            prepared.run_end,
            comment_id,
        )?,
        run_start: prepared.run_start,
        run_end: prepared.run_end,
    })
}

/// Where typed text landed, for verification on reopen.
#[derive(Debug)]
pub(in crate::glass_docx) struct TextInsertion {
    pub xml: String,
    /// Recorded-run index of the run that now carries the inserted text.
    pub run_index: usize,
}

/// Insert `text` at the caret `offset`, counted in Unicode scalar values of
/// the paragraph's recorded run text — the same axis as a text range.
///
/// Inside a run the run is split and the new text takes its face, the way
/// typing continues the formatting to its left. At a
/// boundary between containers the text goes between them at paragraph
/// level: typing at the end of a hyperlink or a tracked change does not
/// extend it. Tracked, the text is one `w:ins`; inside the actor's OWN
/// pending insertion it is a plain run, because that container already
/// attributes it.
///
/// `after_objects` places the text among the inline objects at `offset`
/// (note references and pictures, which the text does not count; see
/// [`insert_run_after_objects`]). `None` keeps the rule above, which puts
/// the text after the text to its left, so before any object there.
pub(in crate::glass_docx) fn insert_text_at(
    paragraph: &str,
    offset: usize,
    text: &str,
    after_objects: Option<usize>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<TextInsertion, String> {
    if text.is_empty() {
        return Err("insert_text needs text; to remove text use replace_text_range".into());
    }
    insert_runs_at(paragraph, offset, &[text], after_objects, tracked, |face| {
        super::run_xml(text, face, "t")
    })
}

/// Place consecutive runs at the caret by `insert_text_at`'s rules: the
/// runs whose texts are `texts`, in order, which `make_runs` builds from
/// the face of the text they continue. Tracked, one `w:ins` holds them
/// all. `run_index` is the first of them, read back from the written
/// paragraph rather than predicted.
pub(in crate::glass_docx) fn insert_runs_at(
    paragraph: &str,
    offset: usize,
    texts: &[&str],
    after_objects: Option<usize>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
    make_runs: impl FnOnce(Option<&str>) -> String,
) -> Result<TextInsertion, String> {
    let xml = match after_objects {
        None => insert_run_at(paragraph, offset, tracked, make_runs)?,
        Some(count) => insert_run_after_objects(paragraph, offset, count, tracked, make_runs)?,
    };
    // Read the landing place back rather than predicting it: the runs, and
    // how many objects at the caret they follow.
    let runs = super::run_spans(&xml)?;
    let recorded_from = |at: usize| {
        runs[at..]
            .iter()
            .filter(|run| run.recorded)
            .map(|run| run.text.as_str())
            .take(texts.len())
            .eq(texts.iter().copied())
    };
    let mut before = 0;
    let mut objects = 0;
    let mut run_index = None;
    for (at, run) in runs.iter().enumerate() {
        if run.recorded && before == offset && recorded_from(at) {
            run_index = run.index;
            break;
        }
        if before == offset && run.holds_object() {
            objects += 1;
        }
        if run.recorded {
            before += run.text.chars().count();
        }
    }
    let run_index =
        run_index.ok_or("the inserted text did not land at the caret; nothing was applied")?;
    if after_objects.is_some_and(|count| count != objects) {
        return Err(
            "the inserted text did not land after the requested note marks or pictures; \
             nothing was applied"
                .into(),
        );
    }
    Ok(TextInsertion { xml, run_index })
}

/// Where a new run goes: a byte position, or the run the caret splits; the
/// face it takes; and whether it sits in the actor's own pending insertion.
struct Landing<'a> {
    position: usize,
    face: Option<String>,
    within_own: bool,
    split: Option<(&'a RunSpan, usize)>,
}

/// Every run with the text offset it starts at, recorded or not: an object
/// run is zero-width, so it sits at the offset of the text before it.
fn runs_at_offsets(runs: &[RunSpan]) -> Vec<(&RunSpan, usize)> {
    let mut before = 0;
    runs.iter()
        .map(|run| {
            let start = before;
            if run.recorded {
                before += run.text.chars().count();
            }
            (run, start)
        })
        .collect()
}

/// Place one run at the caret `offset`, after exactly `count` of the inline
/// objects there (0: before the first). Those are the runs holding a note
/// reference or a picture (`RunSpan::holds_object`) that sit at the caret,
/// counted in document order; a caret beside one is ambiguous in text
/// offsets alone, and a reader that draws them knows which side the caret
/// is on. An object inside a link, a tracked change or a content control
/// has the run placed at paragraph level outside that container, and only
/// when nothing else of the container lies between: otherwise the run
/// would join the container, and that is refused. The run takes the face
/// of the text to its left, else to its right, else the paragraph mark's.
pub(in crate::glass_docx) fn insert_run_after_objects(
    paragraph: &str,
    offset: usize,
    count: usize,
    tracked: Option<(&Actor<'_>, &mut usize)>,
    make_run: impl FnOnce(Option<&str>) -> String,
) -> Result<String, String> {
    let runs = super::run_spans(paragraph)?;
    let placed = runs_at_offsets(&runs);
    let length: usize = placed
        .last()
        .map(|(run, start)| {
            start
                + if run.recorded {
                    run.text.chars().count()
                } else {
                    0
                }
        })
        .unwrap_or(0);
    if offset > length {
        return Err(format!(
            "insert offset {offset} exceeds the paragraph's {length} Unicode scalar values"
        ));
    }
    let objects: Vec<usize> = placed
        .iter()
        .enumerate()
        .filter(|(_, (run, start))| *start == offset && run.holds_object())
        .map(|(index, _)| index)
        .collect();
    if objects.is_empty() || count > objects.len() {
        return Err(format!(
            "after_objects {count} asks for more note marks or pictures than the {} at offset \
             {offset}",
            objects.len()
        ));
    }
    if tracked
        .as_ref()
        .is_some_and(|(_, next_id)| **next_id >= u32::MAX as usize)
    {
        return Err("w:id space exhausted; repair the document in Word".into());
    }
    let (index, after) = if count == 0 {
        (objects[0], false)
    } else {
        (objects[count - 1], true)
    };
    let object = placed[index].0;
    // Beside an object in a complex field's result the run would join
    // the result, which Word overwrites when it updates the field.
    if object.field_depth > 0 {
        return Err(
            "the note mark or picture at the caret is inside field content; fields are \
             displayed from saved values and cannot be typed into"
                .into(),
        );
    }
    let position = match object.parents.first() {
        None if after => object.span.end,
        None => object.span.start,
        Some(outermost) => {
            // Anything with text or another object inside the same
            // container, on the side the run would pass, keeps it there.
            let inside = |run: &RunSpan| {
                run.parents
                    .iter()
                    .any(|parent| parent.start == outermost.start)
                    && ((run.recorded && !run.text.is_empty()) || run.holds_object())
            };
            let passed = if after {
                placed[index + 1..].iter().any(|(run, _)| inside(run))
            } else {
                placed[..index].iter().any(|(run, _)| inside(run))
            };
            if passed {
                return Err(format!(
                    "the note mark or picture at offset {offset} sits inside {} beside other \
                     content of it; type elsewhere in the paragraph or edit it in Word",
                    super::describe_container(paragraph, outermost)
                ));
            }
            if after {
                super::element_end(paragraph, outermost.start)?
            } else {
                outermost.start
            }
        }
    };
    let face = |run: &RunSpan| {
        run.properties
            .map(|span| &paragraph[span.start..span.end])
            .and_then(super::face_without_history)
    };
    let left = placed.iter().rfind(|(run, start)| {
        let count = run.text.chars().count();
        run.recorded && count > 0 && start + count == offset
    });
    let right = placed
        .iter()
        .find(|(run, start)| run.recorded && !run.text.is_empty() && *start == offset);
    let face = left
        .map(|(run, _)| face(run))
        .or_else(|| right.map(|(run, _)| face(run)))
        .unwrap_or_else(|| super::paragraph_mark_face(paragraph));
    place_run(
        paragraph,
        offset,
        Landing {
            position,
            face,
            within_own: false,
            split: None,
        },
        tracked,
        make_run,
    )
}

/// Place one run at the caret `offset`. `make_run` builds it from the face
/// (`w:rPr`) of the text it continues; the caret rules are those of typing.
pub(in crate::glass_docx) fn insert_run_at(
    paragraph: &str,
    offset: usize,
    tracked: Option<(&Actor<'_>, &mut usize)>,
    make_run: impl FnOnce(Option<&str>) -> String,
) -> Result<String, String> {
    let runs = super::run_spans(paragraph)?;
    let recorded: Vec<(&RunSpan, usize)> = {
        let mut before = 0;
        runs.iter()
            .filter(|run| run.recorded)
            .map(|run| {
                let start = before;
                before += run.text.chars().count();
                (run, start)
            })
            .collect()
    };
    let length: usize = recorded
        .iter()
        .map(|(run, _)| run.text.chars().count())
        .sum();
    if offset > length {
        return Err(format!(
            "insert offset {offset} exceeds the paragraph's {length} Unicode scalar values"
        ));
    }
    if tracked
        .as_ref()
        .is_some_and(|(_, next_id)| **next_id >= u32::MAX as usize)
    {
        return Err("w:id space exhausted; repair the document in Word".into());
    }

    // The run the caret is strictly inside, else the runs on either side.
    let interior = recorded.iter().copied().find(|(run, start)| {
        let count = run.text.chars().count();
        *start < offset && offset < start + count
    });
    let left = recorded.iter().copied().rfind(|(run, start)| {
        let count = run.text.chars().count();
        count > 0 && start + count == offset
    });
    let right = recorded
        .iter()
        .copied()
        .find(|(run, start)| !run.text.is_empty() && *start == offset);

    let own_insertion = |run: &RunSpan| -> bool {
        let Some((actor, _)) = &tracked else {
            return false;
        };
        run.parents.last().is_some_and(|parent| {
            parent.name == "ins"
                && super::open_tag_attribute(&paragraph[parent.start..], b"author")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(actor.author)
        })
    };
    // Whether new text may sit beside `run` inside its containers.
    let refusal = |run: &RunSpan| -> Option<String> {
        if run.field_depth > 0 || run.in_container("fldSimple") {
            return Some(
                "the caret is inside field content; fields are displayed from saved values \
                 and cannot be typed into"
                    .into(),
            );
        }
        let own = own_insertion(run);
        for (depth, parent) in run.parents.iter().enumerate().rev() {
            let where_ = super::describe_container(paragraph, parent);
            match parent.name.as_str() {
                "hyperlink" => {}
                "ins" if own && depth + 1 == run.parents.len() => {}
                "ins" => {
                    return Some(format!(
                        "the caret is inside a tracked insertion ({where_}); accept or reject \
                         the insertion first"
                    ))
                }
                "del" => {
                    return Some(format!(
                        "the caret is inside a tracked deletion ({where_}); accept or reject \
                         the deletion first"
                    ))
                }
                _ => {
                    return Some(format!(
                        "the caret is inside {where_}, which typed text cannot join; edit it \
                         in Word"
                    ))
                }
            }
        }
        None
    };
    let face = |run: &RunSpan| -> Option<String> {
        run.properties
            .map(|span| &paragraph[span.start..span.end])
            .and_then(super::face_without_history)
    };

    let (position, face, within_own, split) = if let Some((run, start)) = interior {
        if let Some(held) = run.holds_unmovable() {
            return Err(format!(
                "the caret is in a run that holds {held}; type beside it or edit it in Word"
            ));
        }
        if let Some(reason) = refusal(run) {
            return Err(reason);
        }
        (
            run.span.start,
            face(run),
            own_insertion(run),
            Some((run, start)),
        )
    } else {
        match (left, right) {
            // Same container on both sides: the caret is inside it.
            (Some((l, _)), Some((r, _))) if l.parents == r.parents => {
                if let Some(held) = l.holds_unmovable_beside() {
                    return Err(format!(
                        "the caret is in a run that holds {held}; type beside it or edit \
                             it in Word"
                    ));
                }
                if let Some(reason) = refusal(l) {
                    return Err(reason);
                }
                (l.span.end, face(l), own_insertion(l), None)
            }
            (Some((l, _)), _) if l.parents.is_empty() => (l.span.end, face(l), false, None),
            (l, Some((r, _))) if r.parents.is_empty() => (
                r.span.start,
                l.and_then(|(l, _)| face(l)).or_else(|| face(r)),
                false,
                None,
            ),
            // Both sides sit in containers: go between them.
            (Some((l, _)), _) => (
                super::element_end(paragraph, l.parents[0].start)?,
                face(l),
                false,
                None,
            ),
            (None, Some((r, _))) => (r.parents[0].start, face(r), false, None),
            // No text at all: the first run the paragraph will hold,
            // in the face of its paragraph mark.
            (None, None) => (
                super::close_tag_start(paragraph),
                super::paragraph_mark_face(paragraph),
                false,
                None,
            ),
        }
    };

    place_run(
        paragraph,
        offset,
        Landing {
            position,
            face,
            within_own,
            split,
        },
        tracked,
        make_run,
    )
}

/// Write the run `make_run` builds at `landing`, wrapped in one `w:ins`
/// when tracked outside the actor's own insertion.
fn place_run(
    paragraph: &str,
    offset: usize,
    landing: Landing<'_>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
    make_run: impl FnOnce(Option<&str>) -> String,
) -> Result<String, String> {
    let Landing {
        position,
        face,
        within_own,
        split,
    } = landing;
    let new_run = make_run(face.as_deref());
    let inserted = match tracked {
        Some((actor, next_id)) if !within_own => {
            let open = super::change_open("ins", actor, *next_id);
            *next_id += 1;
            format!("{open}{new_run}</w:ins>")
        }
        _ => new_run,
    };
    let xml = match split {
        Some((run, run_start)) => {
            let source = &paragraph[run.span.start..run.span.end];
            let local = offset - run_start;
            let count = run.text.chars().count();
            for child in super::child_spans(source)? {
                if !splittable(&child.name) {
                    return Err(format!(
                        "the caret is in a run containing w:{}, which cannot be split safely; \
                         type beside it or edit it in Word",
                        child.name
                    ));
                }
            }
            format!(
                "{}{}{}{}{}",
                &paragraph[..run.span.start],
                run_fragment(source, 0, local)?,
                inserted,
                run_fragment(source, local, count)?,
                &paragraph[run.span.end..]
            )
        }
        None => format!(
            "{}{}{}",
            &paragraph[..position],
            inserted,
            &paragraph[position..]
        ),
    };

    Ok(xml)
}

/// Format exactly the selected characters: boundary runs are split, then
/// every run in the range takes the formatting. Text is never rewritten, so
/// the rewrite guards do not apply — a selection may include a note
/// reference or sit inside a tracked change and still be made bold.
pub(in crate::glass_docx) fn format_text_range(
    paragraph: &str,
    start: usize,
    end: usize,
    expected_text: &str,
    format: &super::formatting::DocxRunFormat,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<(String, usize, usize), String> {
    let prepared = prepare_range_for(paragraph, start, end, expected_text, false)?;
    let xml = super::format_run_range(
        &prepared.xml,
        prepared.run_start,
        prepared.run_end,
        format,
        tracked,
    )?;
    Ok((xml, prepared.run_start, prepared.run_end))
}

/// Wrap exactly the selected characters in a hyperlink to relationship
/// `relation`. `face` restyles the linked runs when the document has no
/// `Hyperlink` character style to point them at.
pub(in crate::glass_docx) fn link_text_range(
    paragraph: &str,
    start: usize,
    end: usize,
    expected_text: &str,
    relation: &str,
    hyperlink_style: bool,
) -> Result<(String, usize, usize), String> {
    let prepared = prepare_range(paragraph, start, end, expected_text)?;
    let spans = super::run_spans(&prepared.xml)?;
    let range: Vec<&RunSpan> = spans
        .iter()
        .filter(|run| run.recorded)
        .skip(prepared.run_start)
        .take(prepared.run_end - prepared.run_start)
        .collect();
    if let Some(parent) = range.iter().find_map(|run| run.parents.last()) {
        return Err(format!(
            "the selection is inside {}; a link can only wrap plain text — remove the \
             existing link or resolve the tracked change first",
            super::describe_container(&prepared.xml, parent)
        ));
    }
    let (first, last) = (range[0].span.start, range[range.len() - 1].span.end);
    let mut linked = prepared.xml[first..last].to_string();
    // Restyle from the end so earlier run spans stay valid.
    for run in range.iter().rev() {
        let (from, to) = (run.span.start - first, run.span.end - first);
        let styled = super::formatting::as_link_run(&linked[from..to], hyperlink_style)?;
        linked.replace_range(from..to, &styled);
    }
    let xml = format!(
        r#"{}<w:hyperlink xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="{relation}" w:history="1">{linked}</w:hyperlink>{}"#,
        &prepared.xml[..first],
        &prepared.xml[last..]
    );
    Ok((xml, prepared.run_start, prepared.run_end))
}

const QUOTED_SCALARS: usize = 80;

/// `text` as a JSON string for a refusal, capped at [`QUOTED_SCALARS`]
/// scalars. A scalar that is neither printable ASCII nor alphanumeric is a
/// `\u` escape (a non-breaking hyphen reads `\u2011`, a soft hyphen
/// `\u00ad`), so a look-alike is visible and the quote pastes into a tool
/// call's JSON arguments as the same text.
pub(in crate::glass_docx) fn quoted_scalars(text: &str) -> String {
    let mut quoted = String::from("\"");
    for scalar in text.chars().take(QUOTED_SCALARS) {
        match scalar {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(scalar);
            }
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            ' '..='~' => quoted.push(scalar),
            _ if scalar.is_alphanumeric() => quoted.push(scalar),
            _ => {
                for unit in scalar.encode_utf16(&mut [0; 2]) {
                    quoted.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    quoted.push('"');
    if text.chars().count() > QUOTED_SCALARS {
        quoted.push('…');
    }
    quoted
}

/// Where `expected_text` occurs in the paragraph's `text`, in the same
/// Unicode scalar offsets a range takes, so a refused range can be retried
/// without another inspect.
fn range_hint(text: &str, expected_text: &str) -> String {
    if expected_text.is_empty() {
        return String::new();
    }
    // Overlapping starts count too: "ana" occurs twice in "Banana", so
    // neither occurrence may be offered as the unique one.
    let starts: Vec<usize> = text
        .char_indices()
        .enumerate()
        .filter(|(_, (byte, _))| text[*byte..].starts_with(expected_text))
        .map(|(scalar, _)| scalar)
        .collect();
    match starts.as_slice() {
        [] => "; it does not occur in this paragraph: inspect again and copy the exact text".into(),
        [start] => format!(
            "; it occurs at [{start}, {}) in this paragraph: use those offsets",
            start + expected_text.chars().count()
        ),
        all => format!(
            "; it occurs {} times: widen expected_text to a unique range",
            all.len()
        ),
    }
}

fn prepare_range(
    paragraph: &str,
    start: usize,
    end: usize,
    expected_text: &str,
) -> Result<PreparedRange, String> {
    prepare_range_for(paragraph, start, end, expected_text, true)
}

/// `rewrite`: the range's text is about to be replaced or wrapped, so every
/// run in it must be one a text rewrite can carry.
fn prepare_range_for(
    paragraph: &str,
    start: usize,
    end: usize,
    expected_text: &str,
    rewrite: bool,
) -> Result<PreparedRange, String> {
    let runs = super::run_spans(paragraph)?;
    let text: String = runs
        .iter()
        .filter(|run| run.recorded)
        .map(|run| run.text.as_str())
        .collect();
    let length = text.chars().count();
    if start >= end {
        return Err(
            "text range must be a nonempty half-open Unicode scalar range [start, end)".into(),
        );
    }
    if end > length {
        return Err(format!(
            "text range end {end} exceeds the paragraph's {length} Unicode scalar values{}",
            range_hint(&text, expected_text)
        ));
    }
    let selected: String = text.chars().skip(start).take(end - start).collect();
    if selected != expected_text {
        return Err(format!(
            "expected_text {} is not the text at [{start}, {end}), which is {}{}",
            quoted_scalars(expected_text),
            quoted_scalars(&selected),
            range_hint(&text, expected_text)
        ));
    }
    let selected_runs = intersecting_runs(&runs, start, end);
    let first = selected_runs
        .first()
        .ok_or("text range does not intersect a recorded run")?
        .0;
    let last = selected_runs
        .last()
        .ok_or("text range does not intersect a recorded run")?
        .0;
    let run_start = first.index.ok_or("selected run has no descriptor index")?;
    let run_end = last.index.ok_or("selected run has no descriptor index")? + 1;

    // Before splitting, apply the established field/media/container rules to
    // every affected run, including unrecorded content between selected runs.
    // This dry result is deliberately discarded: no bytes or IDs are changed.
    let original: String = selected_runs
        .iter()
        .map(|(run, _)| run.text.as_str())
        .collect();
    if rewrite {
        super::set_run_range_text(paragraph, run_start, run_end, &original, None)?;
        for (run, _) in &selected_runs {
            let source = &paragraph[run.span.start..run.span.end];
            for child in super::child_spans(source)? {
                if !splittable(&child.name) {
                    return Err(format!(
                        "a selected run contains w:{}, which cannot be rewritten safely; narrow the range or edit it in Word",
                        child.name
                    ));
                }
            }
        }
    }

    let mut xml = paragraph.to_string();
    for (run, offset) in selected_runs.into_iter().rev() {
        let run_length = run.text.chars().count();
        let local_start = start.saturating_sub(offset).min(run_length);
        let local_end = (end - offset).min(run_length);
        let source = &paragraph[run.span.start..run.span.end];
        // Each OOXML character token occupies one scalar. Half-open ranges
        // therefore place it on exactly one side without special edge rules.
        let (starts_here, ends_here) = (start >= offset, end <= offset + run_length);
        let before = if starts_here {
            run_fragment(source, 0, local_start)?
        } else {
            String::new()
        };
        let after = if ends_here {
            run_fragment(source, local_end, run_length)?
        } else {
            String::new()
        };
        if before.is_empty() && after.is_empty() {
            continue;
        }
        let inside = run_fragment(source, local_start, local_end)?;
        xml.replace_range(
            run.span.start..run.span.end,
            &format!("{before}{inside}{after}"),
        );
    }

    let split_runs = super::run_spans(&xml)?;
    let split_text: String = split_runs
        .iter()
        .filter(|run| run.recorded)
        .map(|run| run.text.as_str())
        .collect();
    if split_text != text {
        return Err(
            "splitting a text range changed the paragraph text; nothing was applied".into(),
        );
    }
    let selected_runs = intersecting_runs(&split_runs, start, end);
    Ok(PreparedRange {
        run_start: selected_runs
            .first()
            .and_then(|(run, _)| run.index)
            .ok_or("split range has no first run")?,
        run_end: selected_runs
            .last()
            .and_then(|(run, _)| run.index)
            .ok_or("split range has no last run")?
            + 1,
        xml,
    })
}

fn intersecting_runs(runs: &[RunSpan], start: usize, end: usize) -> Vec<(&RunSpan, usize)> {
    let mut offset = 0;
    runs.iter()
        .filter(|run| run.recorded)
        .filter_map(|run| {
            let before = offset;
            offset += run.text.chars().count();
            (before < end && offset > start).then_some((run, before))
        })
        .collect()
}

/// Run children whose character offsets can be split without rewriting
/// unaffected token bytes, including explicit hyphens and positional tabs.
pub(super) fn splittable(name: &str) -> bool {
    matches!(name, "rPr" | "t" | "tab" | "br" | "cr") || super::inline_character(name).is_some()
}

/// A fragment retains its original wrappers, properties and complete tokens;
/// only a text token intersected by a boundary is re-escaped.
pub(super) fn run_fragment(source: &str, start: usize, end: usize) -> Result<String, String> {
    let children = super::child_spans(source)?;
    let mut properties = String::new();
    let mut tokens = Vec::new();
    let mut offset = 0usize;
    for child in children {
        let xml = &source[child.span.start..child.span.end];
        if child.name == "rPr" {
            if super::child_spans(xml)?.iter().any(|property| {
                matches!(
                    property.name.as_str(),
                    "rPrChange" | "ins" | "del" | "moveFrom" | "moveTo"
                )
            }) {
                return Err("a boundary run has tracked formatting; accept or reject its formatting change before splitting it".into());
            }
            properties.push_str(xml);
            continue;
        }
        let token_text = match child.name.as_str() {
            "t" => text_token(xml)?,
            "tab" => "\t".to_string(),
            "br" | "cr" => "\n".to_string(),
            name if super::inline_character(name).is_some() => {
                super::inline_character(name).unwrap().to_string()
            }
            _ => return Err(format!("a boundary run contains w:{}, which cannot be split safely; narrow the range or edit it in Word", child.name)),
        };
        let length = token_text.chars().count();
        let token_end = offset + length;
        if offset < end && token_end > start {
            if start <= offset && end >= token_end {
                tokens.push(xml.to_string());
            } else if child.name == "t" {
                let value: String = token_text
                    .chars()
                    .skip(start.saturating_sub(offset))
                    .take(end.min(token_end) - start.max(offset))
                    .collect();
                tokens.push(partial_text_token(xml, &value)?);
            } else {
                return Err("a text range cannot split a tab or line-break token".into());
            }
        }
        offset = token_end;
    }
    if end > offset {
        return Err("boundary run text does not match the retained run model".into());
    }
    if tokens.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "{}{}{}{}",
        &source[..super::open_tag_end(source)],
        properties,
        tokens.concat(),
        &source[super::close_tag_start(source)..]
    ))
}

fn text_token(xml: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut text = String::new();
    let mut depth = 0usize;
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid run text: {error}"))?
        {
            Event::Start(_) => {
                depth += 1;
                if depth > 1 {
                    return Err("nested content inside a text token cannot be split".into());
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => text.push_str(
                &super::super::event_text(&event)
                    .map_err(|error| format!("Invalid run text: {error}"))?,
            ),
            Event::CData(value) => text.push_str(&String::from_utf8_lossy(value.as_ref())),
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(text)
}

fn partial_text_token(xml: &str, text: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(xml);
    let Event::Start(element) = reader
        .read_event()
        .map_err(|error| format!("Invalid text token: {error}"))?
    else {
        return Err("a split text token must have an explicit start and end tag".into());
    };
    let name = String::from_utf8_lossy(element.name().as_ref()).to_string();
    let mut opening = format!("<{name}");
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| format!("Invalid text attribute: {error}"))?;
        if attribute.key.as_ref() == b"xml:space" {
            continue;
        }
        let value = super::super::unescaped_value(&attribute, reader.decoder())
            .map_err(|error| format!("Invalid text attribute: {error}"))?;
        opening.push_str(&format!(
            " {}=\"{}\"",
            String::from_utf8_lossy(attribute.key.as_ref()),
            super::escape_text(&value)
        ));
    }
    Ok(format!(
        "{opening} xml:space=\"preserve\">{}</{name}>",
        super::escape_text(text)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTOR: Actor<'_> = Actor {
        author: "Editor",
        date: Some("2026-09-18T00:00:00Z"),
    };

    fn text(xml: &str) -> String {
        super::super::run_spans(xml)
            .unwrap()
            .iter()
            .filter(|run| run.recorded)
            .map(|run| run.text.as_str())
            .collect()
    }

    /// A note mark in a complex field's result: text typed on either side
    /// of it would join the result, which Word overwrites on update.
    #[test]
    fn typing_beside_an_object_in_field_content_is_refused() {
        let xml = concat!(
            r#"<w:p><w:r><w:t>Claim</w:t></w:r>"#,
            r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>X</w:instrText></w:r>"#,
            r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r>"#,
            r#"<w:r><w:footnoteReference w:id="1"/></w:r>"#,
            r#"<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        );
        for count in [0, 1] {
            let error = insert_text_at(xml, 6, "typed", Some(count), None).unwrap_err();
            assert!(error.contains("inside field content"), "{error}");
        }
    }

    #[test]
    fn replaces_exact_unicode_scalars_and_preserves_outside_runs_and_markers() {
        let before = r#"<w:p w14:paraId="P"><w:pPr><w:keepNext/></w:pPr><w:r><w:t>unchanged</w:t></w:r><w:bookmarkStart w:id="8" w:name="keep"/>"#;
        let after = r#"<w:bookmarkEnd w:id="8"/><w:r><w:t>tail</w:t></w:r></w:p>"#;
        let xml = format!(
            r#"{before}<w:r w:rsidR="a"><w:rPr><w:b/></w:rPr><w:t>Aé🦀éZ</w:t></w:r>{after}"#
        );
        let result = set_text_range_text(&xml, 10, 12, "é🦀", "new", None).unwrap();
        assert_eq!(text(&result.xml), "unchangedAnewéZtail");
        assert!(result.xml.starts_with(before));
        assert!(result.xml.ends_with(after));
        assert!(result
            .xml
            .contains(r#"<w:r><w:rPr><w:b/></w:rPr><w:t>new</w:t></w:r>"#));
        assert_eq!(result.xml.matches(r#"w:rsidR="a""#).count(), 2);
    }

    #[test]
    fn replaces_across_runs_without_moving_interleaved_marker_bytes() {
        let marker =
            r#"<w:bookmarkStart w:id="1" w:name="kept"/><w:proofErr w:type="spellStart"/>"#;
        let xml = format!(
            r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>alpha</w:t></w:r>{marker}<w:r><w:rPr><w:i/></w:rPr><w:t>bravo</w:t></w:r></w:p>"#
        );
        let result = set_text_range_text(&xml, 2, 8, "phabra", "X", None).unwrap();
        assert_eq!(text(&result.xml), "alXvo");
        assert!(result.xml.contains(marker));
        assert!(result
            .xml
            .contains(r#"<w:r><w:rPr><w:b/></w:rPr><w:t>X</w:t></w:r>"#));
        assert!(result
            .xml
            .contains(r#"<w:rPr><w:i/></w:rPr><w:t xml:space="preserve">vo</w:t>"#));
    }

    #[test]
    fn tracked_replace_marks_only_selected_characters_and_keeps_formatting() {
        let xml = r#"<w:p><w:r><w:rPr><w:i/></w:rPr><w:t>before old after</w:t></w:r></w:p>"#;
        let mut id = 9;
        let result =
            set_text_range_text(xml, 7, 10, "old", "new", Some((&ACTOR, &mut id))).unwrap();
        assert_eq!(text(&result.xml), "before oldnew after");
        assert!(result
            .xml
            .contains(r#"<w:delText xml:space="preserve">old</w:delText>"#));
        assert!(!result.xml.contains("<w:delText>before"));
        assert!(result
            .xml
            .contains(r#"<w:rPr><w:i/></w:rPr><w:t>new</w:t>"#));
        assert_eq!(id, 11);

        use crate::glass_docx::revisions::{
            plan, resolve, revision_index, DocxReviewVerb, Selector,
        };
        let index = revision_index(&result.xml).unwrap();
        for (verb, expected) in [
            (DocxReviewVerb::Accept, "before new after"),
            (DocxReviewVerb::Reject, "before old after"),
        ] {
            let review = plan(&index, verb, &Selector::default()).unwrap();
            let resolved = resolve(&result.xml, &review).unwrap();
            assert_eq!(text(&resolved.xml), expected);
        }
    }

    #[test]
    fn comments_exact_split_characters_and_reports_verifiable_run_bounds() {
        let xml = r#"<w:p><w:r><w:t>prefix selected suffix</w:t></w:r></w:p>"#;
        let result = add_comment_text_range_markup(xml, 7, 15, "selected", 5).unwrap();
        assert_eq!(text(&result.xml), "prefix selected suffix");
        assert_eq!((result.run_start, result.run_end), (1, 2));
        assert_eq!(
            super::super::comment_range(&result.xml, "5").unwrap(),
            Some((1, 2))
        );
        assert!(result.xml.contains(r#"<w:commentRangeStart w:id="5"/><w:r><w:t xml:space="preserve">selected</w:t></w:r><w:commentRangeEnd w:id="5"/>"#));
    }

    #[test]
    fn supports_tabs_line_breaks_entities_and_cdata_without_losing_tokens() {
        let xml = r#"<w:p><w:r><w:t>A&amp;B</w:t><w:tab/><w:t><![CDATA[C<D]]></w:t><w:br/><w:t>E</w:t></w:r></w:p>"#;
        let result = set_text_range_text(xml, 1, 6, "&B\tC<", "new\tline\n", None).unwrap();
        assert_eq!(text(&result.xml), "Anew\tline\nD\nE");
        let comment = add_comment_text_range_markup(xml, 3, 8, "\tC<D\n", 1).unwrap();
        assert_eq!(text(&comment.xml), "A&B\tC<D\nE");
        assert!(comment.xml.contains("<w:tab/>"));
        assert!(comment.xml.contains("<![CDATA[C<D]]>"));
    }

    #[test]
    fn hyperlink_edits_stay_inside_the_same_relationship() {
        let xml = r#"<w:p><w:r><w:t>See </w:t></w:r><w:hyperlink r:id="rId7"><w:r><w:t>example</w:t></w:r></w:hyperlink></w:p>"#;
        let result = set_text_range_text(xml, 6, 9, "amp", "ACT", None).unwrap();
        assert_eq!(text(&result.xml), "See exACTle");
        assert!(result.xml.contains(r#"<w:hyperlink r:id="rId7">"#));
        assert!(set_text_range_text(xml, 2, 6, "e ex", "no", None)
            .unwrap_err()
            .contains("container boundary"));
    }

    #[test]
    fn refuses_stale_text_empty_invalid_and_utf16_offsets() {
        let xml = r#"<w:p><w:r><w:t>A🦀B</w:t></w:r></w:p>"#;
        let absent = set_text_range_text(xml, 1, 2, "old", "x", None).unwrap_err();
        assert!(absent.contains("is not the text at [1, 2)"), "{absent}");
        assert!(absent.contains("does not occur"), "{absent}");
        assert!(set_text_range_text(xml, 1, 1, "", "x", None)
            .unwrap_err()
            .contains("nonempty"));
        let overshoot = set_text_range_text(xml, 1, 4, "🦀B", "x", None).unwrap_err();
        assert!(overshoot.contains("Unicode scalar"), "{overshoot}");
        assert!(overshoot.contains("[1, 3)"), "{overshoot}");
        assert!(set_text_range_text(xml, 1, 3, "🦀", "x", None)
            .unwrap_err()
            .contains("it occurs at [1, 2)"));
    }

    #[test]
    fn an_overlapping_repeat_is_counted_not_offered_as_unique() {
        // The second "ana" overlaps the first; offering [1, 4) would let the
        // retry pass the guard and edit the wrong text.
        let xml = r#"<w:p><w:r><w:t>Banana split</w:t></w:r></w:p>"#;
        let refusal = set_text_range_text(xml, 3, 7, "ana", "ANA", None).unwrap_err();
        assert!(refusal.contains("it occurs 2 times"), "{refusal}");
        let xml = r#"<w:p><w:r><w:t>Fee $1,000</w:t></w:r></w:p>"#;
        let refusal = set_text_range_text(xml, 6, 8, "00", "11", None).unwrap_err();
        assert!(refusal.contains("it occurs 2 times"), "{refusal}");
    }

    #[test]
    fn quoted_text_escapes_look_alike_scalars_as_json() {
        assert_eq!(
            quoted_scalars("10\u{2011}K soft\u{ad}hy\tx\u{a0}y\n\"q\\\" é🦀"),
            r#""10\u2011K soft\u00adhy\tx\u00a0y\n\"q\\\" é\ud83e\udd80""#
        );
        let long = "a".repeat(QUOTED_SCALARS + 1);
        assert_eq!(quoted_scalars(&long), format!("\"{}\"…", &long[1..]));
    }

    #[test]
    fn refuses_unsafe_boundary_runs_and_revision_context_before_consuming_ids() {
        let cases = [
            (
                r#"<w:p><w:fldSimple w:instr="PAGE"><w:r><w:t>123</w:t></w:r></w:fldSimple></w:p>"#,
                "field content",
            ),
            (
                r#"<w:p><w:r><w:drawing/><w:t>123</w:t></w:r></w:p>"#,
                "an image",
            ),
            (
                r#"<w:p><w:r><w:t>123</w:t><w:br w:type="page"/></w:r></w:p>"#,
                "a page break",
            ),
            (
                r#"<w:p><w:ins w:author="Other"><w:r><w:t>123</w:t></w:r></w:ins></w:p>"#,
                "tracked insertion",
            ),
            (
                r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="1"><w:rPr/></w:rPrChange></w:rPr><w:t>123</w:t></w:r></w:p>"#,
                "tracked formatting",
            ),
            (
                r#"<w:p><w:r><w:custom/><w:t>123</w:t></w:r></w:p>"#,
                "w:custom",
            ),
        ];
        for (xml, reason) in cases {
            let mut id = 12;
            let error =
                set_text_range_text(xml, 1, 2, "2", "x", Some((&ACTOR, &mut id))).unwrap_err();
            assert!(error.contains(reason), "{reason}: {error}");
            assert_eq!(id, 12);
            assert!(add_comment_text_range_markup(xml, 1, 2, "2", 3).is_err());
        }
    }

    #[test]
    fn deletion_is_precise_and_revision_id_exhaustion_is_atomic() {
        let xml = r#"<w:p><w:r><w:t>left mid right</w:t></w:r></w:p>"#;
        assert_eq!(
            text(
                &set_text_range_text(xml, 4, 8, " mid", "", None)
                    .unwrap()
                    .xml
            ),
            "left right"
        );
        let mut id = u32::MAX as usize - 1;
        let error =
            set_text_range_text(xml, 5, 8, "mid", "new", Some((&ACTOR, &mut id))).unwrap_err();
        assert!(error.contains("space exhausted"));
        assert_eq!(id, u32::MAX as usize - 1);
    }
}
