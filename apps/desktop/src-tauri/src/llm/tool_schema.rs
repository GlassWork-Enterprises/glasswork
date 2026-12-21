//! Provider wire schemas. Runtime request validation remains owned by each tool.
//! Moonshot subset: https://github.com/MoonshotAI/walle/blob/main/docs/mfjs-spec.md
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Default)]
pub enum ToolSchemaFormat {
    #[default]
    Native,
    /// Moonshot's schema subset supports anyOf, but not schemars' oneOf
    /// tagged enums. Resolve local refs and lower only provably disjoint unions.
    Moonshot,
}

impl ToolSchemaFormat {
    pub fn prepare(self, schema: &Value) -> Result<Value, String> {
        match self {
            Self::Native => Ok(schema.clone()),
            Self::Moonshot => prepare_moonshot(schema, schema, &mut Vec::new(), 0),
        }
    }
}

fn prepare_moonshot(
    schema: &Value,
    root: &Value,
    references: &mut Vec<String>,
    depth: usize,
) -> Result<Value, String> {
    if depth > 64 {
        return Err("tool schema exceeds the supported nesting depth".into());
    }
    let Some(object) = schema.as_object() else {
        return Ok(schema.clone());
    };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        let pointer = reference
            .strip_prefix('#')
            .ok_or_else(|| format!("external tool-schema reference is unsupported: {reference}"))?;
        if references.iter().any(|seen| seen == reference) {
            return Err(format!(
                "recursive tool-schema reference cannot be inlined: {reference}"
            ));
        }
        let target = root
            .pointer(pointer)
            .ok_or_else(|| format!("unresolved tool-schema reference: {reference}"))?;
        references.push(reference.to_owned());
        let mut resolved = prepare_moonshot(target, root, references, depth + 1)?;
        references.pop();
        // Schemars uses sibling descriptions as local annotations. Preserve
        // them without manufacturing an unsupported allOf or losing constraints.
        for (key, value) in object.iter().filter(|(key, _)| key.as_str() != "$ref") {
            if matches!(key.as_str(), "description" | "default") {
                resolved
                    .as_object_mut()
                    .ok_or("annotated reference must resolve to an object schema")?
                    .insert(key.clone(), value.clone());
            } else if !matches!(key.as_str(), "$schema" | "title" | "$comment" | "format") {
                return Err(format!(
                    "unsupported sibling '{key}' on tool-schema reference {reference}"
                ));
            }
        }
        return Ok(resolved);
    }
    let mut result = Map::new();
    for (key, value) in object {
        let converted = match key.as_str() {
            // Definition bodies are resolved at their use sites. Unsupported
            // annotations are omitted; validation constraints are kept.
            "$schema" | "$defs" | "definitions" | "title" | "$comment" | "format" => continue,
            "properties" | "patternProperties" | "dependentSchemas" => {
                let entries = value
                    .as_object()
                    .ok_or_else(|| format!("{key} must be an object"))?;
                let mut properties = Map::new();
                for (name, child) in entries {
                    properties.insert(
                        name.clone(),
                        prepare_moonshot(child, root, references, depth + 1)?,
                    );
                }
                Value::Object(properties)
            }
            "items" | "additionalProperties" | "contains" | "not" | "if" | "then" | "else" => {
                prepare_moonshot(value, root, references, depth + 1)?
            }
            "oneOf" | "anyOf" | "allOf" | "prefixItems" => {
                let children = value
                    .as_array()
                    .ok_or_else(|| format!("{key} must be an array"))?;
                Value::Array(
                    children
                        .iter()
                        .map(|child| prepare_moonshot(child, root, references, depth + 1))
                        .collect::<Result<_, _>>()?,
                )
            }
            _ => value.clone(),
        };
        result.insert(key.clone(), converted);
    }
    if let Some(branches) = result.remove("oneOf") {
        let branches = branches.as_array().expect("validated schema union");
        if result.contains_key("anyOf") || !disjoint_branches(branches) {
            return Err(
                "oneOf requires disjoint types or required enum discriminators for Moonshot".into(),
            );
        }
        result.insert("anyOf".into(), Value::Array(branches.clone()));
    }
    // Schemars writes nullable primitives as a type array. MFJS expects one
    // type per schema; these branches are disjoint by construction. Its enum
    // values must also be homogeneous strings/numbers, so nullable enums
    // belong on their matching branch rather than on the union parent.
    if let Some(types) = result.get("type").and_then(Value::as_array).cloned() {
        if result.contains_key("anyOf") {
            return Err(
                "combined type-array and union tool schema is unsupported for Moonshot".into(),
            );
        }
        result.remove("type");
        let enum_values = result
            .remove("enum")
            .map(|values| {
                values
                    .as_array()
                    .cloned()
                    .ok_or_else(|| "tool-schema enum must be an array".to_string())
            })
            .transpose()?;
        let mut branches = Vec::new();
        for kind in types {
            let mut branch = serde_json::json!({"type": kind});
            if let Some(values) = &enum_values {
                let kind = kind
                    .as_str()
                    .ok_or("tool-schema type-array entries must be strings")?;
                let matching = enum_values_for_type(values, kind)?;
                if matching.is_empty() {
                    continue;
                }
                // type:null is exact by itself; enum:[null] is not MFJS.
                if kind != "null" {
                    branch["enum"] = Value::Array(matching);
                }
            }
            branches.push(branch);
        }
        if branches.is_empty() {
            return Err("tool-schema type and enum admit no values".into());
        }
        result.insert("anyOf".into(), Value::Array(branches));
    }
    Ok(Value::Object(result))
}

