//! Locks over the GlassDocx operation vocabulary, which exists in more
//! places than the Rust enum: the generated canonical SDK schema a model reads, the
//! `docx` skill, the registry's one-line summary, the reader facade's
//! transaction builders in TypeScript, and the fixture those builders are
//! pinned to. Each lock reads the other side's source, so a new operation
//! that one side forgot fails here instead of in a transcript.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use glasswork_lib::glass_docx::{DocxChangeKind, DocxDocument, DocxOperation, DocxTransaction};

fn crate_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(relative: &str) -> String {
    let path = crate_root().join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

#[test]
fn whole_paragraph_font_guidance_uses_the_inspected_scalar_count() {
    let catalog = glassdocx_agent::tool_catalog();
    for name in ["inspect_docx", "apply_docx_edits"] {
        let tool = catalog
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        assert!(tool["description"]
            .as_str()
            .unwrap()
            .contains("text_scalar_count"));
    }
    assert!(read("skills/docx.md").contains("end:text_scalar_count"));
}

/// The skill's creation sizes are the fields the live `open_docx` schema
/// requires of every `create_assets` entry, so renaming either side fails
/// here. (The skill's saved-file verify call is parsed by the live
/// `inspect` validator in `skill_tools::tests`.)
#[test]
fn the_docx_skill_names_the_creation_sizes_the_schema_requires() {
    let catalog = glassdocx_agent::tool_catalog();
    let schema = &catalog
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "open_docx")
        .expect("open_docx in the catalog")["inputSchema"];
    let items = &schema["properties"]["create_assets"]["items"];
    let asset = match items.get("$ref").and_then(serde_json::Value::as_str) {
        Some(reference) => schema
            .pointer(reference.trim_start_matches('#'))
            .unwrap_or_else(|| panic!("{reference} resolves")),
        None => items,
    };
    let required: Vec<&str> = asset["required"]
        .as_array()
        .unwrap_or_else(|| panic!("create_assets items declare required fields: {asset}"))
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let skill = read("skills/docx.md");
    assert!(skill.contains("`width_twips`/`height_twips`"));
    for size in ["width_twips", "height_twips"] {
        assert!(
            required.contains(&size),
            "the skill teaches `{size}`, but create_assets requires {required:?}"
        );
    }
}

/// The tags of the first `fn name` in a glass_docx `module`, parsed from
/// its match arms rather than listed here, so a lock cannot drift from the
/// enum it guards.
fn name_tags(module: &str) -> BTreeSet<String> {
    let source = read(&format!(
        "../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/{module}"
    ));
    let start = source
        .find("fn name(&self) -> &'static str {")
        .unwrap_or_else(|| panic!("fn name in {module}"));
    let body = &source[start..];
    let end = body.find("\n    }\n").expect("end of name()");
    body[..end]
        .lines()
        .filter_map(|line| line.split_once("=> \"").map(|(_, rest)| rest))
        .map(|rest| rest.split('"').next().unwrap().to_string())
        .collect()
}

/// Every wire-reachable operation tag of `DocxOperation`. `patch_part` is a
/// host-only escape hatch and is proven wire-unreachable elsewhere.
fn wire_operation_tags() -> BTreeSet<String> {
    let mut tags = name_tags("operations.rs");
    tags.remove("patch_part");
    assert!(
        tags.len() >= 6,
        "expected the six wire operations, found {tags:?}"
    );
    tags
}

/// Every `edit_table` action kind is taught, in backticks, by the skill:
/// an agent never sees an action the skill leaves out.
#[test]
fn every_table_action_is_named_in_the_docx_skill() {
    let kinds = name_tags("table_edit.rs");
    assert!(
        kinds.len() >= 9,
        "expected DocxTableAction's nine kinds, found {kinds:?}"
    );
    let skill = read("skills/docx.md");
    for kind in kinds {
        assert!(
            skill.contains(&format!("`{kind}")),
            "skills/docx.md does not teach edit_table action {kind}"
        );
    }
}

