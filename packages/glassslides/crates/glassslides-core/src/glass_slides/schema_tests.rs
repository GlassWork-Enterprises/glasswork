//! The generated JSON schema (feature `schema`) is the wire agent tools
//! teach: one branch per operation, each naming exactly the fields serde
//! writes and refusing any other.
use super::{
    SlideRect, SlidesAnchor, SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionScope,
    SlidesChartKind, SlidesChartSeries, SlidesChartSpec, SlidesImageSpec, SlidesOperation as Op,
    SlidesPresetGeometry, SlidesTextAlignment, SlidesZOrder,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn keys(value: &Value) -> BTreeSet<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

/// One sample per operation, every optional field set. The match stops a
/// new variant compiling until it is sampled here.
fn samples() -> Vec<Op> {
    let anchor = || SlidesAnchor {
        part: "ppt/slides/slide1.xml".into(),
        shape_id: "2".into(),
    };
    let part = || "ppt/slides/slide1.xml".to_owned();
    let rect = || SlideRect {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 150.0,
        rotation: 0.0,
    };
    let chart = || SlidesChartSpec {
        kind: SlidesChartKind::Pie,
        title: Some("t".into()),
        categories: vec!["c".into()],
        series: vec![SlidesChartSeries {
            name: "s".into(),
            values: vec![1.0],
        }],
        number_format: Some("0%".into()),
    };
    let samples = vec![
        Op::SetText {
            anchor: anchor(),
            text: "t".into(),
        },
        Op::SetFontSize {
            anchor: anchor(),
            font_size: 12.0,
        },
        Op::SetGeometry {
            anchor: anchor(),
            rect: rect(),
        },
        Op::DeleteShape { anchor: anchor() },
        Op::SetNotes {
            part: part(),
            text: "n".into(),
        },
        Op::ReplaceNotesText {
            part: part(),
            find: "f".into(),
            replace: "r".into(),
            occurrence: Some(1),
        },
        Op::SetLayout {
            part: part(),
            layout_part: "ppt/slideLayouts/slideLayout1.xml".into(),
        },
        Op::ResetPlaceholders { part: part() },
        Op::DeleteSlide { part: part() },
        Op::MoveSlide {
            part: part(),
            after: Some(part()),
        },
        Op::InsertSlide {
            layout_part: "ppt/slideLayouts/slideLayout1.xml".into(),
            after: Some(part()),
            title: Some("t".into()),
            body: vec!["b".into()],
            notes: Some("n".into()),
        },
        Op::DuplicateSlide {
            part: part(),
            after: Some(part()),
        },
        Op::InsertTextBox {
            part: part(),
            rect: rect(),
            text: "t".into(),
            font_size: Some(12.0),
        },
        Op::InsertShape {
            part: part(),
            rect: rect(),
            geometry: SlidesPresetGeometry::Ellipse,
            fill: Some("#123456".into()),
            text: Some("t".into()),
        },
        Op::InsertImage {
            part: part(),
            rect: Some(rect()),
            image: SlidesImageSpec {
                bytes: vec![1],
                alt_text: "a".into(),
            },
        },
        Op::SetZOrder {
            anchor: anchor(),
            position: SlidesZOrder::Front,
        },
        Op::SetTextFormat {
            anchor: anchor(),
            bold: Some(true),
            italic: Some(false),
            color: Some("#123456".into()),
            alignment: Some(SlidesTextAlignment::Center),
        },
        Op::InsertTableRow {
            anchor: anchor(),
            row: 1,
        },
        Op::InsertTableColumn {
            anchor: anchor(),
            column: 1,
        },
        Op::SetTableCellText {
            anchor: anchor(),
            row: 1,
            column: 1,
            text: "t".into(),
        },
        Op::InsertTable {
            part: part(),
            rect: rect(),
            rows: vec![vec!["t".into()]],
            header: true,
        },
        Op::InsertChart {
            part: part(),
            rect: rect(),
            chart: chart(),
        },
        Op::UpdateChartData {
            anchor: anchor(),
            chart: chart(),
        },
        Op::AddAssertion {
            assertion: SlidesAssertion {
                id: "a".into(),
                scope: SlidesAssertionScope::Deck {},
                predicate: SlidesAssertionPredicate::HasTitle {},
            },
        },
        Op::RemoveAssertion { id: "a".into() },
    ];
    for sample in &samples {
        match sample {
            Op::SetText { .. }
            | Op::SetFontSize { .. }
            | Op::SetGeometry { .. }
            | Op::DeleteShape { .. }
            | Op::SetNotes { .. }
            | Op::ReplaceNotesText { .. }
            | Op::SetLayout { .. }
            | Op::ResetPlaceholders { .. }
            | Op::DeleteSlide { .. }
            | Op::MoveSlide { .. }
            | Op::InsertSlide { .. }
            | Op::DuplicateSlide { .. }
            | Op::InsertTextBox { .. }
            | Op::InsertShape { .. }
            | Op::InsertImage { .. }
            | Op::SetZOrder { .. }
            | Op::SetTextFormat { .. }
            | Op::InsertTableRow { .. }
            | Op::InsertTableColumn { .. }
            | Op::SetTableCellText { .. }
            | Op::InsertTable { .. }
            | Op::InsertChart { .. }
            | Op::UpdateChartData { .. }
            | Op::AddAssertion { .. }
            | Op::RemoveAssertion { .. } => {}
        }
    }
    samples
}

/// Every serde tag of `T`'s union, named by `tag_key`, has exactly one schema
/// branch that names the fields the variant serializes, requires only those
/// without a default, and refuses unknown fields, as `deny_unknown_fields`
/// does. Every branch is sampled.
fn check_tagged_union<T>(tag_key: &str, samples: Vec<T>)
where
    T: serde::Serialize + serde::de::DeserializeOwned + schemars::JsonSchema,
{
    let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
    let branches = schema["oneOf"].as_array().expect("a tagged union");
    let by_tag: BTreeMap<String, &Value> = branches
        .iter()
        .map(|branch| {
            let tags = branch["properties"][tag_key]["enum"].as_array().unwrap();
            assert_eq!(tags.len(), 1, "one tag per branch");
            (tags[0].as_str().unwrap().to_owned(), branch)
        })
        .collect();
    assert_eq!(by_tag.len(), branches.len(), "a tag has two branches");
    let mut tags = BTreeSet::new();
    for sample in samples {
        let value = serde_json::to_value(&sample).unwrap();
        let tag = value[tag_key].as_str().unwrap().to_owned();
        let branch = by_tag
            .get(&tag)
            .unwrap_or_else(|| panic!("the schema lacks {tag_key} {tag}"));
        assert_eq!(keys(&branch["properties"]), keys(&value), "{tag} fields");
        assert_eq!(branch["additionalProperties"], false, "{tag} is open");
        let required: BTreeSet<String> = branch["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_str().unwrap().to_owned())
            .collect();
        assert!(
            required.contains(tag_key),
            "{tag} does not require {tag_key}"
        );
        // Required is exactly what serde cannot default.
        for field in keys(&value).into_iter().filter(|field| field != tag_key) {
            let mut without = value.clone();
            without.as_object_mut().unwrap().remove(&field);
            assert_eq!(
                serde_json::from_value::<T>(without).is_err(),
                required.contains(&field),
                "{tag}.{field} required-ness"
            );
        }
        let mut unknown = value.clone();
        unknown["unknown"] = Value::Bool(true);
        assert!(
            serde_json::from_value::<T>(unknown).is_err(),
            "{tag} is open"
        );
        tags.insert(tag);
    }
    assert_eq!(
        tags,
        by_tag.keys().cloned().collect(),
        "an unsampled branch"
    );
}

#[test]
fn schema_names_every_operation_tag() {
    check_tagged_union("op", samples());
}

/// An assertion's scope and predicate are unions nested in `add_assertion`;
/// the matches stop a new variant compiling until it is sampled here.
#[test]
fn schema_names_every_assertion_scope_and_predicate_kind() {
    use SlidesAssertionPredicate as Predicate;
    use SlidesAssertionScope as Scope;
    let scopes = vec![
        Scope::Deck {},
        Scope::Slides {
            parts: vec!["ppt/slides/slide1.xml".into()],
        },
        Scope::Shapes {
            anchors: vec![SlidesAnchor {
                part: "ppt/slides/slide1.xml".into(),
                shape_id: "2".into(),
            }],
        },
    ];
    for scope in &scopes {
        match scope {
            Scope::Deck {} | Scope::Slides { .. } | Scope::Shapes { .. } => {}
        }
    }
    check_tagged_union("kind", scopes);
    let predicates = vec![
        Predicate::TextFits {},
        Predicate::WithinSafeMargin { inset_pt: 18.0 },
        Predicate::FontsWithin {
            families: vec!["Arial".into()],
        },
        Predicate::ColorsWithin {
            colors: vec!["#123456".into()],
        },
        Predicate::HasTitle {},
        Predicate::LinkedFigureResolves {},
    ];
    for predicate in &predicates {
        match predicate {
            Predicate::TextFits {}
            | Predicate::WithinSafeMargin { .. }
            | Predicate::FontsWithin { .. }
            | Predicate::ColorsWithin { .. }
            | Predicate::HasTitle {}
            | Predicate::LinkedFigureResolves {} => {}
        }
    }
    check_tagged_union("kind", predicates);
}
