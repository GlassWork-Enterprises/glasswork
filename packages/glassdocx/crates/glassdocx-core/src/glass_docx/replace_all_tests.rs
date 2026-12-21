//! `replace_all_text` over created documents and the checked-in corpus.

use super::super::{
    DocxAnchor, DocxChangeKind, DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxNewParagraph,
    DocxNoteKind, DocxOperation, DocxParagraph, DocxReplacements, DocxTransaction,
};

fn fixture(name: &str) -> DocxDocument {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/docx")
        .join(name);
    DocxDocument::open(std::fs::read(&path).unwrap()).unwrap()
}

fn created(paragraphs: &[&str]) -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: paragraphs
            .iter()
            .map(|text| DocxNewParagraph {
                text: (*text).into(),
                style: None,
            })
            .collect(),
        ..DocxCreateSpec::default()
    })
    .unwrap()
}

fn replace(find: &str, replace: &str) -> DocxOperation {
    with(find, replace, |_| {})
}

/// `replace_all_text` with the options `set` changes.
fn with(find: &str, replace: &str, set: impl FnOnce(&mut Options)) -> DocxOperation {
    let mut options = Options::default();
    set(&mut options);
    DocxOperation::ReplaceAllText {
        find: find.into(),
        replace: replace.into(),
        match_case: options.match_case,
        whole_word: options.whole_word,
        scope: options.scope,
        max_replacements: options.max_replacements,
    }
}

#[derive(Default)]
struct Options {
    match_case: bool,
    whole_word: bool,
    scope: Option<DocxAnchor>,
    max_replacements: Option<usize>,
}

fn run(
    document: &DocxDocument,
    edit: DocxOperation,
    tracked: bool,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    document.apply(&DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: tracked,
        author: Some("Editor".into()),
        date: Some("2026-09-29T00:00:00Z".into()),
        edits: vec![edit],
    })
}

fn passed(
    document: &DocxDocument,
    edit: DocxOperation,
    tracked: bool,
) -> (DocxDocument, DocxEditReceipt) {
    let (edited, receipt) = run(document, edit, tracked).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?} {:?}",
        receipt.verification.checks_failed, receipt.steps
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (edited, receipt)
}

fn run_text(paragraph: &DocxParagraph) -> String {
    paragraph.runs.iter().map(|run| run.text.as_str()).collect()
}

fn main_texts(document: &DocxDocument) -> Vec<String> {
    document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .map(run_text)
        .collect()
}

fn counts(receipt: &DocxEditReceipt) -> DocxReplacements {
    receipt.steps[0].replacements.clone().unwrap()
}

fn by_text<'a>(document: &'a DocxDocument, text: &str) -> &'a DocxParagraph {
    document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text == text)
        .unwrap_or_else(|| panic!("no paragraph reads {text:?}"))
}

#[test]
fn replace_all_replaces_every_match_in_every_paragraph_without_looping() {
    let document = created(&["cat and Cat and CAT", "concatenate", "no match here", "cat"]);
    let (edited, receipt) = passed(&document, replace("cat", "cats"), false);
    assert_eq!(
        main_texts(&edited),
        [
            "cats and cats and cats",
            "concatsenate",
            "no match here",
            "cats"
        ]
    );
    assert_eq!(
        counts(&receipt),
        DocxReplacements {
            replaced: 5,
            skipped: 0
        }
    );
    let step = &receipt.steps[0];
    assert_eq!(step.op, "replace_all_text");
    assert!(step.verified);
    assert_eq!(step.detail, "replaced 5 matches in 3 paragraphs; skipped 0");
    // The receipt points at the first paragraph it changed.
    assert_eq!(
        step.anchor.as_ref().unwrap().paragraph_id,
        edited.descriptor().paragraphs[0].anchor.paragraph_id
    );
}

