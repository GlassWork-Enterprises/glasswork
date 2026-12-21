//! Bounded verification of explicit numeric cell predicates against captured
//! query rows. This is not a natural-language entailment engine: only the
//! documented grammar below is evaluated; other numeric cell claims remain uncertain.
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub(super) const GUIDANCE: &str = "Numeric-cell verification is bounded: use an explicit cell reference (sheet!cell when ambiguous), one relation (is, equals, contains, is not, does not equal, is greater than, is less than, is at least, is at most, =, !=, >, <, >=, <=), and a plain decimal per cited claim. Only unique numeric rows from a fresh named cell_range query are evaluated. Units, arithmetic, compound claims and general prose are not verified by this check; qualify uncertainty rather than treating a citation as proof.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CapturedCell {
    pub sheet: String,
    pub cell: String,
    pub value: String,
    pub value_type: String,
    pub quote: String,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, PartialEq)]
pub(super) enum CellClaimSupport {
    NotApplicable,
    Supported(usize),
    Contradicted,
    Uncertain,
}

/// Recognizes `[heading:] [Workbook name] [sheet!]cell relation decimal`.
/// Relations: is/equals/contains/=, is not/does not equal/!=, >/< and
/// greater/less than, at least/at most (including >=/<=). No units, arithmetic,
/// extra clauses, localized numbers, or inferred document aliases are verified.
/// An unqualified cell must identify exactly one captured row.
pub(super) fn assess(claim: &str, cells: &[CapturedCell]) -> CellClaimSupport {
    use CellClaimSupport::*;
    static CELL: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r"(?i)\b[a-z]{1,3}[1-9][0-9]*\b").unwrap());
    static PREDICATE: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^\s*(?:(?P<heading>[^.!?;:\r\n]+):\s*)?(?:workbook\s+[a-z0-9_-]+\s+)?",
            r"(?:(?P<sheet>'[^']+'|[a-z_][a-z0-9_-]*)!)?",
            r"(?P<cell>[a-z]{1,3}[1-9][0-9]*)\s*",
            r"(?P<op>is\s+not\s+equal\s+to|does\s+not\s+equal|is\s+not|",
            r"is\s+greater\s+than|is\s+less\s+than|is\s+at\s+least|is\s+at\s+most|",
            r"equals|contains|is|!=|>=|<=|=|>|<)\s*",
            r"(?P<value>[+-]?(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+))\s*[.!]?\s*$"
        ))
        .unwrap()
    });
    if !CELL.is_match(claim) {
        return NotApplicable;
    }
    // A prior marker can leave a sentence separator before the next claim.
    let claim = claim.trim().trim_start_matches('.').trim();
    let Some(parsed) = PREDICATE.captures(claim) else {
        // This verifier owns numeric predicates, not text-cell prose. Ignore
        // the subject coordinate digits when deciding whether a numerical claim exists.
        return if CELL
            .replacen(claim, 1, " ")
            .chars()
            .any(|ch| ch.is_ascii_digit())
        {
            Uncertain
        } else {
            NotApplicable
        };
    };
    if parsed
        .name("heading")
        .is_some_and(|heading| heading.as_str().chars().any(|ch| ch.is_ascii_digit()))
    {
        return Uncertain;
    }
    let cell = &parsed["cell"];
    let sheet = parsed.name("sheet").map(|s| s.as_str().trim_matches('\''));
    let matching = cells
        .iter()
        .enumerate()
        .filter(|(_, captured)| {
            captured.cell.eq_ignore_ascii_case(cell) && sheet.is_none_or(|s| captured.sheet == s)
        })
        .collect::<Vec<_>>();
    let [(index, captured)] = matching.as_slice() else {
        return Uncertain;
    };
    if captured.value_type != "n" {
        return Uncertain;
    }
    let Ok(actual) = captured.value.parse::<Decimal>() else {
        return Uncertain;
    };
    let Ok(expected) = parsed["value"].parse::<Decimal>() else {
        return Uncertain;
    };
    let op = parsed["op"]
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let supported = match op.as_str() {
        "is" | "equals" | "contains" | "=" => actual == expected,
        "is not" | "is not equal to" | "does not equal" | "!=" => actual != expected,
        "is greater than" | ">" => actual > expected,
        "is less than" | "<" => actual < expected,
        "is at least" | ">=" => actual >= expected,
        "is at most" | "<=" => actual <= expected,
        _ => return Uncertain,
    };
    if supported {
        Supported(*index)
    } else {
        Contradicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cell() -> CapturedCell {
        CapturedCell {
            sheet: "Revenue".into(),
            cell: "B2".into(),
            value: "43".into(),
            value_type: "n".into(),
            quote: "captured row".into(),
            start: 0,
            end: 12,
        }
    }
    #[test]
    fn predicates_use_values_and_relations_not_shared_keywords() {
        let cells = [cell()];
        for claim in [
            "B2 is 43",
            "Current live cells: Workbook A B2 is 43",
            "Revenue!B2 is at least 43",
            "B2 is greater than 40",
            "B2 is less than 44",
            "B2 is not 99",
            "B2 != 99",
            "B2 <= 43",
        ] {
            assert_eq!(
                assess(claim, &cells),
                CellClaimSupport::Supported(0),
                "{claim}"
            );
        }
        for claim in [
            "B2 is not 43",
            "B2 does not equal 43",
            "B2 is 99",
            "B2 > 43",
            "B2 is at most 42",
            "B2 != 43",
        ] {
            assert_eq!(
                assess(claim, &cells),
                CellClaimSupport::Contradicted,
                "{claim}"
            );
        }
    }
    #[test]
    fn ambiguous_or_unsupported_inputs_are_not_verified() {
        let cells = [cell()];
        for claim in [
            "B2 is not only 43 but growing",
            "B2 is 43%",
            "B2 is 43 and profits are excellent",
            "B2 is approximately 43",
            "B2 is 99: B2 is 43",
            "Other!B2 is 43",
            "C2 is 43",
        ] {
            assert_eq!(
                assess(claim, &cells),
                CellClaimSupport::Uncertain,
                "{claim}"
            );
        }
        assert_eq!(
            assess("Revenue grew in the period", &cells),
            CellClaimSupport::NotApplicable
        );
        assert_eq!(
            assess("A2 contains Workbook A", &cells),
            CellClaimSupport::NotApplicable
        );
        assert_eq!(assess("B2 isn't43", &cells), CellClaimSupport::Uncertain);
        assert_eq!(
            assess("B2 is 43", &[cell(), cell()]),
            CellClaimSupport::Uncertain
        );
        let mut text = cell();
        text.value_type = "s".into();
        assert_eq!(assess("B2 is 43", &[text]), CellClaimSupport::Uncertain);
        let mut formatted = cell();
        formatted.value = "$43.00".into();
        assert_eq!(
            assess("B2 is 43", &[formatted]),
            CellClaimSupport::Uncertain
        );
    }
}
