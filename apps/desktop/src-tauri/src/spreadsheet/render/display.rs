//! Projection-side fallback for the spreadsheet format-code contract.
//!
//! The projection's `v` is already engine-formatted, yet the grid still
//! applies `formatSpreadsheetDisplayValue(cell.v, cell.nf)` on both the
//! window fetch and the live `cells_updated` event
//! (useSpreadsheetModelGrid.ts) — because that function exists for values
//! IronCalc has not warmed yet. So the string the USER sees is engine
//! output PLUS this function, and a renderer that skipped it would show raw
//! numbers on exactly the cold windows an agent inspects right after an
//! edit.
//!
//! IronCalc owns the substrate's Excel-compatible formatter. Keep this
//! adapter deliberately thin: imported and authored codes reach it verbatim,
//! while values already rendered by the engine fail numeric parsing and pass
//! through unchanged. The browser adapter in `spreadsheetNumberFormat.ts`
//! consumes the same code contract for cold-grid cells and Vega charts.
//!
//! "Fails numeric parsing" does not hold for General-with-literals codes:
//! the engine renders 12 under `General"0"` as "120", which parses, and a
//! second pass would show "1200". For those codes the adapter renders the
//! stored number (`raw`) instead of the display text, so warm and cold
//! cells give the engine's text exactly once.

use crate::calc::{format_general_with_literals, format_number_with_code};

/// Format a plain numeric projection value with the calculation substrate's
/// Excel-compatible formatter. Already-formatted values return unchanged.
/// `raw` is the cell's stored input form (`SpreadsheetGridCell::raw`).
pub fn format_display_value(value: &str, raw: Option<&str>, number_format: Option<&str>) -> String {
    let Some(number_format) = number_format else {
        return value.to_string();
    };
    if number_format.trim().eq_ignore_ascii_case("general") || number_format.trim().is_empty() {
        return value.to_string();
    }
    if let Some(text) = raw
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|stored| stored.is_finite())
        .and_then(|stored| format_general_with_literals(stored, number_format))
    {
        return text;
    }
    let trimmed = value.trim();
    let Ok(numeric) = trimmed.parse::<f64>() else {
        return value.to_string();
    };
    if !numeric.is_finite() || trimmed.is_empty() {
        return value.to_string();
    }
    if let Some(fraction) = format_fraction(numeric, number_format) {
        return fraction;
    }

    format_number_with_code(numeric, number_format).unwrap_or_else(|| value.to_string())
}

