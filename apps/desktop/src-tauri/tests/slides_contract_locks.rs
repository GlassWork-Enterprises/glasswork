//! The UI, agent facade and public model must name the same capabilities.
//! The engine now lives in `packages/glassslides/crates/glassslides-core`;
//! these locks read the extracted sources, and separately lock that the
//! desktop `glass_slides` module is a re-export adapter only.
use glasswork_lib::agent::facades::{inspect_parameters_schema, InspectMask};
use glasswork_lib::agent::tool_registry;
use glasswork_lib::agent::types::PermissionMode;
use glasswork_lib::agent::AgentRunProfile;
use glasswork_lib::glass_slides::{
    SlideComment, SlideCommentFormat, SlideCommentReply, SlideCommentStatus, SlideFaceEmbedding,
    SlideGradient, SlideGradientStop, SlidesAnchor, SlidesDocument, SlidesOpaqueKind,
    SlidesOperation, SlidesTransaction, RESOURCE_LIMITS, SLIDE_FACE_SLOT,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

const CORE: &str = "../../../packages/glassslides/crates/glassslides-core";

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

fn read_bytes(path: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

/// Operations the skill never teaches: `insert_image` carries picture bytes
/// inline, which the Workbench Insert tab reads from a file the user picked.
/// The canonical schema still takes it, so the skill sends agents to
/// `insert_image_from_asset`; the test-only pptx_edit oracle refuses it by
/// its `HOST_ONLY_OPERATION`, and the registry's summaries never name it.
const HOST_ONLY_OPERATIONS: [&str; 1] = ["insert_image"];

/// A Rust `source` without its top-level `#[cfg(test)]` modules: what ships.
/// Each module ends at its first column-0 `}`, as rustfmt writes it. Other
/// sources pass through unchanged.
fn shipped(source: &str) -> String {
    regex::Regex::new(r"(?ms)^#\[cfg\(test\)\]\nmod \w+ \{\n.*?^\}$")
        .unwrap()
        .replace_all(source, "")
        .into_owned()
}

/// The comma-separated operation list in `source` between `opening` and
/// `closing`, parentheticals dropped, in order.
fn listed_operations(source: &str, opening: &str, closing: &str, what: &str) -> Vec<String> {
    let list = after(source, opening, what).split(closing).next().unwrap();
    regex::Regex::new(r"\s*\([^)]*\)")
        .unwrap()
        .replace_all(list, "")
        .split(", ")
        .map(str::to_owned)
        .collect()
}

/// Every core operation tag, by exact token, wherever an operation list is
/// kept by hand: glassSlides.ts's `SlidesOperation` members (`op: '<tag>'`,
/// comments ignored), a backticked span opening with it in the pptx skill,
/// and pptx_edit's tool description, whose list must equal the
/// agent-reachable operations, no more and no fewer. A tag in
/// a comment, inside a longer tag (`set_text` in `set_text_format`) or left
/// behind by a rename no longer satisfies it. pptx_edit's `edits` schema is
/// generated from the core; its fields are locked in `agent::pptx_tools`.
#[test]
fn every_wire_operation_is_in_agent_schema_skill_registry_and_typescript() {
    let operations = read(&format!("{CORE}/src/glass_slides/operations/mod.rs"));
    let body = operations
        .split("pub enum SlidesOperation {")
        .nth(1)
        .unwrap()
        .split("pub struct SlidesTransaction")
        .next()
        .unwrap();
    let core: Vec<String> = regex::Regex::new(r"(?m)^    ([A-Z][A-Za-z]+) \{")
        .unwrap()
        .captures_iter(body)
        .map(|variant| snake_case(&variant[1]))
        .collect();
    assert!(core.len() >= 5, "parsed only {core:?}");
    for tag in HOST_ONLY_OPERATIONS {
        assert!(
            core.iter().any(|core| core == tag),
            "{tag} is no core operation"
        );
    }
    let offered: BTreeSet<String> = core
        .iter()
        .filter(|tag| !HOST_ONLY_OPERATIONS.contains(&tag.as_str()))
        .cloned()
        .collect();

    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    let union = after(&ts, "export type SlidesOperation =", "glassSlides.ts")
        .split("\nexport ")
        .next()
        .unwrap();
    let typed: BTreeSet<String> = regex::Regex::new(r"\{\s*op:\s*'(\w+)'")
        .unwrap()
        .captures_iter(union)
        .map(|member| member[1].to_string())
        .collect();
    assert_eq!(
        typed,
        core.iter().cloned().collect(),
        "glassSlides.ts SlidesOperation tags drifted from the core"
    );

    let skill = read("skills/pptx.md");
    let backticked: BTreeSet<String> = regex::Regex::new(r"`([a-z_]+)[` ]")
        .unwrap()
        .captures_iter(&skill)
        .map(|span| span[1].to_string())
        .collect();
    for tag in &core {
        assert!(
            backticked.contains(tag),
            "skills/pptx.md never opens a backticked span with {tag}"
        );
    }

    let pptx_tools = without_comments(&shipped(&read("src/agent/pptx_tools.rs")));
    let described = listed_operations(
        &pptx_tools,
        "Typed edits require baseRevision from inspect: ",
        ". ",
        "pptx_edit's description",
    );
    assert_eq!(
        described.iter().cloned().collect::<BTreeSet<_>>(),
        offered,
        "pptx_edit's description lists {described:?}"
    );
    assert_eq!(
        described.len(),
        offered.len(),
        "pptx_edit repeats an operation"
    );
    for tag in HOST_ONLY_OPERATIONS {
        assert!(
            pptx_tools.contains(&format!("const HOST_ONLY_OPERATION: &str = \"{tag}\";")),
            "pptx_edit does not refuse host-only {tag} by name"
        );
    }

    // The registry's canonical summaries list no operations by hand: the
    // apply_pptx_edits schema is the core's generated one.
    let registry = shipped(&read("src/agent/tool_registry.rs"));
    for tag in HOST_ONLY_OPERATIONS {
        assert!(
            !regex::Regex::new(&format!(r"\b{tag}\b"))
                .unwrap()
                .is_match(&registry),
            "the registry offers host-only {tag}"
        );
    }
}

/// Every interface and union glassSlides.ts exports is named, as a whole
/// quoted string or a quoted `export interface|type <Name>` opening, by a
/// lock in this file that checks it against the core or host, so a type
/// added to the mirror without a lock fails here instead of drifting
/// unnoticed. It proves a lock names the type, not which fields it compares.
#[test]
fn every_exported_glass_slides_type_is_named_by_a_lock() {
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    let exported: BTreeSet<String> = regex::Regex::new(r"(?m)^export (?:interface|type) (\w+)")
        .unwrap()
        .captures_iter(&ts)
        .map(|export| export[1].to_string())
        .collect();
    assert!(exported.len() >= 40, "parsed only {exported:?}");
    let locks = without_comments(&read("tests/slides_contract_locks.rs"));
    let named: BTreeSet<String> =
        regex::Regex::new(r#""(?:export (?:interface|type) )?([A-Z]\w*)(?:"| \{| =)"#)
            .unwrap()
            .captures_iter(&locks)
            .map(|name| name[1].to_string())
            .collect();
    let unlocked: Vec<_> = exported.difference(&named).collect();
    assert!(
        unlocked.is_empty(),
        "glassSlides.ts exports {unlocked:?}, which no lock checks"
    );
}

/// A Rust variant name as serde's `rename_all = "snake_case"` writes it.
fn snake_case(name: &str) -> String {
    name.chars()
        .enumerate()
        .fold(String::new(), |mut value, (index, ch)| {
            if ch.is_uppercase() && index > 0 {
                value.push('_');
            }
            value.extend(ch.to_lowercase());
            value
        })
}

/// The fields of `export interface {name} { ... }` (no nested braces),
/// optional ones (`actor?:`) included, comments ignored: a doc comment shaped
/// like `name: ...` would otherwise read as a field.
fn ts_interface_fields(source: &str, name: &str) -> BTreeSet<String> {
    let source = without_comments(source);
    let body = source
        .split(&format!("export interface {name} {{"))
        .nth(1)
        .unwrap_or_else(|| panic!("glassSlides.ts has no interface {name}"))
        .split('}')
        .next()
        .unwrap();
    regex::Regex::new(r"(\w+)\??\s*:")
        .unwrap()
        .captures_iter(body)
        .map(|field| field[1].to_string())
        .collect()
}

/// The e2e mock's `glass_slides_open` handler source.
fn mock_open_handler() -> String {
    read("../e2e/support/tauri-mock.ts")
        .split("glass_slides_open: (")
        .nth(1)
        .and_then(|rest| rest.split("glass_slides_render:").next())
        .expect("the mock has a glass_slides_open handler")
        .to_owned()
}

/// The flat `{name}: { key: value, ... }` literal in the mock's
/// `glass_slides_open` handler, as raw value text by key.
fn mock_open_object(name: &str) -> BTreeMap<String, String> {
    let handler = mock_open_handler();
    let body = handler
        .split(&format!("{name}: {{"))
        .nth(1)
        .unwrap_or_else(|| panic!("glass_slides_open mock has no {name} object"))
        .split('}')
        .next()
        .unwrap();
    regex::Regex::new(r"(\w+)\s*:\s*([^,\s]+)")
        .unwrap()
        .captures_iter(body)
        .map(|entry| (entry[1].to_string(), entry[2].to_string()))
        .collect()
}

/// Every capability and limit the core reports is typed in glassSlides.ts and
/// carried by the e2e mock with the core's own value. A flag or bound added in
/// Rust and missed on either side, or flipped in the core but not the mock,
/// fails here instead of reading as undefined or a stale claim in the UI.
#[test]
fn capability_and_limit_values_cross_both_frontend_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let descriptor = document.descriptor();
    let ts = read("../src/lib/ipc/glassSlides.ts");
    let descriptor_fields = ts_interface_fields(&ts, "SlidesDescriptor");
    for (object, interface, core) in [
        (
            "capabilities",
            "SlidesCapabilities",
            serde_json::to_value(&descriptor.capabilities).unwrap(),
        ),
        (
            "limits",
            "SlidesResourceLimits",
            serde_json::to_value(descriptor.limits).unwrap(),
        ),
    ] {
        let core = core.as_object().unwrap();
        let keys: BTreeSet<String> = core.keys().cloned().collect();
        assert!(keys.len() >= 9, "parsed only {keys:?} from {interface}");
        assert!(
            descriptor_fields.contains(object),
            "SlidesDescriptor must carry {object}"
        );
        assert_eq!(
            ts_interface_fields(&ts, interface),
            keys,
            "glassSlides.ts {interface} drifted from the core"
        );
        let mock = mock_open_object(object);
        assert_eq!(
            mock.keys().cloned().collect::<BTreeSet<_>>(),
            keys,
            "the e2e mock's {object} drifted from the core"
        );
        for (key, value) in core {
            let mocked = &mock[key];
            let matches = match value {
                serde_json::Value::Bool(flag) => mocked == &flag.to_string(),
                serde_json::Value::Number(number) => mocked.parse::<f64>().ok() == number.as_f64(),
                other => panic!("{object}.{key} has an unexpected type: {other}"),
            };
            assert!(
                matches,
                "the e2e mock's {object}.{key} is {mocked}; the core reports {value}"
            );
        }
    }
    // Agents read `capabilities` verbatim from open_pptx, so the skill says
    // what the engine-only versioned_saving flag means for save_pptx.
    let flag = format!(
        "`versioned_saving: {}`",
        descriptor.capabilities.versioned_saving
    );
    assert!(
        read("skills/pptx.md").contains(&flag),
        "skills/pptx.md must explain {flag}"
    );
    // The layout inventory the ribbon's Layout tab binds to.
    for file in [
        "../src/lib/ipc/glassSlides.ts",
        "../e2e/support/tauri-mock.ts",
    ] {
        assert!(read(file).contains("layouts"), "{file} missing layouts");
    }
}

/// Each extension list in `source` that routes `pptx`, with the byte spans it
/// covers: a `"a" | "b"` match, a `["a", ".b"]` or `['a', 'b']` array, a
/// `(a|b)` regex group, and, as one list, every `(".ext", "pptx")` entry of a
/// skill table, whose `"pptx"` value is the pptx skill's id.
fn slides_extension_lists(source: &str) -> Vec<(BTreeSet<String>, Vec<Range<usize>>)> {
    let quoted = r#"["']\.?[a-z]{3,4}["']"#;
    let token = regex::Regex::new(r#"["']\.?([a-z]{3,4})["']"#).unwrap();
    let mut lists: Vec<(BTreeSet<String>, Vec<Range<usize>>)> = [
        format!(r"{quoted}(?:\s*\|\s*{quoted})+"),
        format!(r"\[\s*{quoted}(?:\s*,\s*{quoted})*\s*,?\s*\]"),
    ]
    .iter()
    .flat_map(|list| {
        regex::Regex::new(list)
            .unwrap()
            .find_iter(source)
            .map(|list| {
                let extensions = token
                    .captures_iter(list.as_str())
                    .map(|extension| extension[1].to_string())
                    .collect();
                (extensions, vec![list.range()])
            })
            .collect::<Vec<_>>()
    })
    .collect();
    lists.extend(
        regex::Regex::new(r"\(\^?([a-z]{3,4}(?:\|[a-z]{3,4})+)\)")
            .unwrap()
            .captures_iter(source)
            .map(|group| {
                let extensions = group[1].split('|').map(str::to_owned).collect();
                (extensions, vec![group.get(0).unwrap().range()])
            }),
    );
    let skill_table: Vec<_> = regex::Regex::new(r#"\(\s*"\.([a-z]{3,4})"\s*,\s*"pptx"\s*\)"#)
        .unwrap()
        .captures_iter(source)
        .map(|entry| (entry[1].to_string(), entry.get(0).unwrap().range()))
        .collect();
    if !skill_table.is_empty() {
        lists.push(skill_table.into_iter().unzip());
    }
    lists.retain(|(list, _)| list.contains("pptx"));
    lists
}

/// The extensions the reader command opens, by exact token. In the shipped
/// code (comments and test modules dropped) of Workbench routing, the agent's
/// inspect facade, document reader and skill table, artifact_verify, the
/// edit nudge and the canonical slides tools' host adapter, every quoted
/// `pptx` or `.pptx` must sit inside a parsed extension list, and every such
/// list names each extension the reader opens. A site narrowed to `"pptx"`
/// alone, or a list dropping `pptm`, fails even when another list in the
/// same file keeps it; a mention inside a longer name (`pptx_edit`) or the
/// skill paired with the canonical slides tools' names does not count. Unquoted prose and routes in files not listed here are outside the
/// lock.
#[test]
fn slides_extensions_agree_across_the_boundary() {
    let reader = without_comments(&shipped(&read("src/commands/glass_slides.rs")));
    let (opened, _) =
        slides_extension_lists(after(&reader, "fn path(", "commands/glass_slides.rs"))
            .into_iter()
            .next()
            .expect("the reader command opens .pptx");
    assert!(
        opened.contains("pptm") && opened.contains("potx"),
        "parsed only {opened:?}"
    );
    let bare = regex::Regex::new(r#"["']\.?pptx["']"#).unwrap();
    // A skill chosen by canonical tool family names no extension.
    let family_skill = regex::Regex::new(r#"\(glassslides_agent::TOOL_NAMES,\s*"pptx"\)"#).unwrap();
    for file in [
        "src/commands/glass_slides.rs",
        "../src/components/workbench/ArtifactModeHost.tsx",
        "../src/lib/workbench.ts",
        "src/agent/document_tools.rs",
        "src/agent/artifact_verify_tool.rs",
        "src/agent/facades.rs",
        "src/agent/simple_loop.rs",
        "src/agent/glass_slides_tools.rs",
    ] {
        let source = without_comments(&shipped(&read(file)));
        let lists = slides_extension_lists(&source);
        assert!(!lists.is_empty(), "{file} routes no .pptx");
        for (list, _) in &lists {
            assert!(
                list.is_superset(&opened),
                "{file} routes {list:?}, not every extension the reader opens ({opened:?})"
            );
        }
        let family_skills: Vec<_> = family_skill
            .find_iter(&source)
            .map(|entry| entry.range())
            .collect();
        for token in bare.find_iter(&source) {
            let listed = lists
                .iter()
                .flat_map(|(_, spans)| spans)
                .chain(&family_skills)
                .any(|span| span.contains(&token.start()));
            let line_start = source[..token.start()].rfind('\n').map_or(0, |at| at + 1);
            let line_end = source[token.end()..]
                .find('\n')
                .map_or(source.len(), |at| token.end() + at);
            assert!(
                listed,
                "{file} routes {} outside an extension list, so it may drop pptm or potx: {}",
                token.as_str(),
                source[line_start..line_end].trim()
            );
        }
    }
}

/// A text run's fields cross the IPC boundary: glassSlides.ts types exactly
/// the keys the core serializes, its `SlideTextSizeSource` union names
/// exactly the core's variants, and the e2e mock's runs carry every key. A
/// run field added in Rust and missed on either side reads as undefined in
/// the workspace's inherited-size label instead of failing.
#[test]
fn text_run_fields_and_size_sources_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let run = document
        .descriptor()
        .slides
        .iter()
        .flat_map(|slide| &slide.shapes)
        .flat_map(|shape| &shape.paragraphs)
        .flat_map(|paragraph| &paragraph.runs)
        .next()
        .expect("report.pptx has a text run");
    let run = serde_json::to_value(run).unwrap();
    let keys: BTreeSet<String> = run.as_object().unwrap().keys().cloned().collect();
    assert!(keys.contains("size_source"), "parsed only {keys:?}");
    let ts = read("../src/lib/ipc/glassSlides.ts");
    assert_eq!(
        ts_interface_fields(&ts, "SlideTextRun"),
        keys,
        "glassSlides.ts SlideTextRun drifted from the core"
    );
    let handler = mock_open_handler();
    let runs: Vec<_> = handler
        .split("runs: [{")
        .skip(1)
        .map(object_literal_keys)
        .collect();
    assert!(runs.len() >= 2, "the glass_slides_open mock has {runs:?}");
    for mocked in runs {
        assert_eq!(mocked, keys, "the e2e mock's runs drifted from the core");
    }

    let variants = core_enum_variants("SlideTextSizeSource");
    assert!(variants.len() >= 7, "parsed only {variants:?}");
    assert!(
        variants.contains(run["size_source"].as_str().unwrap()),
        "the core serializes size_source as {}, not one of {variants:?}",
        run["size_source"]
    );
    assert_eq!(
        ts_string_union(&ts, "SlideTextSizeSource"),
        variants,
        "glassSlides.ts SlideTextSizeSource drifted from the core"
    );
    let colours = core_enum_variants("SlideTextColorSource");
    assert!(
        colours.contains(run["color_source"].as_str().unwrap()) && colours.len() >= 3,
        "parsed only {colours:?}"
    );
    assert_eq!(
        ts_string_union(&ts, "SlideTextColorSource"),
        colours,
        "glassSlides.ts SlideTextColorSource drifted from the core"
    );
}

/// The `kind` of each member of the TypeScript union `name`, with the
/// member's other fields.
fn ts_kind_union(source: &str, name: &str) -> BTreeMap<String, BTreeSet<String>> {
    let union = source
        .split(&format!("export type {name} ="))
        .nth(1)
        .and_then(|rest| rest.split("\nexport ").next())
        .unwrap_or_else(|| panic!("glassSlides.ts defines {name}"));
    regex::Regex::new(r"\{\s*kind:\s*'(\w+)'([^}]*)\}")
        .unwrap()
        .captures_iter(union)
        .map(|member| {
            let fields = regex::Regex::new(r"(\w+)\??\s*:")
                .unwrap()
                .captures_iter(&member[2])
                .map(|field| field[1].to_owned())
                .collect();
            (member[1].to_owned(), fields)
        })
        .collect()
}

/// Deck assertions cross the IPC boundary: glassSlides.ts types exactly the
/// keys the core serializes for an assertion, each scope and predicate kind
/// with its fields, a result and a subject, and names exactly the core's
/// statuses; the e2e mock's check handler returns results and subjects with
/// every key. A field renamed in Rust and missed on either side reads as
/// undefined in the Review tab instead of failing.
#[test]
fn assertion_fields_cross_typescript_and_mock() {
    use glasswork_lib::glass_slides::{
        SlidesAssertion, SlidesAssertionPredicate as Predicate, SlidesAssertionScope as Scope,
    };
    let anchor = SlidesAnchor {
        part: "ppt/slides/slide1.xml".into(),
        shape_id: "4".into(),
    };
    // One of each kind; the matches fail to compile when a kind is added.
    let scopes = [
        Scope::Deck {},
        Scope::Slides {
            parts: vec![anchor.part.clone()],
        },
        Scope::Shapes {
            anchors: vec![anchor.clone()],
        },
    ];
    for scope in &scopes {
        match scope {
            Scope::Deck {} | Scope::Slides { .. } | Scope::Shapes { .. } => {}
        }
    }
    let predicates = [
        Predicate::TextFits {},
        Predicate::WithinSafeMargin { inset_pt: 18.0 },
        Predicate::FontsWithin {
            families: vec!["Calibri".into()],
        },
        Predicate::ColorsWithin {
            colors: vec!["#000000".into()],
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
    let kinds = |values: Vec<serde_json::Value>| -> BTreeMap<String, BTreeSet<String>> {
        values
            .into_iter()
            .map(|value| {
                let mut fields: BTreeSet<String> =
                    value.as_object().unwrap().keys().cloned().collect();
                fields.remove("kind");
                (value["kind"].as_str().unwrap().to_owned(), fields)
            })
            .collect()
    };
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    let core_scopes = kinds(
        scopes
            .iter()
            .map(|scope| serde_json::to_value(scope).unwrap())
            .collect(),
    );
    assert_eq!(core_scopes.len(), 3);
    assert_eq!(
        ts_kind_union(&ts, "SlidesAssertionScope"),
        core_scopes,
        "glassSlides.ts SlidesAssertionScope drifted from the core"
    );
    let core_predicates = kinds(
        predicates
            .iter()
            .map(|predicate| serde_json::to_value(predicate).unwrap())
            .collect(),
    );
    assert_eq!(core_predicates.len(), 6);
    assert_eq!(
        ts_kind_union(&ts, "SlidesAssertionPredicate"),
        core_predicates,
        "glassSlides.ts SlidesAssertionPredicate drifted from the core"
    );

    // Results of a deck whose callout overflows, so a subject is listed.
    let source =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let mut edits = vec![SlidesOperation::SetText {
        anchor: anchor.clone(),
        text:
            "A callout far too long for its small rounded box, which now runs past its bottom edge"
                .into(),
    }];
    edits.extend(predicates.iter().enumerate().map(|(index, predicate)| {
        SlidesOperation::AddAssertion {
            assertion: SlidesAssertion {
                id: format!("a{index}"),
                scope: Scope::Deck {},
                predicate: predicate.clone(),
            },
        }
    }));
    let (document, _) = source
        .apply(&SlidesTransaction {
            base_revision: source.revision().clone(),
            actor: None,
            edits,
        })
        .unwrap();
    let results = serde_json::to_value(document.evaluate_assertions()).unwrap();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let result = &results[0];
    assert_eq!(result["status"], "fail", "{result}");
    let subject = &result["subjects"][0];
    assert_eq!(
        ts_interface_fields(&ts, "SlidesAssertion"),
        keys(&result["assertion"]),
        "glassSlides.ts SlidesAssertion drifted from the core"
    );
    assert_eq!(
        object_literal_keys(after(
            &ts,
            "export interface SlidesAssertionResult {",
            "glassSlides.ts"
        )),
        keys(result),
        "glassSlides.ts SlidesAssertionResult drifted from the core"
    );
    assert_eq!(
        ts_interface_fields(&ts, "SlidesAssertionSubject"),
        keys(subject),
        "glassSlides.ts SlidesAssertionSubject drifted from the core"
    );
    let statuses = core_enum_variants("SlidesAssertionStatus");
    assert_eq!(statuses.len(), 3, "parsed only {statuses:?}");
    assert_eq!(
        ts_string_union(&ts, "SlidesAssertionStatus"),
        statuses,
        "glassSlides.ts SlidesAssertionStatus drifted from the core"
    );

    let mock = read("../e2e/support/tauri-mock.ts");
    let handler = after(&mock, "glass_slides_check_assertions: (", "the e2e mock");
    let handler = without_comments(handler.split("\n  },\n").next().unwrap());
    let returned = after(
        &handler,
        "return {",
        "the glass_slides_check_assertions mock",
    );
    assert_eq!(
        object_literal_keys(returned),
        keys(result),
        "the e2e mock's assertion result drifted from the core"
    );
    let mocked_subject = after(&handler, "long.map((edit) => ({", "the mock's subjects");
    assert_eq!(
        object_literal_keys(mocked_subject),
        keys(subject),
        "the e2e mock's assertion subject drifted from the core"
    );
}

/// A paragraph's layout fields, its shape's text body and the render's text
/// fit cross the IPC boundary: glassSlides.ts types exactly the keys the core
/// serializes, its unions name exactly the core's variants, and the e2e mock
/// carries every key. A layout field added in Rust and missed on either side
/// reads as undefined in the workspace instead of failing.
#[test]
fn text_layout_and_fit_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let shape = document.descriptor().slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text_body.is_some())
        .expect("report.pptx slide 1 has text");
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let paragraph = serde_json::to_value(&shape.paragraphs[0]).unwrap();
    let body = serde_json::to_value(shape.text_body.as_ref().unwrap()).unwrap();
    let spacing = paragraph["line_spacing"].clone();
    // A mark is a run: the body placeholder's inherited bullet.
    let mark = document.descriptor().slides[0]
        .shapes
        .iter()
        .flat_map(|shape| &shape.paragraphs)
        .find_map(|paragraph| paragraph.mark.as_ref())
        .expect("report.pptx slide 1 has a bullet");
    let mark = serde_json::to_value(mark).unwrap();
    let render = document.render(0).unwrap();
    let fit = serde_json::to_value(&render.text_fit[0]).unwrap();
    let face = fit["measuring_faces"][0].clone();
    let ts = read("../src/lib/ipc/glassSlides.ts");
    for (interface, core) in [
        ("SlideParagraph", &paragraph),
        ("SlideTextBody", &body),
        ("SlideSpacing", &spacing),
        ("SlideTextRun", &mark),
        ("SlideTextFit", &fit),
        ("SlideMeasuringFace", &face),
    ] {
        assert!(keys(core).len() >= 2, "parsed only {core} for {interface}");
        assert_eq!(
            ts_interface_fields(&ts, interface),
            keys(core),
            "glassSlides.ts {interface} drifted from the core"
        );
    }
    for (union, value) in [
        ("SlideTextAnchor", &body["anchor"]),
        ("SlideTextAutofit", &body["autofit"]),
        ("SlideSpacingUnit", &spacing["unit"]),
        ("SlideTextFitStatus", &fit["status"]),
        ("SlideFaceMetrics", &face["metrics"]),
    ] {
        let variants = core_enum_variants(union);
        assert!(variants.len() >= 2, "parsed only {variants:?}");
        assert!(
            variants.contains(value.as_str().unwrap()),
            "the core serializes {union} as {value}, not one of {variants:?}"
        );
        assert_eq!(
            ts_string_union(&ts, union),
            variants,
            "glassSlides.ts {union} drifted from the core"
        );
    }
    let handler = mock_open_handler();
    for (literal, core) in [("paragraphs: [{", &paragraph), ("text_body: {", &body)] {
        let mocked: Vec<_> = handler
            .split(literal)
            .skip(1)
            .map(object_literal_keys)
            .collect();
        assert!(
            mocked.len() >= 2,
            "the glass_slides_open mock has {mocked:?}"
        );
        for mocked in mocked {
            assert_eq!(
                mocked,
                keys(core),
                "the e2e mock's {literal} drifted from the core"
            );
        }
    }
    let render_handler = read("../e2e/support/tauri-mock.ts")
        .split("glass_slides_render: (")
        .nth(1)
        .and_then(|rest| rest.split("glass_slides_file_status:").next())
        .expect("the mock has a glass_slides_render handler")
        .to_owned();
    for (literal, core) in [("text_fit: [{", &fit), ("measuring_faces: [{", &face)] {
        let mocked: Vec<_> = render_handler
            .split(literal)
            .skip(1)
            .map(object_literal_keys)
            .collect();
        assert_eq!(
            mocked.len(),
            1,
            "the glass_slides_render mock has {mocked:?}"
        );
        assert_eq!(
            mocked[0],
            keys(core),
            "the e2e mock's {literal} drifted from the core"
        );
    }
}

/// The keys of the object literal that starts just inside its `{` in
/// `source`, skipping nested objects, arrays, calls and quoted strings.
fn object_literal_keys(source: &str) -> BTreeSet<String> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut top = String::new();
    for ch in source.chars() {
        match (quote, ch) {
            (Some(open), _) if ch == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(ch),
            (None, '{' | '[' | '(') => depth += 1,
            (None, '}' | ']' | ')') if depth == 0 => break,
            (None, '}' | ']' | ')') => depth -= 1,
            (None, _) if depth == 0 => top.push(ch),
            (None, _) => {}
        }
    }
    // A key opens the literal or follows a separator (`,` in an object,
    // `;` in an interface), so `a ? b : c` in a value is not a key.
    regex::Regex::new(r"(?:^|[,;])\s*([a-z][a-z_]*)\s*:")
        .unwrap()
        .captures_iter(&top)
        .map(|key| key[1].to_string())
        .collect()
}

/// The body of each top-level `{ ... }` in the array literal that starts just
/// inside its `[` in `source`, skipping quoted strings.
fn array_object_literals(source: &str) -> Vec<String> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut objects = Vec::new();
    let mut current = String::new();
    for ch in source.chars() {
        match (quote, ch) {
            (Some(open), _) if ch == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(ch),
            (None, '{') if depth == 0 => {
                depth = 1;
                current.clear();
                continue;
            }
            (None, '{' | '[' | '(') => depth += 1,
            (None, '}' | ']' | ')') if depth == 0 => break,
            (None, '}') if depth == 1 => {
                depth = 0;
                objects.push(std::mem::take(&mut current));
                continue;
            }
            (None, '}' | ']' | ')') => depth -= 1,
            (None, _) => {}
        }
        if depth > 0 {
            current.push(ch);
        }
    }
    objects
}

/// The unit variants of `pub enum {name}` in the core's descriptor modules,
/// as serde's snake_case writes them.
fn core_enum_variants(name: &str) -> BTreeSet<String> {
    let core = [
        "mod.rs",
        "assertions.rs",
        "inventory.rs",
        "render.rs",
        "fonts.rs",
        "artwork.rs",
        "tables.rs",
        "comments.rs",
        "charts.rs",
        "operations/authoring.rs",
        "operations/shapes.rs",
        "operations/text_format.rs",
    ]
    .map(|file| read(&format!("{CORE}/src/glass_slides/{file}")))
    .join("\n");
    let body = core
        .split(&format!("pub enum {name} {{"))
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_else(|| panic!("the core defines {name}"));
    regex::Regex::new(r"(?m)^    ([A-Z][A-Za-z0-9]+),")
        .unwrap()
        .captures_iter(body)
        .map(|variant| snake_case(&variant[1]))
        .collect()
}

/// `insert_shape`'s outlines, `set_z_order`'s positions and
/// `set_text_format`'s alignments cross the IPC boundary: glassSlides.ts's
/// `SlidesPresetGeometry`, `SlidesZOrder` and `SlidesTextAlignment` name
/// exactly the core's variants, so the ribbon never offers one the core
/// refuses. The pptx_edit schema's enums are locked to the same unions
/// in `agent::pptx_tools`, where the schema can be built.
#[test]
fn authoring_enums_cross_typescript() {
    fn parses<T: serde::de::DeserializeOwned>(variant: &str) -> bool {
        serde_json::from_value::<T>(serde_json::Value::String(variant.into())).is_ok()
    }
    let ts = read("../src/lib/ipc/glassSlides.ts");
    for (name, parse) in [
        (
            "SlidesPresetGeometry",
            parses::<glasswork_lib::glass_slides::SlidesPresetGeometry> as fn(&str) -> bool,
        ),
        (
            "SlidesZOrder",
            parses::<glasswork_lib::glass_slides::SlidesZOrder>,
        ),
        (
            "SlidesTextAlignment",
            parses::<glasswork_lib::glass_slides::SlidesTextAlignment>,
        ),
    ] {
        let variants = core_enum_variants(name);
        assert!(variants.len() >= 3, "parsed only {variants:?} for {name}");
        for variant in &variants {
            assert!(parse(variant), "the core does not parse its own {variant}");
        }
        assert_eq!(
            ts_string_union(&ts, name),
            variants,
            "glassSlides.ts {name} drifted from the core"
        );
    }
    // A picture's spec, which the op-field lock in `agent::pptx_tools`
    // cannot sample: pptx_edit does not take it.
    let image = serde_json::to_value(glasswork_lib::glass_slides::SlidesImageSpec {
        bytes: vec![1],
        alt_text: "a".into(),
    })
    .unwrap();
    assert_eq!(
        ts_interface_fields(&ts, "SlidesImageSpec"),
        image.as_object().unwrap().keys().cloned().collect(),
        "glassSlides.ts SlidesImageSpec drifted from the core"
    );
}

/// A chart's data table crosses the IPC boundary: glassSlides.ts types
/// `SlidesChartSpec` and `SlidesChartSeries` with exactly the keys the core
/// serializes, its `SlidesChartKind` names exactly the core's kinds, each
/// one the core parses, and Insert > Chart offers every kind. The e2e
/// mock's charts are the tables the workspace staged, so it holds no chart
/// literal of its own.
#[test]
fn chart_spec_fields_and_kinds_cross_typescript() {
    use glasswork_lib::glass_slides::{SlidesChartKind, SlidesChartSeries, SlidesChartSpec};
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    let chart = serde_json::to_value(SlidesChartSpec {
        kind: SlidesChartKind::Pie,
        title: Some("t".into()),
        categories: vec!["c".into()],
        series: vec![SlidesChartSeries {
            name: "s".into(),
            values: vec![1.0],
        }],
        number_format: Some("0%".into()),
    })
    .unwrap();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    assert_eq!(
        ts_interface_fields(&ts, "SlidesChartSpec"),
        keys(&chart),
        "glassSlides.ts SlidesChartSpec drifted from the core"
    );
    assert_eq!(
        ts_interface_fields(&ts, "SlidesChartSeries"),
        keys(&chart["series"][0]),
        "glassSlides.ts SlidesChartSeries drifted from the core"
    );
    let variants = core_enum_variants("SlidesChartKind");
    assert_eq!(variants.len(), 4, "parsed only {variants:?}");
    for variant in &variants {
        assert!(
            serde_json::from_value::<SlidesChartKind>(serde_json::Value::String(variant.clone()))
                .is_ok(),
            "the core does not parse its own {variant}"
        );
    }
    assert_eq!(
        ts_string_union(&ts, "SlidesChartKind"),
        variants,
        "glassSlides.ts SlidesChartKind drifted from the core"
    );
    let offered = read("../src/components/workbench/slidesRibbonUtils.ts");
    let offered = offered
        .split("export const CHART_KINDS")
        .nth(1)
        .and_then(|rest| rest.split("];").next())
        .expect("slidesRibbonUtils.ts lists CHART_KINDS");
    for variant in &variants {
        assert!(
            offered.contains(&format!("kind: '{variant}'")),
            "Insert > Chart does not offer {variant}"
        );
    }
}

/// The quoted members of `export type {name} = 'a' | 'b';` in glassSlides.ts.
fn ts_string_union(source: &str, name: &str) -> BTreeSet<String> {
    let union = source
        .split(&format!("export type {name} ="))
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_else(|| panic!("glassSlides.ts defines {name}"));
    regex::Regex::new(r"'([a-z0-9_]+)'")
        .unwrap()
        .captures_iter(union)
        .map(|member| member[1].to_string())
        .collect()
}

/// A slide shape's fields cross the IPC boundary: glassSlides.ts types
/// exactly the keys the core serializes for a shape and its box, its
/// `SlideGeometrySource` union names exactly the core's variants, and the e2e
/// mock's shapes carry every key. A shape field added in Rust and missed on
/// either side reads as undefined in the workspace's inspector instead of
/// failing.
#[test]
fn shape_fields_and_geometry_sources_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let shapes: Vec<_> = document
        .descriptor()
        .slides
        .iter()
        .flat_map(|slide| &slide.shapes)
        .map(|shape| serde_json::to_value(shape).unwrap())
        .collect();
    let keys: BTreeSet<String> = shapes[0].as_object().unwrap().keys().cloned().collect();
    assert!(keys.contains("geometry_source"), "parsed only {keys:?}");
    let ts = read("../src/lib/ipc/glassSlides.ts");
    assert_eq!(
        ts_interface_fields(&ts, "SlideShape"),
        keys,
        "glassSlides.ts SlideShape drifted from the core"
    );
    // `set_geometry` sends a `SlideRect` back, so its fields are the core's.
    let rect: BTreeSet<String> = shapes[0]["rect"]
        .as_object()
        .expect("report.pptx's first shape has a box")
        .keys()
        .cloned()
        .collect();
    assert!(rect.contains("rotation"), "parsed only {rect:?}");
    assert_eq!(
        ts_interface_fields(&ts, "SlideRect"),
        rect,
        "glassSlides.ts SlideRect drifted from the core"
    );
    let handler = mock_open_handler();
    let mocked = array_object_literals(
        handler
            .split("shapes: [")
            .nth(1)
            .expect("the glass_slides_open mock has shapes"),
    );
    assert!(mocked.len() >= 2, "the mock has {} shapes", mocked.len());
    for shape in &mocked {
        assert_eq!(
            object_literal_keys(shape),
            keys,
            "the e2e mock's shapes drifted from the core"
        );
    }
    // The mock's master artwork is a shape list too.
    let artwork = array_object_literals(
        handler
            .split("artwork: {")
            .nth(1)
            .and_then(|rest| rest.split_once('['))
            .expect("the glass_slides_open mock has artwork")
            .1,
    );
    assert!(!artwork.is_empty(), "the mock has no artwork shapes");
    for shape in &artwork {
        assert_eq!(
            object_literal_keys(shape),
            keys,
            "the e2e mock's artwork shapes drifted from the core"
        );
    }
    // So are its group's members, built by one arrow function.
    let member = handler
        .split("const groupMember = ")
        .nth(1)
        .and_then(|rest| rest.split_once("=> ({"))
        .expect("the glass_slides_open mock has a groupMember literal")
        .1;
    assert_eq!(
        object_literal_keys(member),
        keys,
        "the e2e mock's group members drifted from the core"
    );
    let variants = core_enum_variants("SlideGeometrySource");
    assert!(variants.len() >= 3, "parsed only {variants:?}");
    // report.pptx has both kinds: its own transforms and slide 2's title,
    // which inherits the master's box.
    for serialized in ["explicit", "master"] {
        assert!(
            variants.contains(serialized),
            "{serialized} is not in {variants:?}"
        );
        assert!(
            shapes
                .iter()
                .any(|shape| shape["geometry_source"] == serialized),
            "report.pptx has no {serialized} box"
        );
    }
    assert_eq!(
        ts_string_union(&ts, "SlideGeometrySource"),
        variants,
        "glassSlides.ts SlideGeometrySource drifted from the core"
    );
}

/// A slide's fields cross the IPC boundary: glassSlides.ts types exactly the
/// keys the core serializes, and the e2e mock's slides carry every key. A
/// slide field added in Rust and missed on either side (say
/// `notes_editable`, which gates the notes editor) reads as undefined in the
/// workspace instead of failing.
#[test]
fn slide_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let slide = serde_json::to_value(&document.descriptor().slides[0]).unwrap();
    let keys: BTreeSet<String> = slide.as_object().unwrap().keys().cloned().collect();
    assert!(keys.contains("notes_editable"), "parsed only {keys:?}");
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    assert_eq!(
        ts_interface_fields(&ts, "Slide"),
        keys,
        "glassSlides.ts Slide drifted from the core"
    );
    let handler = without_comments(&mock_open_handler());
    let slide_literal = handler
        .split("const make = ")
        .nth(1)
        .and_then(|rest| rest.split("=> ({").nth(1))
        .expect("the glass_slides_open mock builds slides with make");
    assert_eq!(
        object_literal_keys(slide_literal),
        keys,
        "the e2e mock's slides drifted from the core"
    );
}

/// A layout's fields cross the IPC boundary: glassSlides.ts types exactly
/// the keys the core serializes for each of `SlidesDescriptor::layouts`, and
/// every layout in the e2e mock carries each of them. A field added in Rust
/// (say `placeholders`, which the agent inspection also lists) and missed
/// on either side reads as undefined in the workspace instead of failing.
#[test]
fn layout_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let layout = serde_json::to_value(&document.descriptor().layouts[0]).unwrap();
    let keys: BTreeSet<String> = layout.as_object().unwrap().keys().cloned().collect();
    assert!(keys.contains("placeholders"), "parsed only {keys:?}");
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    assert_eq!(
        ts_interface_fields(&ts, "SlidesLayoutInfo"),
        keys,
        "glassSlides.ts SlidesLayoutInfo drifted from the core"
    );
    let handler = without_comments(&mock_open_handler());
    let layouts =
        array_object_literals(after(&handler, "layouts: [", "the glass_slides_open mock"));
    assert!(layouts.len() >= 2, "parsed only {layouts:?}");
    for layout in layouts {
        assert_eq!(
            object_literal_keys(&layout),
            keys,
            "the e2e mock's layouts drifted from the core"
        );
    }
}

