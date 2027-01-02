//! Keep existing numeric chart points in step with their edited source cells.
//! Change only the text of a known point. A chart can contain extensions,
//! formatting and series the model cannot reconstruct.
use super::{ModelSheet, SurgeryResult, TrackedSheet};
use crate::spreadsheet::{a1::parse_a1_range, ops::split_sheet_qualified_ref};
use quick_xml::{events::Event, name::ResolveResult, NsReader};

struct Series<'a> {
    sheet: &'a ModelSheet,
    history: &'a TrackedSheet,
    start: (usize, usize),
    end: (usize, usize),
}

impl<'a> Series<'a> {
    fn resolve(
        formula: &str,
        sheets: &'a [ModelSheet],
        tracked: &'a [TrackedSheet],
    ) -> Option<Self> {
        let (name, range) = split_sheet_qualified_ref(formula)?;
        let (start, end) = parse_a1_range(range)?;
        // No implicit flattening of two-dimensional or reversed references.
        if (start.0 != end.0 && start.1 != end.1) || start.0 > end.0 || start.1 > end.1 {
            return None;
        }
        let (sheet, history) = sheets
            .iter()
            .zip(tracked)
            .find(|(sheet, _)| sheet.name.eq_ignore_ascii_case(&name))?;
        Some(Self {
            sheet,
            history,
            start,
            end,
        })
    }

    fn number(&self, index: usize) -> Option<f64> {
        let (mut col, mut row) = self.start;
        if col == self.end.0 {
            row = row.checked_add(index)?;
        } else {
            col = col.checked_add(index)?;
        }
        if col > self.end.0 || row > self.end.1 {
            return None;
        }
        let cells = &self.sheet.cells;
        let pos = cells
            .binary_search_by_key(&(row, col), |c| (c.row as usize, c.col as usize))
            .ok()?;
        let cell = &cells[pos];
        // The ledger records writes in original coordinates. Preserve the
        // source's cache for unrelated inputs, even if it was already stale.
        if cell.formula.is_none() {
            let old_col = self.history.maps.cols.inverse(col as i64)?;
            let old_row = self.history.maps.rows.inverse(row as i64)?;
            if !self
                .history
                .wrote_position(old_col as usize, old_row as usize)
            {
                return None;
            }
        }
        cell.value_json.as_ref()?.as_f64().filter(|n| n.is_finite())
    }
}

#[derive(Clone, Copy)]
enum Element {
    Other,
    Series,
    Values,
    Reference,
    Formula(usize),
    Cache,
    Point(usize),
    Value(usize, usize),
}

/// Parse by namespace and direct parent. Keep literal series, unrelated
/// namespaces and unsupported formula shapes byte-identical. Point indexes
/// can be sparse, so counting the <pt> elements would address the wrong cell.
pub(super) fn refresh(
    xml: &str,
    sheets: &[ModelSheet],
    tracked: &[TrackedSheet],
) -> SurgeryResult<Option<String>> {
    use Element::*;
    let body = xml.trim_start_matches('\u{feff}');
    let offset = xml.len() - body.len();
    let mut reader = NsReader::from_str(body);
    let mut stack = Vec::new();
    let mut series = None;
    let mut out = String::new();
    let mut copied = 0;
    loop {
        let before = offset + reader.buffer_position() as usize;
        let (ns, event) = reader.read_resolved_event()?;
        match event {
            Event::Start(tag) => {
                let chart = matches!(ns, ResolveResult::Bound(uri) if matches!(uri.as_ref(),
                    b"http://schemas.openxmlformats.org/drawingml/2006/chart" |
                    b"http://purl.oclc.org/ooxml/drawingml/chart"));
                let start = offset + reader.buffer_position() as usize;
                let parent = stack.last().copied().unwrap_or(Other);
                stack.push(if chart {
                    match (parent, tag.local_name().as_ref()) {
                        (_, b"ser") => Series,
                        (Series, b"val" | b"cat" | b"xVal" | b"yVal" | b"bubbleSize") => Values,
                        (Values, b"numRef") => {
                            series = None;
                            Reference
                        }
                        (Reference, b"f") => Formula(start),
                        (Reference, b"numCache") => Cache,
                        (Cache, b"pt") => tag
                            .try_get_attribute("idx")?
                            .and_then(|a| std::str::from_utf8(&a.value).ok()?.parse().ok())
                            .map_or(Other, Point),
                        (Point(index), b"v") => Value(index, start),
                        _ => Other,
                    }
                } else {
                    Other
                });
            }
            Event::End(_) => match stack.pop() {
                Some(Formula(start)) => {
                    let formula = quick_xml::escape::unescape(&xml[start..before])?;
                    series = self::Series::resolve(&formula, sheets, tracked);
                }
                Some(Value(index, start)) => {
                    let Some(value) = series.as_ref().and_then(|s| s.number(index)) else {
                        continue;
                    };
                    if let Ok(old) = xml[start..before].trim().parse::<f64>() {
                        if old != value {
                            out.push_str(&xml[copied..start]);
                            out.push_str(&value.to_string());
                            copied = before;
                        }
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if copied == 0 {
        return Ok(None);
    }
    out.push_str(&xml[copied..]);
    Ok(Some(out))
}
