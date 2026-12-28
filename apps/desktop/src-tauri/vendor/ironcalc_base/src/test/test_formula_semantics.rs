// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3, which does not have it; see
// ../../PATCHES.md (patch 15 onwards).
#![allow(clippy::unwrap_used)]

use crate::test::util::new_empty_model;

/// Evaluates each formula in its own cell (column Z) beside the given inputs
/// and compares what the cell shows.
fn check(inputs: &[(&str, &str)], cases: &[(&str, &str)]) {
    let mut model = new_empty_model();
    for (cell, value) in inputs {
        model._set(cell, value);
    }
    for (index, (formula, _)) in cases.iter().enumerate() {
        model._set(&format!("Z{}", index + 1), formula);
    }
    model.evaluate();
    let mut failures = Vec::new();
    for (index, (formula, expected)) in cases.iter().enumerate() {
        let actual = model._get_text(&format!("Z{}", index + 1));
        if actual != *expected {
            failures.push(format!("{formula}: expected {expected}, got {actual}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// Patch 15

const REFERENCED_TEXT: &[(&str, &str)] = &[
    ("A1", "a"),
    ("A2", "TRUE"),
    ("A3", "'5"),
    ("A4", "2"),
    ("A5", "'TRUE"),
];

#[test]
fn max_and_min_convert_direct_arguments() {
    check(
        &[],
        &[
            (r#"=MAX(1,"a")"#, "#VALUE!"),
            (r#"=MIN(1,"a")"#, "#VALUE!"),
            (r#"=MAX(1,"")"#, "#VALUE!"),
            (r#"=MAX(1,"nan")"#, "#VALUE!"),
            (r#"=MAX(1,"inf")"#, "#VALUE!"),
            (r#"=MAX(1,"5")"#, "5"),
            (r#"=MIN(1,"-5")"#, "-5"),
            ("=MAX(0,TRUE)", "1"),
            ("=MIN(1,FALSE)", "0"),
            ("=MAX(0,2>1)", "1"),
            (r#"=MAX(1,"a"&"b")"#, "#VALUE!"),
            (r#"=MAX(1,IF(TRUE,"a",A1))"#, "#VALUE!"),
            ("=MAX()", "0"),
        ],
    );
}

#[test]
fn max_and_min_ignore_referenced_text_and_booleans() {
    check(
        REFERENCED_TEXT,
        &[
            ("=MAX(1,A1)", "1"),
            ("=MIN(1,A1)", "1"),
            ("=MAX(0,A2)", "0"),
            ("=MAX(1,A3)", "1"),
            ("=MAX(A1:A5)", "2"),
            ("=MIN(A1:A5)", "2"),
            (r#"=MAX({1,"a",TRUE,"5"})"#, "1"),
            // No numbers at all
            ("=MAX(A1)", "0"),
            ("=MIN(A1:A3)", "0"),
            (r#"=MAX({"a"})"#, "0"),
            // Functions and operators that return a reference
            ("=MAX(1,INDEX(A1:A5,1))", "1"),
            ("=MAX(1,OFFSET(A4,-3,0))", "1"),
            ("=MAX(1,INDIRECT(\"A1\"))", "1"),
            ("=MAX(1,CHOOSE(2,5,A1))", "1"),
            ("=MAX(1,IF(TRUE,A1,5))", "1"),
            ("=MAX(1,IF(FALSE,5,A1))", "1"),
            ("=MAX(1,XLOOKUP(2,A4:A4,A1:A1))", "1"),
            ("=MAX(1,LET(x,A1,MAX(3,x)))", "3"),
            ("=MAX(1,1/0)", "#DIV/0!"),
        ],
    );
}

#[test]
fn defined_names_count_as_references() {
    let mut model = new_empty_model();
    model._set("A1", "a");
    model
        .new_defined_name("label", None, "Sheet1!$A$1")
        .unwrap();
    model._set("B1", "=MAX(1,label)");
    model._set("B2", "=OR(label,TRUE)");
    model.evaluate();
    assert_eq!(model._get_text("B1"), *"1");
    assert_eq!(model._get_text("B2"), *"TRUE");
}

#[test]
fn and_or_xor_reject_direct_text() {
    check(
        REFERENCED_TEXT,
        &[
            (r#"=OR("x",TRUE)"#, "#VALUE!"),
            (r#"=AND("x",TRUE)"#, "#VALUE!"),
            (r#"=XOR("x",TRUE)"#, "#VALUE!"),
            (r#"=AND(TRUE,"x")"#, "#VALUE!"),
            (r#"=OR("true",FALSE)"#, "TRUE"),
            (r#"=AND("FALSE",TRUE)"#, "FALSE"),
            // Referenced text is ignored, whatever it says
            ("=OR(A1,TRUE)", "TRUE"),
            ("=AND(A1,TRUE)", "TRUE"),
            ("=XOR(A1,TRUE)", "TRUE"),
            ("=OR(A5,FALSE)", "FALSE"),
            ("=AND(A1:A2)", "TRUE"),
            ("=OR(INDEX(A1:A5,1),TRUE)", "TRUE"),
            (r#"=AND({"x",TRUE})"#, "TRUE"),
            ("=AND(A1)", "#VALUE!"),
        ],
    );
}

// Patch 16

#[test]
fn function_results_that_overflow_are_errors() {
    check(
        &[("A1", "=EXP(1000)"), ("A2", "1"), ("A3", "1E308")],
        &[
            (r#"=IFERROR(EXP(1000),"e")"#, "e"),
            (r#"=IFERROR(SUM(1E308,1E308),"e")"#, "e"),
            (r#"=IFERROR(PRODUCT(1E308,10),"e")"#, "e"),
            ("=EXP(1000)", "#NUM!"),
            ("=ISERROR(EXP(1000))", "TRUE"),
            ("=ISNUMBER(EXP(1000))", "FALSE"),
            ("=MAX(5,EXP(1000))", "#NUM!"),
            ("=MIN(5,EXP(1000))", "#NUM!"),
            ("=MAX(A1:A2)", "#NUM!"),
            ("=SUM(A3,A3)", "#NUM!"),
            ("=COUNT(A1:A2)", "1"),
            // Element by element in arrays
            (r#"=SUM(IFERROR(EXP({1000,0}),5))"#, "6"),
            ("=MAX(EXP({0,1000}))", "#NUM!"),
            ("=EXP(0)", "1"),
        ],
    );
}

#[test]
fn one_overflowing_element_leaves_the_others() {
    let mut model = new_empty_model();
    model._set("A1", "=EXP({0,1000,0})");
    model.evaluate();
    assert_eq!(model._get_text("A1"), *"1");
    assert_eq!(model._get_text("B1"), *"#NUM!");
    assert_eq!(model._get_text("C1"), *"1");
}

// Patch 17

#[test]
fn numbers_become_text_at_fifteen_digits() {
    check(
        &[("A1", "=1/3"), ("A2", "=0.1+0.2"), ("A3", "x")],
        &[
            (r#"=1/3&"""#, "0.333333333333333"),
            (r#"=0.1+0.2&"""#, "0.3"),
            (r#"=1E21&"""#, "1E+21"),
            (r#"=-1/3&"""#, "-0.333333333333333"),
            (r#"=0.00001&"""#, "0.00001"),
            (r#"=1/30000&"""#, "3.33333333333333E-05"),
            (r#"=-0&"""#, "0"),
            (r#"=1234567&"""#, "1234567"),
            ("=A1&A3", "0.333333333333333x"),
            (
                r#"=CONCAT(A1,"|",A1:A2)"#,
                "0.333333333333333|0.3333333333333330.3",
            ),
            ("=CONCATENATE(1/3,A3)", "0.333333333333333x"),
            (
                r#"=TEXTJOIN("|",TRUE,1/3,A1:A2)"#,
                "0.333333333333333|0.333333333333333|0.3",
            ),
            ("=LEN(1/3)", "17"),
            ("=LEFT(0.1+0.2,5)", "0.3"),
            ("=TRIM(0.1+0.2)", "0.3"),
            ("=VALUETOTEXT(0.1+0.2)", "0.3"),
            ("=ARRAYTOTEXT(A1:A2)", "0.333333333333333, 0.3"),
            ("=UPPER(1/3)", "0.333333333333333"),
            (r#"=INDEX({1,2}/3&"",1)"#, "0.333333333333333"),
            ("=SUBSTITUTE(1/3,\".\",\",\")", "0,333333333333333"),
            // Functions that read the text back
            ("=NUMBERVALUE(1/30000)*30000", "1"),
            ("=IMREAL(1/3)=1/3", "TRUE"),
            ("=IMCOS(1/30000)", "0.999999999444444"),
            // The number itself is unchanged
            ("=A1*3=1", "TRUE"),
            ("=A1-0.333333333333333>0", "TRUE"),
        ],
    );
}

#[test]
fn text_conversion_leaves_values_and_formulas_alone() {
    let mut model = new_empty_model();
    model._set("A1", "0.12345678901234567");
    model._set("A2", "=A1&\"\"");
    model.evaluate();
    assert_eq!(
        model.get_cell_value_by_ref("Sheet1!A1"),
        Ok(crate::cell::CellValue::Number(0.12345678901234567))
    );
    assert_eq!(model._get_formula("A2"), "=A1&\"\"");
    assert_eq!(model._get_text("A2"), *"0.123456789012346");
}

// Patch 18

#[test]
fn textjoin_skips_empty_text() {
    check(
        &[("A1", "a"), ("A2", "=\"\""), ("A4", "b"), ("B1", "=\"\"")],
        &[
            (r#"=TEXTJOIN("-",TRUE,"a","","b")"#, "a-b"),
            (r#"=TEXTJOIN("-",FALSE,"a","","b")"#, "a--b"),
            (r#"=TEXTJOIN("-",TRUE,A1:A4)"#, "a-b"),
            (r#"=TEXTJOIN("-",FALSE,A1:A4)"#, "a---b"),
            (r#"=TEXTJOIN("-",TRUE,A1,B1,A4)"#, "a-b"),
            (r#"=TEXTJOIN("-",TRUE,{"a","","b"})"#, "a-b"),
            (r#"=TEXTJOIN("-",FALSE,{"a","","b"})"#, "a--b"),
            (r#"=TEXTJOIN("-",TRUE,{"a",1;TRUE,"b"})"#, "a-1-TRUE-b"),
            (r#"=TEXTJOIN("-",TRUE,{"a",#N/A})"#, "#N/A"),
            (r#"=TEXTJOIN("-",TRUE,IF(A1:A4="a","x",""))"#, "x"),
            (r#"=TEXTJOIN("-",TRUE,"","")"#, ""),
            ("=TEXTJOIN(\"|\",TRUE,TEXTSPLIT(\"a0.3b\",0.1+0.2))", "a|b"),
        ],
    );
}

#[test]
fn rounding_uses_fifteen_digits() {
    check(
        &[],
        &[
            ("=ROUND(1.005,2)=1.01", "TRUE"),
            ("=ROUND(-1.005,2)=-1.01", "TRUE"),
            ("=ROUND(2.675,2)=2.68", "TRUE"),
            ("=ROUND(1.0049,2)=1", "TRUE"),
            ("=ROUND(2.5,0)", "3"),
            ("=ROUND(-2.5,0)", "-3"),
            ("=ROUND(1250,-2)", "1300"),
            ("=ROUND(-1250,-2)", "-1300"),
            ("=ROUND(1249,-2)", "1200"),
            ("=ROUND(4,-1)", "0"),
            ("=ROUND(5,-400)", "0"),
            ("=ROUND(1.5,400)", "1.5"),
            ("=ROUNDUP(1.001,2)=1.01", "TRUE"),
            ("=ROUNDUP(-1.001,2)=-1.01", "TRUE"),
            ("=ROUNDUP(1.1,1)=1.1", "TRUE"),
            ("=ROUNDUP(2.03,2)=2.03", "TRUE"),
            ("=ROUNDUP(1201,-2)", "1300"),
            ("=ROUNDUP(0,2)", "0"),
            ("=ROUNDDOWN(1.009,2)=1", "TRUE"),
            ("=ROUNDDOWN(-1.009,2)=-1", "TRUE"),
            ("=ROUNDDOWN(2.03,2)=2.03", "TRUE"),
            ("=ROUNDDOWN(-2.03,2)=-2.03", "TRUE"),
            ("=ROUNDDOWN(1299,-2)", "1200"),
        ],
    );
}

#[test]
fn xlookup_reads_arrays() {
    check(
        &[
            ("A1", "1"),
            ("A2", "2"),
            ("A3", "3"),
            ("B1", "x"),
            ("B2", "y"),
            ("B3", "z"),
        ],
        &[
            (r#"=XLOOKUP(9,{1,2,3},{4,5,6},"none")"#, "none"),
            (r#"=XLOOKUP(2.5,{1,2,3},{4,5,6},"none",-1)"#, "5"),
            (r#"=XLOOKUP(2.5,{1,2,3},{4,5,6},"none",1)"#, "6"),
            ("=XLOOKUP(2,{1,2,3},{4,5,6})", "5"),
            ("=XLOOKUP(9,{1,2,3},{4,5,6})", "#N/A"),
            ("=XLOOKUP(2,{1;2;3},{4;5;6})", "5"),
            (r#"=XLOOKUP("b*",{"ab","bc"},{1,2},,2)"#, "2"),
            ("=XLOOKUP(1,{1,2,1},{4,5,6},,0,-1)", "6"),
            ("=XLOOKUP(2,{1,2,3},{4,5,6},,0,2)", "5"),
            ("=XLOOKUP(2,{3,2,1},{4,5,6},,0,-2)", "5"),
            (r#"=XLOOKUP(2.5,{1,2,3},{4,5,6},"none",0,2)"#, "none"),
            // Different shapes
            ("=XLOOKUP(2,{1,2,3},{4,5})", "#VALUE!"),
            ("=XLOOKUP(2,{1,2,3},{4;5;6})", "#VALUE!"),
            // An array beside a range, both ways round
            ("=XLOOKUP(2,A1:A3,{4;5;6})", "5"),
            ("=XLOOKUP(2,{1;2;3},B1:B3)", "y"),
            // A calculated array
            ("=XLOOKUP(4,A1:A3*2,B1:B3)", "y"),
            (r#"=XLOOKUP(9,A1:A3,B1:B3,"none")"#, "none"),
            ("=XLOOKUP(1,{1,2},{#DIV/0!,3})", "#DIV/0!"),
        ],
    );
}

// Patch 19

#[test]
fn column_of_a_wide_reference_is_an_array_in_sumproduct() {
    check(
        &[
            ("A1", "1"),
            ("B1", "2"),
            ("C1", "3"),
            ("A2", "=COLUMN(A1:C1)"),
        ],
        &[
            ("=SUMPRODUCT(COLUMN(INDEX(A1:C1,1,0)))", "6"),
            (
                "=SUMPRODUCT({10,20,30}*2^(COLUMN(INDEX(A1:C1,1,0))-1))",
                "170",
            ),
            ("=SUMPRODUCT(COLUMN(A1:C1))", "6"),
            ("=SUMPRODUCT(A1:C1,COLUMN(A1:C1))", "14"),
            ("=SUMPRODUCT((COLUMN(A1:C1)>1)*A1:C1)", "5"),
            // One column is one number
            ("=SUMPRODUCT(COLUMN(C1:C3))", "3"),
            ("=SUMPRODUCT(COLUMN())", "26"),
            // `@` asks for one value, and a referenced cell keeps its own
            ("=SUMPRODUCT(@COLUMN(B1:C1))", "2"),
            ("=SUMPRODUCT(A2)", "1"),
        ],
    );
}

#[test]
fn column_outside_sumproduct_is_one_number() {
    check(
        &[("A1", "1"), ("B1", "2"), ("C1", "3")],
        &[
            ("=COLUMN(C1)", "3"),
            ("=COLUMN(B1:C1)", "2"),
            ("=COLUMN()", "26"),
            ("=INDEX(A1:C1,1,COLUMN(B1:C1))", "2"),
            ("=IFS(TRUE,COLUMN(B1:C1))", "2"),
            ("=SUMPRODUCT(COLUMN(A1:C1))+COLUMN(B1:C1)", "8"),
        ],
    );
}

#[test]
fn unary_minus_makes_numbers_of_each_element() {
    check(
        &[
            ("A1", "1"),
            ("B1", "2"),
            ("C1", "3"),
            ("A2", "'5"),
            ("B2", "TRUE"),
        ],
        &[
            ("=SUMPRODUCT(--(A1:C1=2),A1:C1)", "2"),
            ("=SUMPRODUCT(--(A1:C1>1))", "2"),
            ("=SUMPRODUCT(--(COLUMN(A1:C1)=2),A1:C1)", "2"),
            ("=SUM(--(A1:C1>1))", "2"),
            ("=SUM(-A1:C1)", "-6"),
            ("=SUM({100,200}%)", "3"),
            ("=SUM(--{1,\"a\"})", "#VALUE!"),
            // One value
            ("=ISNUMBER(--A2)", "TRUE"),
            ("=--A2", "5"),
            ("=--B2", "1"),
            ("=---A1", "-1"),
            ("=1--A1", "2"),
            ("=--\"a\"", "#VALUE!"),
            ("=-INDEX(A1:C1,1,2)", "-2"),
            // A plus still changes nothing
            ("=ISTEXT(+A2)", "TRUE"),
        ],
    );
}

#[test]
fn double_minus_stays_in_the_formula() {
    let mut model = new_empty_model();
    model._set("A5", "=SUMPRODUCT(--(A1:C1=2),A1:C1)");
    model.evaluate();
    assert_eq!(
        model._get_formula("A5"),
        "=SUMPRODUCT(--(A1:C1=2),A1:C1)".to_string()
    );
}

#[test]
fn ifs_and_switch_can_return_a_range() {
    for formula in [
        "=IFS(TRUE,A1:C1)",
        "=IFS(FALSE,1,TRUE,{1,2,3})",
        "=SWITCH(1,1,A1:C1)",
        "=SWITCH(2,1,0,A1:C1)",
        "=-IFS(TRUE,-A1:C1)",
        "=IFS(TRUE,INDEX(A1:C1,1,0))",
    ] {
        let mut model = new_empty_model();
        model._set("A1", "1");
        model._set("B1", "2");
        model._set("C1", "3");
        model._set("E5", formula);
        model.evaluate();
        let shown = ["E5", "F5", "G5", "H5"].map(|cell| model._get_text(cell));
        assert_eq!(shown, ["1", "2", "3", ""], "{formula}");
    }
    check(
        &[("A1", "1"), ("B1", "2")],
        &[
            ("=IFS(A1=2,\"x\",TRUE,B1)", "2"),
            ("=SWITCH(A1,1,\"one\",\"other\")", "one"),
            ("=SUM(IFS(TRUE,A1:B1))", "3"),
        ],
    );
}

// Patch 21

const NAMES: &[(&str, &str)] = &[("A1", "Ana"), ("B1", "Ben"), ("C1", "Ana"), ("D1", "Cy")];

#[test]
fn countif_counts_once_for_each_value_in_a_list() {
    check(
        NAMES,
        &[
            ("=SUMPRODUCT(COUNTIF(A1:D1,A1:D1))", "6"),
            ("=SUM(COUNTIF(A1:D1,A1:D1))", "6"),
            (r#"=SUM(COUNTIF(A1:D1,{"Ana","Cy"}))"#, "3"),
            (r#"=SUM(COUNTIF(A1:D1,A1:D1&""))"#, "6"),
            (r#"=SUM(COUNTIF(A1:D1,{"A*","<>Ana"}))"#, "4"),
            ("=MAX(COUNTIF(A1:D1,A1:D1))", "2"),
            // How many different names, and how many cells repeat one.
            ("=SUMPRODUCT(1/COUNTIF(A1:D1,A1:D1))", "3"),
            ("=SUMPRODUCT(--(COUNTIF(A1:D1,A1:D1)>1))", "2"),
            // A list of one value is that value.
            ("=COUNTIF(A1:D1,A1:A1)", "2"),
            ("=COUNTIF(A1:D1,A1:A1)+1", "3"),
        ],
    );
}

#[test]
fn countif_with_one_value_is_unchanged() {
    check(
        NAMES,
        &[
            (r#"=COUNTIF(A1:D1,"Ana")"#, "2"),
            ("=COUNTIF(A1:D1,A1)", "2"),
            ("=COUNTIF(A1:D1,INDEX(A1:D1,1,3))+1", "3"),
            (r#"=COUNTIF(A1:D1,"<>Ana")"#, "2"),
            (r#"=COUNTIF(A1:D1,"")"#, "0"),
            ("=COUNTIF(A1:D1,NA())", "0"),
            (r#"=COUNTIF("Ana","Ana")"#, "#VALUE!"),
            (r#"=COUNTIF("Ana",{"Ana","Ben"})"#, "#VALUE!"),
            (r#"=COUNTIF(1/0,{"Ana","Ben"})"#, "#DIV/0!"),
            ("=COUNTIF(A1:D1)", "#ERROR!"),
        ],
    );
}

#[test]
fn countif_with_a_list_fills_one_cell_for_each_value() {
    let mut model = new_empty_model();
    for (cell, value) in NAMES {
        model._set(cell, value);
    }
    model._set("A2", "Cy");
    model._set("A3", "Ana");
    model._set("A5", "=COUNTIF(A1:D1,A1:D1)");
    model._set("F1", "=COUNTIF(A1:D1,A1:A3)");
    model._set("A7", r#"=COUNTIF(A1:D1,{"Ana","Ben";"Cy","Di"})"#);
    // `@` takes the value in the formula's own column.
    model._set("B10", "=COUNTIF(A1:D1,@A1:D1)");
    model._set("A12", "=COUNTIF(A1:D1,A1:D1)");
    model._set("C12", "taken");
    model.evaluate();

    let row = |model: &crate::model::Model, cells: &[&str]| -> Vec<String> {
        cells.iter().map(|cell| model._get_text(cell)).collect()
    };
    assert_eq!(
        row(&model, &["A5", "B5", "C5", "D5", "E5"]),
        ["2", "1", "2", "1", ""]
    );
    assert_eq!(row(&model, &["F1", "F2", "F3", "F4"]), ["2", "1", "2", ""]);
    assert_eq!(row(&model, &["A7", "B7", "A8", "B8"]), ["2", "1", "1", "0"]);
    assert_eq!(row(&model, &["B10", "C10"]), ["1", ""]);
    assert_eq!(
        row(&model, &["A12", "B12", "C12"]),
        ["#SPILL!", "", "taken"]
    );
}

/// Each element is matched as the same criterion on its own would be:
/// operators, wildcards, numbers, blanks and errors included.
#[test]
fn countif_matches_each_list_value_like_a_single_criterion() {
    let mut model = new_empty_model();
    let criteria = [">2", "<>3", "3", "a*", "TRUE", "", "=", "#N/A", "~*"];
    for (row, value) in ["1", "2", "3", "3", "abc", "TRUE", "", "#N/A", "'*"]
        .iter()
        .enumerate()
    {
        model._set(&format!("A{}", row + 1), value);
    }
    for (row, criterion) in criteria.iter().enumerate() {
        let row = row + 1;
        model._set(&format!("C{row}"), &format!("'{criterion}"));
        model._set(&format!("D{row}"), &format!("=COUNTIF(A1:A9,C{row})"));
    }
    model._set("E1", "=COUNTIF(A1:A9,C1:C9)");
    model._set("F1", "=COUNTIF(A:A,C1:C9)");
    model._set("G1", "=COUNTIF(A:A,C1)");
    model.evaluate();
    for row in 1..=criteria.len() {
        assert_eq!(
            model._get_text(&format!("E{row}")),
            model._get_text(&format!("D{row}")),
            "{}",
            criteria[row - 1]
        );
    }
    assert_eq!(model._get_text("F1"), model._get_text("G1"));
    assert_eq!(model._get_text("D1"), "2");
}

#[test]
fn a_whole_column_can_be_the_list() {
    let mut model = new_empty_model();
    for (row, value) in ["Ana", "Ben", "Ana"].iter().enumerate() {
        model._set(&format!("A{}", row + 1), value);
    }
    model._set("C1", r#"=SUMPRODUCT((A:A<>"")*COUNTIF(A:A,A:A))"#);
    model.evaluate();
    assert_eq!(model._get_text("C1"), "5");
}

// Patch 22

/// Who, region, amount.
const SALES: &[(&str, &str)] = &[
    ("A1", "Ana"),
    ("A2", "Ben"),
    ("A3", "Ana"),
    ("A4", "Cy"),
    ("A5", "Ben"),
    ("B1", "N"),
    ("B2", "N"),
    ("B3", "S"),
    ("B4", "S"),
    ("B5", "S"),
    ("C1", "10"),
    ("C2", "20"),
    ("C3", "30"),
    ("C4", "40"),
    ("C5", "50"),
];

fn sales_model() -> crate::model::Model<'static> {
    let mut model = new_empty_model();
    for (cell, value) in SALES {
        model._set(cell, value);
    }
    model
}

/// What the cells from `top_left` show, row by row.
fn block(
    model: &crate::model::Model,
    top_left: (i32, i32),
    rows: i32,
    columns: i32,
) -> Vec<Vec<String>> {
    (0..rows)
        .map(|row| {
            (0..columns)
                .map(|column| {
                    model
                        .get_formatted_cell_value(0, top_left.0 + row, top_left.1 + column)
                        .unwrap()
                })
                .collect()
        })
        .collect()
}

#[test]
fn ifs_functions_give_one_result_for_each_value_in_a_list() {
    check(
        SALES,
        &[
            (r#"=SUM(COUNTIFS(A1:A5,{"Ana","Cy"}))"#, "3"),
            ("=SUMPRODUCT(COUNTIFS(A1:A5,A1:A5))", "9"),
            (r#"=SUM(COUNTIFS(A1:A5,{"Ana","Cy"},B1:B5,"S"))"#, "2"),
            (r#"=SUM(COUNTIFS(B1:B5,"S",A1:A5,{"Ana","Cy"}))"#, "2"),
            (r#"=SUM(SUMIFS(C1:C5,A1:A5,{"Ana","Cy"}))"#, "80"),
            ("=SUMPRODUCT(SUMIFS(C1:C5,A1:A5,A1:A5))", "260"),
            (r#"=SUM(SUMIFS(C1:C5,A1:A5,{"Ana","Cy"},B1:B5,"S"))"#, "70"),
            (r#"=SUM(AVERAGEIFS(C1:C5,A1:A5,{"Ana","Cy"}))"#, "60"),
            ("=SUMPRODUCT(AVERAGEIFS(C1:C5,A1:A5,A1:A5))", "150"),
            (r#"=SUM(AVERAGEIF(A1:A5,{"Ana","Cy"},C1:C5))"#, "60"),
            ("=SUMPRODUCT(AVERAGEIF(A1:A5,A1:A5,C1:C5))", "150"),
            (r#"=SUM(AVERAGEIF(C1:C5,{">20","<20"}))"#, "50"),
            (r#"=MIN(MINIFS(C1:C5,A1:A5,{"Ben","Cy"}))"#, "20"),
            ("=SUMPRODUCT(MINIFS(C1:C5,A1:A5,A1:A5))", "100"),
            (r#"=MAX(MAXIFS(C1:C5,A1:A5,{"Ana","Cy"}))"#, "40"),
            ("=SUMPRODUCT(MAXIFS(C1:C5,A1:A5,A1:A5))", "200"),
            // A list of one value is that value.
            ("=COUNTIFS(A1:A5,A1:A1)+1", "3"),
            ("=SUMIFS(C1:C5,A1:A5,A1:A1)+1", "41"),
            (r#"=AVERAGEIF(A1:A5,{"Zed"},C1:C5)"#, "#DIV/0!"),
        ],
    );
}

/// One value with no match gives its own empty result, and one that meets an
/// error in the numbers gives that error. The other values keep theirs.
#[test]
fn each_list_value_has_its_own_empty_result_or_error() {
    let mut model = sales_model();
    model._set("C2", "=NA()");
    let formulas = [
        r#"=COUNTIFS(A1:A5,{"Ana","Zed","Ben","Cy"})"#,
        r#"=SUMIFS(C1:C5,A1:A5,{"Ana","Zed","Ben","Cy"})"#,
        r#"=AVERAGEIFS(C1:C5,A1:A5,{"Ana","Zed","Ben","Cy"})"#,
        r#"=AVERAGEIF(A1:A5,{"Ana","Zed","Ben","Cy"},C1:C5)"#,
        r#"=MINIFS(C1:C5,A1:A5,{"Ana","Zed","Ben","Cy"})"#,
        r#"=MAXIFS(C1:C5,A1:A5,{"Ana","Zed","Ben","Cy"})"#,
        r#"=SUM(IFERROR(AVERAGEIFS(C1:C5,A1:A5,{"Ana","Zed","Cy"}),0))"#,
    ];
    for (index, formula) in formulas.iter().enumerate() {
        model._set(&format!("H{}", index + 1), formula);
    }
    model.evaluate();
    assert_eq!(
        block(&model, (1, 8), 7, 5),
        [
            ["2", "0", "2", "1", ""],
            ["40", "0", "#N/A", "40", ""],
            ["20", "#DIV/0!", "#N/A", "40", ""],
            ["20", "#DIV/0!", "#N/A", "40", ""],
            ["10", "0", "#N/A", "40", ""],
            ["30", "0", "#N/A", "40", ""],
            ["60", "", "", "", ""],
        ]
    );
}

#[test]
fn two_lists_the_same_way_round_are_read_in_pairs() {
    let mut model = sales_model();
    model._set("H1", r#"=COUNTIFS(A1:A5,{"Ana","Ben"},B1:B5,{"N","S"})"#);
    model._set(
        "H2",
        r#"=SUMIFS(C1:C5,A1:A5,{"Ana","Ben"},B1:B5,{"N","S"})"#,
    );
    // Each row's own combination, as when looking for repeated rows.
    model._set("H4", "=SUMIFS(C1:C5,A1:A5,A1:A5,B1:B5,B1:B5)");
    model._set("J4", "=SUMPRODUCT(1/COUNTIFS(A1:A5,A1:A5,B1:B5,B1:B5))");
    model.evaluate();
    assert_eq!(
        block(&model, (1, 8), 3, 3),
        [["1", "1", ""], ["10", "50", ""], ["", "", ""]]
    );
    assert_eq!(
        block(&model, (4, 8), 6, 1),
        [["10"], ["20"], ["30"], ["40"], ["50"], [""]]
    );
    assert_eq!(model._get_text("J4"), "5");
}

#[test]
fn a_row_list_and_a_column_list_make_a_grid() {
    let mut model = sales_model();
    for (cell, value) in [
        ("H1", "Ana"),
        ("I1", "Ben"),
        ("J1", "Cy"),
        ("G2", "N"),
        ("G3", "S"),
    ] {
        model._set(cell, value);
    }
    model._set("H2", "=SUMIFS(C1:C5,A1:A5,H1:J1,B1:B5,G2:G3)");
    model._set("H5", "=COUNTIFS(A1:A5,H1:J1,B1:B5,G2:G3)");
    model._set("H8", "=AVERAGEIFS(C1:C5,A1:A5,H1:J1,B1:B5,G2:G3)");
    model._set("H11", "=MINIFS(C1:C5,A1:A5,H1:J1,B1:B5,G2:G3)");
    model._set("H14", "=MAXIFS(C1:C5,B1:B5,G2:G3,A1:A5,H1:J1)");
    // A block of criteria takes the row once for each of its own rows.
    model._set(
        "H17",
        r#"=COUNTIFS(A1:A5,{"Ana","Ben";"Cy","Di"},B1:B5,{"S","N"})"#,
    );
    model.evaluate();
    let sums = [["10", "20", "0", ""], ["30", "50", "40", ""]];
    assert_eq!(block(&model, (2, 8), 2, 4), sums);
    assert_eq!(
        block(&model, (5, 8), 2, 4),
        [["1", "1", "0", ""], ["1", "1", "1", ""]]
    );
    assert_eq!(
        block(&model, (8, 8), 2, 4),
        [["10", "20", "#DIV/0!", ""], ["30", "50", "40", ""]]
    );
    assert_eq!(block(&model, (11, 8), 2, 4), sums);
    assert_eq!(block(&model, (14, 8), 2, 4), sums);
    assert_eq!(
        block(&model, (17, 8), 3, 3),
        [["1", "1", ""], ["1", "0", ""], ["", "", ""]]
    );
}

/// Excel's rule for arrays of different sizes: what is missing is `#N/A`.
#[test]
fn lists_of_different_lengths_leave_a_gap() {
    let mut model = sales_model();
    model._set(
        "H1",
        r#"=SUMIFS(C1:C5,A1:A5,{"Ana","Ben","Cy"},B1:B5,{"N","S"})"#,
    );
    model.evaluate();
    assert_eq!(
        block(&model, (1, 8), 2, 4),
        [["10", "50", "#N/A", ""], ["", "", "", ""]]
    );
}

#[test]
fn ifs_functions_with_a_list_fill_cells_or_show_spill() {
    let mut model = sales_model();
    model._set("H1", "=AVERAGEIF(A1:A5,A1:A5,C1:C5)");
    model._set("I3", "=AVERAGEIF(A1:A5,@A1:A5,C1:C5)");
    model._set("K1", "=MAXIFS(C1:C5,A1:A5,A1:A5)");
    model._set("K3", "taken");
    model.evaluate();
    assert_eq!(
        block(&model, (1, 8), 6, 4),
        [
            ["20", "", "", "#SPILL!"],
            ["35", "", "", ""],
            ["20", "20", "", "taken"],
            ["40", "", "", ""],
            ["35", "", "", ""],
            ["", "", "", ""],
        ]
    );
}

#[test]
fn ifs_functions_with_one_value_are_unchanged() {
    check(
        SALES,
        &[
            (r#"=COUNTIFS(A1:A5,"Ana",B1:B5,"S")"#, "1"),
            ("=COUNTIFS(A1:A5,A1,B1:B5,B3)", "1"),
            (r#"=COUNTIFS(A:A,"<>Ana",C:C,">10")"#, "3"),
            (r#"=COUNTIFS(A1:A5,"")"#, "0"),
            ("=COUNTIFS(A1:A5,NA())", "0"),
            (r#"=COUNTIFS("Ana","Ana")"#, "#VALUE!"),
            (r#"=COUNTIFS(1/0,{"Ana","Ben"})"#, "#DIV/0!"),
            (r#"=COUNTIFS(A1:A5,"Ana",B1:B5)"#, "#ERROR!"),
            (r#"=SUMIFS(C:C,A:A,"b*",B:B,"S")"#, "50"),
            (r#"=SUMIFS(C1:C5,A1:A5,"Zed")"#, "0"),
            (r#"=SUMIFS(1/0,A1:A5,{"Ana","Ben"})"#, "#DIV/0!"),
            (r#"=SUMIFS(5,A1:A5,"Ana")"#, "#VALUE!"),
            ("=AVERAGEIF(A1:A5,A2,C1:C5)", "35"),
            (r#"=AVERAGEIF(C1:C5,">20")"#, "40"),
            (r#"=AVERAGEIF(C1:C5,">90")"#, "#DIV/0!"),
            ("=AVERAGEIF(C1:C5)", "#ERROR!"),
            (r#"=AVERAGEIFS(C1:C5,A1:A5,"Ben",B1:B5,"N")"#, "20"),
            (r#"=MINIFS(C1:C5,A1:A5,"Ben")"#, "20"),
            (r#"=MINIFS(C1:C5,A1:A5,"Zed")"#, "0"),
            (r#"=MAXIFS(C1:C5,A1:A5,"Ben")"#, "50"),
            (r#"=MAXIFS(C1:C5,A1:A5,"Zed")"#, "0"),
        ],
    );
}

/// As `countif_matches_each_list_value_like_a_single_criterion`, for all six.
#[test]
fn ifs_functions_match_each_list_value_like_a_single_criterion() {
    let mut model = new_empty_model();
    let data = [
        "1", "2", "3", "3", "abc", "TRUE", "", "#N/A", "'*", "7/4/2026", "0",
    ];
    for (row, value) in data.iter().enumerate() {
        model._set(&format!("A{}", row + 1), value);
        model._set(&format!("B{}", row + 1), &format!("{}", 1 << row));
    }
    let criteria = [
        ">2",
        "<>3",
        "3",
        "a*",
        "TRUE",
        "",
        "=",
        "#N/A",
        "~*",
        ">7/3/2026",
        "7/4/2026",
        "<>",
        "0",
    ];
    let last = criteria.len();
    for (row, criterion) in criteria.iter().enumerate() {
        model._set(&format!("D{}", row + 1), criterion);
    }
    let functions = [
        "COUNTIFS(A1:A11,#)",
        "COUNTIFS(A:A,#)",
        "SUMIFS(B1:B11,A1:A11,#)",
        "SUMIFS(B:B,A:A,#)",
        "AVERAGEIF(A1:A11,#,B1:B11)",
        "AVERAGEIF(A:A,#)",
        "AVERAGEIFS(B1:B11,A1:A11,#)",
        "MINIFS(B1:B11,A1:A11,#)",
        "MAXIFS(B1:B11,A1:A11,#)",
    ];
    // Each function has two columns: one formula per row, then the list.
    for (index, function) in functions.iter().enumerate() {
        let column = 10 + 2 * index as i32;
        for row in 1..=last {
            let formula = format!("={}", function.replace('#', &format!("D{row}")));
            model
                .set_user_input(0, row as i32, column, formula)
                .unwrap();
        }
        let list = format!("={}", function.replace('#', &format!("D1:D{last}")));
        model.set_user_input(0, 1, column + 1, list).unwrap();
    }
    model.evaluate();
    for (index, function) in functions.iter().enumerate() {
        let column = 10 + 2 * index as i32;
        assert_eq!(
            block(&model, (1, column), last as i32, 1),
            block(&model, (1, column + 1), last as i32, 1),
            "{function}"
        );
    }
}

#[test]
fn whole_columns_can_be_the_lists() {
    let mut model = sales_model();
    model._set(
        "E1",
        r#"=SUMPRODUCT((A:A<>"")*SUMIFS(C:C,A:A,A:A,B:B,B:B))"#,
    );
    model._set("E2", r#"=SUMPRODUCT((A:A<>"")*COUNTIFS(A:A,A:A,B:B,"S"))"#);
    // A whole column with a whole row is too many results to hold.
    model._set("E3", "=SUMIFS(C:C,A:A,A:A,B:B,9:9)");
    model.evaluate();
    assert_eq!(model._get_text("E3"), "#SPILL!");
    assert_eq!(model._get_text("E1"), "150");
    assert_eq!(model._get_text("E2"), "5");
}

/// Patch 23.
#[test]
fn datevalue_reads_dates_with_a_month_name() {
    for (text, expected) in [
        ("11 July 2026", "46214"),
        ("Nov 23, 2026", "46349"),
        ("23 AUGUST 2026", "46257"),
        ("8-OCT-2026", "46303"),
        ("Nov 23, 2026 10:30 AM", "46349"),
        ("2026-11-23T10:30:00", "46349"),
        ("Nov 23, 2026 budget", "#VALUE!"),
        ("Nov 31, 2026", "#VALUE!"),
    ] {
        let mut model = new_empty_model();
        model._set("A1", &format!("=DATEVALUE(\"{text}\")"));
        model.evaluate();
        assert_eq!(model._get_text("A1"), expected, "{text}");
    }
}

/// Patch 23.
#[test]
fn a_typed_date_with_a_month_name_is_a_date() {
    let mut model = new_empty_model();
    model._set("A1", "Dec 8, 2026");
    model._set("B1", "=A1+1");
    model._set("C1", "=MONTH(A1)");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "Dec 8, 2026");
    assert_eq!(model._get_text("B1"), "Dec 9, 2026");
    assert_eq!(model._get_text("C1"), "12");
}