#[test]
fn replace_all_honours_match_case_and_whole_word() {
    let document = created(&["cat Cat category bobcat cat."]);
    let case = with("Cat", "Dog", |o| o.match_case = true);
    let (edited, receipt) = passed(&document, case, false);
    assert_eq!(main_texts(&edited), ["cat Dog category bobcat cat."]);
    assert_eq!(counts(&receipt).replaced, 1);

    let whole = with("cat", "dog", |o| o.whole_word = true);
    let (edited, receipt) = passed(&document, whole, false);
    assert_eq!(main_texts(&edited), ["dog dog category bobcat dog."]);
    assert_eq!(counts(&receipt).replaced, 3);
}

#[test]
fn replace_all_keeps_unicode_offsets_and_folds_accented_capitals() {
    let document = created(&["Café 🦀 CAFÉ café", "ß stays ß"]);
    let (edited, receipt) = passed(&document, replace("café", "bar"), false);
    assert_eq!(main_texts(&edited)[0], "bar 🦀 bar bar");
    assert_eq!(counts(&receipt).replaced, 3);
    // "ß" lowercases to itself and uppercases to two letters: a match stays
    // one character long, so "SS" is not "ß".
    assert!(run(&document, replace("SS", "x"), false)
        .unwrap_err()
        .contains("found no match"));
}

