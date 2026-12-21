//! Deck assertions: `add_assertion` and `remove_assertion` on the real
//! corpus, where they are stored and what stays byte-identical, each
//! predicate's pass, fail and stale paths, the receipt's re-evaluation of
//! assertions an edit touched, refusals and bounds, and unreadable or
//! hostile stored data. The honesty rule is the subject: nothing reports
//! `pass` it did not compute.
use super::limits::{
    MAX_ASSERTIONS, MAX_ASSERTION_DATA_BYTES, MAX_ASSERTION_NAME_CHARS, MAX_ASSERTION_SCOPE_ITEMS,
    MAX_ASSERTION_SUBJECTS, MAX_ASSERTION_VALUES,
};
use super::structure_tests::{apply, assert_refused, patched, REPORT, SLIDE_1, SLIDE_2};
use super::*;
use crate::opc_package::{save_patched, PartPatches};

const TAGS: &str = "ppt/tags/tag1.xml";
const PRESENTATION_RELS: &str = "ppt/_rels/presentation.xml.rels";

fn assertion(
    id: &str,
    scope: SlidesAssertionScope,
    predicate: SlidesAssertionPredicate,
) -> SlidesAssertion {
    SlidesAssertion {
        id: id.into(),
        scope,
        predicate,
    }
}

fn add(assertion: SlidesAssertion) -> SlidesOperation {
    SlidesOperation::AddAssertion { assertion }
}

fn anchor(part: &str, shape_id: &str) -> SlidesAnchor {
    SlidesAnchor {
        part: part.into(),
        shape_id: shape_id.into(),
    }
}

/// Slide 2's "TextBox 3": 288 by 36 points, one line of Calibri.
fn text_box() -> SlidesAnchor {
    anchor(SLIDE_2, "4")
}

/// report.pptx with a plain text box on slide 2, right of "TextBox 3"
/// (which holds a link, so `set_text` refuses it): 288 by 36 points, one
/// line of the deck's default text.
fn with_box() -> (SlidesDocument, SlidesAnchor) {
    let (document, receipt) = applied(
        REPORT,
        vec![SlidesOperation::InsertTextBox {
            part: SLIDE_2.into(),
            rect: SlideRect {
                x: 360.0,
                y: 216.0,
                width: 288.0,
                height: 36.0,
                rotation: 0.0,
            },
            text: "Q3 revenue".into(),
            font_size: None,
        }],
    );
    let anchor = receipt.created_shapes[0].clone();
    (document, anchor)
}

fn shapes(anchors: &[SlidesAnchor]) -> SlidesAssertionScope {
    SlidesAssertionScope::Shapes {
        anchors: anchors.to_vec(),
    }
}

fn applied(source: &[u8], edits: Vec<SlidesOperation>) -> (SlidesDocument, SlidesEditReceipt) {
    apply(source, edits).unwrap()
}

/// `document` with `edits` applied.
fn then(
    document: &SlidesDocument,
    edits: Vec<SlidesOperation>,
) -> (SlidesDocument, SlidesEditReceipt) {
    applied(document.source_bytes(), edits)
}

#[test]
fn translucent_text_accepts_an_exact_rgba_color_assertion() {
    let (document, anchor) = with_box();
    let (coloured, _) = then(
        &document,
        vec![SlidesOperation::SetTextFormat {
            anchor: anchor.clone(),
            bold: None,
            italic: None,
            color: Some("#FF0000".into()),
            alignment: None,
        }],
    );
    let translucent = SlidesDocument::open(patched(
        coloured.source_bytes(),
        &[(
            SLIDE_2,
            r#"<a:srgbClr val="FF0000"/>"#,
            r#"<a:srgbClr val="FF0000"><a:alpha val="50000"/></a:srgbClr>"#,
        )],
    ))
    .unwrap();
    assert_eq!(
        translucent.shape(&anchor).unwrap().paragraphs[0].runs[0].color,
        "#FF000080"
    );
    for (color, expected) in [
        ("#ff000080", SlidesAssertionStatus::Pass),
        ("#FF0000", SlidesAssertionStatus::Fail),
    ] {
        let (checked, _) = then(
            &translucent,
            vec![add(assertion(
                "alpha",
                shapes(std::slice::from_ref(&anchor)),
                SlidesAssertionPredicate::ColorsWithin {
                    colors: vec![color.into()],
                },
            ))],
        );
        assert_eq!(
            result(&checked.evaluate_assertions(), "alpha").status,
            expected
        );
    }
}

fn result<'a>(results: &'a [SlidesAssertionResult], id: &str) -> &'a SlidesAssertionResult {
    results
        .iter()
        .find(|result| result.assertion.id == id)
        .unwrap_or_else(|| panic!("no result for {id} in {results:#?}"))
}

fn evaluated(document: &SlidesDocument, assertion: &SlidesAssertion) -> SlidesAssertionResult {
    super::assertions::evaluate(document, assertion)
}

