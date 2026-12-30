//! Formula conformance corpus runner.
//!
//! Loads JSON fixtures from `fixtures/formula_conformance/` and drives the
//! [`CalcEngine`] trait only — never IronCalc types — so the corpus survives
//! an engine swap. Expected values encode **Excel** semantics; where the
//! current engine disagrees with Excel the case carries `known_fail: true`,
//! and that divergence list is the point of the suite. A `known_fail` case
//! that starts passing fails the test so it gets promoted.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

use super::{CalcEngine, CellScalar, IronCalcEngine};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    cells: BTreeMap<String, String>,
    expect: Expect,
    #[serde(default)]
    known_fail: bool,
}

/// Exactly one of `value`, `formatted`, or `error` must be set.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Expect {
    cell: String,
    value: Option<CellScalar>,
    formatted: Option<String>,
    error: Option<String>,
}

/// Parse an A1-style reference like `"B12"` into 1-based `(row, col)`.
/// Returns `Err` (not panic) so a malformed reference counts as the case's
/// expectation not holding instead of aborting the whole category.
fn parse_a1(reference: &str) -> Result<(i32, i32), String> {
    let letters: String = reference
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let digits = &reference[letters.len()..];
    if letters.is_empty() || digits.is_empty() {
        return Err(format!("bad A1 reference: {reference}"));
    }
    let col = letters.chars().fold(0i32, |acc, c| {
        acc * 26 + (c.to_ascii_uppercase() as i32 - 'A' as i32 + 1)
    });
    let row: i32 = digits
        .parse()
        .map_err(|_| format!("bad A1 reference: {reference}"))?;
    Ok((row, col))
}

/// 1e-9 relative tolerance, with an absolute floor of 1e-9 near zero.
fn numbers_match(expected: f64, actual: f64) -> bool {
    (expected - actual).abs() <= 1e-9 * expected.abs().max(actual.abs()).max(1.0)
}

fn scalars_match(expected: &CellScalar, actual: &CellScalar) -> bool {
    match (expected, actual) {
        (CellScalar::Number(e), CellScalar::Number(a)) => numbers_match(*e, *a),
        _ => expected == actual,
    }
}

/// Run one case on a fresh engine. `Err` describes why the expectation did
/// not hold (setup failures count as the expectation not holding, so a
/// `known_fail` case may fail at parse time).
fn check_case(case: &Case) -> Result<(), String> {
    let mut engine = IronCalcEngine::new_empty().map_err(|e| format!("engine init: {e}"))?;
    for (reference, input) in &case.cells {
        let (row, col) = parse_a1(reference)?;
        engine
            .set_input(0, row, col, input)
            .map_err(|e| format!("set_input {reference}: {e}"))?;
    }
    engine.evaluate();
    let (row, col) = parse_a1(&case.expect.cell)?;
    match (
        &case.expect.value,
        &case.expect.formatted,
        &case.expect.error,
    ) {
        (Some(expected), None, None) => {
            let actual = engine
                .cell_value(0, row, col)
                .map_err(|e| format!("cell_value: {e}"))?;
            if scalars_match(expected, &actual) {
                Ok(())
            } else {
                Err(format!("expected {expected:?}, got {actual:?}"))
            }
        }
        (None, Some(expected), None) => {
            let actual = engine
                .formatted_value(0, row, col)
                .map_err(|e| format!("formatted_value: {e}"))?;
            if *expected == actual {
                Ok(())
            } else {
                Err(format!("expected formatted {expected:?}, got {actual:?}"))
            }
        }
        (None, None, Some(code)) => {
            let actual = engine
                .cell_value(0, row, col)
                .map_err(|e| format!("cell_value: {e}"))?;
            if actual == CellScalar::Error(code.clone()) {
                Ok(())
            } else {
                Err(format!("expected error {code:?}, got {actual:?}"))
            }
        }
        _ => panic!(
            "case {}: expect must set exactly one of value/formatted/error",
            case.name
        ),
    }
}

fn run_category(category: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/formula_conformance")
        .join(format!("{category}.json"));
    let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let cases: Vec<Case> =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
    assert!(!cases.is_empty(), "{category}: empty fixture");

    let mut failures = Vec::new();
    let mut known_fail_count = 0usize;
    for case in &cases {
        match (case.known_fail, check_case(case)) {
            (false, Ok(())) => {}
            (false, Err(why)) => failures.push(format!("{}: {why}", case.name)),
            (true, Err(_)) => known_fail_count += 1,
            (true, Ok(())) => failures.push(format!(
                "{}: known_fail case now passes — promote this case to passing",
                case.name
            )),
        }
    }
    println!(
        "conformance {category}: {} cases, {} passing, {} known_fail",
        cases.len(),
        cases.len() - known_fail_count - failures.len(),
        known_fail_count
    );
    assert!(
        failures.is_empty(),
        "{category} conformance failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn a_single_criterion_in_a_list_matches_the_scalar_result() {
    for (function, expected) in [
        ("SUMIF", 8.),
        ("SUMIFS", 8.),
        ("COUNTIF", 2.),
        ("COUNTIFS", 2.),
        ("AVERAGEIF", 4.),
        ("AVERAGEIFS", 4.),
        ("MINIFS", 3.),
        ("MAXIFS", 5.),
    ] {
        for criterion in ["1", "{1}", "D1:D1"] {
            let args = match function {
                "SUMIF" | "AVERAGEIF" => format!("A1:A3,{criterion},B1:B3"),
                "COUNTIF" | "COUNTIFS" => format!("A1:A3,{criterion}"),
                _ => format!("B1:B3,A1:A3,{criterion}"),
            };
            let case = Case {
                name: format!("{function}({args})"),
                cells: BTreeMap::from([
                    ("A1".into(), "1".into()),
                    ("A2".into(), "2".into()),
                    ("A3".into(), "1".into()),
                    ("B1".into(), "3".into()),
                    ("B2".into(), "99".into()),
                    ("B3".into(), "5".into()),
                    ("D1".into(), "1".into()),
                    ("E1".into(), format!("={function}({args})")),
                ]),
                expect: Expect {
                    cell: "E1".into(),
                    value: Some(CellScalar::Number(expected)),
                    formatted: None,
                    error: None,
                },
                known_fail: false,
            };
            check_case(&case).unwrap_or_else(|error| panic!("{}: {error}", case.name));
        }
    }
}

#[test]
fn math_aggregation() {
    run_category("math_aggregation");
}

#[test]
fn logical() {
    run_category("logical");
}

#[test]
fn lookup_reference() {
    run_category("lookup_reference");
}

#[test]
fn financial() {
    run_category("financial");
}

#[test]
fn dates() {
    run_category("dates");
}

#[test]
fn text() {
    run_category("text");
}

#[test]
fn statistical() {
    run_category("statistical");
}

#[test]
fn information() {
    run_category("information");
}

#[test]
fn dynamic_arrays() {
    run_category("dynamic_arrays");
}

#[test]
fn parses_a1_references() {
    assert_eq!(parse_a1("A1"), Ok((1, 1)));
    assert_eq!(parse_a1("B12"), Ok((12, 2)));
    assert_eq!(parse_a1("Z9"), Ok((9, 26)));
    assert_eq!(parse_a1("AA1"), Ok((1, 27)));
    assert_eq!(parse_a1("AB100"), Ok((100, 28)));
    assert!(parse_a1("12").is_err());
    assert!(parse_a1("ABC").is_err());
}
