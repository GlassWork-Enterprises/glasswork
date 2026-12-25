// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3, which does not have it; see
// ../../PATCHES.md (patches 13 and 14).
#![allow(clippy::unwrap_used)]

use crate::test::util::new_empty_model;

/// The model re-reads its stored formulas when sheets change.
#[test]
fn values_survive_a_sheet_change() {
    let formulas = [
        ("=(A1+2)%", "0.1"),
        ("=(\"x\"&(1<>2))", "xTRUE"),
        ("=((\"a\"<1)>2)", "TRUE"),
        ("=(1<2)=(3<4)", "TRUE"),
        ("=(\"1\"&\"2\")+3", "15"),
        ("=(\"1\"&\"2\")*3", "36"),
        ("=-(\"1\"&\"2\")", "-12"),
        ("=-(1<2)", "-1"),
        ("=1E16+(-1E16+1)", "0"),
    ];
    let mut model = new_empty_model();
    model._set("A1", "8");
    for (index, (formula, _)) in formulas.iter().enumerate() {
        model._set(&format!("B{}", index + 1), formula);
    }
    model.evaluate();
    let values = |model: &crate::model::Model| -> Vec<String> {
        (1..=formulas.len())
            .map(|row| model._get_text(&format!("Sheet1!B{row}")))
            .collect()
    };
    let expected: Vec<&str> = formulas.iter().map(|(_, value)| *value).collect();
    assert_eq!(values(&model), expected);
    model.new_sheet();
    assert_eq!(values(&model), expected);
}

/// Cells whose formulas print alike share one tree.
#[test]
fn formulas_that_differ_only_in_parentheses_stay_apart() {
    let mut model = new_empty_model();
    model._set("A1", "8");
    model._set("B1", "=A1+2%");
    model._set("B2", "=($A$1+2)%");
    model._set("B3", "=$A$1+2%");
    model.evaluate();
    assert_eq!(model._get_text("B1"), "8.02");
    assert_eq!(model._get_text("B2"), "0.1");
    assert_eq!(model._get_text("B3"), "8.02");
}

#[test]
fn arithmetic_without_a_finite_result_is_an_error() {
    let mut model = new_empty_model();
    for (cell, formula) in [
        ("A1", "=IFERROR((-8)^0.5,42)"),
        ("A2", "=ISERROR(10^400)"),
        ("A3", "=1/(0^-1)"),
        ("A4", "=10^400"),
        ("A5", "=0^0"),
        ("A6", "=(-8)^0.5"),
        ("A7", "=IFERROR(1E308*10,42)"),
        ("A8", "=IFERROR(1E308+1E308,42)"),
        ("A9", "=IFERROR(-1E308-1E308,42)"),
        ("A10", "=IFERROR(1E308/0.1,42)"),
        ("A11", "=SUM(IFERROR({-8,4}^0.5,42))"),
        // The function follows the operator.
        ("B3", "=POWER(0,-1)"),
        ("B4", "=POWER(10,400)"),
        ("B5", "=POWER(0,0)"),
        ("B6", "=POWER(-8,0.5)"),
        // Finite results are untouched.
        ("C1", "=2^10"),
        ("C2", "=5^0"),
        ("C3", "=(-2)^3"),
        ("C4", "=0^2"),
        ("C5", "=10^-400"),
    ] {
        model._set(cell, formula);
    }
    model.evaluate();
    for (cell, value) in [
        ("A1", "42"),
        ("A2", "TRUE"),
        ("A3", "#DIV/0!"),
        ("A4", "#NUM!"),
        ("A5", "#NUM!"),
        ("A6", "#NUM!"),
        ("A7", "42"),
        ("A8", "42"),
        ("A9", "42"),
        ("A10", "42"),
        ("A11", "44"),
        ("B3", "#DIV/0!"),
        ("B4", "#NUM!"),
        ("B5", "#NUM!"),
        ("B6", "#NUM!"),
        ("C1", "1024"),
        ("C2", "1"),
        ("C3", "-8"),
        ("C4", "0"),
        ("C5", "0"),
    ] {
        assert_eq!(model._get_text(cell), value, "{cell}");
    }
}
