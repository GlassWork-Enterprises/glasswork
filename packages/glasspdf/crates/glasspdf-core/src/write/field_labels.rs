//! The printed text beside a form widget, found by position.
//!
//! Many forms name their fields opaquely (the IRS W-9's `c1_1[3]` is the
//! Partnership box) and declare no `/TU` tooltip, so the only label a reader
//! has is the text printed next to the widget. This is a heuristic over the
//! page's text spans, not a declared label: a checkbox or radio button reads
//! the text to its right (unless that text sits nearer the next widget: then
//! the row of tick boxes it starts decides the side), any other field the
//! row above it, and every kind falls back to the text to its left. Pure
//! geometry: the caller loads the spans with the page it already holds.

use super::{FormFieldKind, PdfTextSpan};

/// A span is on a widget's line when its vertical centre lies within the
/// widget's height widened by this much, in points.
const BAND_SLACK: f32 = 2.0;
/// The widest gap between a checkbox or radio button and its label, and
/// between two pieces of one label.
const LABEL_GAP: f32 = 16.0;
/// The widest gap between a text or choice field and a label on its left:
/// label columns sit farther from their fields than a tick box's caption.
const FIELD_LABEL_REACH: f32 = 72.0;
/// The widest gap between a field's top and the bottom of the row above it.
const LABEL_ABOVE: f32 = 10.0;
/// Spans whose centres lie this close share a row; a second row above joins
/// the label when its bottom is this close to the first row's top.
const ROW_GAP: f32 = 3.0;
const MAX_LABEL_CHARS: usize = 120;

/// The text printed next to the widget at `rect` (`[left, bottom, right,
/// top]` in points), from `spans` of the same page. `widgets` holds the
/// page's widget rectangles and kinds; one whose rectangle equals `rect` is
/// the widget itself, and the others bound the search on its line. `None`
/// when no text qualifies or what qualifies holds no letter or digit.
pub(super) fn nearby_text(
    rect: [f32; 4],
    kind: FormFieldKind,
    widgets: &[([f32; 4], FormFieldKind)],
    spans: &[PdfTextSpan],
) -> Option<String> {
    let [left, _, right, top] = rect;
    let previous_right = widgets
        .iter()
        .filter(|(widget, _)| *widget != rect && on_line(rect, *widget) && widget[2] < right)
        .map(|(widget, _)| widget[2])
        .fold(f32::NEG_INFINITY, f32::max);
    let line: Vec<&PdfTextSpan> = spans
        .iter()
        .filter(|span| on_line(rect, span.bbox))
        .collect();
    let left_label = || {
        let mut beside: Vec<&PdfTextSpan> = line
            .iter()
            .copied()
            .filter(|span| span.bbox[2] <= left + 1.0 && span.bbox[0] >= previous_right)
            .collect();
        beside.sort_by(|a, b| b.bbox[2].total_cmp(&a.bbox[2]));
        let mut cursor = left;
        let mut reach = match kind {
            FormFieldKind::Text | FormFieldKind::ComboBox | FormFieldKind::ListBox => {
                FIELD_LABEL_REACH
            }
            _ => LABEL_GAP,
        };
        let mut pieces = Vec::new();
        for span in beside {
            if cursor - span.bbox[2] > reach {
                break;
            }
            pieces.push(span);
            cursor = cursor.min(span.bbox[0]);
            reach = LABEL_GAP;
        }
        pieces.reverse();
        label(&pieces)
    };
    let above_label = || {
        let mut above: Vec<&PdfTextSpan> = spans
            .iter()
            .filter(|span| {
                span.bbox[1] >= top - 1.0 && span.bbox[0] >= left - 2.0 && span.bbox[0] <= right
            })
            .collect();
        above.sort_by(|a, b| centre_y(a).total_cmp(&centre_y(b)));
        let mut rows: Vec<Vec<&PdfTextSpan>> = Vec::new();
        for span in above {
            if let Some(row) = rows
                .last_mut()
                .filter(|row| centre_y(span) - centre_y(row[0]) <= ROW_GAP)
            {
                row.push(span);
            } else if rows.len() == 2 {
                break;
            } else {
                rows.push(vec![span]);
            }
        }
        let bottom_of = |row: &[&PdfTextSpan]| {
            row.iter()
                .map(|span| span.bbox[1])
                .fold(f32::INFINITY, f32::min)
        };
        let top_of = |row: &[&PdfTextSpan]| {
            row.iter()
                .map(|span| span.bbox[3])
                .fold(f32::NEG_INFINITY, f32::max)
        };
        let nearest = rows
            .first()
            .filter(|row| bottom_of(row) <= top + LABEL_ABOVE)?;
        let mut pieces = Vec::new();
        if let Some(second) = rows
            .get(1)
            .filter(|row| bottom_of(row) <= top_of(nearest) + ROW_GAP)
        {
            pieces.extend(by_x(second));
        }
        pieces.extend(by_x(nearest));
        label(&pieces)
    };
    match kind {
        FormFieldKind::Checkbox | FormFieldKind::RadioButton => {
            let (text, nearer_next) = right_caption(rect, widgets, spans);
            if !nearer_next {
                return text.or_else(left_label);
            }
            // Text nearer the next widget is that widget's left-hand caption
            // in "Yes [ ]  No [ ]" but this box's own in a tight
            // caption-right row ("[ ] Single [ ] Married"). The row's end
            // tells them apart: its last box reads its caption on the right
            // or has none there. Before another kind of widget, as in the
            // W-9's "[ ] Other (see instructions) [____]", a caption on this
            // box's left wins and the text on its right is the fallback.
            match row_reads_right(rect, widgets, spans) {
                Some(true) => text,
                Some(false) => left_label(),
                None => left_label().or(text),
            }
        }
        _ => above_label().or_else(left_label),
    }
}