fn enum_values_for_type(values: &[Value], kind: &str) -> Result<Vec<Value>, String> {
    if !matches!(kind, "string" | "number" | "integer" | "null")
        || values
            .iter()
            .any(|value| !matches!(value, Value::String(_) | Value::Number(_) | Value::Null))
    {
        return Err(
            "Moonshot nullable enums support only string, number, integer, or null values".into(),
        );
    }
    Ok(values
        .iter()
        .filter(|value| match kind {
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
            "null" => value.is_null(),
            _ => false,
        })
        .cloned()
        .collect())
}

// JSON Schema compares numeric enum values mathematically, unlike serde_json's
// distinct integer/float storage variants. At a float's precision boundary we
// conservatively treat equal rounded numbers as possibly overlapping: refusing
// an unproven lowering is safe, widening oneOf to anyOf is not.
fn enum_values_may_overlap(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() || b.is_f64() => {
            a.as_f64() == b.as_f64()
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| enum_values_may_overlap(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| enum_values_may_overlap(a, b)))
        }
        _ => left == right,
    }
}

fn enum_sets_are_disjoint(left: &[Value], right: &[Value]) -> bool {
    !left.is_empty()
        && !right.is_empty()
        && left
            .iter()
            .all(|a| right.iter().all(|b| !enum_values_may_overlap(a, b)))
}

fn disjoint_branches(branches: &[Value]) -> bool {
    !branches.is_empty()
        && branches.iter().enumerate().all(|(index, left)| {
            branches[index + 1..].iter().all(|right| {
                if let (Some(a), Some(b)) = (left["enum"].as_array(), right["enum"].as_array()) {
                    if enum_sets_are_disjoint(a, b) {
                        return true;
                    }
                }
                if let (Some(a), Some(b)) = (left["type"].as_str(), right["type"].as_str()) {
                    if a != b && !matches!((a, b), ("integer", "number") | ("number", "integer")) {
                        return true;
                    }
                }
                left["type"] == "object"
                    && right["type"] == "object"
                    && left["required"].as_array().is_some_and(|required| {
                        required.iter().any(|key| {
                            let Some(key) = key.as_str() else {
                                return false;
                            };
                            if !right["required"]
                                .as_array()
                                .is_some_and(|fields| fields.iter().any(|field| field == key))
                            {
                                return false;
                            }
                            match (
                                left["properties"][key]["enum"].as_array(),
                                right["properties"][key]["enum"].as_array(),
                            ) {
                                (Some(a), Some(b)) => enum_sets_are_disjoint(a, b),
                                _ => false,
                            }
                        })
                    })
            })
        })
}

