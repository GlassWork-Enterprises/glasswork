//! What opening a document and applying one typing edit cost, and how each
//! grows with the document.
//!
//! `costs_keep_their_growth_class` runs in every `cargo test`. Its bounds are
//! regression guards, not targets. Each guard divides one timing by another
//! taken in the same run, so it holds on any machine and in debug builds.
//! Two time the same work on a document and on one 4x longer, and fail when
//! a cost changes growth class: a cost linear in its input may grow at most
//! 8x, the geometric midpoint of linear (4x) and quadratic (16x). A growth
//! ratio cannot see a cost that rises alike at both lengths, so the third
//! times an apply against opening the same document, bounded in opens. Each
//! guard keeps the fastest of up to three interleaved rounds and stops at the
//! first round that fits. A guard whose first small sample is under the
//! 10 ms noise floor is not judged at all; once judged, it passes only by
//! fitting its bound.
//!
//! Absolute numbers are the bench's (`../../bench`, `docs/performance.md`).

use glassdocx_core::{
    DocxCreateSpec, DocxDocument, DocxNewParagraph, DocxOperation, DocxTransaction,
};
use std::hint::black_box;
use std::time::{Duration, Instant};

const NOISE_FLOOR: Duration = Duration::from_millis(10);
/// Growth allowed when the document grows 4x.
const LINEAR: f64 = 8.0;
/// What one typing edit may cost in opens of the same document. An apply
/// inflates the package, edits one part, saves, and reopens and verifies its
/// output: on this fixture it measured 1.5-2.4 opens across eight runs, in
/// release and in debug, on a loaded machine (docs/performance.md). The
/// bound is the geometric midpoint of 1.9 and twice it, so an apply that
/// does its work twice fails. A document session that keeps the package
/// inflated between edits lowers it toward one open.
const ONE_EDIT_IN_OPENS: f64 = 2.7;
/// Opens and applies timed together, so that one sample clears the noise
/// floor in a release build.
const OPENS: usize = 4;
const PARAGRAPHS: usize = 1_000;
const GROWTH_STEP: usize = 4;

/// A document of `paragraphs` body paragraphs of prose.
fn document(paragraphs: usize) -> Vec<u8> {
    let spec = DocxCreateSpec {
        paragraphs: (0..paragraphs)
            .map(|index| DocxNewParagraph {
                text: format!(
                    "Paragraph {index}: revenue growth held through the quarter while operating \
                     leverage improved on stable pricing and free cash conversion."
                ),
                style: None,
            })
            .collect(),
        ..DocxCreateSpec::default()
    };
    DocxDocument::create(&spec).unwrap().source_bytes().to_vec()
}

fn open(bytes: &[u8]) -> DocxDocument {
    DocxDocument::open(bytes.to_vec()).unwrap()
}

/// Typing into the middle paragraph: one character replaced by typed text
/// and that character, since the core refuses an empty range.
fn typing(document: &DocxDocument) -> DocxTransaction {
    let paragraphs = &document.descriptor().paragraphs;
    let paragraph = &paragraphs[paragraphs.len() / 2];
    let kept: String = paragraph.text.chars().skip(3).take(1).collect();
    DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: false,
        author: None,
        date: None,
        edits: vec![DocxOperation::ReplaceTextRange {
            anchor: paragraph.anchor.clone(),
            start: 3,
            end: 4,
            expected_text: kept.clone(),
            text: format!("typed {kept}"),
        }],
    }
}

fn apply(document: &DocxDocument, transaction: &DocxTransaction) {
    let (_, receipt) = document.apply(transaction).unwrap();
    assert!(receipt.verification.passed, "the edit must verify");
}

/// How long `work` takes to run `times` times in a row.
fn time<T>(times: usize, mut work: impl FnMut() -> T) -> Duration {
    let started = Instant::now();
    for _ in 0..times {
        black_box(work());
    }
    started.elapsed()
}

/// `large` may cost at most `bound` times `small`: the same work on a 4x
/// longer document, or an apply against opening the same document.
fn guard(
    what: &str,
    bound: f64,
    mut small: impl FnMut() -> Duration,
    mut large: impl FnMut() -> Duration,
) {
    let (mut fastest_small, mut fastest_large) = (Duration::MAX, Duration::MAX);
    for round in 1..=3 {
        fastest_small = fastest_small.min(small());
        fastest_large = fastest_large.min(large());
        let growth = fastest_large.as_secs_f64() / fastest_small.as_secs_f64();
        eprintln!(
            "{what}: {fastest_small:?} -> {fastest_large:?} = {growth:.2}x (bound {bound}x, round {round})"
        );
        if round == 1 && fastest_small < NOISE_FLOOR {
            eprintln!(
                "{what}: not judged; the small case is under the {NOISE_FLOOR:?} noise floor"
            );
            return;
        }
        if growth <= bound {
            return;
        }
    }
    panic!(
        "{what} grew from {fastest_small:?} to {fastest_large:?}; the regression guard allows {bound}x"
    );
}

/// A guard judged in round 1 cannot pass later by dipping under the floor.
#[test]
#[should_panic(expected = "the regression guard allows")]
fn a_judged_guard_never_becomes_unjudged() {
    let mut small = [Duration::from_millis(20), Duration::from_millis(5)].into_iter();
    guard(
        "synthetic",
        LINEAR,
        || small.next().unwrap_or(Duration::from_millis(5)),
        || Duration::from_millis(400),
    );
}

#[test]
fn costs_keep_their_growth_class() {
    let (short_bytes, long_bytes) = (document(PARAGRAPHS), document(PARAGRAPHS * GROWTH_STEP));
    guard(
        "open 1,000 -> 4,000 paragraphs",
        LINEAR,
        || time(OPENS, || open(&short_bytes)),
        || time(OPENS, || open(&long_bytes)),
    );
    let (short, long) = (open(&short_bytes), open(&long_bytes));
    let (short_edit, long_edit) = (typing(&short), typing(&long));
    guard(
        "apply one typing edit to 1,000 -> 4,000 paragraphs",
        LINEAR,
        || time(OPENS, || apply(&short, &short_edit)),
        || time(OPENS, || apply(&long, &long_edit)),
    );
    guard(
        "apply one typing edit to 1,000 paragraphs, against opening them",
        ONE_EDIT_IN_OPENS,
        || time(OPENS, || open(&short_bytes)),
        || time(OPENS, || apply(&short, &short_edit)),
    );
}