fn is_tick_box(kind: FormFieldKind) -> bool {
    matches!(kind, FormFieldKind::Checkbox | FormFieldKind::RadioButton)
}

/// Whether the vertical centre of `bbox` lies on the line of the widget at
/// `rect`: within its height widened by [`BAND_SLACK`].
fn on_line(rect: [f32; 4], bbox: [f32; 4]) -> bool {
    let centre = (bbox[1] + bbox[3]) / 2.0;
    centre >= rect[1] - BAND_SLACK && centre <= rect[3] + BAND_SLACK
}

/// The nearest other widget right of the one at `rect` on its line.
fn next_widget(
    rect: [f32; 4],
    widgets: &[([f32; 4], FormFieldKind)],
) -> Option<&([f32; 4], FormFieldKind)> {
    widgets
        .iter()
        .filter(|(widget, _)| *widget != rect && on_line(rect, *widget) && widget[0] > rect[0])
        .min_by(|(a, _), (b, _)| a[0].total_cmp(&b[0]))
}

/// The text right of the tick box at `rect`, up to the next widget on its
/// line, and whether it sits nearer that widget than this one.
fn right_caption(
    rect: [f32; 4],
    widgets: &[([f32; 4], FormFieldKind)],
    spans: &[PdfTextSpan],
) -> (Option<String>, bool) {
    let right = rect[2];
    let next_left = next_widget(rect, widgets).map_or(f32::INFINITY, |(widget, _)| widget[0]);
    let mut beside: Vec<&PdfTextSpan> = spans
        .iter()
        .filter(|span| {
            on_line(rect, span.bbox) && span.bbox[0] >= right - 1.0 && span.bbox[2] <= next_left
        })
        .collect();
    beside.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    let mut cursor = right;
    let mut pieces = Vec::new();
    for span in beside {
        if span.bbox[0] - cursor > LABEL_GAP {
            break;
        }
        pieces.push(span);
        cursor = cursor.max(span.bbox[2]);
    }
    let nearer_next = pieces
        .first()
        .is_some_and(|first| next_left - cursor < first.bbox[0] - right);
    (label(&pieces), nearer_next)
}