#[test]
fn tracked_replace_all_is_reviewable_and_reject_restores_the_original() {
    let document = created(&["alpha beta alpha", "beta"]);
    let (edited, receipt) = passed(&document, replace("alpha", "gamma"), true);
    assert!(receipt.steps[0].tracked);
    let paragraph = &edited.descriptor().paragraphs[0];
    assert_eq!(run_text(paragraph), "alphagamma beta alphagamma");
    let changed = |kind: DocxChangeKind| {
        paragraph
            .runs
            .iter()
            .filter(|run| {
                run.change.as_ref().is_some_and(|change| {
                    change.kind == kind && change.author.as_deref() == Some("Editor")
                })
            })
            .map(|run| run.text.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(changed(DocxChangeKind::Deleted), ["alpha", "alpha"]);
    assert_eq!(changed(DocxChangeKind::Inserted), ["gamma", "gamma"]);

    let review = |verb: fn(Option<DocxAnchor>, Option<String>) -> DocxOperation| {
        passed(&edited, verb(None, None), false).0
    };
    let rejected = review(|scope, by_author| DocxOperation::RejectChanges { scope, by_author });
    assert_eq!(main_texts(&rejected), main_texts(&document));
    let accepted = review(|scope, by_author| DocxOperation::AcceptChanges { scope, by_author });
    assert_eq!(main_texts(&accepted), ["gamma beta gamma", "beta"]);
}

/// "visit example site. visit example site." with the first "example
/// site" a link.
fn linked() -> DocxDocument {
    let document = created(&["visit example site. visit example site."]);
    let anchor = document.descriptor().paragraphs[0].anchor.clone();
    passed(
        &document,
        DocxOperation::InsertHyperlink {
            anchor,
            start: 6,
            end: 18,
            expected_text: "example site".into(),
            url: "https://example.com/".into(),
        },
        false,
    )
    .0
}

#[test]
fn replace_all_skips_a_match_across_a_link_boundary_and_names_it() {
    let document = linked();
    let (edited, receipt) = passed(&document, replace("visit example", "see"), false);
    assert_eq!(main_texts(&edited), ["visit example site. see site."]);
    assert_eq!(
        counts(&receipt),
        DocxReplacements {
            replaced: 1,
            skipped: 1
        }
    );
    let warnings = &receipt.steps[0].warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("paragraph 0: skipped \"visit example\" at 0..13:")
            && warnings[0].contains("crosses a container boundary"),
        "{warnings:?}"
    );
    // Inside the link, a match is replaced and stays linked.
    let (edited, _) = passed(&document, replace("example", "sample"), false);
    let paragraph = &edited.descriptor().paragraphs[0];
    assert_eq!(run_text(paragraph), "visit sample site. visit sample site.");
    assert!(paragraph.runs.iter().any(|run| run.text.contains("sample")
        && run.hyperlink.as_deref() == Some("https://example.com/")));
    // A step that could replace nothing is refused, with the reason.
    let refused = run(&document, replace("site. visit", "x"), false).unwrap_err();
    assert!(
        refused.contains("found 1 match of")
            && refused.contains("could replace none")
            && refused.contains("crosses a container boundary"),
        "{refused}"
    );
}

#[test]
fn replace_all_does_not_search_deleted_text_and_skips_others_insertions() {
    let report = fixture("report.docx");
    let (edited, receipt) = passed(&report, replace("figure", "chart"), false);
    assert_eq!(
        counts(&receipt),
        DocxReplacements {
            replaced: 3,
            skipped: 1
        }
    );
    let texts = main_texts(&edited);
    assert!(texts.contains(&"2. charts".to_string()), "{texts:?}");
    assert!(
        texts.contains(&"chart 1: quarterly charts".to_string()),
        "{texts:?}"
    );
    // The deleted "the original figure" is not a match; the inserted "the
    // revised figure" is someone's tracked insertion and is left to review.
    let review = texts
        .iter()
        .find(|text| text.starts_with("This sentence carries"))
        .unwrap();
    assert!(
        review.ends_with("the original figurethe revised figure"),
        "{review}"
    );
    let warnings = &receipt.steps[0].warnings;
    assert!(
        warnings.len() == 1 && warnings[0].contains("inside a tracked insertion"),
        "{warnings:?}"
    );
}

#[test]
fn replace_all_does_not_search_field_codes_and_skips_field_results() {
    let fields = fixture("notes-fields.docx");
    // " REF total \h " is the field's instruction: not a match.
    let (edited, receipt) = passed(&fields, replace("total", "sum"), false);
    assert_eq!(counts(&receipt).replaced, 2);
    assert_eq!(counts(&receipt).skipped, 0);
    let texts = main_texts(&edited);
    assert!(texts.contains(&"The audited sum is 4,250.".to_string()));
    assert!(texts.contains(&"As stated above, the sum is  REF total \\h 4,250.".to_string()));
    // A field's displayed result is a match, and is skipped by name.
    let (_, receipt) = passed(&fields, replace("4,250", "4,300"), false);
    assert_eq!(
        counts(&receipt),
        DocxReplacements {
            replaced: 1,
            skipped: 1
        }
    );
    assert!(
        receipt.steps[0].warnings[0].contains("field content"),
        "{:?}",
        receipt.steps[0].warnings
    );
    // "Figure  SEQ Figure ..." holds one visible "Figure".
    let (edited, receipt) = passed(&fields, replace("Figure", "Chart"), false);
    assert_eq!(counts(&receipt).replaced, 1);
    assert!(main_texts(&edited)
        .contains(&"Chart  SEQ Figure \\* ARABIC 1: a numbered caption".to_string()));
    // A match that runs across the instruction is skipped.
    let across = run(&fields, replace("is 4,250", "x"), false).unwrap();
    assert_eq!(counts(&across.1).skipped, 1);
    assert!(
        across.1.steps[0].warnings[0].contains("runs across a tracked deletion or a field code")
    );
}

#[test]
fn replace_all_reaches_both_copies_of_a_twice_saved_text_box() {
    for tracked in [false, true] {
        let document = fixture("alternatecontent-textbox.docx");
        let (edited, receipt) = passed(&document, replace("e", "3"), tracked);
        let paragraphs = &edited.descriptor().paragraphs;
        // Choice copies 1-4 and their legacy twins 5-8 read alike.
        for (choice, fallback) in [(1, 5), (2, 6), (3, 7), (4, 8)] {
            assert_eq!(
                run_text(&paragraphs[choice]),
                run_text(&paragraphs[fallback])
            );
            assert_eq!(paragraphs[choice].runs, paragraphs[fallback].runs);
        }
        if !tracked {
            assert_eq!(run_text(&paragraphs[2]), "R3v3nu3 gr3w in 3v3ry r3gion.");
            // The paragraph holding the box and the box inside it both changed.
            assert_eq!(
                run_text(&paragraphs[9]),
                "Anchor paragraph holds th3 t3xt box."
            );
            assert_eq!(run_text(&paragraphs[0]), "B3for3 th3 t3xt box");
        }
        // A legacy copy is never counted twice.
        let expected = document
            .descriptor()
            .paragraphs
            .iter()
            .filter(|paragraph| !paragraph.is_alternate_fallback())
            .map(|paragraph| {
                run_text(paragraph)
                    .chars()
                    .filter(|c| matches!(c, 'e' | 'E'))
                    .count()
            })
            .sum::<usize>();
        assert_eq!(counts(&receipt).replaced, expected);
    }
    // The receipt compares each primary copy with its legacy twin: apply
    // marks exactly the primary copies it edited, never a twin.
    let document = fixture("alternatecontent-textbox.docx");
    let package = document.package().unwrap();
    let xml = package.xml("word/document.xml").unwrap();
    let request = super::Request {
        find: "e",
        replace: "3",
        match_case: false,
        whole_word: false,
        scope: None,
        max_replacements: None,
    };
    let applied = super::apply(xml, document.descriptor(), &request, None).unwrap();
    let paragraphs = &document.descriptor().paragraphs;
    let mirrored: Vec<usize> = applied
        .expectation
        .paragraphs
        .iter()
        .filter(|entry| entry.mirrored)
        .map(|entry| entry.part_ordinal)
        .collect();
    assert_eq!(mirrored, [1, 2, 3, 4]);
    assert!(mirrored
        .iter()
        .all(|&ordinal| paragraphs[ordinal].alternate.is_some()
            && !paragraphs[ordinal].is_alternate_fallback()));
}

/// "Revenue[footnote] grew strongly.": the reference sits between the runs
/// a match spans.
fn footnoted() -> DocxDocument {
    let document = created(&["Revenue grew strongly."]);
    let anchor = document.descriptor().paragraphs[0].anchor.clone();
    passed(
        &document,
        DocxOperation::InsertNote {
            kind: DocxNoteKind::Footnote,
            anchor,
            offset: 7,
            text: "Audited.".into(),
        },
        false,
    )
    .0
}

#[test]
fn replace_all_warns_when_a_replacement_moves_a_note_reference() {
    let document = footnoted();
    for (tracked, side, text) in [
        (false, "follows", "Sales rose strongly."),
        (true, "precedes", "Revenue grewSales rose strongly."),
    ] {
        let (edited, receipt) = passed(&document, replace("Revenue grew", "Sales rose"), tracked);
        assert_eq!(main_texts(&edited), [text]);
        assert_eq!(
            counts(&receipt),
            DocxReplacements {
                replaced: 1,
                skipped: 0
            }
        );
        let warnings = &receipt.steps[0].warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("paragraph 0: replaced \"Revenue grew\" at 0..12: ")
                && warnings[0].ends_with(&format!(
                    "a footnote reference between runs 0 and 1 now {side} the new text"
                )),
            "{warnings:?}"
        );
    }
    // A match clear of the reference moves nothing and says nothing.
    let (_, receipt) = passed(&document, replace("strongly", "fast"), false);
    assert!(receipt.steps[0].warnings.is_empty());
}