/// A slide's background crosses the IPC boundary: glassSlides.ts types
/// exactly the keys the core serializes for the fill, its gradient and its
/// stops, and names exactly the core's background kinds; the e2e mock's
/// slides carry every fill key. A background field added in Rust and missed
/// on either side reads as undefined in the workspace instead of failing.
#[test]
fn background_fill_fields_and_kinds_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let fill = serde_json::to_value(&document.descriptor().slides[0].background_fill).unwrap();
    let gradient = serde_json::to_value(SlideGradient {
        angle: 90.0,
        scaled: false,
        stops: vec![SlideGradientStop {
            position: 0.0,
            color: "#000000".into(),
        }],
    })
    .unwrap();
    assert!(keys(&fill).contains("image_part"), "parsed only {fill}");
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    for (interface, value) in [
        ("SlideBackgroundFill", &fill),
        ("SlideGradient", &gradient),
        ("SlideGradientStop", &gradient["stops"][0]),
    ] {
        assert_eq!(
            ts_interface_fields(&ts, interface),
            keys(value),
            "glassSlides.ts {interface} drifted from the core"
        );
    }
    assert_eq!(
        mock_open_object("background_fill")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        keys(&fill),
        "the e2e mock's background_fill drifted from the core"
    );
    let variants = core_enum_variants("SlideBackgroundKind");
    assert!(variants.len() >= 5, "parsed only {variants:?}");
    // report.pptx's master background reference serializes as one of them.
    assert!(
        variants.contains(fill["kind"].as_str().unwrap()),
        "{} is not in {variants:?}",
        fill["kind"]
    );
    assert_eq!(
        ts_string_union(&ts, "SlideBackgroundKind"),
        variants,
        "glassSlides.ts SlideBackgroundKind drifted from the core"
    );
}

