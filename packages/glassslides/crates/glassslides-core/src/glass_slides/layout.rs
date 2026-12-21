//! Preview text layout. Each run is shaped in its bundled preview face,
//! lines break at the box's inner width, and each line is placed by the
//! text body's insets and anchor and the paragraph's margins, alignment and
//! spacing, at the scale `normAutofit` stores. A paragraph's bullet or
//! number is shaped like a run and drawn on its first line. `render` draws
//! exactly these lines, one `<text>` per line and per mark with explicit
//! coordinates, so the measured box is the drawn box: SVG never wraps.
//!
//! Line metrics do not depend on the face, as in LibreOffice's PowerPoint
//! import: a line is `DEFAULT_LINE_HEIGHT_FACTOR` times its largest size
//! at single spacing, and its baseline sits that height minus the size
//! above the line's bottom. Other spacing changes the line's pitch and the
//! room above the text, and so does autofit's spacing reduction, except at
//! single spacing, where it shortens the line below the text.
use super::fonts::{self, PreviewFace};
use super::render::{SlideMeasuringFace, SlideTextFitStatus};
use super::{
    full_scale, has_text, SlideParagraph, SlideRect, SlideShape, SlideSpacing, SlideSpacingUnit,
    SlideTextAnchor, SlideTextBody, SlideTextRun, DEFAULT_LINE_HEIGHT_FACTOR,
};
use std::collections::BTreeSet;
use std::ops::Range;

/// Points a line or the text block may exceed its room by and still fit;
/// absorbs float error, never a visible overflow.
pub(super) const FIT_TOLERANCE: f64 = 0.01;

pub(super) struct TextLayout<'a> {
    pub(super) lines: Vec<LaidOutLine<'a>>,
    /// The widest line, in points, without insets or margins.
    pub(super) width: f64,
    /// The laid-out lines' total height, paragraph spacing included, in
    /// points.
    pub(super) height: f64,
    pub(super) status: SlideTextFitStatus,
    pub(super) faces: Vec<SlideMeasuringFace>,
    /// A word wider than its line was broken between characters.
    pub(super) broke_overlong_word: bool,
    /// A paragraph's mark cannot be placed: the preview cannot draw it (a
    /// picture, or a numbering scheme it does not write), or it would start
    /// left of the box (`margin_left + indent` below 0).
    pub(super) unplaced_mark: bool,
}

pub(super) struct LaidOutLine<'a> {
    /// Where the line's text starts, from the box's left edge.
    pub(super) x: f64,
    /// The line's baseline, from the box's top edge.
    pub(super) baseline: f64,
    /// Advance width of the drawn text, trailing spaces excluded.
    pub(super) width: f64,
    /// Extra advance after each space of a justified line.
    pub(super) word_spacing: f64,
    pub(super) spans: Vec<LineSpan<'a>>,
    /// The paragraph's mark, on its first line.
    pub(super) mark: Option<LaidOutMark<'a>>,
}

/// A bullet or number, on its paragraph's first baseline.
pub(super) struct LaidOutMark<'a> {
    /// Where the mark starts, from the box's left edge.
    pub(super) x: f64,
    /// The mark's advance width.
    pub(super) width: f64,
    pub(super) span: LineSpan<'a>,
}

/// Consecutive text of one run on one line.
pub(super) struct LineSpan<'a> {
    pub(super) run: &'a SlideTextRun,
    pub(super) face: &'static PreviewFace,
    pub(super) text: String,
    /// The drawn size: the run's, scaled by `normAutofit`.
    pub(super) size: f64,
}

/// One shaped character cluster: a grapheme, or a ligature's characters.
struct Cluster<'a> {
    run: &'a SlideTextRun,
    face: &'static PreviewFace,
    text: &'a str,
    /// Advance in points, letter spacing included.
    advance: f64,
    letter_spacing: f64,
    /// Hangs past the line end when a line breaks after it.
    space: bool,
    /// A justified line's `word-spacing` widens it: U+0020, U+00A0 and a
    /// tab, which usvg draws as a space. U+3000 hangs but does not stretch.
    stretches: bool,
    /// A line may break after it.
    break_after: bool,
    /// A line may break before it.
    break_before: bool,
    /// The preview face has no glyph for it.
    missing: bool,
}