/// The viewer falls back to a plain paste where `insert_formatted_text`
/// would refuse, so its limits are the core's, read from both sources.
#[test]
fn the_viewers_paste_limits_are_the_cores() {
    let value = |source: &str, name: &str| -> usize {
        let at = source
            .find(name)
            .unwrap_or_else(|| panic!("{name} is not declared"));
        let rest = &source[at + name.len()..];
        let rest = &rest[rest.find('=').expect("a value") + 1..];
        rest[..rest.find(';').expect("a statement end")]
            .trim()
            .replace('_', "")
            .parse()
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    };
    let core =
        read("../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/formatted_text.rs");
    let viewer = read("../../../packages/glassdocx-viewer/src/paste.ts");
    assert_eq!(
        value(&viewer, "MAX_PASTED_RUNS"),
        value(&core, "const MAX_RUNS: usize")
    );
    assert_eq!(
        value(&viewer, "MAX_PASTED_CHARS"),
        value(&core, "const MAX_CHARS: usize")
    );
}

/// The definition of `tool` a model is sent: its catalog entry, description
/// and schema together.
fn model_facing(tool: &str) -> String {
    glassdocx_agent::tool_catalog()
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == tool)
        .unwrap_or_else(|| panic!("{tool} is in the catalog"))
        .to_string()
}

#[test]
fn every_wire_operation_is_named_in_the_schema_the_skill_and_the_registry() {
    let tags = wire_operation_tags();
    let schema = glassdocx_agent::tool_catalog().to_string();
    let skill = read("skills/docx.md");
    let definition = model_facing("apply_docx_edits");
    for tag in &tags {
        assert!(
            schema.contains(&format!("\"{tag}\"")),
            "generated SDK schema does not describe {tag}"
        );
        assert!(skill.contains(tag), "skills/docx.md does not teach {tag}");
    }
    for review in [
        "accept_changes",
        "reject_changes",
        "resolve_change",
        "delete_comment",
        "reply_comment",
        "set_comment_resolved",
    ] {
        assert!(tags.contains(review), "{review} is not a wire operation");
        assert!(
            definition.contains(&format!("\"{review}\"")),
            "the apply_docx_edits definition a model is sent does not name {review}"
        );
    }
}

#[test]
fn every_inspect_query_is_discoverable_in_the_docx_skill() {
    fn collect_query_tags(value: &serde_json::Value, tags: &mut BTreeSet<String>) {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(values) = value
                    .pointer("/properties/kind/enum")
                    .and_then(|v| v.as_array())
                {
                    tags.extend(values.iter().filter_map(|v| v.as_str().map(str::to_owned)));
                }
                for child in object.values() {
                    collect_query_tags(child, tags);
                }
            }
            serde_json::Value::Array(values) => {
                for child in values {
                    collect_query_tags(child, tags);
                }
            }
            _ => {}
        }
    }
    let catalog = glassdocx_agent::tool_catalog();
    let inspect = catalog
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "inspect_docx")
        .unwrap();
    let mut tags = BTreeSet::new();
    collect_query_tags(&inspect["inputSchema"], &mut tags);
    assert!(
        tags.len() >= 9,
        "expected the canonical inspection queries: {tags:?}"
    );
    // The backticked token, not a substring: `images` must not pass on
    // "image_placements" or prose that happens to say "16 images".
    let skill = read("skills/docx.md");
    for tag in tags {
        assert!(
            skill.contains(&format!("`{tag}`")),
            "skills/docx.md does not teach query `{tag}`"
        );
    }
}

#[test]
fn facade_delete_comment_applies_to_the_corpus() {
    let fixture: serde_json::Value =
        serde_json::from_str(&read("fixtures/docx/facade_transactions.json")).unwrap();
    let document =
        DocxDocument::open(std::fs::read(crate_root().join("fixtures/docx/report.docx")).unwrap())
            .unwrap();
    let mut transaction: DocxTransaction =
        serde_json::from_value(fixture["delete_comment"].clone()).unwrap();
    transaction.base_revision = Some(document.revision().clone());
    let (edited, receipt) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.base_revision_guarded);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert!(edited.descriptor().comments.is_empty());
    assert!(edited
        .descriptor()
        .paragraphs
        .iter()
        .all(|paragraph| paragraph.comment_ids.is_empty()));
}