/// The descriptor's top-level fields, its macro wiring and the opaque kinds
/// cross the IPC boundary: glassSlides.ts types exactly the keys and
/// variants the core serializes, and the e2e mock carries every key. A
/// descriptor field added in Rust and missed on either side reads as
/// undefined in the workspace instead of failing.
#[test]
fn descriptor_macro_and_opaque_kind_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let descriptor = serde_json::to_value(document.descriptor()).unwrap();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let descriptor_keys = keys(&descriptor);
    let macro_keys = keys(&descriptor["macros"]);
    assert!(
        descriptor_keys.contains("macros") && macro_keys.len() >= 3,
        "parsed only {descriptor_keys:?} and {macro_keys:?}"
    );
    let ts = read("../src/lib/ipc/glassSlides.ts");
    assert_eq!(
        ts_interface_fields(&ts, "SlidesDescriptor"),
        descriptor_keys,
        "glassSlides.ts SlidesDescriptor drifted from the core"
    );
    assert_eq!(
        ts_interface_fields(&ts, "SlidesMacroInfo"),
        macro_keys,
        "glassSlides.ts SlidesMacroInfo drifted from the core"
    );
    // Full-line comments carry apostrophes the literal scanner would read
    // as quotes.
    let handler = regex::Regex::new(r"(?m)^\s*//.*\n")
        .unwrap()
        .replace_all(&mock_open_handler(), "")
        .into_owned();
    let returned = handler
        .split("return {")
        .nth(1)
        .expect("the glass_slides_open mock returns a descriptor");
    assert_eq!(
        object_literal_keys(returned),
        descriptor_keys,
        "the e2e mock's descriptor drifted from the core"
    );
    assert_eq!(
        mock_open_object("macros")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        macro_keys,
        "the e2e mock's macros drifted from the core"
    );

    let variants = core_enum_variants("SlidesOpaqueKind");
    assert!(variants.len() >= 15, "parsed only {variants:?}");
    // A table the reader cannot map serializes as one of them.
    let table = serde_json::to_value(SlidesOpaqueKind::Table).unwrap();
    let table = table.as_str().unwrap();
    assert!(variants.contains(table), "{table} is not in {variants:?}");
    assert_eq!(
        ts_string_union(&ts, "SlidesOpaqueKind"),
        variants,
        "glassSlides.ts SlidesOpaqueKind drifted from the core"
    );
}