#[test]
fn replace_all_names_the_first_twenty_skips_and_counts_the_rest() {
    // 25 paragraphs whose "visit example" crosses a link, and one plain.
    let mut texts = vec!["visit example site."; 25];
    texts.push("visit example");
    let document = created(&texts);
    let edits = document.descriptor().paragraphs[..25]
        .iter()
        .map(|paragraph| DocxOperation::InsertHyperlink {
            anchor: paragraph.anchor.clone(),
            start: 6,
            end: 18,
            expected_text: "example site".into(),
            url: "https://example.com/".into(),
        })
        .collect();
    let (linked, _) = document
        .apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: None,
            date: None,
            edits,
        })
        .unwrap();
    let (edited, receipt) = passed(&linked, replace("visit example", "see"), false);
    assert_eq!(main_texts(&edited)[25], "see");
    assert_eq!(
        counts(&receipt),
        DocxReplacements {
            replaced: 1,
            skipped: 25
        }
    );
    let warnings = &receipt.steps[0].warnings;
    assert_eq!(warnings.len(), 21, "{warnings:?}");
    for (ordinal, warning) in warnings[..20].iter().enumerate() {
        assert!(
            warning.starts_with(&format!("paragraph {ordinal}: skipped \"visit example\"")),
            "{warning}"
        );
    }
    assert_eq!(warnings[20], "5 more matches were skipped");
}

