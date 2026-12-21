//! Rust port of `apps/desktop/src/lib/autoColor.ts` (plus the two helpers
//! it leans on: `formulaHasSheetReference` in `formulaRewrite.ts` and
//! `isNumericInput` in `cellTextColor.ts`).
//!
//! AutoColor is a default-ON display lens in the grid: while it is enabled
//! it OWNS the visible font colour, temporarily overriding an imported
//! explicit `st.fc` without mutating it. So a renderer that honoured only
//! `st.fc` would disagree with the screen on every formula cell.
//!
//! The test table is `autoColor.test.ts`, ported case for case.

use super::tokens::{
    AUTOCOLOR_CROSS_SHEET, AUTOCOLOR_EXTERNAL, AUTOCOLOR_FORMULA, AUTOCOLOR_INPUT,
};

/// Skip a string literal starting at `index` (which points at the opening
/// quote), returning the index just past the closing quote. `""` escapes an
/// embedded quote.
fn skip_string_literal(chars: &[char], index: usize) -> usize {
    let mut index = index + 1;
    while index < chars.len() {
        if chars[index] == '"' {
            if chars.get(index + 1) == Some(&'"') {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    index
}

/// True when the formula references another workbook: a `[...]` qualifier
/// outside string literals (`[Book1.xlsx]Sheet1!A1`).
pub fn formula_has_external_workbook_ref(formula: &str) -> bool {
    let chars: Vec<char> = formula.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '"' {
            index = skip_string_literal(&chars, index);
            continue;
        }
        if chars[index] == '[' {
            return true;
        }
        index += 1;
    }
    false
}

/// True when the formula references another sheet: a `!` followed by an
/// identifier start, outside string literals.
pub fn formula_has_sheet_reference(formula: &str) -> bool {
    let chars: Vec<char> = formula.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '"' {
            index = skip_string_literal(&chars, index);
            continue;
        }
        if chars[index] == '!' {
            let next = chars.get(index + 1).copied().unwrap_or('\0');
            if next.is_ascii_alphabetic() || next == '_' || next == '$' {
                return true;
            }
        }
        index += 1;
    }
    false
}

/// A display value that reads as a hardcoded number ("1,234.5", "4.0%", "$12").
pub fn is_numeric_input(value: &str) -> bool {
    let cleaned: String = value
        .trim()
        .strip_prefix('$')
        .unwrap_or(value.trim())
        .to_string();
    let cleaned = cleaned
        .strip_suffix('%')
        .unwrap_or(&cleaned)
        .replace(',', "");
    if cleaned.is_empty() || cleaned == "-" {
        return false;
    }
    // JS `Number("")` is 0 and `Number(" 1 ")` is 1; both are already
    // handled above and by the trim, so a plain parse is equivalent here.
    cleaned.parse::<f64>().is_ok()
}

/// The AutoColor font colour for one cell, or `None` to leave it untouched.
///
/// Precedence inside formulas: external workbook > cross-sheet > same-sheet
/// (an external ref always also contains a `!`). For constants the engine
/// `t` discriminant is authoritative when present — a TEXT cell displaying
/// "10%" is not an input — and the display heuristic serves only legacy
/// rows without a type.
pub fn auto_color_for(
    value: &str,
    formula: Option<&str>,
    value_type: Option<&str>,
) -> Option<&'static str> {
    if let Some(formula) = formula.filter(|f| !f.is_empty()) {
        if formula_has_external_workbook_ref(formula) {
            return Some(AUTOCOLOR_EXTERNAL);
        }
        if formula_has_sheet_reference(formula) {
            return Some(AUTOCOLOR_CROSS_SHEET);
        }
        return Some(AUTOCOLOR_FORMULA);
    }
    match value_type {
        Some("n") => Some(AUTOCOLOR_INPUT),
        Some(_) => None,
        None => is_numeric_input(value).then_some(AUTOCOLOR_INPUT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_workbook_detection_matches_the_typescript_table() {
        assert!(formula_has_external_workbook_ref(
            "='[Book1.xlsx]Inputs'!B4"
        ));
        assert!(formula_has_external_workbook_ref("=[1]Sheet1!A1*2"));
        // "ignores brackets inside string literals"
        assert!(!formula_has_external_workbook_ref(
            "=IF(A1>0, \"[open]\", \"closed\")"
        ));
        // An escaped quote ("") must not end the literal early.
        assert!(!formula_has_external_workbook_ref(
            "=\"say \"\"[hi]\"\" now\""
        ));
        assert!(!formula_has_external_workbook_ref("=SUM(A1:A9)"));
        assert!(!formula_has_external_workbook_ref("=Inputs!B4"));
    }

    #[test]
    fn autocolor_classification_matches_the_typescript_table() {
        // "colors numeric constants blue via the t discriminant"
        assert_eq!(
            auto_color_for("389.9", None, Some("n")),
            Some(AUTOCOLOR_INPUT)
        );
        // "trusts t over the display value: numeric-looking TEXT is untouched"
        assert_eq!(auto_color_for("10%", None, Some("s")), None);
        assert_eq!(auto_color_for("TRUE", None, Some("b")), None);
        assert_eq!(auto_color_for("#DIV/0!", None, Some("e")), None);
        // "falls back to the display heuristic on legacy rows without t"
        assert_eq!(auto_color_for("1,234.5", None, None), Some(AUTOCOLOR_INPUT));
        assert_eq!(auto_color_for("Revenue", None, None), None);
        // "colors same-sheet formulas black"
        assert_eq!(
            auto_color_for("12", Some("=A1*B1"), Some("n")),
            Some(AUTOCOLOR_FORMULA)
        );
        // "colors cross-sheet formulas green"
        assert_eq!(
            auto_color_for("12", Some("=Inputs!B4*2"), None),
            Some(AUTOCOLOR_CROSS_SHEET)
        );
        // "colors external-workbook formulas purple (beats cross-sheet)"
        assert_eq!(
            auto_color_for("12", Some("='[FY26 Model.xlsx]DCF'!B4"), None),
            Some(AUTOCOLOR_EXTERNAL)
        );
    }

    #[test]
    fn sheet_reference_detection_skips_string_literals() {
        assert!(formula_has_sheet_reference("=Inputs!B4"));
        assert!(formula_has_sheet_reference("='Q1 Data'!$B$4"));
        assert!(!formula_has_sheet_reference("=SUM(A1:A9)"));
        assert!(!formula_has_sheet_reference("=IF(A1,\"yes!Sheet\",\"no\")"));
        // A bare "!" with nothing identifier-like after it is not a ref.
        assert!(!formula_has_sheet_reference("=A1<>B1&\"!\""));
    }

    #[test]
    fn numeric_input_heuristic_matches_the_typescript() {
        assert!(is_numeric_input("1,234.5"));
        assert!(is_numeric_input("$12"));
        assert!(is_numeric_input("4.0%"));
        assert!(is_numeric_input("-5"));
        assert!(!is_numeric_input(""));
        assert!(!is_numeric_input("-"));
        assert!(!is_numeric_input("Revenue"));
    }
}