/// A table's fields cross the IPC boundary: glassSlides.ts types exactly
/// the keys the core serializes for the table, its rows, cells, edges and
/// each edge, and names exactly the core's edge kinds; the e2e mock's table
/// carries every key. A table field renamed in Rust and missed on either
/// side reads as undefined in the workspace instead of failing.
#[test]
fn table_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let table = document.descriptor().slides[1]
        .shapes
        .iter()
        .find_map(|shape| shape.table.as_ref())
        .expect("report.pptx slide 2 has a table");
    let table = serde_json::to_value(table).unwrap();
    let row = table["rows"][0].clone();
    let cell = row["cells"][0].clone();
    let borders = cell["borders"].clone();
    let border = borders["left"].clone();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    let handler = without_comments(&mock_open_handler());
    for (interface, core, literal) in [
        ("SlideTable", &table, "table: {"),
        ("SlideTableRow", &row, "({ height: 24,"),
        (
            "SlideTableCell",
            &cell,
            "const tableCell = (text: string, link: string | null) => ({",
        ),
        ("SlideTableBorders", &borders, "borders: {"),
        ("SlideTableBorder", &border, "const tableEdge = {"),
    ] {
        assert!(keys(core).len() >= 2, "parsed only {core} for {interface}");
        assert_eq!(
            ts_interface_fields(&ts, interface),
            keys(core),
            "glassSlides.ts {interface} drifted from the core"
        );
        let mocked = handler
            .split(literal)
            .nth(1)
            .unwrap_or_else(|| panic!("the glass_slides_open mock has no `{literal}`"));
        let mocked = match literal {
            "({ height: 24," => format!("height: 24,{mocked}"),
            _ => mocked.to_owned(),
        };
        assert_eq!(
            object_literal_keys(&mocked),
            keys(core),
            "the e2e mock's {interface} drifted from the core"
        );
    }
    let variants = core_enum_variants("SlideTableBorderKind");
    assert!(variants.len() >= 4, "parsed only {variants:?}");
    assert!(variants.contains(border["kind"].as_str().unwrap()));
    assert_eq!(
        ts_string_union(&ts, "SlideTableBorderKind"),
        variants,
        "glassSlides.ts SlideTableBorderKind drifted from the core"
    );
}

/// A review comment's fields cross the IPC boundary: glassSlides.ts types
/// exactly the keys the core serializes for a comment and a reply and
/// names exactly the core's formats and states; the e2e mock's comment and
/// reply literals carry every key. A comment field renamed in Rust and
/// missed on either side reads as undefined in the comments list instead
/// of failing.
#[test]
fn comment_fields_and_enums_cross_typescript_and_mock() {
    let reply = SlideCommentReply {
        id: "{AAAA0002-0000-4000-8000-000000000000}".into(),
        author: Some("Bo Analyst".into()),
        created: None,
        text: "Fixed in v2".into(),
    };
    let comment = SlideComment {
        id: "{AAAA0001-0000-4000-8000-000000000000}".into(),
        format: SlideCommentFormat::Modern,
        author: None,
        created: None,
        text: "Check the Q3 number".into(),
        anchor: None,
        status: Some(SlideCommentStatus::Resolved),
        replies: vec![reply.clone()],
    };
    let keys = |value: serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    let handler = without_comments(&mock_open_handler());
    for (interface, core, literal) in [
        (
            "SlideComment",
            keys(serde_json::to_value(&comment).unwrap()),
            "replies: Array<ReturnType<typeof commentReply>>) => ({",
        ),
        (
            "SlideCommentReply",
            keys(serde_json::to_value(&reply).unwrap()),
            "const commentReply = (id: string, author: string | null, text: string) => ({",
        ),
    ] {
        assert!(core.len() >= 4, "parsed only {core:?} for {interface}");
        assert_eq!(
            ts_interface_fields(&ts, interface),
            core,
            "glassSlides.ts {interface} drifted from the core"
        );
        let mocked = handler
            .split(literal)
            .nth(1)
            .unwrap_or_else(|| panic!("the glass_slides_open mock has no `{literal}`"));
        assert_eq!(
            object_literal_keys(mocked),
            core,
            "the e2e mock's {interface} drifted from the core"
        );
    }
    for (name, serialized) in [
        (
            "SlideCommentFormat",
            serde_json::to_value(SlideCommentFormat::Legacy).unwrap(),
        ),
        (
            "SlideCommentStatus",
            serde_json::to_value(SlideCommentStatus::Active).unwrap(),
        ),
    ] {
        let variants = core_enum_variants(name);
        assert!(variants.len() >= 2, "parsed only {variants:?}");
        assert!(variants.contains(serialized.as_str().unwrap()));
        assert_eq!(
            ts_string_union(&ts, name),
            variants,
            "glassSlides.ts {name} drifted from the core"
        );
    }
}

/// `source` without `/* */` comments and full-line `//` comments, whose
/// apostrophes the literal scanner would read as quotes.
fn without_comments(source: &str) -> String {
    regex::Regex::new(r"(?s:/\*.*?\*/)|(?m:^\s*//.*\n)")
        .unwrap()
        .replace_all(source, "")
        .into_owned()
}

/// The text just after the first `{opening}` in `source`.
fn after<'a>(source: &'a str, opening: &str, what: &str) -> &'a str {
    source
        .split_once(opening)
        .unwrap_or_else(|| panic!("{what} has no `{opening}`"))
        .1
}

/// Every edit receipt field the core writes, top level and inside
/// `preservation` and `verification`, is typed in glassSlides.ts and carried
/// by the e2e mock's `glass_slides_apply` receipt, and the transaction and
/// revision it names are typed with the core's fields. The workspace reads
/// `slide_order` to keep a moved slide open and `retained_unreferenced_parts`
/// for the saved line; a field renamed in Rust would otherwise read as
/// undefined while the mock-backed e2e stays green.
#[test]
fn edit_receipt_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    // `actor` is optional; set, it serializes like every other field.
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("lock".into()),
        edits: vec![SlidesOperation::DeleteSlide {
            part: "ppt/slides/slide2.xml".into(),
        }],
    };
    let (_, receipt) = document.apply(&transaction).unwrap();
    let receipt = serde_json::to_value(receipt).unwrap();
    let transaction = serde_json::to_value(transaction).unwrap();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let ts = read("../src/lib/ipc/glassSlides.ts");
    for (interface, core) in [
        ("SlidesTransaction", &transaction),
        ("SlidesRevision", &transaction["base_revision"]),
        ("SlidesEditReceipt", &receipt),
        ("SlidesPreservationReport", &receipt["preservation"]),
        ("SlidesVerification", &receipt["verification"]),
    ] {
        assert!(
            keys(core).len() >= 2,
            "serialized only {core} for {interface}"
        );
        assert_eq!(
            ts_interface_fields(&ts, interface),
            keys(core),
            "glassSlides.ts {interface} drifted from the core"
        );
    }
    let mock = read("../e2e/support/tauri-mock.ts");
    let handler = after(&mock, "glass_slides_apply: (", "the e2e mock");
    let handler = without_comments(handler.split("glass_docx_open:").next().unwrap());
    let mock_receipt = after(&handler, "receipt: {", "the glass_slides_apply mock");
    let top = keys(&receipt);
    assert!(
        top.contains("slide_order") && top.contains("retained_unreferenced_parts"),
        "serialized only {top:?}"
    );
    assert_eq!(
        object_literal_keys(mock_receipt),
        top,
        "the e2e mock's apply receipt drifted from the core"
    );
    for nested in ["preservation", "verification"] {
        let opening = format!("{nested}: {{");
        assert_eq!(
            object_literal_keys(after(mock_receipt, &opening, "the mock receipt")),
            keys(&receipt[nested]),
            "the e2e mock's receipt {nested} drifted from the core"
        );
    }
}

/// Each `layout_remap` entry of a real `set_layout` receipt has exactly the
/// fields glassSlides.ts types as `SlidesPlaceholderRemap` and the e2e mock
/// writes; the workspace names kept placeholders from them.
#[test]
fn layout_remap_fields_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    let (_, receipt) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetLayout {
                part: "ppt/slides/slide1.xml".into(),
                layout_part: "ppt/slideLayouts/slideLayout6.xml".into(),
            }],
        })
        .unwrap();
    let receipt = serde_json::to_value(receipt).unwrap();
    let entry = &receipt["layout_remap"][0];
    let core: BTreeSet<String> = entry.as_object().unwrap().keys().cloned().collect();
    assert!(
        core.contains("materialized_geometry"),
        "serialized only {core:?}"
    );
    assert_eq!(
        ts_interface_fields(
            &read("../src/lib/ipc/glassSlides.ts"),
            "SlidesPlaceholderRemap"
        ),
        core,
        "glassSlides.ts SlidesPlaceholderRemap drifted from the core"
    );
    let mock = read("../e2e/support/tauri-mock.ts");
    let handler = after(&mock, "glass_slides_apply: (", "the e2e mock");
    let handler = without_comments(handler.split("glass_docx_open:").next().unwrap());
    let remap = after(&handler, "layout_remap:", "the glass_slides_apply mock");
    assert_eq!(
        object_literal_keys(after(remap, "=> ({", "the mock layout_remap")),
        core,
        "the e2e mock's layout_remap entry drifted from the core"
    );
}

/// The fields of `pub struct {name}` in the slides host commands; serde
/// writes them unrenamed.
fn host_struct_fields(name: &str) -> BTreeSet<String> {
    struct_fields("src/commands/glass_slides.rs", name)
}

/// The fields of `pub struct {name}` in the host source `path`.
fn struct_fields(path: &str, name: &str) -> BTreeSet<String> {
    let source = read(path);
    let body = after(&source, &format!("pub struct {name} {{"), path)
        .split("\n}")
        .next()
        .unwrap()
        .to_owned();
    regex::Regex::new(r"(?m)^    pub (\w+):")
        .unwrap()
        .captures_iter(&body)
        .map(|field| field[1].to_string())
        .collect()
}