fn part_text(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// One of every predicate. The match makes a new predicate fail to
/// compile here until the honesty test below covers it.
fn every_predicate() -> Vec<SlidesAssertionPredicate> {
    let all = vec![
        SlidesAssertionPredicate::TextFits {},
        SlidesAssertionPredicate::WithinSafeMargin { inset_pt: 18.0 },
        SlidesAssertionPredicate::FontsWithin {
            families: vec!["Calibri".into()],
        },
        SlidesAssertionPredicate::ColorsWithin {
            colors: vec!["#000000".into()],
        },
        SlidesAssertionPredicate::HasTitle {},
        SlidesAssertionPredicate::LinkedFigureResolves {},
    ];
    for predicate in &all {
        match predicate {
            SlidesAssertionPredicate::TextFits {}
            | SlidesAssertionPredicate::WithinSafeMargin { .. }
            | SlidesAssertionPredicate::FontsWithin { .. }
            | SlidesAssertionPredicate::ColorsWithin { .. }
            | SlidesAssertionPredicate::HasTitle {}
            | SlidesAssertionPredicate::LinkedFigureResolves {} => {}
        }
    }
    all
}

/// Assertions are stored in a new tags part the presentation names from a
/// customer data list the schema places before `defaultTextStyle`; no
/// slide changes, every other part stays byte-identical, and they reopen
/// exactly as added.
#[test]
fn added_assertions_are_stored_in_a_presentation_tags_part_and_reopen() {
    let fits = assertion(
        "fits",
        SlidesAssertionScope::Deck {},
        SlidesAssertionPredicate::TextFits {},
    );
    let titled = assertion(
        "titled",
        SlidesAssertionScope::Slides {
            parts: vec![SLIDE_1.into()],
        },
        SlidesAssertionPredicate::HasTitle {},
    );
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    assert!(source.descriptor().assertions.is_empty());
    assert!(source.descriptor().capabilities.deck_assertions);
    let (document, receipt) = applied(REPORT, vec![add(fits.clone()), add(titled.clone())]);
    assert!(receipt.verification.passed, "{receipt:#?}");
    assert!(receipt.before.is_empty() && receipt.after.is_empty());
    assert_eq!(
        document.descriptor().assertions,
        vec![fits.clone(), titled.clone()]
    );
    assert_eq!(document.descriptor().slides, source.descriptor().slides);
    let mut changed = receipt.preservation.parts_patched.clone();
    changed.extend(receipt.preservation.parts_added.clone());
    changed.sort();
    changed.dedup();
    assert_eq!(
        changed,
        vec![
            "[Content_Types].xml".to_owned(),
            PRESENTATION_RELS.into(),
            "ppt/presentation.xml".into(),
            TAGS.into()
        ]
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    let presentation = part_text(&document, "ppt/presentation.xml");
    let list = presentation.find("<p:custDataLst><p:tags r:id=\"rId10\"/></p:custDataLst>");
    let styles = presentation.find("<p:defaultTextStyle>");
    assert!(list.is_some() && list < styles, "{presentation}");
    assert!(part_text(&document, PRESENTATION_RELS).contains(
        r#"Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tags" Target="tags/tag1.xml""#
    ));
    assert!(part_text(&document, "[Content_Types].xml").contains(
        r#"PartName="/ppt/tags/tag1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tags+xml""#
    ));
    assert!(part_text(&document, TAGS).contains(
        r#"<p:tag name="GLASSSLIDES_ASSERTIONS_V1" val="[{&quot;id&quot;:&quot;fits&quot;"#
    ));
    // A reopen from bytes reads the same list, and replaying the
    // transaction writes the same bytes.
    let reopened = SlidesDocument::open(document.source_bytes().to_vec()).unwrap();
    assert_eq!(
        reopened.descriptor().assertions,
        vec![fits.clone(), titled.clone()]
    );
    let (replayed, _) = applied(REPORT, vec![add(fits), add(titled)]);
    assert_eq!(replayed.source_bytes(), document.source_bytes());
}

/// A later add appends to the stored list in place, and a remove takes
/// one out; removing the last leaves an empty list, not a missing tag.
#[test]
fn assertions_are_appended_and_removed_in_the_same_tag() {
    let first = assertion(
        "first",
        SlidesAssertionScope::Deck {},
        SlidesAssertionPredicate::HasTitle {},
    );
    let second = assertion(
        "second",
        SlidesAssertionScope::Deck {},
        SlidesAssertionPredicate::WithinSafeMargin { inset_pt: 12.5 },
    );
    let (one, _) = applied(REPORT, vec![add(first.clone())]);
    let (two, receipt) = then(&one, vec![add(second.clone())]);
    assert_eq!(
        two.descriptor().assertions,
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        receipt.preservation.parts_patched,
        vec![TAGS.to_owned()],
        "only the tags part changes once it exists"
    );
    let (removed, receipt) = then(
        &two,
        vec![SlidesOperation::RemoveAssertion { id: "first".into() }],
    );
    assert!(receipt.verification.passed);
    assert!(receipt.assertions.is_empty(), "a removal evaluates nothing");
    assert_eq!(removed.descriptor().assertions, vec![second]);
    let (empty, _) = then(
        &removed,
        vec![SlidesOperation::RemoveAssertion {
            id: "second".into(),
        }],
    );
    assert!(empty.descriptor().assertions.is_empty());
    assert!(part_text(&empty, TAGS).contains(r#"val="[]""#));
    assert_refused(
        apply(
            empty.source_bytes(),
            vec![SlidesOperation::RemoveAssertion {
                id: "second".into(),
            }],
        ),
        "no assertion 'second'",
    );
}

/// Acceptance: after a set_text that overflows, the text_fits assertion
/// reports fail with the object's anchor, naming the faces it measured
/// in; the browser check it has none of stays stale.
#[test]
fn an_overflowing_set_text_fails_text_fits_with_the_anchor() {
    let (boxed, text) = with_box();
    let fits = assertion(
        "box-fits",
        shapes(std::slice::from_ref(&text)),
        SlidesAssertionPredicate::TextFits {},
    );
    let (document, receipt) = then(&boxed, vec![add(fits)]);
    let added = result(&receipt.assertions, "box-fits");
    assert_eq!(added.status, SlidesAssertionStatus::Pass, "{added:#?}");
    assert_eq!((added.passed, added.failed, added.stale), (1, 0, 0));
    assert_eq!(added.browser_agreement, Some(SlidesAssertionStatus::Stale));
    assert_eq!(added.measured_with[0].face, "Carlito");
    assert_eq!(added.measured_with[0].source_family, "Calibri");

    let (_, receipt) = then(
        &document,
        vec![SlidesOperation::SetText {
            anchor: text.clone(),
            text: "Revenue grew in every region this quarter, led by the North, where two new contracts closed early.".into(),
        }],
    );
    let overflowing = result(&receipt.assertions, "box-fits");
    assert_eq!(
        overflowing.status,
        SlidesAssertionStatus::Fail,
        "{overflowing:#?}"
    );
    assert_eq!(overflowing.failed, 1);
    let subject = &overflowing.subjects[0];
    assert_eq!(subject.anchor, Some(text));
    assert_eq!(subject.part, SLIDE_2);
    assert_eq!(subject.status, SlidesAssertionStatus::Fail);
    assert!(
        subject.detail.starts_with("overflows: its lines are")
            && subject.detail.ends_with("measured in Carlito for Calibri"),
        "{subject:#?}"
    );
    assert_eq!(
        overflowing.browser_agreement,
        Some(SlidesAssertionStatus::Stale)
    );
}

/// Acceptance: no predicate reports pass without computing it. Each one,
/// evaluated with no browser oracle, over scopes whose subjects are gone
/// and on the real corpus: a pass always rests on checked subjects and no
/// failing or unchecked one; linked figures are stale whatever the scope;
/// text fit's browser row is stale.
#[test]
fn no_predicate_reports_pass_without_computing_it() {
    let (document, receipt) = applied(
        REPORT,
        vec![SlidesOperation::DeleteShape { anchor: text_box() }],
    );
    assert!(receipt.verification.passed);
    let scopes = [
        SlidesAssertionScope::Deck {},
        SlidesAssertionScope::Slides {
            parts: vec![SLIDE_1.into(), SLIDE_2.into()],
        },
        shapes(&[anchor(SLIDE_1, "2"), anchor(SLIDE_1, "4")]),
    ];
    for predicate in every_predicate() {
        for scope in &scopes {
            if matches!(predicate, SlidesAssertionPredicate::HasTitle {})
                && matches!(scope, SlidesAssertionScope::Shapes { .. })
            {
                continue;
            }
            let checked = evaluated(&document, &assertion("a", scope.clone(), predicate.clone()));
            if checked.status == SlidesAssertionStatus::Pass {
                assert!(
                    checked.passed > 0 && checked.failed == 0 && checked.stale == 0,
                    "{checked:#?}"
                );
            }
            assert_eq!(
                checked.passed + checked.failed + checked.stale == 0,
                checked.status == SlidesAssertionStatus::Stale && (checked.subjects.is_empty()),
                "{checked:#?}"
            );
        }
        // Every subject gone: nothing was computed, so nothing passes.
        let gone = [
            SlidesAssertionScope::Slides {
                parts: vec!["ppt/slides/slide9.xml".into()],
            },
            shapes(&[text_box()]),
        ];
        for scope in gone {
            if matches!(predicate, SlidesAssertionPredicate::HasTitle {})
                && matches!(scope, SlidesAssertionScope::Shapes { .. })
            {
                continue;
            }
            let checked = evaluated(&document, &assertion("a", scope, predicate.clone()));
            assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
            assert_eq!(checked.passed, 0, "{checked:#?}");
            if !matches!(predicate, SlidesAssertionPredicate::LinkedFigureResolves {}) {
                assert_eq!(checked.stale, 1, "{checked:#?}");
            }
        }
        let text_fits = matches!(predicate, SlidesAssertionPredicate::TextFits {});
        let checked = evaluated(
            &document,
            &assertion("a", SlidesAssertionScope::Deck {}, predicate.clone()),
        );
        assert_eq!(
            checked.browser_agreement,
            text_fits.then_some(SlidesAssertionStatus::Stale),
            "no browser oracle is wired, so its row is stale, never pass"
        );
        if matches!(predicate, SlidesAssertionPredicate::LinkedFigureResolves {}) {
            assert_eq!(checked.status, SlidesAssertionStatus::Stale);
            assert!(checked.detail.contains("never passes"));
        }
    }
    // A shapes scope naming an object without text (slide 1's picture) is
    // stale for a text predicate, not a counted pass.
    let picture = anchor(SLIDE_1, "5");
    for predicate in [
        SlidesAssertionPredicate::TextFits {},
        SlidesAssertionPredicate::FontsWithin {
            families: vec!["Calibri".into()],
        },
        SlidesAssertionPredicate::ColorsWithin {
            colors: vec!["#000000".into()],
        },
    ] {
        let checked = evaluated(
            &document,
            &assertion("a", shapes(std::slice::from_ref(&picture)), predicate),
        );
        assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
        assert_eq!((checked.passed, checked.stale), (0, 1), "{checked:#?}");
        assert_eq!(checked.subjects[0].detail, "it holds no text to check");
    }
    // A slides scope naming a slide with nothing a text predicate reads is
    // stale, not a vacuous pass.
    let (blank, _) = applied(
        REPORT,
        vec![SlidesOperation::InsertSlide {
            layout_part: "ppt/slideLayouts/slideLayout7.xml".into(),
            after: None,
            title: None,
            body: Vec::new(),
            notes: None,
        }],
    );
    let new_slide = blank.descriptor().slides[0].part.clone();
    for predicate in [
        SlidesAssertionPredicate::TextFits {},
        SlidesAssertionPredicate::FontsWithin {
            families: vec!["Calibri".into()],
        },
    ] {
        let checked = evaluated(
            &blank,
            &assertion(
                "a",
                SlidesAssertionScope::Slides {
                    parts: vec![new_slide.clone()],
                },
                predicate,
            ),
        );
        assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
        assert_eq!(checked.detail, "nothing in its scope to check");
    }
}

/// Text the preview does not measure is stale, never a fit: glyphs the
/// faces lack, a table, a box the reader cannot place, a retained
/// object's text, vertical and multi-column text, and the members of a
/// group or of a GlassSlides chart. Text an autofit shrinks passes at the
/// scale it stores.
#[test]
fn text_fits_is_stale_where_the_preview_does_not_measure() {
    let fits = |anchor: &SlidesAnchor| {
        assertion(
            "a",
            shapes(std::slice::from_ref(anchor)),
            SlidesAssertionPredicate::TextFits {},
        )
    };
    for body in [
        r#"<a:bodyPr wrap="none" vert="vert270">"#,
        r#"<a:bodyPr wrap="none" numCol="2">"#,
    ] {
        let document = SlidesDocument::open(patched(
            REPORT,
            &[(SLIDE_2, r#"<a:bodyPr wrap="none">"#, body)],
        ))
        .unwrap();
        let checked = evaluated(&document, &fits(&text_box()));
        assert_eq!(
            checked.status,
            SlidesAssertionStatus::Stale,
            "{body}: {checked:#?}"
        );
        assert!(
            checked.subjects[0]
                .detail
                .contains("vertical or multi-column"),
            "{checked:#?}"
        );
    }
    let grouped = super::groups_tests::grouped_report();
    let group = grouped.descriptor().slides[0]
        .shapes
        .iter()
        .find(|shape| shape.name == "Grouped shapes")
        .unwrap();
    assert!(!group.members.is_empty() && group.opaque_kind.is_none());
    let (charted, receipt) = applied(
        REPORT,
        vec![super::charts_tests::insert(super::charts_tests::revenue())],
    );
    let chart = charted.shape(&receipt.created_shapes[0]).unwrap();
    assert!(chart.chart.is_some() && !chart.members.is_empty());
    for (document, object) in [(&grouped, group), (&charted, chart)] {
        let checked = evaluated(document, &fits(&object.anchor));
        assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
        assert!(
            checked.subjects[0].detail.contains("members"),
            "{checked:#?}"
        );
    }

    let (boxed, text) = with_box();
    let mut shrunk = boxed.clone();
    let body = shrunk
        .descriptor
        .slides
        .iter_mut()
        .flat_map(|slide| &mut slide.shapes)
        .find(|shape| shape.anchor == text)
        .and_then(|shape| shape.text_body.as_mut())
        .unwrap();
    body.font_scale = 62.5;
    let checked = evaluated(&shrunk, &fits(&text));
    assert_eq!(checked.status, SlidesAssertionStatus::Pass, "{checked:#?}");
    assert_eq!((checked.passed, checked.stale), (1, 0));
    assert_eq!(
        evaluated(&boxed, &fits(&text)).status,
        SlidesAssertionStatus::Pass
    );

    let (cjk, _) = then(
        &boxed,
        vec![SlidesOperation::SetText {
            anchor: text.clone(),
            text: "売上高".into(),
        }],
    );
    let checked = evaluated(
        &cjk,
        &assertion("a", shapes(&[text]), SlidesAssertionPredicate::TextFits {}),
    );
    assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
    assert!(checked.subjects[0].detail.contains("lack glyphs"));

    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let table = anchor(SLIDE_2, "3");
    let checked = evaluated(
        &source,
        &assertion(
            "a",
            shapes(std::slice::from_ref(&table)),
            SlidesAssertionPredicate::TextFits {},
        ),
    );
    assert_eq!(checked.status, SlidesAssertionStatus::Stale);
    assert!(checked.subjects[0]
        .detail
        .contains("PowerPoint grows a row"));

    let mut unplaced = source.clone();
    let shape = &mut unplaced.descriptor.slides[1].shapes[2];
    assert_eq!(shape.anchor, text_box());
    shape.rect = None;
    let checked = evaluated(
        &unplaced,
        &assertion(
            "a",
            shapes(&[text_box()]),
            SlidesAssertionPredicate::TextFits {},
        ),
    );
    assert_eq!(checked.status, SlidesAssertionStatus::Stale);
    assert!(checked.subjects[0].detail.contains("no box"));
    let margin = evaluated(
        &unplaced,
        &assertion(
            "a",
            shapes(&[text_box()]),
            SlidesAssertionPredicate::WithinSafeMargin { inset_pt: 0.0 },
        ),
    );
    assert_eq!(margin.status, SlidesAssertionStatus::Stale);

    let mut retained = source.clone();
    let shape = &mut retained.descriptor.slides[1].shapes[2];
    shape.opaque_kind = Some(SlidesOpaqueKind::SmartArt);
    shape.retained_text = "Revenue".into();
    for predicate in [
        SlidesAssertionPredicate::TextFits {},
        SlidesAssertionPredicate::FontsWithin {
            families: vec!["Calibri".into()],
        },
        // The linked run shows the theme's hyperlink colour, inside the
        // list: the retained object's unread text makes it stale.
        SlidesAssertionPredicate::ColorsWithin {
            colors: vec!["#0000FF".into()],
        },
    ] {
        let checked = evaluated(&retained, &assertion("a", shapes(&[text_box()]), predicate));
        assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
        assert!(
            checked.subjects[0].detail.contains("retained"),
            "{checked:#?}"
        );
    }
}

/// A retained object's own text is judged by its runs, and one that may
/// hold text the reader does not read into runs is stale, in every scope:
/// never a pass it did not compute. On real patched decks: slide 2's
/// "TextBox 3" outlined by `a:custGeom` with its run in Comic Sans MS, a
/// SmartArt frame and a native chart frame with no inline text, and
/// readable groups holding an outline wrapped in alternate content or a
/// native chart.
#[test]
fn retained_objects_never_pass_text_predicates_they_did_not_read() {
    let scopes = |object: &SlidesAnchor| {
        [
            SlidesAssertionScope::Deck {},
            SlidesAssertionScope::Slides {
                parts: vec![object.part.clone()],
            },
            shapes(std::slice::from_ref(object)),
        ]
    };
    let calibri = || SlidesAssertionPredicate::FontsWithin {
        families: vec!["Calibri".into()],
    };

    let outlined = SlidesDocument::open(patched(
        REPORT,
        &[
            (
                SLIDE_2,
                r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/>"#,
                r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="100" y="0"/></a:lnTo><a:lnTo><a:pt x="100" y="100"/></a:lnTo><a:close/></a:path></a:pathLst></a:custGeom><a:noFill/>"#,
            ),
            (
                SLIDE_2,
                r#"<a:rPr><a:hlinkClick r:id="rId2"/></a:rPr>"#,
                r#"<a:rPr><a:latin typeface="Comic Sans MS"/><a:hlinkClick r:id="rId2"/></a:rPr>"#,
            ),
        ],
    ))
    .unwrap();
    let shape = outlined.shape(&text_box()).unwrap();
    assert_eq!(shape.opaque_kind, Some(SlidesOpaqueKind::CustomGeometry));
    assert!(
        shape.retained_text.is_empty(),
        "its text body is read into runs"
    );
    for scope in scopes(&text_box()) {
        let checked = evaluated(&outlined, &assertion("a", scope, calibri()));
        assert_eq!(checked.status, SlidesAssertionStatus::Fail, "{checked:#?}");
        assert_eq!(checked.subjects[0].anchor, Some(text_box()));
        assert_eq!(
            checked.subjects[0].detail,
            "uses the typeface Comic Sans MS, outside the list"
        );
    }
    let listed = evaluated(
        &outlined,
        &assertion(
            "a",
            shapes(&[text_box()]),
            SlidesAssertionPredicate::FontsWithin {
                families: vec!["Calibri".into(), "Comic Sans MS".into()],
            },
        ),
    );
    assert_eq!(listed.status, SlidesAssertionStatus::Pass, "{listed:#?}");
    let fits = evaluated(
        &outlined,
        &assertion(
            "a",
            shapes(&[text_box()]),
            SlidesAssertionPredicate::TextFits {},
        ),
    );
    assert_eq!(fits.status, SlidesAssertionStatus::Stale, "{fits:#?}");
    assert!(fits.subjects[0].detail.contains("retained"), "{fits:#?}");

    // Frames whose text lives in other parts, with none inline.
    for (uri, kind) in [
        ("diagram", SlidesOpaqueKind::SmartArt),
        ("chart", SlidesOpaqueKind::Chart),
    ] {
        let frame = format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="20" name="Frame 19"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="5029200" y="1097280"/><a:ext cx="3200400" cy="1371600"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/{uri}"/></a:graphic></p:graphicFrame></p:spTree>"#
        );
        let document =
            SlidesDocument::open(patched(REPORT, &[(SLIDE_2, "</p:spTree>", &frame)])).unwrap();
        let object = anchor(SLIDE_2, "20");
        let shape = document.shape(&object).unwrap();
        assert_eq!(shape.opaque_kind, Some(kind));
        assert!(shape.paragraphs.is_empty() && shape.retained_text.is_empty());
        for predicate in [
            SlidesAssertionPredicate::TextFits {},
            calibri(),
            SlidesAssertionPredicate::ColorsWithin {
                colors: vec!["#000000".into()],
            },
        ] {
            // Slide 1's title overflows, so a deck-wide text_fits fails;
            // whatever else the scope holds, the frame is a stale subject.
            for scope in scopes(&object) {
                let alone = matches!(scope, SlidesAssertionScope::Shapes { .. });
                let checked = evaluated(&document, &assertion("a", scope, predicate.clone()));
                assert_ne!(checked.status, SlidesAssertionStatus::Pass, "{checked:#?}");
                if alone {
                    assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
                }
                let frame = checked
                    .subjects
                    .iter()
                    .find(|subject| subject.anchor.as_ref() == Some(&object))
                    .unwrap_or_else(|| panic!("the frame is not a subject: {checked:#?}"));
                assert_eq!(frame.status, SlidesAssertionStatus::Stale, "{checked:#?}");
                assert!(frame.detail.contains("retained"), "{checked:#?}");
            }
        }
    }

    // A readable group whose second member, in Calibri, is read, and whose
    // first, a Comic Sans MS outline wrapped in alternate content, is not.
    let wrapped = r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="a14"><p:sp><p:nvSpPr><p:cNvPr id="31" name="Wrapped outline"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="228600"/></a:xfrm><a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="100" y="0"/></a:lnTo><a:close/></a:path></a:pathLst></a:custGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr><a:latin typeface="Comic Sans MS"/></a:rPr><a:t>Unread</a:t></a:r></a:p></p:txBody></p:sp></mc:Choice><mc:Fallback/></mc:AlternateContent>"#;
    let label = r#"<p:sp><p:nvSpPr><p:cNvPr id="32" name="Label"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="228600"/><a:ext cx="914400" cy="228600"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>North</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let group = format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="30" name="Wrapping group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="914400" y="914400"/><a:ext cx="914400" cy="457200"/><a:chOff x="0" y="0"/><a:chExt cx="914400" cy="457200"/></a:xfrm></p:grpSpPr>{wrapped}{label}</p:grpSp></p:spTree>"#
    );
    let document =
        SlidesDocument::open(patched(REPORT, &[(SLIDE_2, "</p:spTree>", &group)])).unwrap();
    let object = anchor(SLIDE_2, "30");
    let members = &document.shape(&object).unwrap().members;
    assert_eq!(members.len(), 2);
    assert_eq!(
        members[0].opaque_kind,
        Some(SlidesOpaqueKind::AlternateContent)
    );
    assert!(members[0].paragraphs.is_empty() && members[0].retained_text.is_empty());
    for scope in scopes(&object) {
        let checked = evaluated(&document, &assertion("a", scope, calibri()));
        assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
    }

    // A readable group whose text member uses Calibri and whose chart
    // member keeps its text in another part.
    let grouped = super::groups_tests::grouped_report();
    let group = grouped.descriptor().slides[0]
        .shapes
        .iter()
        .find(|shape| shape.name == "Grouped shapes")
        .unwrap();
    for scope in scopes(&group.anchor) {
        let checked = evaluated(&grouped, &assertion("a", scope, calibri()));
        assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
        let subject = checked
            .subjects
            .iter()
            .find(|subject| subject.anchor.as_ref() == Some(&group.anchor))
            .unwrap_or_else(|| panic!("the group is not a stale subject: {checked:#?}"));
        assert!(subject.detail.contains("retained"), "{checked:#?}");
    }
}

/// A box turned or moved past the inset fails, naming the edges it
/// crosses; the same box inside the margin passes.
#[test]
fn within_safe_margin_measures_the_turned_box() {
    let margin = |inset_pt| {
        assertion(
            "margin",
            shapes(&[text_box()]),
            SlidesAssertionPredicate::WithinSafeMargin { inset_pt },
        )
    };
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    // The box is at x 36, y 216, 288 by 36 on a 720 by 405 slide.
    assert_eq!(
        evaluated(&source, &margin(36.0)).status,
        SlidesAssertionStatus::Pass
    );
    let checked = evaluated(&source, &margin(40.0));
    assert_eq!(checked.status, SlidesAssertionStatus::Fail);
    assert_eq!(
        checked.subjects[0].detail,
        "crosses the 40 pt margin: left by 4.0 pt"
    );
    let mut turned = source.clone();
    turned.descriptor.slides[1].shapes[2]
        .rect
        .as_mut()
        .unwrap()
        .rotation = 90.0;
    // Turned a quarter about its centre (180, 234), it spans x 162–198 and
    // y 90–378.
    let checked = evaluated(&turned, &margin(36.0));
    assert_eq!(checked.status, SlidesAssertionStatus::Fail, "{checked:#?}");
    assert_eq!(
        checked.subjects[0].detail,
        "crosses the 36 pt margin: bottom by 9.0 pt"
    );
}

/// Typefaces and colours: a run outside the list fails naming it; a run
/// the reader does not resolve is stale; runs inside pass.
#[test]
fn fonts_and_colours_fail_outside_the_list_and_are_stale_when_unresolved() {
    let fonts = |families: &[&str]| {
        assertion(
            "fonts",
            SlidesAssertionScope::Deck {},
            SlidesAssertionPredicate::FontsWithin {
                families: families.iter().map(|family| (*family).to_owned()).collect(),
            },
        )
    };
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    // Every run's typeface resolves through the theme to Calibri.
    let checked = evaluated(&source, &fonts(&["calibri"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Pass, "{checked:#?}");
    let checked = evaluated(&source, &fonts(&["Georgia"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Fail);
    assert_eq!(
        checked.subjects[0].detail,
        "uses the typeface Calibri, outside the list"
    );
    let mut unresolved = source.clone();
    for run in unresolved.descriptor.slides[1].shapes[2].paragraphs[0]
        .runs
        .iter_mut()
    {
        run.source_family = "+mn-ea".into();
    }
    let checked = evaluated(&unresolved, &fonts(&["Calibri"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
    assert_eq!(checked.subjects[0].anchor, Some(text_box()));

    let colours = |colors: &[&str]| {
        assertion(
            "colours",
            shapes(&[text_box()]),
            SlidesAssertionPredicate::ColorsWithin {
                colors: colors.iter().map(|color| (*color).to_owned()).collect(),
            },
        )
    };
    // The linked run shows the theme's hyperlink colour, as LibreOffice
    // draws it; the stand-in for unresolved colours is not in the deck.
    let checked = evaluated(&source, &colours(&["#0000ff"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Pass, "{checked:#?}");
    let checked = evaluated(&source, &colours(&["#111827"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Fail, "{checked:#?}");
    assert_eq!(
        checked.subjects[0].detail,
        "uses the colour #0000FF, outside the list"
    );
    let (coloured, _) = applied(
        REPORT,
        vec![SlidesOperation::SetTextFormat {
            anchor: text_box(),
            bold: None,
            italic: None,
            color: Some("#1F4E79".into()),
            alignment: None,
        }],
    );
    let run = &coloured.shape(&text_box()).unwrap().paragraphs[0].runs[0];
    assert_eq!(run.color_source, SlideTextColorSource::Run);
    assert_eq!(
        evaluated(&coloured, &colours(&["#1f4e79"])).status,
        SlidesAssertionStatus::Pass
    );
    let checked = evaluated(&coloured, &colours(&["#000000", "#FFFFFF"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Fail);
    assert_eq!(
        checked.subjects[0].detail,
        "uses the colour #1F4E79, outside the list"
    );
    // A link marked to take its run's colour shows the run's own colour,
    // transforms applied: darkened 50%, #1F4E79 is #0F273D, as LibreOffice
    // reads it (colour_tests.rs). A transform the
    // reader does not apply leaves the colour unresolved, so stale.
    let recoloured = |transform: &str| {
        SlidesDocument::open(patched(
            REPORT,
            &[(
                SLIDE_2,
                r#"<a:rPr><a:hlinkClick r:id="rId2"/></a:rPr>"#,
                &format!(
                    r#"<a:rPr><a:solidFill><a:srgbClr val="1F4E79">{transform}</a:srgbClr></a:solidFill><a:hlinkClick r:id="rId2"><a:extLst><a:ext uri="{{A12FA001-AC4F-418D-AE19-62706E023703}}"><ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext></a:extLst></a:hlinkClick></a:rPr>"#
                ),
            )],
        ))
        .unwrap()
    };
    let darkened = recoloured(r#"<a:lumMod val="50000"/>"#);
    let run = &darkened.shape(&text_box()).unwrap().paragraphs[0].runs[0];
    assert_eq!(
        (run.color.as_str(), run.color_source),
        ("#0F273D", SlideTextColorSource::Run)
    );
    let checked = evaluated(&darkened, &colours(&["#0f273d"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Pass, "{checked:#?}");
    let saturated = recoloured(r#"<a:satMod val="50000"/>"#);
    let run = &saturated.shape(&text_box()).unwrap().paragraphs[0].runs[0];
    assert_eq!(run.color_source, SlideTextColorSource::Unresolved);
    let checked = evaluated(&saturated, &colours(&["#1F4E79"]));
    assert_eq!(checked.status, SlidesAssertionStatus::Stale, "{checked:#?}");
}

/// has_title fails a slide whose title placeholder is empty or missing.
#[test]
fn has_title_fails_a_slide_without_title_text() {
    let titled = assertion(
        "titled",
        SlidesAssertionScope::Deck {},
        SlidesAssertionPredicate::HasTitle {},
    );
    let (emptied, _) = applied(
        REPORT,
        vec![SlidesOperation::SetText {
            anchor: anchor(SLIDE_2, "2"),
            text: String::new(),
        }],
    );
    let checked = evaluated(&emptied, &titled);
    assert_eq!(checked.status, SlidesAssertionStatus::Fail);
    assert_eq!((checked.passed, checked.failed), (1, 1));
    assert_eq!(checked.subjects[0].part, SLIDE_2);
    assert!(checked.subjects[0].detail.ends_with("is empty"));
    let (untitled, _) = applied(
        REPORT,
        vec![SlidesOperation::DeleteShape {
            anchor: anchor(SLIDE_2, "2"),
        }],
    );
    let checked = evaluated(&untitled, &titled);
    assert_eq!(checked.subjects[0].detail, "it has no title placeholder");
    assert_eq!(checked.subjects[0].anchor, None);
}

/// The receipt re-evaluates only the assertions whose scope the edit
/// touched (a deck scope always), plus the ones it added.
#[test]
fn receipts_evaluate_only_assertions_an_edit_touched() {
    let deck = assertion(
        "deck",
        SlidesAssertionScope::Deck {},
        SlidesAssertionPredicate::HasTitle {},
    );
    let first = assertion(
        "first",
        SlidesAssertionScope::Slides {
            parts: vec![SLIDE_1.into()],
        },
        SlidesAssertionPredicate::HasTitle {},
    );
    let second = assertion(
        "second",
        shapes(&[text_box()]),
        SlidesAssertionPredicate::TextFits {},
    );
    let (document, receipt) = applied(REPORT, vec![add(deck), add(first), add(second)]);
    assert_eq!(receipt.assertions.len(), 3);
    let (_, receipt) = then(
        &document,
        vec![SlidesOperation::SetText {
            anchor: anchor(SLIDE_1, "2"),
            text: "Q3 review".into(),
        }],
    );
    let ids: Vec<_> = receipt
        .assertions
        .iter()
        .map(|result| result.assertion.id.as_str())
        .collect();
    assert_eq!(ids, ["deck", "first"]);
    let (_, receipt) = then(
        &document,
        vec![SlidesOperation::DeleteSlide {
            part: SLIDE_2.into(),
        }],
    );
    let second = result(&receipt.assertions, "second");
    assert_eq!(second.status, SlidesAssertionStatus::Stale);
    assert_eq!(
        second.subjects[0].detail,
        "no object in this revision has this anchor"
    );
}

/// What add_assertion refuses, each atomically: bad ids, duplicate ids,
/// scopes out of bounds or naming what the deck lacks, invalid predicate
/// values, has_title on objects, and more assertions than a deck keeps.
#[test]
fn invalid_assertions_refuse() {
    let deck = SlidesAssertionScope::Deck {};
    let titled = |id: &str| {
        assertion(
            id,
            SlidesAssertionScope::Deck {},
            SlidesAssertionPredicate::HasTitle {},
        )
    };
    for id in ["", "has space", &"x".repeat(MAX_ASSERTION_NAME_CHARS + 1)] {
        assert_refused(
            apply(REPORT, vec![add(titled(id))]),
            "An assertion id is 1 to",
        );
    }
    assert_refused(
        apply(REPORT, vec![add(titled("a")), add(titled("a"))]),
        "already has an assertion 'a'",
    );
    assert_refused(
        apply(
            REPORT,
            vec![add(assertion(
                "a",
                shapes(&[text_box()]),
                SlidesAssertionPredicate::HasTitle {},
            ))],
        ),
        "has_title checks slides",
    );
    assert_refused(
        apply(
            REPORT,
            vec![add(assertion(
                "a",
                SlidesAssertionScope::Slides { parts: Vec::new() },
                SlidesAssertionPredicate::HasTitle {},
            ))],
        ),
        "names 0 slides",
    );
    let many: Vec<_> = (0..=MAX_ASSERTION_SCOPE_ITEMS)
        .map(|index| anchor(SLIDE_1, &index.to_string()))
        .collect();
    assert_refused(
        apply(
            REPORT,
            vec![add(assertion(
                "a",
                shapes(&many),
                SlidesAssertionPredicate::TextFits {},
            ))],
        ),
        &format!("a scope names 1 to {MAX_ASSERTION_SCOPE_ITEMS}"),
    );
    assert_refused(
        apply(
            REPORT,
            vec![add(assertion(
                "a",
                shapes(&[text_box(), text_box()]),
                SlidesAssertionPredicate::TextFits {},
            ))],
        ),
        "twice",
    );
    let error = apply(
        REPORT,
        vec![add(assertion(
            "a",
            shapes(&[anchor(SLIDE_1, "99")]),
            SlidesAssertionPredicate::TextFits {},
        ))],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    let error = apply(
        REPORT,
        vec![add(assertion(
            "a",
            SlidesAssertionScope::Slides {
                parts: vec!["ppt/slides/slide9.xml".into()],
            },
            SlidesAssertionPredicate::HasTitle {},
        ))],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    for inset_pt in [-1.0, f64::NAN, f64::INFINITY, 5_000.5] {
        assert_refused(
            apply(
                REPORT,
                vec![add(assertion(
                    "a",
                    deck.clone(),
                    SlidesAssertionPredicate::WithinSafeMargin { inset_pt },
                ))],
            ),
            "a safe margin is 0 to 5000 points",
        );
    }
    for families in [
        Vec::new(),
        vec![" ".to_owned()],
        vec!["A\nB".to_owned()],
        vec!["Calibri".to_owned(), "CALIBRI".to_owned()],
        vec!["F".to_owned(); MAX_ASSERTION_VALUES + 1],
    ] {
        let error = apply(
            REPORT,
            vec![add(assertion(
                "a",
                deck.clone(),
                SlidesAssertionPredicate::FontsWithin { families },
            ))],
        )
        .unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::RefusedEdit, "{error:?}");
    }
    for colors in [
        vec!["red".to_owned()],
        vec!["#12345".to_owned()],
        vec!["#GGGGGG".to_owned()],
        vec!["#000000".to_owned(), "#000000".to_owned()],
    ] {
        let error = apply(
            REPORT,
            vec![add(assertion(
                "a",
                deck.clone(),
                SlidesAssertionPredicate::ColorsWithin { colors },
            ))],
        )
        .unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::RefusedEdit, "{error:?}");
    }
    let full: Vec<_> = (0..MAX_ASSERTIONS)
        .map(|index| add(titled(&format!("a{index}"))))
        .collect();
    let (document, _) = applied(REPORT, full);
    assert_eq!(document.descriptor().assertions.len(), MAX_ASSERTIONS);
    assert_refused(
        apply(document.source_bytes(), vec![add(titled("one-more"))]),
        &format!("at most {MAX_ASSERTIONS} assertions"),
    );
    // Refusals are atomic: nothing of the transaction is written.
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    assert!(source
        .apply(&SlidesTransaction {
            base_revision: source.revision().clone(),
            actor: None,
            edits: vec![add(titled("ok")), add(titled("bad id"))],
        })
        .is_err());
}

/// The wire form is tagged and closed: unknown fields and kinds refuse.
#[test]
fn the_wire_form_is_closed() {
    let parsed: SlidesOperation = serde_json::from_value(serde_json::json!({
        "op": "add_assertion",
        "assertion": {"id": "m", "scope": {"kind": "shapes", "anchors": [{"part": SLIDE_1, "shape_id": "2"}]}, "predicate": {"kind": "within_safe_margin", "inset_pt": 18}}
    }))
    .unwrap();
    assert!(matches!(parsed, SlidesOperation::AddAssertion { .. }));
    for bad in [
        serde_json::json!({"op": "add_assertion", "assertion": {"id": "m", "scope": {"kind": "deck"}, "predicate": {"kind": "has_title"}, "label": "x"}}),
        serde_json::json!({"op": "add_assertion", "assertion": {"id": "m", "scope": {"kind": "deck", "parts": []}, "predicate": {"kind": "has_title"}}}),
        serde_json::json!({"op": "add_assertion", "assertion": {"id": "m", "scope": {"kind": "deck"}, "predicate": {"kind": "fits_nicely"}}}),
        serde_json::json!({"op": "remove_assertion", "id": "m", "extra": 1}),
    ] {
        assert!(
            serde_json::from_value::<SlidesOperation>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

/// `source` with its presentation naming the tags part `tags`, holding
/// `xml`, through a relationship `rId10`.
fn with_presentation_tags(source: &[u8], tags: &str, xml: &str) -> Vec<u8> {
    let named = patched(
        source,
        &[
            (
                "ppt/presentation.xml",
                "<p:defaultTextStyle>",
                r#"<p:custDataLst><p:tags r:id="rId10"/></p:custDataLst><p:defaultTextStyle>"#,
            ),
            (
                PRESENTATION_RELS,
                "</Relationships>",
                &format!(
                    r#"<Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tags" Target="{}"/></Relationships>"#,
                    tags.trim_start_matches("ppt/")
                ),
            ),
            (
                "[Content_Types].xml",
                "</Types>",
                &format!(
                    r#"<Override PartName="/{tags}" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tags+xml"/></Types>"#
                ),
            ),
        ],
    );
    let mut patches = PartPatches::new();
    patches.insert(tags.into(), Some(xml.as_bytes().to_vec()));
    save_patched(&named, &patches).unwrap()
}

fn tag_list(tags: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:tagLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">{tags}</p:tagLst>"#
    )
}

/// A presentation that already names a tags part (an add-in's) keeps it:
/// the assertions tag joins its other tags, which stay as they were; one
/// that another part also names refuses.
#[test]
fn an_existing_presentation_tags_part_is_shared_not_replaced() {
    let other = r#"<p:tag name="ADDIN_STATE" val="keep &amp; me"/>"#;
    let source = with_presentation_tags(REPORT, "ppt/tags/tag7.xml", &tag_list(other));
    let titled = assertion(
        "titled",
        SlidesAssertionScope::Deck {},
        SlidesAssertionPredicate::HasTitle {},
    );
    let (document, receipt) = applied(&source, vec![add(titled.clone())]);
    assert_eq!(
        receipt.preservation.parts_patched,
        vec!["ppt/tags/tag7.xml".to_owned()]
    );
    assert!(receipt.preservation.parts_added.is_empty());
    let tags = part_text(&document, "ppt/tags/tag7.xml");
    assert!(
        tags.contains(&format!("{other}<p:tag name=\"GLASSSLIDES_ASSERTIONS_V1\"")),
        "{tags}"
    );
    assert_eq!(document.descriptor().assertions, vec![titled]);

    // A second relationship to the same part: rewriting it would change
    // what that part's other owner reads.
    let shared = patched(
        &source,
        &[(
            "ppt/slides/_rels/slide1.xml.rels",
            "</Relationships>",
            r#"<Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tags" Target="../tags/tag7.xml"/></Relationships>"#,
        )],
    );
    assert_refused(
        apply(
            &shared,
            vec![add(assertion(
                "a",
                SlidesAssertionScope::Deck {},
                SlidesAssertionPredicate::HasTitle {},
            ))],
        ),
        "is shared with another part",
    );
    // A customer data list whose tags part does not resolve cannot take a
    // second one (a list names one at most).
    let dangling = patched(
        REPORT,
        &[(
            "ppt/presentation.xml",
            "<p:defaultTextStyle>",
            r#"<p:custDataLst><p:tags r:id="rId99"/></p:custDataLst><p:defaultTextStyle>"#,
        )],
    );
    assert_refused(
        apply(
            &dangling,
            vec![add(assertion(
                "a",
                SlidesAssertionScope::Deck {},
                SlidesAssertionPredicate::HasTitle {},
            ))],
        ),
        "names a tags part the package does not hold",
    );
    // A customer data list without tags gains them as its last child.
    let listed = patched(
        REPORT,
        &[(
            "ppt/presentation.xml",
            "<p:defaultTextStyle>",
            r#"<p:custDataLst></p:custDataLst><p:defaultTextStyle>"#,
        )],
    );
    let (document, _) = applied(
        &listed,
        vec![add(assertion(
            "a",
            SlidesAssertionScope::Deck {},
            SlidesAssertionPredicate::HasTitle {},
        ))],
    );
    assert!(part_text(&document, "ppt/presentation.xml")
        .contains(r#"<p:custDataLst><p:tags r:id="rId10"/></p:custDataLst>"#));
    assert_eq!(document.descriptor().assertions.len(), 1);
    // Writing past the data bound refuses rather than making data the
    // reader would not read.
    let big = format!(
        r#"<p:tag name="ADDIN_STATE" val="{}"/>"#,
        "x".repeat(MAX_ASSERTION_DATA_BYTES)
    );
    let crowded = with_presentation_tags(REPORT, "ppt/tags/tag7.xml", &tag_list(&big));
    assert_refused(
        apply(
            &crowded,
            vec![add(assertion(
                "a",
                SlidesAssertionScope::Deck {},
                SlidesAssertionPredicate::HasTitle {},
            ))],
        ),
        "over 512 KiB",
    );
}

/// Hostile or unreadable stored data never fails the open: the deck opens
/// with no assertions and a warning, and changing them refuses rather than
/// write over what it could not read.
#[test]
fn unreadable_stored_assertions_warn_and_refuse_changes() {
    let valid = r#"[{"id":"a","scope":{"kind":"deck"},"predicate":{"kind":"has_title"}}]"#;
    let escaped = |json: &str| json.replace('"', "&quot;");
    let stored = |json: &str| {
        with_presentation_tags(
            REPORT,
            TAGS,
            &tag_list(&format!(
                r#"<p:tag name="glassslides_assertions_v1" val="{}"/>"#,
                escaped(json)
            )),
        )
    };
    // Matched without regard to case, as PowerPoint capitalizes tag names.
    let document = SlidesDocument::open(stored(valid)).unwrap();
    assert_eq!(document.descriptor().assertions.len(), 1);
    let entry = |id: usize| {
        format!(r#"{{"id":"a{id}","scope":{{"kind":"deck"}},"predicate":{{"kind":"has_title"}}}}"#)
    };
    let too_many = format!(
        "[{}]",
        (0..=MAX_ASSERTIONS)
            .map(entry)
            .collect::<Vec<_>>()
            .join(",")
    );
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (stored("not json"), "is not an assertion list"),
        (stored(&deep), "is not an assertion list"),
        (
            stored(
                r#"[{"id":"a","scope":{"kind":"deck"},"predicate":{"kind":"has_title"},"x":1}]"#,
            ),
            "is not an assertion list",
        ),
        (stored(&too_many), "at most 50 assertions"),
        (
            stored(&format!("[{},{}]", entry(1), entry(1))),
            "share an id",
        ),
        (
            stored(r#"[{"id":"bad id","scope":{"kind":"deck"},"predicate":{"kind":"has_title"}}]"#),
            "An assertion id is",
        ),
        (
            with_presentation_tags(REPORT, TAGS, "<notTags>GLASSSLIDES_ASSERTIONS_V1</notTags>"),
            "is not a tag list",
        ),
        (
            with_presentation_tags(
                REPORT,
                TAGS,
                &tag_list(&format!(
                    r#"<p:tag name="GLASSSLIDES_ASSERTIONS_V1" val="{}"/>"#,
                    " ".repeat(MAX_ASSERTION_DATA_BYTES)
                )),
            ),
            "exceeds 512 KiB",
        ),
    ];
    for (bytes, reason) in cases {
        let document = SlidesDocument::open(bytes).unwrap();
        assert!(document.descriptor().assertions.is_empty());
        let warning = document
            .descriptor()
            .warnings
            .iter()
            .find(|warning| warning.starts_with("The deck's assertions cannot be read"))
            .unwrap_or_else(|| panic!("no warning for {reason}"));
        assert!(warning.contains(reason), "{warning}");
        assert!(document.evaluate_assertions().is_empty());
        assert_refused(
            apply(
                document.source_bytes(),
                vec![add(assertion(
                    "b",
                    SlidesAssertionScope::Deck {},
                    SlidesAssertionPredicate::HasTitle {},
                ))],
            ),
            "cannot be read",
        );
    }
}

/// A result lists at most `max_assertion_subjects` subjects, failing ones
/// first, while its counts stay exact.
#[test]
fn results_bound_their_subjects_and_keep_exact_counts() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let mut crowded = source.clone();
    let template = crowded.descriptor.slides[1].shapes[2].clone();
    for index in 0..MAX_ASSERTION_SUBJECTS + 10 {
        let mut shape = template.clone();
        shape.anchor.shape_id = format!("{}", 100 + index);
        shape.rect = if index % 2 == 0 {
            None
        } else {
            shape.rect.map(|rect| SlideRect { x: -10.0, ..rect })
        };
        crowded.descriptor.slides[1].shapes.push(shape);
    }
    let checked = evaluated(
        &crowded,
        &assertion(
            "m",
            SlidesAssertionScope::Deck {},
            SlidesAssertionPredicate::WithinSafeMargin { inset_pt: 0.0 },
        ),
    );
    assert_eq!(checked.status, SlidesAssertionStatus::Fail);
    assert_eq!((checked.failed, checked.stale), (30, 30));
    assert_eq!(checked.passed, 7);
    assert_eq!(checked.subjects.len(), MAX_ASSERTION_SUBJECTS);
    assert!(checked.subjects[..30]
        .iter()
        .all(|subject| subject.status == SlidesAssertionStatus::Fail));
}

/// Writes decks with stored assertions, and what GlassSlides reads from
/// each, for `fixtures/slides/libreoffice_assertion_probe.py` when
/// `GLASSSLIDES_PREVIEW_OUTPUT` names a directory: report.pptx with a new
/// presentation tags part, report.pptx whose tags part an add-in already
/// had, and a created deck. Each reopens with its list here.
#[test]
fn assertion_decks_export_for_the_libreoffice_probe() {
    let stored = vec![
        assertion(
            "fits",
            SlidesAssertionScope::Deck {},
            SlidesAssertionPredicate::TextFits {},
        ),
        assertion(
            "margin",
            SlidesAssertionScope::Slides {
                parts: vec![SLIDE_1.into()],
            },
            SlidesAssertionPredicate::WithinSafeMargin { inset_pt: 18.0 },
        ),
        assertion(
            "titled",
            SlidesAssertionScope::Deck {},
            SlidesAssertionPredicate::HasTitle {},
        ),
    ];
    let adds = || stored.iter().cloned().map(add).collect::<Vec<_>>();
    let shared = with_presentation_tags(
        REPORT,
        "ppt/tags/tag7.xml",
        &tag_list(r#"<p:tag name="ADDIN_STATE" val="keep"/>"#),
    );
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Results".into(),
        bullets: vec!["Revenue up 12%".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let decks = [
        ("assertions-report.pptx", applied(REPORT, adds()).0),
        ("assertions-shared-tags.pptx", applied(&shared, adds()).0),
        ("assertions-created.pptx", then(&created, adds()).0),
    ];
    for (name, document) in &decks {
        let reopened = SlidesDocument::open(document.source_bytes().to_vec()).unwrap();
        assert_eq!(reopened.descriptor().assertions, stored, "{name}");
        let exported = serde_json::json!({
            "titles": reopened.descriptor().slides.iter().map(|slide| &slide.title).collect::<Vec<_>>(),
            "assertions": reopened.descriptor().assertions,
        });
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(&path, document.source_bytes()).unwrap();
            std::fs::write(
                path.with_extension("assertions.json"),
                serde_json::to_string_pretty(&exported).unwrap(),
            )
            .unwrap();
        }
    }
}