/// The reader facade composes transactions in TypeScript; the fixture
/// pins their wire shape and the Rust side must apply them. Deserialising
/// with `from_value::<Vec<DocxOperation>>` is the exact call the facade
/// makes, so a shape the core stops accepting fails here.
#[test]
fn facade_transactions_deserialize_and_the_review_entries_apply_to_the_corpus() {
    let fixture: serde_json::Value =
        serde_json::from_str(&read("fixtures/docx/facade_transactions.json")).unwrap();
    let tags = wire_operation_tags();
    let document =
        DocxDocument::open(std::fs::read(crate_root().join("fixtures/docx/report.docx")).unwrap())
            .unwrap();
    let mut applied = 0;
    for (name, entry) in fixture.as_object().unwrap() {
        if name.starts_with('_') {
            continue;
        }
        let edits: Vec<DocxOperation> = serde_json::from_value(entry["edits"].clone())
            .unwrap_or_else(|error| panic!("facade_transactions.json {name}: {error}"));
        for edit in entry["edits"].as_array().unwrap() {
            let op = edit["op"].as_str().unwrap();
            assert!(tags.contains(op), "{name} uses unknown op {op}");
        }
        if !matches!(name.as_str(), "accept" | "reject" | "accept_by_author") {
            continue;
        }
        let (_, receipt) = document
            .apply(&DocxTransaction {
                base_revision: None,
                track_changes: false,
                author: None,
                date: None,
                edits,
            })
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(
            receipt.verification.passed,
            "{name}: {:?}",
            receipt.verification
        );
        assert_eq!(
            receipt.steps[0].changes.as_ref().unwrap().remaining,
            0,
            "{name}"
        );
        applied += 1;
    }
    assert_eq!(applied, 3, "the three review entries were applied");

    // The TypeScript builders: every op literal they emit is a wire tag.
    let builders = crate_root().join("../../../packages/glassdocx-editor/src/transactions.ts");
    let source = std::fs::read_to_string(&builders).unwrap_or_else(|error| {
        panic!(
            "{} is missing ({error}); the reader facade's transaction builders must exist \
             beside the fixture that pins them",
            builders.display()
        )
    });
    let mut literals = BTreeSet::new();
    for (index, _) in source.match_indices("op: '") {
        let rest = &source[index + "op: '".len()..];
        literals.insert(rest[..rest.find('\'').unwrap()].to_string());
    }
    assert!(
        !literals.is_empty(),
        "no op literals in {}",
        builders.display()
    );
    for literal in &literals {
        assert!(
            tags.contains(literal),
            "glassDocxTransactions.ts emits op {literal:?}, which DocxOperation does not accept"
        );
        assert!(
            fixture.as_object().unwrap().values().any(|entry| {
                entry["edits"].as_array().is_some_and(|edits| {
                    edits
                        .iter()
                        .any(|edit| edit["op"].as_str() == Some(literal))
                })
            }),
            "glassDocxTransactions.ts emits op {literal:?} without a shared facade fixture"
        );
    }
}