/// `glass_slides_open` refuses with the host's `SlidesOpenError`, tagged by
/// `kind` in snake_case. glassSlides.ts types exactly its variants and their
/// fields: the reader shows its earlier-version recovery on `missing`, so a
/// variant renamed in Rust would otherwise turn a gone deck into a generic
/// failure while the mock-backed e2e stays green.
#[test]
fn open_refusal_crosses_typescript() {
    let path = "src/commands/glass_slides.rs";
    let host = without_comments(&read(path));
    assert!(
        host.contains(
            "#[serde(tag = \"kind\", rename_all = \"snake_case\")]\npub enum SlidesOpenError {"
        ),
        "SlidesOpenError lost its kind tag"
    );
    let body = after(&host, "pub enum SlidesOpenError {", path)
        .split("\n}")
        .next()
        .unwrap();
    let variants: BTreeMap<String, BTreeSet<String>> =
        regex::Regex::new(r"(?m)^    ([A-Z]\w*)(?: \{([^}]*)\})?,")
            .unwrap()
            .captures_iter(body)
            .map(|variant| {
                let fields = regex::Regex::new(r"(\w+):")
                    .unwrap()
                    .captures_iter(variant.get(2).map_or("", |fields| fields.as_str()))
                    .map(|field| field[1].to_string())
                    .collect();
                (snake_case(&variant[1]), fields)
            })
            .collect();
    assert_eq!(variants.len(), 2, "parsed only {variants:?}");
    let ts = without_comments(&read("../src/lib/ipc/glassSlides.ts"));
    assert_eq!(
        ts_kind_union(&ts, "SlidesOpenError"),
        variants,
        "glassSlides.ts SlidesOpenError drifted from the host"
    );
}

/// The reader reads `saved_in_place`, `can_undo` and `can_redo` off an
/// apply and `revision` off an undo or redo. Each host response field is
/// typed in glassSlides.ts and returned by the e2e mock's handler, and the
/// save modes agree, so a field renamed in Rust fails here instead of
/// reading as undefined while the mock-backed e2e stays green.
#[test]
fn apply_and_history_responses_cross_typescript_and_mock() {
    let ts = read("../src/lib/ipc/glassSlides.ts");
    let mock = read("../e2e/support/tauri-mock.ts");
    for (name, handler, field) in [
        ("SlidesApplyResponse", "glass_slides_apply: (", "can_undo"),
        ("SlidesHistoryResponse", "glass_slides_undo: (", "revision"),
        ("SlidesHistoryResponse", "glass_slides_redo: (", "can_redo"),
    ] {
        let host = host_struct_fields(name);
        assert!(host.contains(field), "parsed only {host:?} from {name}");
        assert_eq!(
            ts_interface_fields(&ts, name),
            host,
            "glassSlides.ts {name} drifted from the host"
        );
        let body = without_comments(
            after(&mock, handler, "the e2e mock")
                .split("\n  glass_")
                .next()
                .unwrap(),
        );
        assert_eq!(
            object_literal_keys(after(&body, "return {", handler)),
            host,
            "the e2e mock's {handler} response drifted from the host {name}"
        );
    }
    let source = read("src/commands/glass_slides.rs");
    let modes: BTreeSet<String> = regex::Regex::new(r"(?m)^    ([A-Z]\w+),$")
        .unwrap()
        .captures_iter(
            after(
                &source,
                "pub enum SlidesSaveMode {",
                "commands/glass_slides.rs",
            )
            .split('}')
            .next()
            .unwrap(),
        )
        .map(|variant| snake_case(&variant[1]))
        .collect();
    assert_eq!(modes.len(), 2, "parsed only {modes:?}");
    assert_eq!(
        ts_string_union(&ts, "SlidesSaveMode"),
        modes,
        "glassSlides.ts SlidesSaveMode drifted from the host"
    );
}

/// The real-core e2e bridge (e2e/support/slides-core-bridge.ts) restates the
/// host's revision check and undo/redo for the reader. Each refusal it
/// throws in their place is the shipped text of the host, or of the
/// glass-opc history the host steps, so rewording one fails here instead of
/// leaving the proxy on the old words.
#[test]
fn slides_core_bridge_refusals_are_the_hosts() {
    let bridge = read("../e2e/support/slides-core-bridge.ts");
    let host = shipped(&read("src/commands/glass_slides.rs"));
    let history = shipped(&read(
        "../../../packages/glassdocx/crates/glass-opc/src/session.rs",
    ));
    let captures = |pattern: &str| -> Vec<String> {
        regex::Regex::new(pattern)
            .unwrap()
            .captures_iter(&bridge)
            .map(|capture| capture[1].to_owned())
            .collect()
    };
    let prefix = "Presentation changed outside GlassWork; reload before ";
    assert!(
        bridge.contains(&format!("`{prefix}${{action}}`")),
        "the bridge's revision refusal no longer reads {prefix:?}"
    );
    let actions = captures(r"requireRevision\(.*, '([^']+)'\);");
    // A command the bridge does not run refuses in its own words.
    let mut quoted = captures(r"new Error\('([^']+)'\)");
    quoted.retain(|message| !message.starts_with("not bridged: "));
    assert_eq!(
        (actions.len(), quoted.len()),
        (2, 1),
        "parsed only {actions:?} and {quoted:?}"
    );
    for message in actions
        .iter()
        .map(|action| format!("{prefix}{action}"))
        .chain(quoted)
    {
        assert!(
            host.contains(&format!("\"{message}\"")),
            "the bridge throws {message:?}, which commands/glass_slides.rs does not"
        );
    }
    let empty = "No retained revision is available to ";
    assert!(
        bridge.contains(&format!("`{empty}${{direction}}`")),
        "the bridge's empty-history refusal no longer reads {empty:?}"
    );
    for direction in ["undo", "redo"] {
        assert!(
            history.contains(&format!("\"{empty}{direction}\"")),
            "glass-opc's session.rs no longer refuses with {empty:?}{direction}"
        );
    }
}

/// A slide render crosses IPC as the core's `SlideRender`, flattened, plus
/// the host's `face_css`, with its faces left in the core's empty style
/// slot. glassSlides.ts types exactly those keys and fills the same slot,
/// and the e2e mock returns every key, so a render field renamed on either
/// side fails here instead of reading as undefined in the workspace.
#[test]
fn render_response_and_face_slot_cross_typescript_and_mock() {
    let render = SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec())
        .unwrap()
        .render_with(0, SlideFaceEmbedding::Referenced)
        .unwrap();
    assert!(!render.faces.is_empty());
    let core: BTreeSet<String> = serde_json::to_value(&render)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let source = read("src/commands/glass_slides.rs");
    assert!(
        source.contains("    #[serde(flatten)]\n    pub render: SlideRender,"),
        "SlidesRenderResponse no longer flattens the core render"
    );
    let host = host_struct_fields("SlidesRenderResponse");
    assert!(host.contains("face_css"), "parsed only {host:?}");
    let wire: BTreeSet<String> = core
        .iter()
        .cloned()
        .chain(host.into_iter().filter(|field| field != "render"))
        .collect();
    let ts = read("../src/lib/ipc/glassSlides.ts");
    assert_eq!(
        ts_interface_fields(&ts, "SlideRender"),
        core,
        "glassSlides.ts SlideRender drifted from the core"
    );
    // The response adds exactly the host's `face_css` to the core render.
    assert!(
        ts.contains(
            "export interface SlidesRenderResponse extends SlideRender { face_css: Record<string, string> }"
        ),
        "glassSlides.ts SlidesRenderResponse drifted from the host"
    );
    assert_eq!(
        ts_interface_fields(&ts, "SlideRender")
            .into_iter()
            .chain(["face_css".to_string()])
            .collect::<BTreeSet<_>>(),
        wire,
        "glassSlides.ts SlidesRenderResponse drifted from the host"
    );
    assert!(
        ts.contains(&format!(
            "export const SLIDE_FACE_SLOT = '{SLIDE_FACE_SLOT}';"
        )),
        "glassSlides.ts fills a different face slot from the core's {SLIDE_FACE_SLOT}"
    );
    assert_eq!(render.svg.matches(SLIDE_FACE_SLOT).count(), 1);
    let mock = read("../e2e/support/tauri-mock.ts");
    let body = without_comments(
        after(&mock, "glass_slides_render: (", "the e2e mock")
            .split("\n  glass_")
            .next()
            .unwrap(),
    );
    assert_eq!(
        object_literal_keys(after(&body, "return {", "glass_slides_render")),
        wire,
        "the e2e mock's glass_slides_render response drifted from the host"
    );
    assert!(
        body.contains(SLIDE_FACE_SLOT),
        "the mock's SVG has no face slot"
    );
}

/// Review > Layout reads the host's browser-engine layout report: its
/// verdicts, the counts and each compared line. glassSlides.ts types exactly
/// the report's and its line's fields and names exactly the host's
/// verdicts, and the e2e mock returns every key, so a report field renamed
/// in Rust fails here instead of reading as undefined in the Review tab.
#[test]
fn layout_oracle_report_crosses_typescript_and_mock() {
    const ORACLE: &str = "src/glass_slides_oracle.rs";
    let ts = read("../src/lib/ipc/glassSlides.ts");
    let report = struct_fields(ORACLE, "SlidesOracleReport");
    let delta = struct_fields(ORACLE, "SlidesOracleDelta");
    assert!(
        report.contains("chromium_revision") && delta.contains("browser_width"),
        "parsed only {report:?} and {delta:?}"
    );
    for (name, host) in [
        ("SlidesOracleReport", &report),
        ("SlidesOracleDelta", &delta),
    ] {
        assert_eq!(
            &ts_interface_fields(&ts, name),
            host,
            "glassSlides.ts {name} drifted from the host"
        );
    }
    let source = read(ORACLE);
    let statuses: BTreeSet<String> = regex::Regex::new(r"(?m)^    ([A-Z]\w+),$")
        .unwrap()
        .captures_iter(
            after(&source, "pub enum SlidesOracleStatus {", ORACLE)
                .split('}')
                .next()
                .unwrap(),
        )
        .map(|variant| snake_case(&variant[1]))
        .collect();
    assert_eq!(statuses.len(), 3, "parsed only {statuses:?}");
    assert!(statuses.contains("stale"));
    assert_eq!(
        ts_string_union(&ts, "SlidesOracleStatus"),
        statuses,
        "glassSlides.ts SlidesOracleStatus drifted from the host"
    );
    let mock = read("../e2e/support/tauri-mock.ts");
    let body = without_comments(
        after(&mock, "glass_slides_layout_oracle: (", "the e2e mock")
            .split("\n  glass_")
            .next()
            .unwrap(),
    );
    assert_eq!(
        object_literal_keys(after(&body, "return {", "glass_slides_layout_oracle")),
        report,
        "the e2e mock's glass_slides_layout_oracle response drifted from the host"
    );
    assert_eq!(
        object_literal_keys(after(&body, "deltas: [{", "the mock's deltas")),
        delta,
        "the e2e mock's layout check line drifted from the host"
    );
}

/// File > Export PDF reads the host's receipt: the file, its gaps, its
/// overflowing text, the preview's warnings, each slide's layout check and
/// the read-back. glassSlides.ts types exactly the receipt's, a gap's, an
/// overflow's, a warning's and the read-back's fields and names exactly the
/// host's
/// gap kinds, and the e2e mock returns every key, so a field renamed in Rust
/// fails here instead of reading as undefined in the File tab.
#[test]
fn pdf_export_receipt_crosses_typescript_and_mock() {
    const PDF: &str = "src/glass_slides_pdf.rs";
    let ts = read("../src/lib/ipc/glassSlides.ts");
    let receipt = struct_fields(PDF, "SlidesPdfExport");
    let gap = struct_fields(PDF, "SlidesPdfGap");
    let verification = struct_fields(PDF, "SlidesPdfVerification");
    let warning = struct_fields(PDF, "SlidesPdfWarning");
    let overflow = struct_fields(PDF, "SlidesPdfOverflow");
    assert!(
        receipt.contains("layout_checks")
            && gap.contains("opaque_kind")
            && verification.contains("pages_with_text"),
        "parsed only {receipt:?}, {gap:?} and {verification:?}"
    );
    for (name, host) in [
        ("SlidesPdfExport", &receipt),
        ("SlidesPdfGap", &gap),
        ("SlidesPdfVerification", &verification),
        ("SlidesPdfWarning", &warning),
        ("SlidesPdfOverflow", &overflow),
    ] {
        assert_eq!(
            &ts_interface_fields(&ts, name),
            host,
            "glassSlides.ts {name} drifted from the host"
        );
    }
    let source = read(PDF);
    let kinds: BTreeSet<String> = regex::Regex::new(r"(?m)^    ([A-Z]\w+),$")
        .unwrap()
        .captures_iter(
            after(&source, "pub enum SlidesPdfGapKind {", PDF)
                .split('}')
                .next()
                .unwrap(),
        )
        .map(|variant| snake_case(&variant[1]))
        .collect();
    assert_eq!(kinds.len(), 4, "parsed only {kinds:?}");
    assert!(kinds.contains("retained_box"));
    assert_eq!(
        ts_string_union(&ts, "SlidesPdfGapKind"),
        kinds,
        "glassSlides.ts SlidesPdfGapKind drifted from the host"
    );
    let mock = read("../e2e/support/tauri-mock.ts");
    let body = without_comments(
        after(&mock, "glass_slides_export_pdf: (", "the e2e mock")
            .split("\n  glass_")
            .next()
            .unwrap(),
    );
    assert_eq!(
        object_literal_keys(after(&body, "return {", "glass_slides_export_pdf")),
        receipt,
        "the e2e mock's glass_slides_export_pdf receipt drifted from the host"
    );
    assert_eq!(
        object_literal_keys(after(
            &body,
            "preview_warnings: [{",
            "the mock's preview warning"
        )),
        warning,
        "the e2e mock's export preview warning drifted from the host"
    );
    assert_eq!(
        object_literal_keys(after(
            &body,
            "overflowing_text: [{",
            "the mock's overflowing text"
        )),
        overflow,
        "the e2e mock's overflowing text drifted from the host"
    );
    assert_eq!(
        object_literal_keys(after(&body, "verification: {", "the mock's verification")),
        verification,
        "the e2e mock's export read-back drifted from the host"
    );
    assert_eq!(
        object_literal_keys(after(&body, "=> ({", "the mock's layout check")),
        struct_fields("src/glass_slides_oracle.rs", "SlidesOracleReport"),
        "the e2e mock's export layout check drifted from the host"
    );
}