/// The text between two line breaks of a paragraph.
struct Segment<'a> {
    clusters: Vec<Cluster<'a>>,
    /// Sizes the line when the segment is empty.
    run: Option<&'a SlideTextRun>,
}

/// The stored `normAutofit` scale, as factors.
#[derive(Clone, Copy)]
struct Scale {
    /// Multiplies every run's and mark's size.
    font: f64,
    /// Multiplies line pitch and paragraph spacing.
    spacing: f64,
}

/// Lays out a shape's text in `rect`; `None` when the shape has no text
/// body or no text to draw.
pub(super) fn layout_text<'a>(shape: &'a SlideShape, rect: &SlideRect) -> Option<TextLayout<'a>> {
    layout_body(shape.text_body.as_ref()?, &shape.paragraphs, rect)
}

/// Lays out `paragraphs` in `rect` as `body` places them (a shape's text,
/// or a table cell's); `None` when there is no text to draw.
pub(super) fn layout_body<'a>(
    body: &SlideTextBody,
    paragraphs: &'a [SlideParagraph],
    rect: &SlideRect,
) -> Option<TextLayout<'a>> {
    if !paragraphs.iter().any(|paragraph| has_text(&paragraph.runs)) {
        return None;
    }
    Some(lay_out(body, paragraphs, rect))
}

/// Whether `paragraphs`, which hold no text, are taller than `rect` leaves
/// them: each empty line is as tall as its end mark's size makes it, as a
/// table cell's is in LibreOffice and PowerPoint, which grow a row too
/// short for it. Text that is not horizontal is not measured.
pub(super) fn empty_lines_overflow(
    body: &SlideTextBody,
    paragraphs: &[SlideParagraph],
    rect: &SlideRect,
) -> bool {
    let inner_height = rect.height - body.top_inset - body.bottom_inset;
    body.horizontal_single_column
        && lay_out(body, paragraphs, rect).height > inner_height + FIT_TOLERANCE
}