/// Paths in a Moonshot-lowered schema of the shape Moonshot refused with
/// "type is not defined": an enum or const without a type (2026-07-25
/// properties.include.items; 2026-09-21 ...paragraphs.items.properties.style).
/// The lock every Kimi-bound tool schema test asserts empty.
#[cfg(test)]
pub(crate) fn untyped_nodes(schema: &Value) -> Vec<String> {
    fn walk(node: &Value, path: &str, found: &mut Vec<String>) {
        let Some(object) = node.as_object() else {
            return;
        };
        if !object.contains_key("type")
            && (object.contains_key("enum") || object.contains_key("const"))
        {
            found.push(path.to_string());
        }
        for (name, child) in object
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            walk(child, &format!("{path}.properties.{name}"), found);
        }
        if let Some(items) = object.get("items") {
            walk(items, &format!("{path}.items"), found);
        }
        if let Some(extra) = object
            .get("additionalProperties")
            .filter(|value| value.is_object())
        {
            walk(extra, &format!("{path}.additionalProperties"), found);
        }
        for key in ["anyOf", "allOf"] {
            for (index, branch) in object
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                walk(branch, &format!("{path}.{key}[{index}]"), found);
            }
        }
    }
    let mut found = Vec::new();
    walk(schema, "$", &mut found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The walker finds both shapes Moonshot refused.
    #[test]
    fn untyped_nodes_finds_the_two_refused_shapes() {
        assert_eq!(
            untyped_nodes(&json!({"type":"array","items":{"enum":["a"]}})),
            ["$.items"]
        );
        assert_eq!(
            untyped_nodes(&json!({
                "anyOf":[{"type":"string","enum":["N"]},{"type":"null"}],
                "enum":["N",null]
            })),
            ["$"]
        );
        assert!(untyped_nodes(&json!({"type":"string","enum":["a"]})).is_empty());
    }

    /// The canonical PDF tools reach Kimi too: their generated schemas
    /// (the core's edit enum, inspect's query union) must prepare without
    /// `$ref` or `oneOf`, and keep every edit op and query kind.
    #[test]
    fn moonshot_prepares_the_canonical_pdf_catalog_without_losing_ops_or_queries() {
        for tool in glasspdf_agent::tool_catalog().as_array().unwrap() {
            let prepared = ToolSchemaFormat::Moonshot
                .prepare(&tool["inputSchema"])
                .unwrap_or_else(|error| panic!("{}: {error}", tool["name"]));
            let wire = prepared.to_string();
            assert!(!wire.contains("\"$ref\""), "{}", tool["name"]);
            assert!(!wire.contains("\"oneOf\""), "{}", tool["name"]);
            let untyped = untyped_nodes(&prepared);
            assert!(untyped.is_empty(), "{}: {untyped:?}", tool["name"]);
            let names: &[&str] = match tool["name"].as_str().unwrap() {
                "apply_pdf_edits" => &["fill_form", "overlay", "annotate", "stamp_image", "redact"],
                "inspect_pdf" => &["forms", "content", "render", "ocr"],
                _ => &[],
            };
            for name in names {
                assert!(
                    wire.contains(&format!("\"{name}\"")),
                    "{} lost {name}",
                    tool["name"]
                );
            }
        }
    }

    #[test]
    fn moonshot_docx_catalog_retains_discriminators_without_unsupported_oneof_or_refs() {
        // The META run was rejected at DocxCreateAsset.placement before the
        // model could act. Exercise current canonical contracts, not a copy.
        for tool in glassdocx_agent::tool_catalog().as_array().unwrap() {
            let prepared = ToolSchemaFormat::Moonshot
                .prepare(&tool["inputSchema"])
                .unwrap_or_else(|error| panic!("{}: {error}", tool["name"]));
            let wire = prepared.to_string();
            assert!(!wire.contains("\"$ref\""));
            assert!(!wire.contains("\"oneOf\""));
            let untyped = untyped_nodes(&prepared);
            assert!(untyped.is_empty(), "{}: {untyped:?}", tool["name"]);
            if tool["name"] == "open_docx" {
                let placement =
                    &prepared["properties"]["create_assets"]["items"]["properties"]["placement"];
                assert_eq!(
                    placement["anyOf"][0]["properties"]["kind"]["enum"],
                    json!(["body"])
                );
                assert_eq!(
                    placement["anyOf"][0]["required"],
                    json!(["after_paragraph", "kind"])
                );
                assert_eq!(
                    placement["anyOf"][1]["properties"]["kind"]["enum"],
                    json!(["first_page_header"])
                );
                assert_eq!(placement["anyOf"][0]["additionalProperties"], false);
                // The live follow-up rejected this exact new nullable style
                // enum at zero tools: leaving enum:[...,null] beside anyOf
                // is not MFJS even though generic JSON Schema accepts it.
                let create = prepared["properties"]["create"]["anyOf"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|branch| branch["type"] == "object")
                    .unwrap();
                let style = &create["properties"]["paragraphs"]["items"]["properties"]["style"];
                assert!(style.get("enum").is_none(), "{style}");
                let branches = style["anyOf"].as_array().unwrap();
                let strings = branches
                    .iter()
                    .find(|branch| branch["type"] == "string")
                    .unwrap();
                assert_eq!(
                    strings["enum"],
                    serde_json::to_value(crate::glass_docx::BUILT_IN_STYLES).unwrap()
                );
                assert_eq!(
                    branches
                        .iter()
                        .find(|branch| branch["type"] == "null")
                        .unwrap(),
                    &json!({"type":"null"})
                );
            }
        }
    }

    #[test]
    fn moonshot_nullable_enums_preserve_allowed_values_without_mixed_parent_enum() {
        let schema = json!({"type":["string","null"],"enum":["Normal","Heading1",null],"default":null,"description":"style"});
        assert_eq!(
            ToolSchemaFormat::Moonshot.prepare(&schema).unwrap(),
            json!({
                "anyOf":[{"type":"string","enum":["Normal","Heading1"]},{"type":"null"}],
                "default":null,"description":"style"
            })
        );
        // Null must not be added when the original enum excluded it, and a
        // number disallowed by the original types must not become valid.
        assert_eq!(
            ToolSchemaFormat::Moonshot
                .prepare(&json!({"type":["string","null"],"enum":["Normal",8]}))
                .unwrap(),
            json!({"anyOf":[{"type":"string","enum":["Normal"]}]})
        );
        assert_eq!(
            ToolSchemaFormat::Moonshot
                .prepare(&json!({"type":["integer","null"],"enum":[8,2.5,null]}))
                .unwrap(),
            json!({"anyOf":[{"type":"integer","enum":[8]},{"type":"null"}]})
        );
        assert_eq!(ToolSchemaFormat::Native.prepare(&schema).unwrap(), schema);
    }

    #[test]
    fn moonshot_nullable_enums_reject_unrepresentable_or_empty_constraints() {
        for schema in [
            json!({"type":["boolean","null"],"enum":[true,null]}),
            json!({"type":["object","null"],"enum":[{},null]}),
            json!({"type":["string","null"],"enum":[]}),
            json!({"type":["string","null"],"enum":[8]}),
        ] {
            assert!(
                ToolSchemaFormat::Moonshot.prepare(&schema).is_err(),
                "{schema}"
            );
        }
    }

    #[test]
    fn moonshot_prepares_pdf_operation_schema() {
        use crate::agent::tools::Tool;
        use crate::security::sandbox::FileSandbox;
        use parking_lot::Mutex;
        use std::sync::Arc;
        let tool = crate::agent::pdf_tools::PdfExportTool::with_cwd(
            Arc::new(Mutex::new(FileSandbox::new())),
            None,
        );
        let schema = crate::llm::providers::kimi_config()
            .tool_schema_format
            .prepare(&tool.parameters_schema())
            .unwrap_or_else(|error| panic!("{}: {error}", tool.name()));
        assert!(!schema.to_string().contains("\"oneOf\""));
        assert!(!schema.to_string().contains("\"$ref\""));
        let untyped = untyped_nodes(&schema);
        assert!(untyped.is_empty(), "{}: {untyped:?}", tool.name());
    }

    /// The live slides tools reach Kimi through the Moonshot subset: every
    /// canonical schema lowers, and each typed edit keeps its `op` tag.
    #[test]
    fn moonshot_slides_catalog_lowers_and_keeps_every_operation_tag() {
        fn op_tags(schema: &Value, tags: &mut std::collections::BTreeSet<String>) {
            match schema {
                Value::Object(map) => {
                    if let Some(op) = map.get("properties").and_then(|p| p.get("op")) {
                        for tag in op["enum"].as_array().into_iter().flatten() {
                            tags.insert(tag.as_str().unwrap().to_owned());
                        }
                        if let Some(tag) = op["const"].as_str() {
                            tags.insert(tag.to_owned());
                        }
                    }
                    map.values().for_each(|value| op_tags(value, tags));
                }
                Value::Array(items) => items.iter().for_each(|value| op_tags(value, tags)),
                _ => {}
            }
        }
        let catalog = glassslides_agent::tool_catalog();
        let tools = catalog.as_array().unwrap();
        assert_eq!(tools.len(), glassslides_agent::TOOL_NAMES.len());
        for tool in tools {
            let native = &tool["inputSchema"];
            let prepared = crate::llm::providers::kimi_config()
                .tool_schema_format
                .prepare(native)
                .unwrap_or_else(|error| panic!("{}: {error}", tool["name"]));
            let wire = prepared.to_string();
            assert!(!wire.contains("\"oneOf\""), "{}", tool["name"]);
            assert!(!wire.contains("\"$ref\""), "{}", tool["name"]);
            let untyped = untyped_nodes(&prepared);
            assert!(untyped.is_empty(), "{}: {untyped:?}", tool["name"]);
            let (mut before, mut after) = Default::default();
            op_tags(native, &mut before);
            op_tags(&prepared, &mut after);
            assert_eq!(before, after, "{} lost an op tag", tool["name"]);
            if tool["name"] == "apply_pptx_edits" {
                assert!(before.len() > 20, "parsed only {before:?}");
                assert!(before.contains("insert_image_from_asset"));
            }
        }
    }

    #[test]
    fn rejects_real_cycles_and_ambiguous_unions_without_weakening_contract() {
        let cycle = json!({"type":"object","properties":{"next":{"$ref":"#"}}});
        assert!(ToolSchemaFormat::Moonshot
            .prepare(&cycle)
            .unwrap_err()
            .contains("recursive"));
        let ambiguous = json!({"oneOf":[{"type":"number"},{"type":"integer"}]});
        assert!(ToolSchemaFormat::Moonshot
            .prepare(&ambiguous)
            .unwrap_err()
            .contains("disjoint"));
        // Required/properties alone do not exclude non-object values. Without
        // explicit object types these branches both accept a string.
        let implicit_objects = json!({"oneOf":[
            {"required":["kind"],"properties":{"kind":{"enum":["a"]}}},
            {"required":["kind"],"properties":{"kind":{"enum":["b"]}}}
        ]});
        assert!(ToolSchemaFormat::Moonshot
            .prepare(&implicit_objects)
            .is_err());
    }

    #[test]
    fn moonshot_rejects_numeric_enum_overlap_across_json_number_representations() {
        // JSON Schema treats 1 and 1.0 as equal; serde_json's number storage
        // variants do not. Lowering oneOf to anyOf must preserve that overlap.
        for (left, right) in [(json!(1), json!(1.0)), (json!(0), json!(-0.0))] {
            for schema in [
                json!({"oneOf":[{"type":"number","enum":[left.clone()]},{"type":"number","enum":[right.clone()]}]}),
                json!({"oneOf":[
                    {"type":"object","required":["kind"],"properties":{"kind":{"type":"number","enum":[left]}}},
                    {"type":"object","required":["kind"],"properties":{"kind":{"type":"number","enum":[right]}}}
                ]}),
            ] {
                assert!(
                    ToolSchemaFormat::Moonshot.prepare(&schema).is_err(),
                    "overlapping enum must not become anyOf: {schema}"
                );
            }
        }
    }

    #[test]
    fn moonshot_keeps_provably_disjoint_numeric_enums_and_checks_nested_values() {
        let schema = json!({"oneOf":[
            {"type":"integer","enum":[9007199254740992_u64]},
            {"type":"integer","enum":[9007199254740993_u64]}
        ]});
        assert!(ToolSchemaFormat::Moonshot
            .prepare(&schema)
            .unwrap()
            .get("anyOf")
            .is_some());
        assert!(enum_values_may_overlap(
            &json!({"value":[1]}),
            &json!({"value":[1.0]})
        ));
        assert!(!enum_values_may_overlap(
            &json!({"value":[1]}),
            &json!({"value":[2.0]})
        ));
    }

    #[test]
    fn schema_keywords_used_as_property_names_and_default_data_are_untouched() {
        let schema = json!({"type":"object","properties":{"title":{"type":"string"},"definitions":{"type":"object"}},"default":{"$ref":"literal data"}});
        assert_eq!(ToolSchemaFormat::Moonshot.prepare(&schema).unwrap(), schema);
        assert_eq!(ToolSchemaFormat::Native.prepare(&schema).unwrap(), schema);
    }
}