/// Slide bounds restated outside the core (review item L3). The pptx_edit
/// schema and the workspace form read `RESOURCE_LIMITS` / `descriptor.limits`
/// instead of numbers; prose the model or a developer reads must quote the
/// core's current values. The typed edits' bounds (font sizes, edits per
/// transaction) come from the core's generated schema, whose values
/// `pptx_tools.rs` checks; only the `slides` bound is written here.
#[test]
fn restated_slide_bounds_use_the_core_limits() {
    let limits = RESOURCE_LIMITS;
    let tool = read("src/agent/pptx_tools.rs");
    let schema = tool
        .split("fn parameters_schema")
        .nth(1)
        .and_then(|rest| rest.split("\n    fn ").next())
        .expect("pptx_tools.rs defines parameters_schema");
    assert!(
        schema.contains("limits.max_created_slides"),
        "the pptx_edit schema must build max_created_slides from RESOURCE_LIMITS"
    );
    assert!(
        schema.contains("typed_edit_schema()"),
        "the pptx_edit typed edits must be the core's generated schema"
    );
    let service = read("../src/lib/services/glassSlidesService.ts");
    for field in [
        "min_font_size",
        "max_font_size",
        "font_size_decimals",
        "limits.max_search_hits",
    ] {
        assert!(
            service.contains(field),
            "glassSlidesService.ts must read {field}"
        );
    }
    let workspace = read("../src/components/workbench/GlassSlidesWorkspace.tsx");
    assert!(workspace.contains("fontSizeRefusal(descriptor.limits"));
    // The notes editor gates on notes_editable, through notesLockReason.
    assert!(workspace.contains("notesLockReason(slide)"));
    assert!(read("../src/components/workbench/slidesRibbonUtils.ts")
        .contains("{ notes_part, notes_editable }"));
    let range = format!("{}–{}", limits.min_font_size, limits.max_font_size);
    for (file, source) in [
        ("GlassSlidesWorkspace.tsx", &workspace),
        ("glassSlidesService.ts", &service),
    ] {
        for stale in [
            range.clone(),
            format!("max={{{}}}", limits.max_font_size),
            format!("slice(0, {})", limits.max_search_hits),
        ] {
            assert!(
                !source.contains(&stale),
                "{file} restates {stale}; read descriptor.limits"
            );
        }
    }
    let skill = read("skills/pptx.md");
    for quoted in [
        format!(
            "{range} points with at most {} decimal places",
            limits.font_size_decimals
        ),
        format!("1–{} slides", limits.max_created_slides),
    ] {
        assert!(
            skill.contains(&quoted),
            "skills/pptx.md must say {quoted:?}"
        );
    }
    let tools_doc = read("../../../docs/tools.md");
    let quoted = format!("1–{} title/bullet/notes slides", limits.max_created_slides);
    assert!(
        tools_doc.contains(&quoted),
        "docs/tools.md must say {quoted:?}"
    );
}

/// Paragraphs reduced to the run text search reads.
fn search_paragraphs(
    paragraphs: &[glasswork_lib::glass_slides::SlideParagraph],
) -> serde_json::Value {
    paragraphs
        .iter()
        .map(|paragraph| {
            let runs: Vec<_> = paragraph
                .runs
                .iter()
                .map(|run| serde_json::json!({ "text": run.text }))
                .collect();
            serde_json::json!({ "runs": runs })
        })
        .collect()
}

/// report.pptx with each `(old, new)` replacement made in `part`'s XML.
fn report_with(part: &str, replacements: &[(&str, &str)]) -> Vec<u8> {
    use std::io::{Read, Write};
    let source = include_bytes!("../fixtures/slides/report.pptx");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&source[..])).unwrap();
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if name == part {
            let mut xml = String::from_utf8(bytes).unwrap();
            for (old, new) in replacements {
                assert_eq!(xml.matches(old).count(), 1, "{part} holds {old} once");
                xml = xml.replace(old, new);
            }
            bytes = xml.into_bytes();
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// The workspace searches its open descriptor (`searchSlides` in
/// glassSlidesService.ts) instead of asking the host on every keystroke, so
/// it must find what the core's `search` finds. `fixtures/slides/search_golden.json`
/// holds report.pptx, reduced to the fields search reads, and the core's
/// hits for each query; glassSlidesService.test.ts runs `searchSlides` over
/// the same file and expects the same hits. The deck is edited so every
/// rule crosses the boundary: slide 1's body reaches the excerpt cap with
/// characters outside the BMP; slide 2's table merges its header row, so
/// the hidden cell's "Revenue" must not be found, and links its "120" cell,
/// which search reports as not editable; and slide 2 gains a group, whose
/// members' text search reads as the group's read-only `retained_text`.
/// `SlidesSearchSource` names the same sources on both sides, and
/// glassSlides.ts types a hit and its cell with the core's fields.
#[test]
fn search_golden_is_what_the_core_search_finds() {
    let report = SlidesDocument::open(report_with(
        "ppt/slides/slide2.xml",
        &[
            (
                "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Metric</a:t>",
                "<a:tc gridSpan=\"2\"><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Metric</a:t>",
            ),
            (
                "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Value</a:t>",
                "<a:tc hMerge=\"1\"><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Revenue hidden by the merge</a:t>",
            ),
            (
                "<a:r><a:t>120</a:t>",
                "<a:r><a:rPr><a:hlinkClick r:id=\"rId2\"/></a:rPr><a:t>120</a:t>",
            ),
            (
                "</p:spTree>",
                "<p:grpSp><p:nvGrpSpPr><p:cNvPr id=\"5\" name=\"Group 4\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"5486400\" y=\"1097280\"/><a:ext cx=\"2743200\" cy=\"457200\"/><a:chOff x=\"5486400\" y=\"1097280\"/><a:chExt cx=\"2743200\" cy=\"457200\"/></a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id=\"6\" name=\"TextBox 5\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"5486400\" y=\"1097280\"/><a:ext cx=\"2743200\" cy=\"457200\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Revenue bridge</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp></p:spTree>",
            ),
        ],
    ))
    .unwrap();
    let body = report.descriptor().slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Revenue increased"))
        .unwrap()
        .anchor
        .clone();
    let excerpt = RESOURCE_LIMITS.max_search_excerpt_chars;
    let (document, _) = report
        .apply(&SlidesTransaction {
            base_revision: report.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: body,
                text: format!(
                    "Revenue increased 12%\n{} \u{dc}BER revenue\nCash generation improved",
                    "\u{1d4b3}".repeat(excerpt + 1)
                ),
            }],
        })
        .unwrap();
    let slides: Vec<_> = document
        .descriptor()
        .slides
        .iter()
        .map(|slide| {
            let shapes: Vec<_> = slide
                .shapes
                .iter()
                .map(|shape| {
                    let table = shape.table.as_ref().map(|table| {
                        let rows: Vec<_> = table
                            .rows
                            .iter()
                            .map(|row| {
                                let cells: Vec<_> = row
                                    .cells
                                    .iter()
                                    .map(|cell| {
                                        serde_json::json!({
                                            "merged": cell.merged,
                                            "editable_text": cell.editable_text,
                                            "paragraphs": search_paragraphs(&cell.paragraphs),
                                        })
                                    })
                                    .collect();
                                serde_json::json!({ "cells": cells })
                            })
                            .collect();
                        serde_json::json!({ "rows": rows })
                    });
                    serde_json::json!({
                        "anchor": shape.anchor,
                        "editable_text": shape.editable_text,
                        "retained_text": shape.retained_text,
                        "paragraphs": search_paragraphs(&shape.paragraphs),
                        "table": table,
                    })
                })
                .collect();
            serde_json::json!({ "shapes": shapes })
        })
        .collect();
    let cases: Vec<_> = [
        "Revenue",
        "  LINK ",
        "\u{1d4b3}",
        "\u{fc}ber",
        "metric\nvalue",
        "",
        "no such text",
        "120",
    ]
    .iter()
    .map(|query| serde_json::json!({ "query": query, "hits": document.search(query, usize::MAX) }))
    .collect();
    let actual = serde_json::json!({
        "limits": {
            "max_search_hits": RESOURCE_LIMITS.max_search_hits,
            "max_search_excerpt_chars": excerpt,
        },
        "slides": slides,
        "cases": cases,
    });
    // Each kind of hit the golden must exercise: an editable table cell
    // named by its row and column, a linked cell and a linked text box
    // neither edit can rewrite, a group's retained text, an excerpt at the
    // cap, and no hit on the merged cell's hidden text.
    let hits: Vec<&serde_json::Value> = actual["cases"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|case| case["hits"].as_array().unwrap())
        .collect();
    assert!(hits.iter().any(|hit| hit["source"] == "table_cell"
        && hit["editable"] == true
        && hit["cell"] == serde_json::json!({"row": 1, "column": 0})));
    assert!(hits.iter().any(|hit| hit["source"] == "table_cell"
        && hit["editable"] == false
        && hit["cell"] == serde_json::json!({"row": 1, "column": 1})));
    assert!(hits
        .iter()
        .any(|hit| hit["source"] == "shape_text" && hit["editable"] == false));
    assert!(hits.iter().any(|hit| hit["source"] == "retained_text"
        && hit["editable"] == false
        && hit["text"] == "Revenue bridge"));
    let table = actual["slides"][1]["shapes"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|shape| shape["table"].as_object())
        .unwrap();
    assert_eq!(table["rows"][0]["cells"][1]["merged"], true);
    assert!(!hits.iter().any(|hit| hit["text"]
        .as_str()
        .unwrap()
        .contains("hidden by the merge")));
    let ts = read("../src/lib/ipc/glassSlides.ts");
    assert_eq!(
        ts_string_union(&ts, "SlidesSearchSource"),
        core_enum_variants("SlidesSearchSource"),
        "glassSlides.ts SlidesSearchSource drifted from the core"
    );
    // A table cell hit carries every field, its `cell` included.
    let cell_hit = hits
        .iter()
        .find(|hit| hit["source"] == "table_cell")
        .unwrap();
    for (interface, core) in [
        ("SlidesSearchHit", *cell_hit),
        ("SlidesTableCellRef", &cell_hit["cell"]),
    ] {
        let core: BTreeSet<String> = core.as_object().unwrap().keys().cloned().collect();
        assert!(core.len() >= 2, "parsed only {core:?} for {interface}");
        assert_eq!(
            ts_interface_fields(&ts, interface),
            core,
            "glassSlides.ts {interface} drifted from the core"
        );
    }
    assert!(hits
        .iter()
        .any(|hit| hit["text"].as_str().unwrap().chars().count() == excerpt));
    let golden: serde_json::Value = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides/search_golden.json"),
    )
    .ok()
    .and_then(|golden| serde_json::from_str(&golden).ok())
    .unwrap_or_default();
    assert!(
        actual == golden,
        "fixtures/slides/search_golden.json no longer matches the core's search. Replace it \
         with the JSON between the markers, then run glassSlidesService.test.ts, which \
         runs the workspace search over it:\nSEARCH_GOLDEN_BEGIN\n{}\nSEARCH_GOLDEN_END",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

/// `glass_slides_resolve_anchor`'s response fields, as the core serializes
/// them, typed in glassSlides.ts and returned by the e2e mock; and the core's
/// refusal for an anchor on no slide, quoted by the mock so the citation
/// specs assert what the host really says.
#[test]
fn resolve_anchor_response_and_refusal_cross_typescript_and_mock() {
    let document =
        SlidesDocument::open(include_bytes!("../fixtures/slides/report.pptx").to_vec()).unwrap();
    // The citation UI reads `slide_index` and `anchor.shape_id`; a field
    // renamed in Rust would read as undefined while the mock-backed e2e
    // stays green.
    let table = document.descriptor().slides[1]
        .shapes
        .iter()
        .find(|shape| shape.name == "Table 2")
        .expect("report.pptx slide 2 has a table");
    let resolved = serde_json::to_value(document.resolve_anchor(&table.anchor).unwrap()).unwrap();
    let keys = |value: &serde_json::Value| -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    };
    let ts = read("../src/lib/ipc/glassSlides.ts");
    assert_eq!(
        ts_interface_fields(&ts, "SlidesResolvedAnchor"),
        keys(&resolved),
        "glassSlides.ts SlidesResolvedAnchor drifted from the core"
    );
    assert_eq!(
        ts_interface_fields(&ts, "SlidesAnchor"),
        keys(&resolved["anchor"]),
        "glassSlides.ts SlidesAnchor drifted from the core"
    );
    let message = document
        .resolve_anchor(&SlidesAnchor {
            part: "ppt/slides/slide2.xml".into(),
            shape_id: "99".into(),
        })
        .unwrap_err()
        .message;
    let mock = read("../e2e/support/tauri-mock.ts");
    let handler = after(&mock, "glass_slides_resolve_anchor:", "the e2e mock")
        .split("glass_slides_apply:")
        .next()
        .unwrap();
    assert!(
        handler.contains(&format!("'{message}'")),
        "the e2e mock's glass_slides_resolve_anchor must throw {message:?}"
    );
    assert_eq!(
        object_literal_keys(after(handler, "return {", "the mock's resolve handler")),
        keys(&resolved),
        "the e2e mock's glass_slides_resolve_anchor response drifted from the core"
    );
}

#[test]
fn desktop_glass_slides_module_is_a_reexport_adapter_only() {
    let adapter = read("src/glass_slides/mod.rs");
    assert!(
        !adapter.contains("mod "),
        "the desktop adapter must not own engine submodules"
    );
    assert!(
        !adapter.contains("fn "),
        "the desktop adapter must not own engine functions"
    );
    assert!(
        adapter.contains("pub use glassslides_core"),
        "the desktop adapter must re-export the extracted core"
    );
    for forbidden in ["std::fs", "tauri::", "crate::agent", "crate::glass_docx"] {
        assert!(!adapter.contains(forbidden), "adapter contains {forbidden}");
    }
}

#[test]
fn slides_core_has_no_host_or_peer_engine_dependency() {
    // The extracted core carries its own boundary lock
    // (`glassslides-core/tests/boundary.rs`): no Tauri, filesystem, network,
    // processes, or environment in shipped code, and a closed dependency set
    // around the shared `glass-opc` path dependency. This lock keeps the
    // desktop side honest about which crate owns the engine.
    assert!(read(&format!("{CORE}/tests/boundary.rs")).contains("no_host_imports_in_core_sources"));
}

