// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3, which does not have it; see
// ../../../../PATCHES.md (patch 13).
#![allow(clippy::panic)]

//! PRINT LOCK: a printed formula parses back to the tree it was printed from.
//!
//! The model stores a formula as its printed text, shares one tree between
//! cells whose text matches, and parses that text again on every sheet
//! change. A lost parenthesis is therefore a wrong value, not a cosmetic slip.

use std::collections::HashMap;

use crate::expressions::lexer::LexerMode;
use crate::expressions::parser::stringify::{to_english_string, to_excel_string, to_rc_format};
use crate::expressions::parser::tests::utils::new_parser;
use crate::expressions::parser::Node;
use crate::expressions::types::CellReferenceRC;

const BINARY: [&str; 13] = [
    "=", "<>", "<", ">", "<=", ">=", "&", "+", "-", "*", "/", "^", ":",
];

/// Every operator applied to `operands`, each operand in parentheses.
fn apply_operators(operands: &[String]) -> Vec<String> {
    let mut formulas = Vec::new();
    for left in operands {
        for operator in ["-", "@"] {
            formulas.push(format!("{operator}({left})"));
        }
        for operator in ["%", "#"] {
            formulas.push(format!("({left}){operator}"));
        }
        for operator in BINARY {
            for right in operands {
                // `(A1):(B2)` prints as the range `A1:B2`, the same cells
                // held as another kind of node. A number is no range corner.
                let joined = !left.contains('(') && !right.contains('(');
                if operator == ":" && (joined || left == "2" || right == "2") {
                    continue;
                }
                formulas.push(format!("({left}){operator}({right})"));
            }
        }
    }
    formulas
}

#[test]
fn every_operator_nests_in_every_other() {
    let mut parser = new_parser(vec!["Sheet1".to_string()], vec![], HashMap::new());
    let context = CellReferenceRC {
        sheet: "Sheet1".to_string(),
        row: 3,
        column: 3,
    };
    let atoms = ["A1", "SUM(B2)"].map(String::from);
    let one_deep = apply_operators(&atoms);
    // Printing decides parentheses from an operator and its direct operand,
    // so two levels cover every decision it makes.
    let mut operands: Vec<String> = atoms.to_vec();
    operands.extend(["2", "\"x\"", "TRUE", "A1:B2", "{1,2}", "#N/A"].map(String::from));
    operands.extend(one_deep);
    let mut lost = Vec::new();
    let formulas = apply_operators(&operands);
    for formula in &formulas {
        let tree = parser.parse(formula, &context);
        assert!(
            !matches!(tree, Node::ParseErrorKind { .. }),
            "{formula} does not parse"
        );
        let shown = to_english_string(&tree, &context);
        if parser.parse(&shown, &context) != tree {
            lost.push(format!("{formula} shown as {shown}"));
        }
        let stored = to_rc_format(&tree);
        parser.set_lexer_mode(LexerMode::R1C1);
        let reread = parser.parse(&stored, &context);
        parser.set_lexer_mode(LexerMode::A1);
        if reread != tree {
            lost.push(format!("{formula} stored as {stored}"));
        }
        // A file spells `@` and `#` as functions, which read back as calls.
        if !formula.contains(['@', '#']) {
            let filed = to_excel_string(&tree, &context);
            if parser.parse(&filed, &context) != tree {
                lost.push(format!("{formula} filed as {filed}"));
            }
        }
    }
    assert!(
        lost.is_empty(),
        "{} prints of {} formulas changed meaning, such as:\n{}",
        lost.len(),
        formulas.len(),
        lost.iter()
            .step_by(lost.len().div_ceil(40))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