fn lay_out<'a>(
    body: &SlideTextBody,
    paragraphs: &'a [SlideParagraph],
    rect: &SlideRect,
) -> TextLayout<'a> {
    let scale = Scale {
        font: body.font_scale / 100.0,
        spacing: (1.0 - body.line_spacing_reduction / 100.0).max(0.0),
    };
    let inner_width = rect.width - body.left_inset - body.right_inset;
    let inner_height = rect.height - body.top_inset - body.bottom_inset;
    let mut lines = Vec::new();
    let mut top = 0.0;
    let mut overflow = false;
    let mut missing = false;
    let mut broke_overlong_word = false;
    let unplaced_mark = paragraphs.iter().any(unplaced_mark);
    let last = paragraphs.len().saturating_sub(1);
    for (index, paragraph) in paragraphs.iter().enumerate() {
        // The first paragraph's space before and the last one's space after
        // do not count, as in LibreOffice.
        if index > 0 {
            top += paragraph_space(paragraph.space_before, paragraph) * scale.spacing;
        }
        let segments = segments(paragraph, scale.font);
        missing |= segments
            .iter()
            .flat_map(|segment| &segment.clusters)
            .any(|cluster| cluster.missing);
        let (first_margin, mut mark) = first_line(paragraph, scale.font, body.left_inset);
        missing |= mark.as_ref().is_some_and(|mark| mark.1);
        for (segment_index, segment) in segments.iter().enumerate() {
            let first_room = inner_width - first_margin;
            let room = inner_width - paragraph.margin_left;
            let (ranges, broke) = break_lines(
                &segment.clusters,
                if segment_index == 0 { first_room } else { room },
                room,
                body.wrap,
            );
            broke_overlong_word |= broke;
            let count = ranges.len();
            for (line_index, range) in ranges.into_iter().enumerate() {
                let first_line = segment_index == 0 && line_index == 0;
                let margin = if first_line {
                    first_margin
                } else {
                    paragraph.margin_left
                };
                let room = inner_width - margin;
                let line_end = line_index + 1 == count;
                let line = place_line(
                    paragraph,
                    segment,
                    &segment.clusters[range],
                    Placement {
                        left: body.left_inset + margin,
                        room,
                        top,
                        justify: justified(&paragraph.alignment, line_end),
                        scale,
                        mark: if first_line {
                            mark.take().map(|mark| mark.0)
                        } else {
                            None
                        },
                    },
                );
                overflow |= line.line.width > room + FIT_TOLERANCE;
                top += line.height;
                lines.push(line.line);
            }
        }
        if index < last {
            top += paragraph_space(paragraph.space_after, paragraph) * scale.spacing;
        }
    }
    let height = top;
    overflow |= height > inner_height + FIT_TOLERANCE;
    let offset = body.top_inset
        + match body.anchor {
            SlideTextAnchor::Top => 0.0,
            SlideTextAnchor::Middle => (inner_height - height) / 2.0,
            SlideTextAnchor::Bottom => inner_height - height,
        };
    for line in &mut lines {
        line.baseline += offset;
    }
    TextLayout {
        width: lines.iter().map(|line| line.width).fold(0.0, f64::max),
        height,
        status: status(body, unplaced_mark, missing, overflow),
        faces: measuring_faces(paragraphs),
        broke_overlong_word,
        unplaced_mark,
        lines,
    }
}

/// Paragraph spacing in points, before autofit's reduction: a percentage
/// is of the paragraph's largest run size, unscaled, as LibreOffice
/// computes it; an empty paragraph's is its end mark's.
fn paragraph_space(spacing: SlideSpacing, paragraph: &SlideParagraph) -> f64 {
    match spacing.unit {
        SlideSpacingUnit::Points => spacing.value,
        SlideSpacingUnit::Percent => {
            let size = paragraph
                .runs
                .iter()
                .map(|run| run.size)
                .reduce(f64::max)
                .unwrap_or(paragraph.end_size);
            size * spacing.value / 100.0
        }
    }
}