#[test]
fn replace_all_does_not_search_a_tracked_moves_old_place() {
    // "A paragraph moved down." is Reviewer's move: its old place is not
    // searched and its new place, Reviewer's change, is skipped.
    let moves = fixture("moves.docx");
    let (edited, receipt) = passed(&moves, replace("paragraph", "section"), false);
    assert_eq!(
        counts(&receipt),
        DocxReplacements {
            replaced: 2,
            skipped: 1
        }
    );
    let texts = main_texts(&edited);
    assert!(
        texts.contains(&"Closing plain section.".to_string()),
        "{texts:?}"
    );
    assert_eq!(
        texts
            .iter()
            .filter(|text| *text == "A paragraph moved down.")
            .count(),
        2,
        "{texts:?}"
    );
}

#[test]
fn replace_all_scopes_to_one_body_paragraph() {
    let document = created(&["cat one", "cat two"]);
    let second = document.descriptor().paragraphs[1].anchor.clone();
    let scoped = with("cat", "dog", |o| o.scope = Some(second.clone()));
    let (edited, receipt) = passed(&document, scoped, false);
    assert_eq!(main_texts(&edited), ["cat one", "dog two"]);
    assert_eq!(counts(&receipt).replaced, 1);

    let ranged = with("cat", "dog", |o| {
        o.scope = Some(DocxAnchor {
            run_start: Some(0),
            run_end: Some(1),
            ..second
        })
    });
    assert!(run(&document, ranged, false)
        .unwrap_err()
        .contains("whole paragraph"));

    let report = fixture("report.docx");
    let header = by_text(&report, "GlassDocx corpus — header").anchor.clone();
    let in_header = with("corpus", "set", |o| o.scope = Some(header));
    assert!(run(&report, in_header, false)
        .unwrap_err()
        .contains("searches the main document body"));

    let textbox = fixture("alternatecontent-textbox.docx");
    let legacy = textbox.descriptor().paragraphs[6].anchor.clone();
    let on_legacy = with("Revenue", "Sales", |o| o.scope = Some(legacy));
    assert!(run(&textbox, on_legacy, false)
        .unwrap_err()
        .contains("legacy VML copy"));
}

#[test]
fn replace_all_enforces_max_replacements_and_refuses_bad_requests() {
    let document = created(&["a a a"]);
    let capped = |max: usize| with("a", "b", |o| o.max_replacements = Some(max));
    let refused = run(&document, capped(2), false).unwrap_err();
    assert!(
        refused.contains("found 3 matches") && refused.contains("more than max_replacements 2"),
        "{refused}"
    );
    let (edited, _) = passed(&document, capped(3), false);
    assert_eq!(main_texts(&edited), ["b b b"]);
    for (edit, reason) in [
        (capped(0), "max_replacements must be 1 to 10000"),
        (capped(10_001), "max_replacements must be 1 to 10000"),
        (replace("", "b"), "find text of 1 to 512"),
        (replace(&"a".repeat(513), "b"), "find text of 1 to 512"),
        (replace("a", &"b".repeat(513)), "at most 512"),
        (replace("a", "b\nc"), "cannot hold a line break"),
        (replace("a", "b\u{85}"), "no other control characters"),
        (replace("a\u{1}", "b"), "no other control characters"),
        (replace("zebra", "b"), "found no match of \"zebra\""),
    ] {
        let error = run(&document, edit, false).unwrap_err();
        assert!(error.contains(reason), "{error} lacks {reason}");
    }
}