/// The fixture's anchors belong to the browser test document. Binding
/// those same transactions to anchors returned by the real corpus proves
/// the authoring facade reaches the retained engine with a guarded base.
#[test]
fn facade_paragraph_authoring_applies_with_and_without_tracking_to_the_corpus() {
    let fixture: serde_json::Value =
        serde_json::from_str(&read("fixtures/docx/facade_transactions.json")).unwrap();
    let document =
        DocxDocument::open(std::fs::read(crate_root().join("fixtures/docx/report.docx")).unwrap())
            .unwrap();
    let paragraph = document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text == "Bulleted alpha")
        .expect("plain editable corpus paragraph");

    for name in ["replace_paragraph", "insert_paragraph", "delete_paragraph"] {
        for tracked in [false, true] {
            let mut transaction: DocxTransaction =
                serde_json::from_value(fixture[name].clone()).unwrap();
            transaction.base_revision = Some(document.revision().clone());
            transaction.track_changes = tracked;
            transaction.author = Some("Facade user".into());
            transaction.date = Some("2026-09-18T00:00:00Z".into());
            match &mut transaction.edits[0] {
                DocxOperation::SetParagraphText { anchor, .. }
                | DocxOperation::DeleteParagraph { anchor } => *anchor = paragraph.anchor.clone(),
                DocxOperation::InsertParagraph { after, .. } => {
                    *after = Some(paragraph.anchor.clone());
                }
                _ => panic!("unexpected authoring fixture {name}"),
            }
            let (edited, receipt) = document
                .apply(&transaction)
                .unwrap_or_else(|error| panic!("{name}, tracked={tracked}: {error}"));
            assert!(receipt.base_revision_guarded, "{name}");
            assert!(receipt.verification.passed, "{name}: {receipt:?}");
            assert!(
                receipt.preservation.untouched_parts_byte_identical,
                "{name}"
            );
            assert_eq!(receipt.steps[0].tracked, tracked, "{name}");
            assert_eq!(document.revision(), &receipt.base_revision, "{name}");
            if tracked {
                assert!(edited.descriptor().paragraphs.iter().any(|paragraph| {
                    paragraph
                        .mark_change
                        .iter()
                        .chain(paragraph.runs.iter().filter_map(|run| run.change.as_ref()))
                        .any(|change| change.author.as_deref() == Some("Facade user"))
                }));
                let (restored, review) = edited
                    .apply(&DocxTransaction {
                        base_revision: Some(edited.revision().clone()),
                        track_changes: false,
                        author: None,
                        date: None,
                        edits: vec![DocxOperation::RejectChanges {
                            scope: None,
                            by_author: Some("Facade user".into()),
                        }],
                    })
                    .unwrap();
                assert!(review.verification.passed, "{name}");
                let text = |doc: &DocxDocument| {
                    doc.descriptor()
                        .paragraphs
                        .iter()
                        .map(|paragraph| paragraph.text.clone())
                        .collect::<Vec<_>>()
                };
                assert_eq!(text(&restored), text(&document), "{name}");
            } else {
                match name {
                    "replace_paragraph" => {
                        assert!(edited
                            .descriptor()
                            .paragraphs
                            .iter()
                            .any(|paragraph| paragraph.text
                                == "Cash generation exceeded the forecast."))
                    }
                    "insert_paragraph" => assert!(edited
                        .descriptor()
                        .paragraphs
                        .iter()
                        .any(|paragraph| paragraph.text == "Updated outlook"
                            && paragraph.style_id.as_deref() == Some("Heading1"))),
                    "delete_paragraph" => assert!(!edited
                        .descriptor()
                        .paragraphs
                        .iter()
                        .any(|candidate| candidate.anchor == paragraph.anchor)),
                    _ => unreachable!(),
                }
            }
        }
    }

    let review_paragraph = document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.runs.iter().any(|run| {
                matches!(
                    run.change.as_ref().map(|change| &change.kind),
                    Some(DocxChangeKind::Inserted)
                )
            })
        })
        .expect("corpus tracked-change paragraph");
    let mut transaction: DocxTransaction =
        serde_json::from_value(fixture["accept_paragraph"].clone()).unwrap();
    transaction.base_revision = Some(document.revision().clone());
    let DocxOperation::AcceptChanges { scope, .. } = &mut transaction.edits[0] else {
        panic!("accept_paragraph must carry the scoped review operation");
    };
    *scope = Some(review_paragraph.anchor.clone());
    let (_, receipt) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.steps[0].changes.as_ref().unwrap().remaining, 0);
}

/// The header and footer entries the reader's Header & Footer tab sends
/// apply to the corpus: Different First Page off on `sections.docx`, which
/// keeps its first-page header, and Page X of Y at a caret in
/// `report.docx`'s footer, which stays in that part.
#[test]
fn facade_header_footer_entries_apply_to_the_corpus() {
    let fixture: serde_json::Value =
        serde_json::from_str(&read("fixtures/docx/facade_transactions.json")).unwrap();
    let open = |name: &str| {
        DocxDocument::open(std::fs::read(crate_root().join("fixtures/docx").join(name)).unwrap())
            .unwrap()
    };

    let sections = open("sections.docx");
    let mut transaction: DocxTransaction =
        serde_json::from_value(fixture["set_header_footer_options"].clone()).unwrap();
    transaction.base_revision = Some(sections.revision().clone());
    let (edited, receipt) = sections.apply(&transaction).unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    let section = &edited.sections().unwrap()[0];
    assert!(!section.title_page);
    assert_eq!(
        section.headers[1].part,
        sections.sections().unwrap()[0].headers[1].part
    );

    let report = open("report.docx");
    let footer = report
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.anchor.part == "word/footer1.xml")
        .expect("report.docx has a footer")
        .anchor
        .clone();
    let mut transaction: DocxTransaction =
        serde_json::from_value(fixture["insert_field_page_number"].clone()).unwrap();
    transaction.base_revision = Some(report.revision().clone());
    let DocxOperation::InsertField { anchor, .. } = &mut transaction.edits[0] else {
        panic!("insert_field_page_number must carry insert_field");
    };
    *anchor = footer;
    let (_, receipt) = report.apply(&transaction).unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(receipt.steps[0].part, "word/footer1.xml");
}