/// Where a paragraph's first line of text starts, right of the left inset,
/// and its mark, placed from the box's left edge, with whether a preview
/// face lacks one of the mark's glyphs. As LibreOffice places them, the
/// mark starts at the lesser of `margin_left` and `margin_left + indent`
/// and the text at the greater, or right after a mark too wide for that
/// gap (PowerPoint is unverified). Without a drawable mark the text starts
/// at the indent, or at the margin when an unplaced mark hangs there.
fn first_line<'a>(
    paragraph: &'a SlideParagraph,
    scale: f64,
    left_inset: f64,
) -> (f64, Option<(LaidOutMark<'a>, bool)>) {
    let (margin, first) = (
        paragraph.margin_left,
        paragraph.margin_left + paragraph.indent,
    );
    match &paragraph.mark {
        Some(mark) if first >= 0.0 => {
            let face = fonts::run_face(mark);
            let size = mark.size * scale;
            let mut clusters = Vec::new();
            shape_piece(mark, face, &mark.text, size, &mut clusters);
            let width = clusters.iter().map(|cluster| cluster.advance).sum::<f64>();
            let x = margin.min(first);
            let missing = clusters.iter().any(|cluster| cluster.missing);
            let laid_out = LaidOutMark {
                x: left_inset + x,
                width,
                span: LineSpan {
                    run: mark,
                    face,
                    text: mark.text.clone(),
                    size,
                },
            };
            (
                margin.max(first).max(x + laid_out.width),
                Some((laid_out, missing)),
            )
        }
        _ if paragraph.bulleted && hangs(paragraph) => (margin, None),
        _ => (first, None),
    }
}

/// The indent hangs left of `margin_left` and stays inside the box.
fn hangs(paragraph: &SlideParagraph) -> bool {
    paragraph.indent < 0.0 && paragraph.margin_left + paragraph.indent >= 0.0
}

/// A paragraph with text whose mark the preview cannot place: it cannot
/// draw it, so its width is unknown, or it would start left of the box,
/// where LibreOffice moves the whole first line right (PowerPoint is
/// unverified).
fn unplaced_mark(paragraph: &SlideParagraph) -> bool {
    paragraph.bulleted
        && has_text(&paragraph.runs)
        && (paragraph.mark.is_none() || paragraph.margin_left + paragraph.indent < 0.0)
}

fn status(
    body: &SlideTextBody,
    unplaced_mark: bool,
    missing: bool,
    overflow: bool,
) -> SlideTextFitStatus {
    if !body.horizontal_single_column || unplaced_mark {
        SlideTextFitStatus::UnsupportedLayout
    } else if missing {
        SlideTextFitStatus::UnmeasuredGlyphs
    } else if overflow {
        SlideTextFitStatus::Overflow
    } else if shrunk(body) {
        SlideTextFitStatus::ShrunkByAutofit
    } else {
        SlideTextFitStatus::FitsPreview
    }
}

/// `normAutofit` stores a smaller size or spacing than the text's own.
fn shrunk(body: &SlideTextBody) -> bool {
    body.font_scale < full_scale() || body.line_spacing_reduction > 0.0
}

/// Each distinct preview face and deck typeface among runs with text and
/// the marks drawn before them.
fn measuring_faces(paragraphs: &[SlideParagraph]) -> Vec<SlideMeasuringFace> {
    paragraphs
        .iter()
        .flat_map(|paragraph| paragraph.runs.iter().chain(&paragraph.mark))
        .filter(|run| !run.text.trim_matches('\n').is_empty())
        .map(|run| (run.family.as_str(), run.source_family.as_str()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|(face, source_family)| SlideMeasuringFace {
            face: face.into(),
            source_family: source_family.into(),
            metrics: fonts::preview_family(source_family).1,
        })
        .collect()
}

/// Justified alignments stretch every line a wrap ended; distributed ones
/// stretch the last line too. Both widen only the separators SVG
/// `word-spacing` stretches.
fn justified(alignment: &str, line_end: bool) -> bool {
    match alignment {
        "just" | "justLow" => !line_end,
        "dist" | "thaiDist" => true,
        _ => false,
    }
}

/// A paragraph's runs shaped at `scale` times their size and split at its
/// line breaks.
fn segments(paragraph: &SlideParagraph, scale: f64) -> Vec<Segment<'_>> {
    let mut segments = vec![Segment {
        clusters: Vec::new(),
        run: paragraph.runs.first(),
    }];
    for run in &paragraph.runs {
        let face = fonts::run_face(run);
        for (index, piece) in run.text.split('\n').enumerate() {
            if index > 0 {
                segments.push(Segment {
                    clusters: Vec::new(),
                    run: Some(run),
                });
            }
            let segment = segments.last_mut().expect("one segment exists");
            if segment.clusters.is_empty() {
                segment.run = Some(run);
            }
            shape_piece(run, face, piece, run.size * scale, &mut segment.clusters);
        }
    }
    segments
}

/// Shapes `text` at `size` as usvg does (left to right, default features),
/// grouping glyphs into clusters.
fn shape_piece<'a>(
    run: &'a SlideTextRun,
    face: &'static PreviewFace,
    text: &'a str,
    size: f64,
    out: &mut Vec<Cluster<'a>>,
) {
    if text.is_empty() {
        return;
    }
    let Some(shaper) = face.shaper() else {
        out.extend(
            text.char_indices()
                .map(|(at, ch)| cluster(run, face, &text[at..at + ch.len_utf8()], 0.0, true)),
        );
        return;
    };
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    // usvg draws a tab as a space with `xml:space="preserve"`; both are one
    // byte, so cluster offsets still index `text`.
    buffer.push_str(&text.replace('\t', " "));
    buffer.set_direction(rustybuzz::Direction::LeftToRight);
    let output = rustybuzz::shape(shaper, &[], buffer);
    let scale = size / f64::from(shaper.units_per_em());
    let (infos, positions) = (output.glyph_infos(), output.glyph_positions());
    let mut index = 0;
    while index < infos.len() {
        let start = infos[index].cluster as usize;
        let (mut advance, mut missing) = (0i64, false);
        let mut next = index;
        while next < infos.len() && infos[next].cluster as usize == start {
            advance += i64::from(positions[next].x_advance);
            missing |= infos[next].glyph_id == 0;
            next += 1;
        }
        let end = infos
            .get(next)
            .map_or(text.len(), |info| info.cluster as usize);
        out.push(cluster(
            run,
            face,
            &text[start..end],
            advance as f64 * scale,
            missing,
        ));
        index = next;
    }
}

