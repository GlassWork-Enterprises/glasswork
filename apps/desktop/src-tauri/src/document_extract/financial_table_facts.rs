//! Derive bounded evidence lines from the structured table window, never from
//! flattened page text. Start with explicit dollar/scale and period headers;
//! omit uncertain values rather than inferring an issuer's reporting currency.

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

const MAX_FACTS: usize = 64;
const MAX_FACT_CHARS: usize = 400;

static PERIOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:as of|year ended|(?:three|six|nine|twelve|3|6|9|12) months? ended) [a-z]+ [0-9]{1,2}(?:,? [12][0-9]{3})?,?$").unwrap()
});
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[12][0-9]{3}$").unwrap());
static BASIS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(actual|pro forma(?: as adjusted)?)(?:\([0-9]+\))?$").unwrap()
});
static UNIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?P<decl>in\s+)?(?P<unit>thousands|millions|billions|trillions)\b").unwrap()
});
static RAW_AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?<outer>[-−(])?\$?\s*(?<inner>[-−(])?\s*(?<digits>(?:[0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)(?:\.[0-9]+)?)(?<close>\))?$").unwrap()
});

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    caption: Option<String>,
    adjacent_unit_note: Option<String>,
    row_offset: usize,
    column_offset: usize,
    hidden: bool,
    omitted_cell_text_chars: usize,
    caption_omitted_chars: usize,
    cells: Vec<Cell>,
}