#[test]
fn replace_all_is_alone_in_a_guarded_transaction() {
    let document = created(&["cat"]);
    let anchor = document.descriptor().paragraphs[0].anchor.clone();
    let mut transaction = DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: false,
        author: None,
        date: None,
        edits: vec![
            replace("cat", "dog"),
            DocxOperation::InsertParagraph {
                after: Some(anchor),
                text: "more".into(),
                style: None,
            },
        ],
    };
    assert!(document
        .apply(&transaction)
        .unwrap_err()
        .contains("must be the only edit"));
    transaction.edits.truncate(1);
    transaction.base_revision = None;
    assert!(document
        .apply(&transaction)
        .unwrap_err()
        .contains("require base_revision"));
}

#[test]
fn replace_all_finds_tabs_and_matches_across_runs() {
    let report = fixture("report.docx");
    // "reader with" spans two runs of one paragraph.
    let (edited, receipt) = passed(&report, replace("reader with", "reader, with"), false);
    assert_eq!(counts(&receipt).replaced, 1);
    assert!(main_texts(&edited)[2]
        .starts_with("This document exercises the retained-package reader, with styles"));
    let tabs = created(&["a\tb", "a b"]);
    let (edited, _) = passed(&tabs, replace("a\tb", "ab"), false);
    assert_eq!(main_texts(&edited), ["ab", "a b"]);
}

/// The receipt check reads attribution, not only text: a plain
/// replacement is not a tracked one, even when the run text agrees.
#[test]
fn replace_all_check_fails_a_replacement_without_its_tracked_markup() {
    let document = created(&["alpha"]);
    let (plain, _) = passed(&document, replace("alpha", "alphagamma"), false);
    let (tracked, receipt) = passed(&document, replace("alpha", "gamma"), true);
    assert_eq!(main_texts(&plain), main_texts(&tracked));
    let expectation = super::ReplaceAllExpectation {
        paragraphs: vec![super::ExpectedParagraph {
            part_ordinal: 0,
            full_text: "alphagamma".into(),
            hits: vec![(0, 5, 5)],
            mirrored: false,
        }],
        author: Some("Editor".into()),
        touched: 1,
        counts: counts(&receipt),
    };
    assert!(super::check(&expectation, tracked.descriptor()).0);
    let (verified, _, detail) = super::check(&expectation, plain.descriptor());
    assert!(!verified);
    assert!(
        detail.contains("not a tracked deletion and insertion"),
        "{detail}"
    );
}

/// The check compares a text box's two copies whole, not only their text:
/// a legacy copy whose formatting parted from the primary one fails it.
#[test]
fn replace_all_check_fails_a_legacy_copy_that_differs() {
    let document = fixture("alternatecontent-textbox.docx");
    let xml = document
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    // Italicise the second copy's "Margins held steady." (the legacy one).
    let plain = "<w:r><w:t>Margins held steady.</w:t></w:r>";
    let at = xml.rfind(plain).unwrap();
    assert_ne!(at, xml.find(plain).unwrap());
    let mut parted = xml.clone();
    parted.replace_range(
        at..at + plain.len(),
        "<w:r><w:rPr><w:i/></w:rPr><w:t>Margins held steady.</w:t></w:r>",
    );
    let (parted, _) = document
        .apply(&DocxTransaction {
            base_revision: None,
            track_changes: false,
            author: None,
            date: None,
            edits: vec![DocxOperation::PatchPart {
                part: "word/document.xml".into(),
                xml: parted,
            }],
        })
        .unwrap();
    let expectation = |mirrored: bool| super::ReplaceAllExpectation {
        paragraphs: vec![super::ExpectedParagraph {
            part_ordinal: 3,
            full_text: "Margins held steady.".into(),
            hits: Vec::new(),
            mirrored,
        }],
        author: None,
        touched: 1,
        counts: DocxReplacements {
            replaced: 0,
            skipped: 0,
        },
    };
    assert!(super::check(&expectation(true), document.descriptor()).0);
    assert!(super::check(&expectation(false), parted.descriptor()).0);
    let (verified, _, detail) = super::check(&expectation(true), parted.descriptor());
    assert!(!verified);
    assert!(detail.contains("legacy copy does not match"), "{detail}");
}