fn cluster<'a>(
    run: &'a SlideTextRun,
    face: &'static PreviewFace,
    text: &'a str,
    advance: f64,
    missing: bool,
) -> Cluster<'a> {
    let first = text.chars().next().unwrap_or(' ');
    let space = matches!(first, ' ' | '\t' | '\u{3000}');
    let ideograph = is_ideograph(first);
    Cluster {
        run,
        face,
        text,
        advance: advance + run.letter_spacing,
        letter_spacing: run.letter_spacing,
        space,
        stretches: matches!(first, ' ' | '\t' | '\u{A0}'),
        break_after: space
            || ideograph
            || matches!(first, '-' | '\u{2010}' | '\u{2012}' | '\u{2013}'),
        break_before: ideograph,
        missing,
    }
}

/// Han, kana, Hangul and CJK punctuation: a line may break on either side.
fn is_ideograph(ch: char) -> bool {
    matches!(
        u32::from(ch),
        0x2E80..=0x303F
            | 0x3040..=0x30FF
            | 0x3100..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
            | 0x20000..=0x3FFFF
    )
}

/// Greedy line breaking: each line takes as many clusters as fit `room`
/// (`first_room` for the first), breaking after the last opportunity. Spaces
/// at a break hang past the line end. A word wider than the line breaks
/// between clusters. Without wrapping, the segment is one line.
fn break_lines(
    clusters: &[Cluster],
    first_room: f64,
    room: f64,
    wrap: bool,
) -> (Vec<Range<usize>>, bool) {
    let mut lines = Vec::new();
    let mut broke = false;
    let mut start = 0;
    while start < clusters.len() || lines.is_empty() {
        let limit = if lines.is_empty() { first_room } else { room };
        if !wrap || limit <= 0.0 {
            lines.push(start..clusters.len());
            break;
        }
        let (mut total, mut end, mut last_break) = (0.0, clusters.len(), None);
        for index in start..clusters.len() {
            let cluster = &clusters[index];
            total += cluster.advance;
            let visible = total - cluster.letter_spacing;
            if !cluster.space && index > start && visible > limit + FIT_TOLERANCE {
                end = match last_break {
                    Some(at) => at + 1,
                    None => {
                        broke = true;
                        index
                    }
                };
                break;
            }
            if may_break_after(cluster, clusters.get(index + 1)) {
                last_break = Some(index);
            }
        }
        lines.push(start..end);
        start = end;
    }
    (lines, broke)
}

/// A line may break after `cluster`: after a space, hyphen or ideograph, or
/// before an ideograph, but never between a hyphen-minus and a digit, where
/// the hyphen is a sign ("-5%").
fn may_break_after(cluster: &Cluster, next: Option<&Cluster>) -> bool {
    let sign = cluster.text.starts_with('-')
        && next.is_some_and(|next| next.text.starts_with(|ch: char| ch.is_ascii_digit()));
    (cluster.break_after && !sign) || next.is_some_and(|next| next.break_before)
}