#[test]
fn host_fixture_copies_match_the_package_fixtures_byte_for_byte() {
    // The agent/host tests read the desktop copy; the core reads the package
    // copy. They must be the same bytes, regenerated together. The core ships
    // the creation template as a product asset, not a fixture; the host keeps
    // a copy so its round-trip goldens cover the template the product uses.
    // The generator and the README that says how to regenerate both copies
    // travel with them. The decks come from the package directory's listing,
    // so a deck added to one copy only fails here.
    let decks = |dir: &str| {
        let mut names: Vec<String> =
            std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(dir))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| {
                    name.rsplit_once('.')
                        .is_some_and(|(_, extension)| ["pptx", "pptm", "potx"].contains(&extension))
                })
                .collect();
        names.sort();
        names
    };
    let package_decks = decks(&format!("{CORE}/fixtures/slides"));
    assert!(package_decks.len() > 2, "{package_decks:?}");
    let mut expected = package_decks.clone();
    expected.push("template.pptx".into());
    expected.sort();
    assert_eq!(
        decks("fixtures/slides"),
        expected,
        "the host and package corpora list different decks"
    );
    let files = package_decks
        .iter()
        .map(|name| (name.clone(), format!("fixtures/slides/{name}")))
        .chain([
            ("template.pptx".into(), "assets/template.pptx".into()),
            ("generate.py".into(), "fixtures/slides/generate.py".into()),
            ("README.md".into(), "fixtures/slides/README.md".into()),
        ]);
    for (name, package) in files {
        let host = read_bytes(&format!("fixtures/slides/{name}"));
        let package = read_bytes(&format!("{CORE}/{package}"));
        assert!(
            host == package,
            "fixture {name} differs between the desktop and package copies"
        );
    }
}

#[test]
fn slides_tool_trace_copies_match_the_agent_fixtures_byte_for_byte() {
    // GlassWork's host adapter replays the host copy; glassslides-agent, the
    // CLI and its MCP server replay the agent crate's. A trace edited in one
    // copy, or by hand instead of by the recorder its README names, fails
    // here or in a replay.
    let names = |dir: &str| {
        let mut names: Vec<String> =
            std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(dir))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
        names.sort();
        names
    };
    let host = "fixtures/slides_tool_traces";
    let package =
        "../../../packages/glassslides/crates/glassslides-agent/tests/fixtures/slides_tool_traces";
    let files = names(host);
    assert_eq!(
        files,
        names(package),
        "the trace copies list different files"
    );
    assert!(files.contains(&"README.md".to_string()));
    assert_eq!(
        files.iter().filter(|name| name.ends_with(".json")).count(),
        9
    );
    for name in &files {
        assert_eq!(
            read_bytes(&format!("{host}/{name}")),
            read_bytes(&format!("{package}/{name}")),
            "trace {name} differs between the GlassWork and agent copies; regenerate both with record_tool_traces"
        );
    }
}