/// Which side the row of tick boxes after the one at `rect` reads its
/// captions on, walked box by box to the right: `Some(true)` at the first
/// box whose right caption does not sit nearer the widget after it,
/// `Some(false)` at a box with no right caption, and `None` at a widget
/// that is not a tick box.
fn row_reads_right(
    rect: [f32; 4],
    widgets: &[([f32; 4], FormFieldKind)],
    spans: &[PdfTextSpan],
) -> Option<bool> {
    let mut at = rect;
    while let Some((next, kind)) = next_widget(at, widgets) {
        if !is_tick_box(*kind) {
            return None;
        }
        match right_caption(*next, widgets, spans) {
            (None, _) => return Some(false),
            (Some(_), false) => return Some(true),
            (Some(_), true) => at = *next,
        }
    }
    None
}

fn centre_y(span: &PdfTextSpan) -> f32 {
    (span.bbox[1] + span.bbox[3]) / 2.0
}

fn by_x<'a>(row: &[&'a PdfTextSpan]) -> Vec<&'a PdfTextSpan> {
    let mut row = row.to_vec();
    row.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    row
}

/// The pieces joined with one space, without dot leaders (spans of '.'
/// only, which bridge the gap to a label but are not part of it), cut to
/// [`MAX_LABEL_CHARS`].
fn label(pieces: &[&PdfTextSpan]) -> Option<String> {
    let text = pieces
        .iter()
        .map(|span| span.text.trim())
        .filter(|text| !text.is_empty() && !text.chars().all(|ch| ch == '.'))
        .collect::<Vec<_>>()
        .join(" ");
    if !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    let cut: String = text.chars().take(MAX_LABEL_CHARS).collect();
    Some(cut.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, bbox: [f32; 4]) -> PdfTextSpan {
        PdfTextSpan {
            text: text.to_string(),
            bbox,
        }
    }

    fn text_field(rect: [f32; 4], spans: &[PdfTextSpan]) -> Option<String> {
        nearby_text(
            rect,
            FormFieldKind::Text,
            &[(rect, FormFieldKind::Text)],
            spans,
        )
    }

    /// Each checkbox at `rects` reads its label among them.
    fn checkbox_labels(rects: &[[f32; 4]], spans: &[PdfTextSpan]) -> Vec<Option<String>> {
        let widgets: Vec<_> = rects
            .iter()
            .map(|rect| (*rect, FormFieldKind::Checkbox))
            .collect();
        rects
            .iter()
            .map(|rect| nearby_text(*rect, FormFieldKind::Checkbox, &widgets, spans))
            .collect()
    }

    fn labels(texts: &[&str]) -> Vec<Option<String>> {
        texts.iter().map(|text| Some(text.to_string())).collect()
    }

    /// Two boxes on one row each read their own caption, bounded by the
    /// next box.
    #[test]
    fn two_checkboxes_on_one_row_each_read_their_own_label() {
        let first = [100.0, 500.0, 110.0, 510.0];
        let second = [200.0, 500.0, 210.0, 510.0];
        let spans = [
            span("Option A", [114.0, 501.0, 150.0, 509.0]),
            span("Option B", [214.0, 501.0, 250.0, 509.0]),
        ];
        assert_eq!(
            checkbox_labels(&[first, second], &spans),
            labels(&["Option A", "Option B"])
        );
    }

    /// Captions on the left ("Yes [ ]  No [ ]"): "No" lies 12 pt right of
    /// the first box but 4 pt left of the second, so it is the second
    /// box's, and the first box reads "Yes" on its left.
    #[test]
    fn left_captions_on_a_checkbox_row_go_to_the_nearer_box() {
        let yes = [40.0, 500.0, 50.0, 510.0];
        let no = [80.0, 500.0, 90.0, 510.0];
        let spans = [
            span("Yes", [20.0, 501.0, 36.0, 509.0]),
            span("No", [62.0, 501.0, 76.0, 509.0]),
        ];
        assert_eq!(checkbox_labels(&[yes, no], &spans), labels(&["Yes", "No"]));
    }

    /// A third left-captioned box: "No" is the middle box's caption, not
    /// the first box's, which reads "Yes" on its own left.
    #[test]
    fn left_captions_on_a_three_box_row_go_to_the_nearer_box() {
        let boxes = [
            [40.0, 500.0, 50.0, 510.0],
            [80.0, 500.0, 90.0, 510.0],
            [134.0, 500.0, 144.0, 510.0],
        ];
        let spans = [
            span("Yes", [20.0, 501.0, 36.0, 509.0]),
            span("No", [62.0, 501.0, 76.0, 509.0]),
            span("Maybe", [102.0, 501.0, 130.0, 509.0]),
        ];
        assert_eq!(
            checkbox_labels(&boxes, &spans),
            labels(&["Yes", "No", "Maybe"])
        );
    }

    /// Left captions on a box row after a text field: the row's last box
    /// has nothing on its right, so "Mobile" stays the first box's left
    /// caption, reached up to the text field's right edge.
    #[test]
    fn a_left_caption_after_a_text_field_stays_the_boxs() {
        let phone = [40.0, 500.0, 140.0, 512.0];
        let mobile = [180.0, 500.0, 190.0, 510.0];
        let home = [222.0, 500.0, 232.0, 510.0];
        let widgets = [
            (phone, FormFieldKind::Text),
            (mobile, FormFieldKind::Checkbox),
            (home, FormFieldKind::Checkbox),
        ];
        let spans = [
            span("Mobile", [148.0, 501.0, 176.0, 509.0]),
            span("Home", [196.0, 501.0, 218.0, 509.0]),
        ];
        let label = |rect| nearby_text(rect, FormFieldKind::Checkbox, &widgets, &spans);
        assert_eq!(
            [label(mobile), label(home)],
            [Some("Mobile".to_string()), Some("Home".to_string())]
        );
    }

    /// A tight caption-right row (Helvetica 10): each caption ends nearer
    /// the next box than it starts from its own, so the middle box finds
    /// "Single" on its left. The row's last box reads "Divorced" on its
    /// right, so every box reads its right text and keeps its own caption.
    #[test]
    fn a_tight_caption_right_row_keeps_each_box_its_own_caption() {
        let single = [104.0, 500.0, 114.0, 510.0];
        let married = [149.5, 500.0, 159.5, 510.0];
        let divorced = [200.0, 500.0, 210.0, 510.0];
        let spans = [
            span("Single", [120.45, 501.0, 147.38, 509.0]),
            span("Married", [166.24, 501.0, 198.67, 509.0]),
            span("Divorced", [216.77, 501.0, 254.73, 509.0]),
        ];
        assert_eq!(
            checkbox_labels(&[single, married, divorced], &spans),
            labels(&["Single", "Married", "Divorced"])
        );
        // A fourth box makes "Divorced" nearer it too; the row now ends at
        // "Widowed", still on the right.
        let widowed = [256.0, 500.0, 266.0, 510.0];
        let mut spans = spans.to_vec();
        spans.push(span("Widowed", [272.45, 501.0, 312.45, 509.0]));
        assert_eq!(
            checkbox_labels(&[single, married, divorced, widowed], &spans),
            labels(&["Single", "Married", "Divorced", "Widowed"])
        );
    }

    /// A row caption before a tight caption-right row ("Status: [ ] Single
    /// [ ] Married [ ] Divorced") is no box's own caption: the last box
    /// reads "Divorced" on its right, so every box reads its right text.
    #[test]
    fn a_row_caption_before_a_tight_caption_right_row_is_no_boxs_label() {
        let boxes = [
            [104.0, 500.0, 114.0, 510.0],
            [149.5, 500.0, 159.5, 510.0],
            [200.0, 500.0, 210.0, 510.0],
        ];
        let spans = [
            span("Status:", [66.0, 501.0, 100.0, 509.0]),
            span("Single", [120.45, 501.0, 147.38, 509.0]),
            span("Married", [166.24, 501.0, 198.67, 509.0]),
            span("Divorced", [216.77, 501.0, 254.73, 509.0]),
        ];
        assert_eq!(
            checkbox_labels(&boxes, &spans),
            labels(&["Single", "Married", "Divorced"])
        );
    }

    /// A left-caption row whose first caption sits past reach ("Email" 20
    /// pt from its box): the last box reads nothing on its right, so each
    /// box reads only its left caption. The first box's right text is the
    /// second box's caption, so it reads none, and that wrong label never
    /// passes on to the boxes after it.
    #[test]
    fn a_left_caption_row_with_a_far_first_caption_keeps_the_rest_their_own() {
        let boxes = [
            [60.0, 500.0, 70.0, 510.0],
            [104.0, 500.0, 114.0, 510.0],
            [144.0, 500.0, 154.0, 510.0],
        ];
        let spans = [
            span("Email", [14.0, 501.0, 40.0, 509.0]),
            span("Phone", [80.0, 501.0, 100.0, 509.0]),
            span("Mail", [124.0, 501.0, 140.0, 509.0]),
        ];
        assert_eq!(
            checkbox_labels(&boxes, &spans),
            [None, Some("Phone".to_string()), Some("Mail".to_string())]
        );
    }

    /// The W-9's "Other" row: its caption sits 5.7 pt right of the box and
    /// 4.0 pt left of the text field, but nothing on the box's left is
    /// within reach ("Print" is 30 pt away), so the caption stays the box's.
    #[test]
    fn a_caption_before_a_text_field_stays_a_checkbox_label_with_none_on_its_left() {
        let other = [73.0, 554.0, 81.0, 562.0];
        let field = [162.4, 553.0, 400.0, 563.0];
        let spans = [
            span("Print", [37.0, 545.9, 42.75, 563.3]),
            span("Other (see instructions)", [86.67, 553.6, 158.42, 560.1]),
        ];
        let widgets = [
            (other, FormFieldKind::Checkbox),
            (field, FormFieldKind::Text),
        ];
        assert_eq!(
            nearby_text(other, FormFieldKind::Checkbox, &widgets, &spans).as_deref(),
            Some("Other (see instructions)")
        );
    }

    #[test]
    fn a_text_field_reads_a_two_line_label_above_it_top_line_first() {
        let spans = [
            span("second line", [100.0, 425.0, 190.0, 433.0]),
            span("First line", [100.0, 436.0, 180.0, 444.0]),
            span("A heading far above", [100.0, 480.0, 200.0, 490.0]),
        ];
        assert_eq!(
            text_field([100.0, 400.0, 300.0, 420.0], &spans).as_deref(),
            Some("First line second line")
        );
    }

    /// A caption 25 pt from a box is not taken: no label beats a wrong one.
    #[test]
    fn a_caption_too_far_right_of_a_checkbox_is_not_its_label() {
        let rect = [100.0, 500.0, 110.0, 510.0];
        let spans = [span("Far", [135.0, 501.0, 170.0, 509.0])];
        assert_eq!(checkbox_labels(&[rect], &spans), [None]);
    }

    /// Dot leaders bridge a label column to its field and are dropped.
    #[test]
    fn a_left_label_is_reached_across_dot_leaders() {
        let spans = [
            span("Name", [40.0, 502.0, 70.0, 510.0]),
            span("..........", [74.0, 502.0, 190.0, 510.0]),
        ];
        let rect = [200.0, 500.0, 300.0, 512.0];
        assert_eq!(text_field(rect, &spans).as_deref(), Some("Name"));
        assert_eq!(text_field(rect, &spans[..1]), None, "130 pt is past reach");
    }

    #[test]
    fn a_dash_only_neighbour_is_no_label() {
        let spans = [span("\u{2013}", [185.0, 502.0, 192.0, 510.0])];
        assert_eq!(text_field([200.0, 500.0, 300.0, 512.0], &spans), None);
    }

    /// The W-9's SSN boxes: a paragraph 34.6 pt to the left is within
    /// reach, but the caption 3.7 pt above wins.
    #[test]
    fn a_label_above_wins_over_a_paragraph_within_reach_on_the_left() {
        let spans = [
            span(
                "Enter your TIN in the appropriate box.",
                [200.0, 502.0, 365.4, 512.0],
            ),
            span("Social security number", [400.0, 517.7, 480.0, 525.0]),
        ];
        assert_eq!(
            text_field([400.0, 500.0, 450.0, 514.0], &spans).as_deref(),
            Some("Social security number")
        );
    }
}