fn one() -> usize {
    1
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cell {
    row_index: usize,
    column_index: usize,
    #[serde(default = "one")]
    row_span: usize,
    #[serde(default = "one")]
    column_span: usize,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    nested_table_indices: Vec<usize>,
    text: String,
}

impl Cell {
    fn covers_column(&self, column: usize) -> bool {
        self.column_index <= column && column < self.column_index.saturating_add(self.column_span)
    }
}

/// Values are source strings with units and sign made explicit; the original
/// table JSON is retained separately in the same immutable capture.
pub(crate) fn evidence_lines(table: &Value) -> Vec<String> {
    serde_json::from_value::<Window>(table.clone())
        .ok()
        .map(|window| window.lines())
        .unwrap_or_default()
}

impl Window {
    fn lines(&self) -> Vec<String> {
        // A later page can lack the original unit or field headers. Do not
        // borrow them from a different request or source revision.
        if self.row_offset != 0
            || self.column_offset != 0
            || self.hidden
            || self.omitted_cell_text_chars != 0
            || self.caption_omitted_chars != 0
        {
            return Vec::new();
        }
        let Some((period_row, periods)) = self.periods() else {
            return Vec::new();
        };
        let Some(scale) = self.scale(period_row) else {
            return Vec::new();
        };
        let header_row = period_row + 1;
        let sections = self.sections(header_row);
        let mut unique = BTreeMap::new();
        let mut ambiguous = std::collections::HashSet::new();
        for cell in self.cells.iter().filter(|cell| {
            cell.row_index > header_row && cell.column_index > 0 && cell.row_span == 1
        }) {
            let Some(metric) = self.metric(cell.row_index) else {
                continue;
            };
            // "Basic" under "Earnings per share:" is a per-share figure
            // although its own label does not say so.
            if sections
                .iter()
                .rfind(|section| section.row_index < cell.row_index)
                .is_some_and(|section| outside_stated_scale(&section.text))
            {
                continue;
            }
            let Some(heading) = exactly_one(
                periods
                    .iter()
                    .copied()
                    .filter(|p| p.covers_column(cell.column_index)),
            ) else {
                continue;
            };
            let Some(leaf) = exactly_one(self.cells.iter().filter(|h| {
                h.row_index == header_row && h.covers_column(cell.column_index) && usable(h)
            })) else {
                continue;
            };
            let last = cell.column_index + cell.column_span.saturating_sub(1);
            if !heading.covers_column(last) || !leaf.covers_column(last) {
                continue;
            }
            let Some(period) = column_context(&heading.text, &leaf.text) else {
                continue;
            };
            let Some(amount) = amount(&cell.text).filter(|_| {
                usable(cell)
                    && !self.split_percent(cell)
                    && (cell.text.contains('$')
                        || self.split_dollar(cell, leaf)
                        || inherent_money_metric(&metric.text))
            }) else {
                continue;
            };
            let key = format!("{} | {}", metric.text, period);
            let line = format!("Table cell: {}: {amount} {scale}; {period}", metric.text);
            if line.chars().count() > MAX_FACT_CHARS {
                continue;
            }
            if unique.insert(key.clone(), line).is_some() {
                ambiguous.insert(key);
            }
        }
        unique
            .into_iter()
            .filter(|(key, _)| !ambiguous.contains(key))
            .map(|(_, line)| line)
            .take(MAX_FACTS)
            .collect()
    }

    fn periods(&self) -> Option<(usize, Vec<&Cell>)> {
        let row = self
            .cells
            .iter()
            .find(|cell| cell.column_index > 0 && usable(cell) && PERIOD.is_match(&cell.text))?
            .row_index;
        let cells: Vec<_> = self
            .cells
            .iter()
            .filter(|c| {
                c.row_index == row && c.column_index > 0 && usable(c) && PERIOD.is_match(&c.text)
            })
            .collect();
        Some((row, cells))
    }

    fn scale(&self, period_row: usize) -> Option<String> {
        let caption = self.caption.as_deref().unwrap_or_default();
        let declarations = std::iter::once(caption)
            .chain(self.adjacent_unit_note.as_deref())
            .chain(
                self.cells
                    .iter()
                    .filter(|cell| {
                        cell.column_index == 0 && cell.row_index <= period_row + 1 && usable(cell)
                    })
                    .map(|cell| cell.text.as_str()),
            );
        // A single preposition may govern multiple scales ("in thousands or millions").
        let mut scale = None;
        let mut declared = false;
        for mention in declarations.flat_map(|text| UNIT.captures_iter(text)) {
            let unit = mention["unit"].to_ascii_lowercase();
            if unit == "trillions" || scale.as_ref().is_some_and(|prior| prior != &unit) {
                return None;
            }
            declared |= mention.name("decl").is_some();
            scale = Some(unit);
        }
        let scale = scale.filter(|_| declared)?;
        // A "$" in a data value (or an explicit USD caption) distinguishes
        // dollar tables from counts with a similarly named unit header.
        let usd = caption.to_ascii_uppercase().contains("USD");
        let table_dollars = self.cells.iter().any(|cell| {
            cell.row_index > period_row + 1
                && cell.column_index > 0
                && usable(cell)
                && amount(&cell.text).is_some()
                && (cell.text.contains('$')
                    || self.cells.iter().any(|leaf| {
                        leaf.row_index == period_row + 1
                            && leaf.covers_column(cell.column_index)
                            && usable(leaf)
                            && self.split_dollar(cell, leaf)
                    }))
        });
        (usd || table_dollars).then(|| scale.trim_end_matches('s').to_owned())
    }

    fn split_dollar(&self, amount: &Cell, leaf: &Cell) -> bool {
        self.cells.iter().any(|symbol| {
            symbol.row_index == amount.row_index
                && symbol.column_index + symbol.column_span == amount.column_index
                && leaf.covers_column(symbol.column_index)
                && symbol.text == "$"
                && usable(symbol)
        })
    }

    /// A "%" in its own cell after the value, as "$" sits before one.
    fn split_percent(&self, amount: &Cell) -> bool {
        self.cells.iter().any(|symbol| {
            symbol.row_index == amount.row_index
                && symbol.column_index == amount.column_index + amount.column_span
                && symbol.text == "%"
                && usable(symbol)
        })
    }

    /// Label-only rows below the headers, in row order: section headings
    /// such as "Earnings per share:" that govern the rows beneath them.
    fn sections(&self, header_row: usize) -> Vec<&Cell> {
        let mut sections: Vec<&Cell> = self
            .cells
            .iter()
            .filter(|label| {
                label.column_index == 0
                    && label.row_index > header_row
                    && usable(label)
                    && !self.cells.iter().any(|value| {
                        value.row_index == label.row_index
                            && value.column_index > 0
                            && usable(value)
                    })
            })
            .collect();
        sections.sort_by_key(|section| section.row_index);
        sections
    }

    fn metric(&self, row: usize) -> Option<&Cell> {
        let cell = exactly_one(self.cells.iter().filter(|cell| {
            cell.row_index == row && cell.column_index == 0 && cell.row_span == 1 && usable(cell)
        }))?;
        (!outside_stated_scale(&cell.text)).then_some(cell)
    }
}

/// Summary tables often contain share counts, per-share figures and ratios
/// excluded from the stated scale.
fn outside_stated_scale(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    let lower = lower.trim_end_matches(':').trim_end();
    lower.contains("per share")
        || lower.contains("shares")
        || lower == "eps"
        || lower.contains('%')
        || lower.contains("margin")
        || lower.contains("ratio")
        || lower.contains("percent")
        || lower.contains("number of")
}

fn inherent_money_metric(metric: &str) -> bool {
    // A table-level unit alone can't turn headcount or an unlabeled ratio
    // into currency. Unsigned cells inherit the scale only on monetary rows.
    metric
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "revenue"
                    | "revenues"
                    | "sales"
                    | "income"
                    | "expense"
                    | "expenses"
                    | "loss"
                    | "losses"
                    | "profit"
                    | "cash"
                    | "investments"
                    | "debt"
                    | "liabilities"
                    | "cost"
                    | "costs"
                    | "receivables"
                    | "payables"
            )
        })
}