#[test]
fn both_workspaces_lock_the_same_deflate_code() {
    // A saved deck's bytes, and so its revision, come from flate2's zlib-rs
    // backend (glassslides-core/Cargo.toml). The trace replays prove the two
    // workspaces agree only on the traces' inputs; locking the same crate
    // versions makes it hold for every deck.
    let locked = |lock: &str| -> BTreeSet<String> {
        read(lock)
            .split("[[package]]")
            .filter(|block| {
                ["flate2", "zlib-rs"]
                    .iter()
                    .any(|name| block.contains(&format!("\nname = \"{name}\"\n")))
            })
            .map(|block| {
                block
                    .lines()
                    .filter(|line| {
                        ["name = ", "version = ", "checksum = "]
                            .iter()
                            .any(|key| line.starts_with(key))
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    };
    let desktop = locked("Cargo.lock");
    assert_eq!(desktop.len(), 2, "one flate2 and one zlib-rs: {desktop:?}");
    assert_eq!(
        desktop,
        locked("../../../packages/glassslides/Cargo.lock"),
        "bump flate2 and zlib-rs in both lockfiles together"
    );
}

/// `body`, the text between a documented object's braces, split at its
/// top-level commas.
fn top_level_entries(body: &str) -> Vec<String> {
    let (mut entries, mut depth, mut current) = (Vec::new(), 0, String::new());
    for character in body.chars() {
        match character {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                entries.push(std::mem::take(&mut current).trim().to_string());
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    entries.push(current.trim().to_string());
    entries
}

/// The object schemas `schema` may match: `$ref`s resolved, `oneOf`,
/// `anyOf` and `allOf` branches flattened.
fn schema_branches<'a>(
    schema: &'a serde_json::Value,
    definitions: &'a serde_json::Value,
) -> Vec<&'a serde_json::Value> {
    if let Some(reference) = schema["$ref"].as_str() {
        let name = reference.trim_start_matches("#/definitions/");
        return schema_branches(&definitions[name], definitions);
    }
    let nested: Vec<&serde_json::Value> = ["oneOf", "anyOf", "allOf"]
        .iter()
        .filter_map(|key| schema[*key].as_array())
        .flatten()
        .collect();
    if nested.is_empty() {
        return vec![schema];
    }
    nested
        .into_iter()
        .flat_map(|branch| schema_branches(branch, definitions))
        .collect()
}

/// Each `name` or `name: value` the skill documents inside `body` must be a
/// property `schema` accepts. A value is checked by its form: `{...}` the
/// same way one level down, `[{...}]` against the property's `items`,
/// `true`/`false` against a boolean, `a|b` against its enum, and a quoted
/// `"a"` against its enum when it has one (a free string has none).
fn check_documented_fields(
    body: &str,
    schema: &serde_json::Value,
    definitions: &serde_json::Value,
    path: &str,
) {
    let branches = schema_branches(schema, definitions);
    for entry in top_level_entries(body) {
        let (name, value) = match entry.split_once(':') {
            Some((name, value)) => (name.trim(), Some(value.trim())),
            None => (entry.as_str(), None),
        };
        let properties: Vec<serde_json::Value> = branches
            .iter()
            .filter_map(|branch| branch["properties"].get(name).cloned())
            .collect();
        assert!(
            !properties.is_empty(),
            "skills/pptx.md documents `{path}.{name}`, which the schema does not accept"
        );
        let property = serde_json::json!({ "anyOf": properties });
        let property_branches = schema_branches(&property, definitions);
        let accepted: BTreeSet<&str> = property_branches
            .iter()
            .filter_map(|branch| branch["enum"].as_array())
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let field = format!("{path}.{name}");
        match value {
            Some(value) if value.starts_with('{') => {
                check_documented_fields(&value[1..value.len() - 1], &property, definitions, &field)
            }
            Some(value) if value.starts_with("[{") && value.ends_with("}]") => {
                let items: Vec<serde_json::Value> = property_branches
                    .iter()
                    .filter_map(|branch| branch.get("items").cloned())
                    .collect();
                assert!(
                    !items.is_empty(),
                    "skills/pptx.md documents `{field}` as a list of objects; the schema's is not a list"
                );
                check_documented_fields(
                    &value[2..value.len() - 2],
                    &serde_json::json!({ "anyOf": items }),
                    definitions,
                    &format!("{field}[]"),
                );
            }
            Some("true" | "false") => assert!(
                property_branches.iter().any(|branch| {
                    branch["type"] == "boolean"
                        || branch["type"]
                            .as_array()
                            .is_some_and(|types| types.contains(&"boolean".into()))
                }),
                "skills/pptx.md documents `{field}` as a boolean; the schema's is not"
            ),
            Some(value) if value.len() > 1 && value.starts_with('"') && value.ends_with('"') => {
                let documented = &value[1..value.len() - 1];
                assert!(
                    accepted.is_empty() || accepted.contains(documented),
                    "skills/pptx.md documents `{field}` value {value}; the schema accepts {accepted:?}"
                );
            }
            // `a|b|c`: enumerated values, snake_case words.
            Some(value)
                if value.split('|').all(|word| {
                    !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                }) =>
            {
                for documented in value.split('|') {
                    assert!(
                        accepted.contains(documented),
                        "skills/pptx.md documents `{field}` value {documented}; the schema accepts {accepted:?}"
                    );
                }
            }
            _ => {}
        }
    }
}

/// The profiles whose runs can apply slide edits: the ones the pptx skill
/// teaches.
fn slide_editing_profiles() -> Vec<AgentRunProfile> {
    let profiles: Vec<AgentRunProfile> = [
        AgentRunProfile::Workroom,
        AgentRunProfile::GroundedResearch,
        AgentRunProfile::Workbench,
        AgentRunProfile::Chat,
        AgentRunProfile::Code,
    ]
    .into_iter()
    .filter(|profile| {
        tool_registry::manifest(*profile, PermissionMode::Default)
            .iter()
            .any(|spec| spec.name == "apply_pptx_edits")
    })
    .collect();
    assert!(!profiles.is_empty(), "no profile can apply slide edits");
    profiles
}

/// Every typed edit the pptx skill documents as `` `tag {fields}` `` is an
/// operation the canonical apply_pptx_edits schema accepts, with each field
/// it names and each value it lists for an enumerated field, nested objects
/// and lists of objects included; together they are every operation an
/// agent may send. A span opening with a canonical tool's name is a call,
/// checked against that tool's own schema, and the skill shows a call to
/// each of the five. A span opening with `inspect` is the verify call,
/// checked against the inspect schema of every profile that edits slides.
#[test]
fn every_operation_the_pptx_skill_documents_is_accepted_by_apply_pptx_edits() {
    let catalog = glassslides_agent::tool_catalog();
    let input_schema = |name: &str| {
        catalog
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap()["inputSchema"]
            .clone()
    };
    let schema = input_schema("apply_pptx_edits");
    let definitions = &schema["definitions"];
    let operations = schema_branches(&definitions["SlidesToolOperation"], definitions);
    let skill = regex::Regex::new(r"\s*\|\s*")
        .unwrap()
        .replace_all(
            &regex::Regex::new(r"\s+")
                .unwrap()
                .replace_all(&read("skills/pptx.md"), " "),
            "|",
        )
        .into_owned();
    let mut documented = BTreeSet::new();
    let mut called = BTreeSet::new();
    for span in regex::Regex::new(r"`([a-z_]+) \{([^`]*)\}`")
        .unwrap()
        .captures_iter(&skill)
    {
        let tag = &span[1];
        if glassslides_agent::TOOL_NAMES.contains(&tag) {
            let tool = input_schema(tag);
            check_documented_fields(&span[2], &tool, &tool["definitions"], tag);
            called.insert(tag.to_string());
            continue;
        }
        if tag == "inspect" {
            for profile in slide_editing_profiles() {
                let tool = inspect_parameters_schema(InspectMask::for_profile(profile));
                check_documented_fields(&span[2], &tool, &tool["definitions"], tag);
            }
            called.insert(tag.to_string());
            continue;
        }
        let operation = operations
            .iter()
            .find(|branch| branch["properties"]["op"]["enum"][0] == tag)
            .unwrap_or_else(|| {
                panic!("skills/pptx.md documents `{tag}`, which apply_pptx_edits does not accept")
            });
        check_documented_fields(&span[2], operation, definitions, tag);
        documented.insert(tag.to_string());
    }
    assert_eq!(
        called,
        glassslides_agent::TOOL_NAMES
            .iter()
            .chain(&["inspect"])
            .map(|name| name.to_string())
            .collect::<BTreeSet<_>>(),
        "the skill shows a call to a different set of tools than the five slides tools and inspect's verify"
    );
    // The operations apply_pptx_edits takes, core and asset alike, less
    // those only a host builds.
    let offered: BTreeSet<String> = operations
        .iter()
        .map(|branch| {
            branch["properties"]["op"]["enum"][0]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .filter(|tag| !HOST_ONLY_OPERATIONS.contains(&tag.as_str()))
        .collect();
    assert_eq!(
        documented, offered,
        "the skill documents a different operation set"
    );
}

/// The `.rs` files under `dir`, recursively.
fn rust_sources(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(rust_sources(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}

/// Every backticked word in the pptx skill that names an agent tool, one
/// the registry lists or one `src/agent` ships (`fn name` returning a
/// literal), is a tool every profile that edits slides is granted. An
/// internal name such as `artifact_verify`, which only the `inspect` facade
/// reaches, fails here, as does the test-only `pptx_edit`.
#[test]
fn every_tool_the_pptx_skill_names_is_granted_where_it_edits_slides() {
    let implemented =
        regex::Regex::new(r#"fn name\(&self\) -> &str \{\s*"([a-z_]+)"\s*\}"#).unwrap();
    let mut tools: BTreeSet<String> = tool_registry::all_tools()
        .iter()
        .map(|spec| spec.name.to_string())
        .collect();
    let shipped_names: BTreeSet<String> =
        rust_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent"))
            .iter()
            .flat_map(|file| {
                let source = shipped(&std::fs::read_to_string(file).unwrap());
                implemented
                    .captures_iter(&source)
                    .map(|name| name[1].to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
    for name in ["artifact_verify", "document_read"] {
        assert!(
            shipped_names.contains(name),
            "the tool-name scan no longer finds `{name}`: {shipped_names:?}"
        );
    }
    tools.extend(shipped_names);
    let skill = read("skills/pptx.md");
    let named: BTreeSet<&str> = regex::Regex::new(r"`([^`]*)`")
        .unwrap()
        .captures_iter(&skill)
        .flat_map(|span| {
            regex::Regex::new(r"[A-Za-z_][A-Za-z0-9_]*")
                .unwrap()
                .find_iter(span.get(1).unwrap().as_str())
                .map(|word| word.as_str())
                .collect::<Vec<_>>()
        })
        .filter(|word| tools.contains(*word))
        .collect();
    assert!(named.contains("apply_pptx_edits"), "{named:?}");
    for profile in slide_editing_profiles() {
        let granted: BTreeSet<&str> = tool_registry::manifest(profile, PermissionMode::Default)
            .iter()
            .map(|spec| spec.name)
            .collect();
        for name in &named {
            assert!(
                granted.contains(name),
                "skills/pptx.md names `{name}`, a tool {profile:?} runs cannot call"
            );
        }
    }
}

const SLIDES_WORKSPACE: &str = "../../../packages/glassslides";
const SLIDES_WORKFLOW: &str = "../../../.github/workflows/glassslides-sdk.yml";

/// Each `packages/glassslides/docs/*.md` file name with its text.
fn slides_docs() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(SLIDES_WORKSPACE)
        .join("docs");
    let mut docs: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).unwrap())
        })
        .collect();
    docs.sort();
    docs
}

#[test]
fn slides_docs_cite_evidence_and_browser_tests_that_exist() {
    // The core's tests/docs_claims.rs locks `test:` citations to core tests.
    // The rest is locked here: every `evidence/` file a doc names exists
    // under docs/evidence/, and every `e2e:<title>` names a slides browser
    // test.
    let e2e_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../e2e");
    let title = regex::Regex::new(r"(?m)^test\('((?:[^'\\]|\\.)*)'").unwrap();
    let mut titles = BTreeSet::new();
    for entry in std::fs::read_dir(e2e_dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("glass-slides") && name.ends_with(".spec.ts") {
            let spec = std::fs::read_to_string(&path).unwrap();
            for found in title.captures_iter(&spec) {
                titles.insert(found[1].replace("\\'", "'"));
            }
        }
    }
    // Docs cite a run record relative to docs/ (`evidence/<file>`,
    // `./evidence/<file>`) or from the workspace (`docs/evidence/<file>`).
    let evidence =
        regex::Regex::new(r"(?:^|[^\w.-])(?:docs/|\./)?evidence/([A-Za-z0-9._-]+\.(?:md|json))")
            .unwrap();
    for (cited, file) in [
        ("[S25](evidence/a.md)", "a.md"),
        ("`docs/evidence/missing.json`", "missing.json"),
        ("[here](./evidence/missing2.md)", "missing2.md"),
    ] {
        assert_eq!(
            evidence.captures(cited).map(|found| found[1].to_string()),
            Some(file.to_string()),
            "{cited}"
        );
    }
    let (mut evidence_cited, mut e2e_cited) = (0, 0);
    for (name, text) in slides_docs() {
        for found in evidence.captures_iter(&text) {
            let path = format!("{SLIDES_WORKSPACE}/docs/evidence/{}", &found[1]);
            assert!(
                Path::new(env!("CARGO_MANIFEST_DIR")).join(&path).is_file(),
                "{name} cites {path}, which does not exist"
            );
            evidence_cited += 1;
        }
        for span in text.split('`').skip(1).step_by(2) {
            if let Some(cited) = span.strip_prefix("e2e:") {
                assert!(
                    titles.contains(cited),
                    "{name} cites e2e:{cited}, which is not a GlassSlides browser test"
                );
                e2e_cited += 1;
            }
        }
    }
    assert!(
        titles.len() >= 20,
        "found only {} browser test titles",
        titles.len()
    );
    assert!(
        evidence_cited >= 5,
        "found only {evidence_cited} evidence citations"
    );
    assert!(e2e_cited >= 5, "found only {e2e_cited} e2e citations");
}

#[test]
fn slides_performance_doc_quotes_only_recorded_numbers() {
    // performance.md restates measured numbers; each must appear somewhere
    // in the evidence files it links or in tests/perf.rs. The check ignores
    // context: it fails a number no source states (245 ms edited to 246 ms),
    // but not one attributed to the wrong measurement or matching an
    // unrelated figure (1.0 ms edited to 1.1 ms passes while a source states
    // 1.1).
    let doc = read(&format!("{SLIDES_WORKSPACE}/docs/performance.md"));
    let link = regex::Regex::new(r"\]\(([^)]+)\)").unwrap();
    let mut sources = vec![read(&format!("{CORE}/tests/perf.rs"))];
    for found in link.captures_iter(&doc) {
        if found[1].starts_with("evidence/") {
            sources.push(read(&format!("{SLIDES_WORKSPACE}/docs/{}", &found[1])));
        }
    }
    assert!(sources.len() >= 3, "performance.md links no evidence");
    // Whole numbers only: 180 is not stated by a source that says 1,180.06.
    let number = regex::Regex::new(r"\d+(?:,\d{3})*(?:\.\d+)?").unwrap();
    let stated: BTreeSet<&str> = sources
        .iter()
        .flat_map(|source| number.find_iter(source).map(|found| found.as_str()))
        .collect();
    // Link targets and code spans name files and tests, not measurements.
    let prose = link.replace_all(&doc, "]");
    let prose = regex::Regex::new(r"`[^`]*`")
        .unwrap()
        .replace_all(&prose, "");
    let mut quoted = 0;
    for found in number.find_iter(&prose) {
        assert!(
            stated.contains(found.as_str()),
            "performance.md quotes {}, which no linked evidence file or perf.rs guard states",
            found.as_str()
        );
        quoted += 1;
    }
    assert!(
        quoted >= 30,
        "found only {quoted} numbers in performance.md"
    );
}

#[test]
fn slides_workspace_and_core_ship_the_same_license_and_notice() {
    // cargo packages only the crate directory, so the core carries its own
    // copies; the workspace root carries them for a standalone repository.
    for name in ["LICENSE", "NOTICE"] {
        assert_eq!(
            read_bytes(&format!("{SLIDES_WORKSPACE}/{name}")),
            read_bytes(&format!("{CORE}/{name}")),
            "{name} differs between packages/glassslides and glassslides-core"
        );
    }
}

/// A workflow's `run:` commands and OS matrix, in order.
fn workflow_commands(yaml: &str) -> Vec<&str> {
    yaml.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("- run: ") || line.starts_with("os: "))
        .collect()
}

#[test]
fn slides_ci_mirror_runs_the_monorepo_job_commands() {
    let job = read(SLIDES_WORKFLOW);
    let mirror = read(&format!("{SLIDES_WORKSPACE}/.github/workflows/ci.yml"));
    let commands = workflow_commands(&job);
    assert!(
        commands.iter().any(|line| line.contains("cargo test")),
        "the slides job must run the core tests: {commands:?}"
    );
    assert_eq!(
        commands,
        workflow_commands(&mirror),
        "the standalone mirror drifted from glassslides-sdk.yml"
    );
}

#[test]
fn slides_ci_runs_every_release_check_script_and_the_consumer() {
    // An executable script (one with a shebang) under packages/glassslides/
    // scripts is a release check; a module it imports has none. Hand-run
    // tools never run in CI: the native PowerPoint tools pack and run the
    // bundle on a Mac with PowerPoint (docs/native-powerpoint.md), and
    // interop-check.py needs LibreOffice and pdfium, which CI runners lack
    // (its tests, with stand-ins for both, are a release check). Each release
    // check must be a step, as must the independent consumer and its lints
    // (it is its own workspace, so the workspace lints miss it), or dropping
    // one from the job passes silently.
    const HAND_RUN_TOOLS: [&str; 3] = [
        "interop-check.py",
        "macos-powerpoint.sh",
        "native-powerpoint-bundle.py",
    ];
    let job = read(SLIDES_WORKFLOW);
    let commands = workflow_commands(&job);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(SLIDES_WORKSPACE);
    let mut required: Vec<String> = [
        "cargo fmt --check --manifest-path examples/consumer/Cargo.toml",
        "cargo clippy --locked --manifest-path examples/consumer/Cargo.toml -- -D warnings",
        "cargo run --locked --manifest-path examples/consumer/Cargo.toml",
    ]
    .iter()
    .map(|command| format!("- run: {command}"))
    .collect();
    for entry in std::fs::read_dir(dir.join("scripts")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !HAND_RUN_TOOLS.contains(&name.as_str())
            && std::fs::read_to_string(&path).is_ok_and(|text| text.starts_with("#!"))
        {
            required.push(format!("- run: python scripts/{name}"));
        }
    }
    for tool in HAND_RUN_TOOLS {
        assert!(
            dir.join("scripts").join(tool).is_file(),
            "scripts/{tool} is gone; drop it from HAND_RUN_TOOLS"
        );
    }
    assert!(
        required.len() >= 4,
        "found only {} release checks",
        required.len()
    );
    for command in &required {
        assert!(
            commands.contains(&command.as_str()),
            "glassslides-sdk.yml does not run `{command}`"
        );
    }
}

/// The quoted names in a Python script's one-line `ALLOWED = {...}` set.
fn allowed_licenses(path: &str) -> BTreeSet<String> {
    let script = read(path);
    let line = script
        .lines()
        .find(|line| line.starts_with("ALLOWED = {"))
        .unwrap_or_else(|| panic!("{path} has no one-line `ALLOWED = {{...}}`"));
    regex::Regex::new(r#""([^"]+)""#)
        .unwrap()
        .captures_iter(line)
        .map(|name| name[1].to_string())
        .collect()
}

#[test]
fn slides_dependency_audit_keeps_the_glassdocx_license_allowlist() {
    // The slides audit carries its own copy so a standalone repository can
    // run it; the copy must not drift from GlassDocx's reviewed list.
    let slides = allowed_licenses(&format!("{SLIDES_WORKSPACE}/scripts/dependency-audit.py"));
    assert!(
        slides.len() >= 5,
        "found only {} allowed licenses",
        slides.len()
    );
    assert_eq!(
        slides,
        allowed_licenses("../../../packages/glassdocx/scripts/dependency-audit.py"),
        "the slides and GlassDocx dependency audits allow different licenses"
    );
}

#[test]
fn slides_ci_triggers_on_every_direct_path_dependency_of_the_core() {
    // Derived from the core manifest: a path dependency outside the slides
    // workspace (glass-opc today), and the workspace manifest it inherits
    // dependency versions from, must trigger the job on PRs and pushes, or an
    // edit there could break the core with no slides CI run.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let slides = repo.join("packages/glassslides");
    let relative = |path: &Path| {
        let parts: Vec<_> = path
            .strip_prefix(&repo)
            .unwrap()
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        parts.join("/")
    };
    let mut required = vec![
        "packages/glassslides/**".to_string(),
        ".github/workflows/glassslides-sdk.yml".to_string(),
    ];
    let manifest = read(&format!("{CORE}/Cargo.toml"));
    let path_dependency = regex::Regex::new(r#"path = "([^"]+)""#).unwrap();
    for dependency in path_dependency.captures_iter(&manifest) {
        let dir = slides
            .join("crates/glassslides-core")
            .join(&dependency[1])
            .canonicalize()
            .unwrap();
        if dir.starts_with(&slides) {
            continue;
        }
        required.push(format!("{}/**", relative(&dir)));
        let workspace = dir
            .ancestors()
            .skip(1)
            .take_while(|ancestor| ancestor.starts_with(&repo))
            .find(|ancestor| {
                std::fs::read_to_string(ancestor.join("Cargo.toml"))
                    .is_ok_and(|toml| toml.contains("[workspace]"))
            })
            .expect("a path dependency inherits from a workspace in this repository");
        required.push(format!("{}/Cargo.toml", relative(workspace)));
    }
    assert!(
        required.len() > 2,
        "the core path-depends on glass-opc, but no path dependency was found"
    );
    let workflow = read(SLIDES_WORKFLOW);
    let triggers = workflow.split("\njobs:").next().unwrap();
    let (pull_request, push) = triggers
        .split_once("\n  push:")
        .expect("the slides job runs on pushes");
    assert!(
        pull_request.contains("\n  pull_request:"),
        "the slides job runs on PRs"
    );
    for path in &required {
        for (event, block) in [("pull_request", pull_request), ("push", push)] {
            assert!(
                block.contains(&format!("- '{path}'")),
                "glassslides-sdk.yml {event} paths omit '{path}'"
            );
        }
    }
}

#[test]
fn nonpowerpoint_interop_evidence_covers_every_bundle_file() {
    // scripts/interop-check.py needs LibreOffice and pdfium, so its evidence
    // is committed (docs/evidence/) rather than recomputed here. A bundle file added without a
    // rerun, a check dropped from a row, or a row left `unverified` fails.
    // It compares names, not hashes: the engine rewrites bundle bytes often,
    // and the evidence states which run it records. The receipt rows need
    // neither LibreOffice nor pdfium, so scripts/test_interop_check.py
    // rechecks them against the committed bundle in CI.
    let manifest: Vec<serde_json::Value> = serde_json::from_str(&read(&format!(
        "{SLIDES_WORKSPACE}/native-powerpoint/bundle/source-manifest.json"
    )))
    .unwrap();
    let evidence: serde_json::Value = serde_json::from_str(&read(&format!(
        "{SLIDES_WORKSPACE}/docs/evidence/2026-09-28-slides-nonpowerpoint-interop.json"
    )))
    .unwrap();
    assert_eq!(
        evidence["scope"], "non-PowerPoint; does not close the PowerPoint gate",
        "the interop evidence must say it does not close the PowerPoint gate"
    );
    let rows: BTreeMap<&str, &serde_json::Value> = evidence["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["set"] == "bundle")
        .map(|row| (row["file"].as_str().unwrap(), &row["checks"]))
        .collect();
    const EVERY_DECK: [&str; 10] = [
        "package_reads",
        "engine_reading_agrees",
        "pdf_converts",
        "pdf_page_count",
        "pdf_page_text",
        "pptx_resaves",
        "resave_engine_reads",
        "resave_slide_count",
        "resave_text",
        "resave_anchors",
    ];
    for entry in &manifest {
        let file = entry["file"].as_str().unwrap();
        let checks = rows.get(file).unwrap_or_else(|| {
            panic!("the interop evidence has no row for bundle file {file}; rerun scripts/interop-check.py")
        });
        let edited = entry.get("edit").is_some();
        let expected = EVERY_DECK
            .iter()
            .chain(edited.then_some(&"receipt_matches_package"));
        for check in expected {
            let status = &checks[*check]["status"];
            assert!(
                status == "pass" || status == "fail",
                "{file}: interop check {check} was not computed ({status})"
            );
        }
        assert_eq!(
            checks.as_object().unwrap().len(),
            EVERY_DECK.len() + usize::from(edited),
            "{file}: the interop evidence lists checks this lock does not know"
        );
    }
    assert_eq!(
        rows.len(),
        manifest.len(),
        "the interop evidence lists bundle files the manifest does not"
    );
}