struct Placement<'a> {
    /// The line's left edge when left-aligned, from the box's left edge.
    left: f64,
    /// Width available to the line.
    room: f64,
    /// The line's top, from the top of the text block.
    top: f64,
    justify: bool,
    scale: Scale,
    /// The paragraph's mark, when this is its first line.
    mark: Option<LaidOutMark<'a>>,
}

struct PlacedLine<'a> {
    line: LaidOutLine<'a>,
    height: f64,
}

fn place_line<'a>(
    paragraph: &'a SlideParagraph,
    segment: &Segment<'a>,
    clusters: &[Cluster<'a>],
    placement: Placement<'a>,
) -> PlacedLine<'a> {
    // Size and height come from every run on the line, spaces included; an
    // empty line takes its run's, and an empty paragraph its end mark's.
    // The mark does not change them.
    let runs: Vec<&SlideTextRun> = if clusters.is_empty() {
        segment.run.into_iter().collect()
    } else {
        clusters.iter().map(|cluster| cluster.run).collect()
    };
    let (size, single) = if runs.is_empty() {
        (
            paragraph.end_size,
            paragraph.end_size * DEFAULT_LINE_HEIGHT_FACTOR,
        )
    } else {
        (
            runs.iter().map(|run| run.size).fold(0.0, f64::max),
            runs.iter().map(|run| run.line_height).fold(0.0, f64::max),
        )
    };
    let (size, single) = (size * placement.scale.font, single * placement.scale.font);
    let pitch = match paragraph.line_spacing.unit {
        SlideSpacingUnit::Percent => single * paragraph.line_spacing.value / 100.0,
        SlideSpacingUnit::Points => paragraph.line_spacing.value,
    } * placement.scale.spacing;
    // The text's bottom (single spacing's height below the size) sits on
    // the line's bottom, so extra spacing goes above it and less takes room
    // from above it. At single spacing, autofit's reduction instead shortens
    // the line below the text, which keeps its place unless the shorter
    // line cannot hold it: LibreOffice does both.
    let ascent = if paragraph.line_spacing == SlideSpacing::single() {
        size.min(pitch)
    } else {
        pitch - (single - size)
    };
    let drawn = &clusters[..clusters
        .iter()
        .rposition(|cluster| !cluster.space)
        .map_or(0, |last| last + 1)];
    let width = drawn.iter().map(|cluster| cluster.advance).sum::<f64>()
        - drawn.last().map_or(0.0, |last| last.letter_spacing);
    let spaces = drawn.iter().filter(|cluster| cluster.stretches).count();
    let word_spacing = if placement.justify && spaces > 0 && placement.room > width {
        (placement.room - width) / spaces as f64
    } else {
        0.0
    };
    let shown = width + word_spacing * spaces as f64;
    let shift = match paragraph.alignment.as_str() {
        "ctr" => (placement.room - shown) / 2.0,
        "r" => placement.room - shown,
        _ => 0.0,
    };
    let mut spans: Vec<LineSpan<'a>> = Vec::new();
    for cluster in drawn {
        match spans.last_mut() {
            Some(span) if std::ptr::eq(span.run, cluster.run) => span.text.push_str(cluster.text),
            _ => spans.push(LineSpan {
                run: cluster.run,
                face: cluster.face,
                text: cluster.text.into(),
                size: cluster.run.size * placement.scale.font,
            }),
        }
    }
    PlacedLine {
        line: LaidOutLine {
            x: placement.left + shift,
            baseline: placement.top + ascent,
            width: shown,
            word_spacing,
            spans,
            mark: placement.mark.map(|mark| LaidOutMark {
                x: mark.x + shift,
                ..mark
            }),
        },
        height: pitch,
    }
}