fn usable(cell: &Cell) -> bool {
    !cell.hidden && cell.nested_table_indices.is_empty() && !cell.text.is_empty()
}

fn exactly_one<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let value = iter.next()?;
    iter.next().is_none().then_some(value)
}

fn column_context(heading: &str, leaf: &str) -> Option<String> {
    let heading = heading.trim_end_matches(',');
    if YEAR.is_match(leaf) && !heading.to_ascii_lowercase().starts_with("as of ") {
        Some(format!("{heading}, {leaf}"))
    } else if heading.to_ascii_lowercase().starts_with("as of ") {
        let basis = BASIS.captures(leaf)?;
        Some(format!("{heading}; {}", &basis[1]))
    } else {
        None
    }
}

fn amount(text: &str) -> Option<String> {
    let captured = RAW_AMOUNT.captures(text)?;
    let outer = captured.name("outer");
    let inner = captured.name("inner");
    if outer.is_some() && inner.is_some() {
        return None;
    }
    let sign = outer.or(inner).map(|m| m.as_str());
    if (sign == Some("(")) != captured.name("close").is_some() {
        return None;
    }
    let sign = if sign.is_some() { "-" } else { "" };
    Some(format!("{sign}${}", &captured["digits"]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cell(row: usize, column: usize, text: &str) -> Value {
        json!({ "rowIndex": row, "columnIndex": column, "text": text })
    }

    fn table(rows: &[(&str, &[&str])]) -> Value {
        let mut cells = vec![
            cell(0, 0, "(in millions, except per share amounts)"),
            json!({ "rowIndex": 0, "columnIndex": 1, "columnSpan": 2, "text": "Year Ended June 30," }),
            cell(1, 1, "2025"),
            cell(1, 3, "2024"),
        ];
        for (index, (label, values)) in rows.iter().enumerate() {
            cells.push(cell(index + 2, 0, label));
            for (column, value) in values.iter().enumerate() {
                cells.push(cell(index + 2, column + 1, value));
            }
        }
        json!({
            "caption": null,
            "adjacentUnitNote": null,
            "rowOffset": 0,
            "columnOffset": 0,
            "hidden": false,
            "omittedCellTextChars": 0,
            "captionOmittedChars": 0,
            "cells": cells,
        })
    }

    #[test]
    fn rows_under_a_per_share_heading_are_not_scaled_into_dollars() {
        let lines = evidence_lines(&table(&[
            ("Net income", &["$88,136"]),
            ("Earnings per share:", &[]),
            ("Basic", &["$11.86"]),
            ("Diluted", &["$11.80"]),
        ]));
        assert_eq!(
            lines,
            ["Table cell: Net income: $88,136 million; Year Ended June 30, 2025"]
        );
    }

    #[test]
    fn a_section_heading_inside_the_scale_keeps_its_rows() {
        let lines = evidence_lines(&table(&[
            ("Operating expenses:", &[]),
            ("Research and development", &["$29,510"]),
        ]));
        assert_eq!(
            lines,
            ["Table cell: Research and development: $29,510 million; Year Ended June 30, 2025"]
        );
    }

    #[test]
    fn a_rate_with_its_percent_sign_in_the_next_cell_is_not_dollars() {
        let lines = evidence_lines(&table(&[
            ("Income before income taxes", &["$107,787"]),
            ("Effective income tax rate", &["21.0", "%"]),
        ]));
        assert_eq!(
            lines,
            ["Table cell: Income before income taxes: $107,787 million; Year Ended June 30, 2025"]
        );
    }
}