/// IronCalc 0.8.3 deliberately leaves Excel fraction masks unimplemented.
/// Keep that single missing category at this adapter edge instead of growing
/// another general formatter beside the calculation engine.
fn format_fraction(value: f64, code: &str) -> Option<String> {
    let section = code.split(';').next()?;
    let slash = section.find('/')?;
    let denominator_digits = section[slash + 1..]
        .chars()
        .take_while(|character| matches!(character, '?' | '0' | '#'))
        .count();
    if denominator_digits == 0 {
        return None;
    }
    let maximum_denominator = 10usize.pow(denominator_digits as u32) - 1;
    let absolute = value.abs();
    let whole = absolute.trunc() as usize;
    let remainder = absolute - whole as f64;
    let (mut numerator, mut denominator) = (0usize, 1usize);
    let mut best_error = f64::INFINITY;
    for candidate_denominator in 1..=maximum_denominator {
        let candidate_numerator = (remainder * candidate_denominator as f64).round() as usize;
        let error = (remainder - candidate_numerator as f64 / candidate_denominator as f64).abs();
        if error < best_error {
            (numerator, denominator, best_error) =
                (candidate_numerator, candidate_denominator, error);
        }
    }
    let sign = if value < 0.0 { "-" } else { "" };
    if numerator == denominator {
        return Some(format!("{sign}{}", whole + 1));
    }
    if numerator == 0 {
        return Some(format!("{sign}{whole}"));
    }
    Some(format!(
        "{sign}{}{numerator}/{denominator}",
        if whole > 0 {
            format!("{whole} ")
        } else {
            String::new()
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_literals_match_the_browser_contract() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/spreadsheet/general_number_formats.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            // Cold: the display text is the stored value, with or without
            // its raw form on the wire.
            let value = case["value"].as_str().unwrap();
            for raw in [None, Some(value)] {
                assert_eq!(
                    format_display_value(value, raw, case["code"].as_str()),
                    case["expected"].as_str().unwrap(),
                    "{case} raw {raw:?}"
                );
            }
        }
    }

    /// The warm path users see after any recalculation: the engine renders
    /// the cell, then the grid re-applies this adapter. Each fixture row is
    /// checked as a value cell and as a formula result.
    #[test]
    fn general_literals_render_the_same_on_warm_engine_cells() {
        use crate::calc::{CalcEngine, CellScalar, IronCalcEngine};
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/spreadsheet/general_number_formats.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let (value, code) = (
                case["value"].as_str().unwrap(),
                case["code"].as_str().unwrap(),
            );
            let mut engine = IronCalcEngine::new_empty().unwrap();
            engine.set_input(0, 1, 1, value).unwrap();
            engine.set_input(0, 1, 2, "=A1").unwrap();
            for col in [1, 2] {
                engine.set_cell_number_format(0, 1, col, code).unwrap();
            }
            engine.evaluate();
            for col in [1, 2] {
                if value.parse::<f64>().is_ok() {
                    assert!(
                        matches!(engine.cell_value(0, 1, col).unwrap(), CellScalar::Number(_)),
                        "{case} col {col} is not a number"
                    );
                }
                let warm = engine.formatted_value(0, 1, col).unwrap();
                assert_eq!(
                    format_display_value(&warm, Some(value), Some(code)),
                    case["expected"].as_str().unwrap(),
                    "{case} col {col}: engine rendered {warm:?}"
                );
            }
        }
    }

    #[test]
    fn format_display_value_matches_the_typescript_table() {
        // Cases copied from apps/desktop/src/lib/spreadsheetDisplayFormat.test.ts.
        assert_eq!(
            format_display_value("198.9", None, Some("$#,##0.00")),
            "$198.90"
        );
        assert_eq!(
            format_display_value("-198.9", None, Some("$#,##0.00;($#,##0.00)")),
            "($198.90)"
        );
        assert_eq!(format_display_value("0.07", None, Some("0.0%")), "7.0%");
        assert_eq!(
            format_display_value("66731082", None, Some("#,##0")),
            "66,731,082"
        );
        assert_eq!(
            format_display_value("42372", None, Some("mm-dd-yy")),
            "01-03-16"
        );
        assert_eq!(
            format_display_value("42372", None, Some("dd-mmm-yyyy")),
            "03-Jan-2016"
        );

        // "does not double-format engine-rendered values"
        assert_eq!(
            format_display_value("$198.90", None, Some("$#,##0.00")),
            "$198.90"
        );
        assert_eq!(format_display_value("7.0%", None, Some("0.0%")), "7.0%");
    }

    #[test]
    fn general_and_absent_formats_pass_the_value_through() {
        assert_eq!(format_display_value("1234.5", None, None), "1234.5");
        assert_eq!(
            format_display_value("1234.5", None, Some("General")),
            "1234.5"
        );
        assert_eq!(
            format_display_value("Revenue", None, Some("#,##0")),
            "Revenue"
        );
        assert_eq!(
            format_display_value("#DIV/0!", None, Some("#,##0")),
            "#DIV/0!"
        );
    }

    #[test]
    fn negative_in_parens_is_non_negotiable() {
        // The master plan calls this out by name; a minus sign where the
        // model asked for parens is a formatting defect the agent must see.
        assert_eq!(
            format_display_value("-1234", None, Some("#,##0;(#,##0)")),
            "(1,234)"
        );
        // With no negative section, the sign falls back to a leading minus.
        assert_eq!(format_display_value("-1234", None, Some("#,##0")), "-1,234");
    }

    #[test]
    fn bracketed_currency_wins_over_a_bare_symbol() {
        assert_eq!(
            format_display_value("1234.5", None, Some("[$€-x]#,##0.00")),
            "€1,234.50"
        );
    }

    #[test]
    fn substrate_formatter_covers_the_authored_categories() {
        assert_eq!(
            format_display_value("1234.5", None, Some("#,##0.0")),
            "1,234.5"
        );
        assert_eq!(format_display_value("0.125", None, Some("0.0%")), "12.5%");
        assert_eq!(
            format_display_value("1234567", None, Some("0.00E+00")),
            "1.23E+06"
        );
        assert_eq!(format_display_value("1.25", None, Some("# ?/?")), "1 1/4");
        assert_eq!(
            format_display_value("40982", None, Some("yyyy-mm-dd")),
            "2012-03-14"
        );
        assert_eq!(
            format_display_value("0.5625", None, Some("h:mm AM/PM")),
            "1:30 PM"
        );
    }
}
