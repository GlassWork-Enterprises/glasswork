//! skill_read: on-demand artifact and integration guidance.
//!
//! Built-in skills are compiled into the binary via `include_str!` so there
//! is no resource-path fragility. Each skill file starts with a two-line
//! header — `# name` then `> one-line description` — that list mode reads.
//! Projects can add or override skills at `<cwd>/.glasswork/skills/*.md`.

use super::tools::{Tool, ToolResult};
use super::types::ToolCategory;
use async_trait::async_trait;
use std::path::PathBuf;

pub(super) const BUILTIN_SKILLS: [(&str, &str); 8] = [
    (
        "connector-management",
        include_str!("../../skills/connector-management.md"),
    ),
    (
        "official-docs",
        include_str!("../../skills/official-docs.md"),
    ),
    (
        "workmate-spreadsheet",
        include_str!("../../skills/workmate-spreadsheet.md"),
    ),
    ("xlsx", include_str!("../../skills/xlsx.md")),
    ("docx", include_str!("../../skills/docx.md")),
    ("pptx", include_str!("../../skills/pptx.md")),
    ("pdf", include_str!("../../skills/pdf.md")),
    (
        "finance-modeling",
        include_str!("../../skills/finance-modeling.md"),
    ),
];

/// The `> one-line description` header line, searched near the top so a
/// blockquote later in the body can't masquerade as the description.
fn skill_description(body: &str) -> &str {
    body.lines()
        .take(3)
        .find_map(|line| line.trim().strip_prefix("> "))
        .unwrap_or("(no description)")
}

/// Fetch one skill's body (built-in, or project override) for host-side
/// auto-injection. The loop injects the matching format skill when a task
/// first touches that substrate — deterministic triggers replaced
/// model-initiated loading, which runs skipped often enough to be the
/// documented dropped-skills failure mode.
pub(crate) fn skill_body(name: &str, working_directory: Option<&str>) -> Option<String> {
    SkillReadTool::with_cwd(working_directory.map(str::to_string))
        .skills()
        .into_iter()
        .find(|(skill, _)| skill == name)
        .map(|(_, body)| body)
}

/// The skill a `skill_read` input names; None is the listing call. The loop
/// claims this name against the auto-loader, so the tool and the loop must
/// normalise it in one place.
pub(crate) fn requested_skill_name(input: &serde_json::Value) -> Option<&str> {
    input
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub struct SkillReadTool {
    working_directory: Option<String>,
}

impl SkillReadTool {
    pub fn with_cwd(working_directory: Option<String>) -> Self {
        Self { working_directory }
    }

    /// Built-ins plus project-local skills, read fresh on every call so
    /// edits to `.glasswork/skills/` take effect mid-run. Project skills
    /// override built-ins on name collision.
    fn skills(&self) -> Vec<(String, String)> {
        let mut skills: Vec<(String, String)> = BUILTIN_SKILLS
            .iter()
            .map(|(name, body)| (name.to_string(), body.to_string()))
            .collect();
        for (name, body) in self.project_skills() {
            match skills.iter_mut().find(|(existing, _)| *existing == name) {
                Some(entry) => entry.1 = body,
                None => skills.push((name, body)),
            }
        }
        skills
    }

    fn project_skills(&self) -> Vec<(String, String)> {
        let Some(cwd) = self.working_directory.as_deref() else {
            return Vec::new();
        };
        let dir = PathBuf::from(cwd).join(".glasswork").join("skills");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut skills = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if let Ok(body) = std::fs::read_to_string(&path) {
                skills.push((name.to_string(), body));
            }
        }
        skills.sort_by(|a, b| a.0.cmp(&b.0));
        skills
    }
}

#[async_trait]
impl Tool for SkillReadTool {
    fn name(&self) -> &str {
        "skill_read"
    }

    // The loop injects the format skills on first touch and claims any skill
    // read here, so this text must not ask for a pre-read: runs that obeyed
    // the old "Required before…" wording paid for xlsx and docx twice.
    fn description(&self) -> &str {
        "Read best-practice skills. The format skills (xlsx, docx, pptx, pdf; in Workbench workmate-spreadsheet replaces xlsx) load automatically the first time a call touches that format, so do not pre-read them. Read others by 'name': connector-management before integration setup/access diagnosis, official-docs for API, version or GlassWork capability guidance, finance-modeling for financial models. No arguments lists skills. Projects can add or override skills in .glasswork/skills/*.md."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Skill to read (e.g. 'finance-modeling'). Omit to list available skills."
                }
            }
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Read-only. Returns bundled skill text; reads project-local skill files when present."
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let skills = self.skills();
        let Some(name) = requested_skill_name(&input) else {
            let listing = skills
                .iter()
                .map(|(name, body)| format!("{name} — {}", skill_description(body)))
                .collect::<Vec<_>>()
                .join("\n");
            return ToolResult::ok(format!(
                    "Available skills:\n\n{listing}\n\nxlsx, docx, pptx, pdf load automatically on first touch. Others: skill_read {{\"name\": \"<skill>\"}}."
                ));
        };
        match skills.iter().find(|(candidate, _)| candidate == name) {
            Some((_, body)) => ToolResult::ok(body.clone()),
            None => {
                let names = skills
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                ToolResult::error(format!("Unknown skill '{name}'. Available skills: {names}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool() -> SkillReadTool {
        SkillReadTool::with_cwd(None)
    }

    #[test]
    fn builtin_skill_headers_are_well_formed() {
        for (name, body) in BUILTIN_SKILLS {
            assert!(
                body.starts_with(&format!("# {name}\n")),
                "{name} missing '# {name}' header"
            );
            assert!(
                body.lines().nth(1).unwrap_or_default().starts_with("> "),
                "{name} missing '> description' header line"
            );
            let chars = body.chars().count();
            let min_chars = if name == "workmate-spreadsheet" {
                1_200
            } else {
                2_500
            };
            // `docx` names every wire operation (docx_op_locks requires it),
            // and the document surface has 31 of them; `pptx` likewise
            // (slides_contract_locks), 23 with the two chart and the two
            // assertion operations. Their ceilings are set for that
            // vocabulary, not raised in general. (`pdf` fits the default
            // since the canonical catalog's schemas carry its ops.)
            let max_chars = match name {
                "docx" => 5_500,
                "pptx" => 5_200,
                _ => 4_500,
            };
            assert!(
                (min_chars..=max_chars).contains(&chars),
                "{name} is {chars} chars; skills must stay dense ({min_chars}-{max_chars})"
            );
        }
    }

    /// Every `` `inspect {...}` `` call a skill teaches, as JSON. The skills
    /// write a compact shorthand: unquoted keys, a bare placeholder (`path`)
    /// for a value the model supplies, and `[...]` for a list.
    fn taught_inspect_calls(skill: &str) -> Vec<serde_json::Value> {
        let key = regex::Regex::new(r"([{,])([A-Za-z_]\w*):").unwrap();
        let bare = regex::Regex::new(r":([A-Za-z_]\w*)([,}])").unwrap();
        skill
            .match_indices("`inspect {")
            .map(|(start, prefix)| {
                let open = start + prefix.len() - 1;
                let mut depth = 0;
                let close = skill[open..]
                    .char_indices()
                    .find_map(|(index, character)| {
                        match character {
                            '{' => depth += 1,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        (depth == 0).then_some(open + index + 1)
                    })
                    .expect("a balanced inspect call");
                let quoted = key.replace_all(&skill[open..close], "$1\"$2\":");
                let quoted =
                    bare.replace_all(&quoted, |captures: &regex::Captures| match &captures[1] {
                        "true" | "false" | "null" => captures[0].to_string(),
                        value => format!(":\"{value}\"{}", &captures[2]),
                    });
                let json = quoted.replace("[...]", "[\"Heading\"]");
                serde_json::from_str(&json).unwrap_or_else(|error| panic!("{error}: {json}"))
            })
            .collect()
    }

    /// The pdf and docx skills teach verify as an `inspect` call by saved
    /// path: a live run sent the bare `verify{...}` shorthand to
    /// `inspect_pdf` instead (run_39e14ff8 call 4). Each taught call passes
    /// the live `inspect` validator and names only fields of its live
    /// schema, so renaming `target`, `request.type` or a verify field fails
    /// here instead of teaching a dead call.
    #[test]
    fn format_skills_teach_inspect_verify_calls_the_facade_accepts() {
        use super::super::config::AgentRunProfile;
        use super::super::facades::{
            inspect_parameters_schema, parse_inspect_request, validate_inspect_input, InspectMask,
        };
        for skill in ["pdf", "docx"] {
            let (_, body) = BUILTIN_SKILLS
                .iter()
                .find(|(name, _)| *name == skill)
                .expect("the skill");
            let calls = taught_inspect_calls(body);
            for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
                let mask = InspectMask::for_profile(profile);
                let schema = inspect_parameters_schema(mask);
                let top = schema["properties"].as_object().unwrap();
                let request = top["request"]["properties"].as_object().unwrap();
                for call in &calls {
                    validate_inspect_input(call, mask)
                        .unwrap_or_else(|error| panic!("{skill} {profile:?}: {error}: {call}"));
                    for key in call.as_object().unwrap().keys() {
                        assert!(top.contains_key(key), "{skill}: unknown {key} in {call}");
                    }
                    for key in call["request"].as_object().unwrap().keys() {
                        assert!(
                            request.contains_key(key),
                            "{skill}: unknown request.{key} in {call}"
                        );
                    }
                }
            }
            let verify: Vec<_> = calls
                .iter()
                .filter(|call| parse_inspect_request(call).unwrap().0 == "verify")
                .collect();
            assert!(
                !verify.is_empty(),
                "{skill} teaches no inspect verify call: {calls:?}"
            );
            // The validator takes any non-empty target, so pin the
            // placeholder: verify reads the saved path, never a handle.
            for call in verify {
                assert_eq!(call["target"], "path", "{skill}: verify by handle: {call}");
            }
        }
        let (_, pdf) = BUILTIN_SKILLS
            .iter()
            .find(|(name, _)| *name == "pdf")
            .expect("the pdf skill");
        assert!(!pdf.contains("`inspect` `verify{"), "{pdf}");
    }

    #[tokio::test]
    async fn list_mode_names_every_builtin_skill_with_description() {
        let result = tool().execute(serde_json::json!({})).await;
        assert!(result.success);
        let output = result.output.unwrap();
        for (name, body) in BUILTIN_SKILLS {
            let line = format!("{name} — {}", skill_description(body));
            assert!(output.contains(&line), "listing missing line: {line}");
        }
        assert!(output.contains("skill_read"), "listing missing usage hint");
    }

    /// The loop auto-loads the format skills, so none of the three strings
    /// the model sees may demand a pre-read or steer it to one by example
    /// (`workmate-spreadsheet` led the old example and was read first in
    /// Workroom runs it does not apply to).
    ///
    /// Known imprecision: the tool has no profile, so the footer names xlsx
    /// even in Workbench, where workmate-spreadsheet loads in its place. Only
    /// the description has room for that caveat.
    #[tokio::test]
    async fn model_facing_text_says_format_skills_load_automatically() {
        let tool = tool();
        let listing = tool.execute(serde_json::json!({})).await.output.unwrap();
        let footer = listing.lines().last().unwrap();
        for text in [tool.description(), footer] {
            assert!(!text.contains("Required before"), "{text}");
            assert!(!text.contains("before the corresponding"), "{text}");
            let (automatic, _) = text
                .split_once("load automatically")
                .unwrap_or_else(|| panic!("no auto-load statement in: {text}"));
            for format in ["xlsx", "docx", "pptx", "pdf"] {
                assert!(automatic.contains(format), "{format} missing in: {text}");
            }
        }

        let schema = tool.parameters_schema();
        let example = schema["properties"]["name"]["description"]
            .as_str()
            .unwrap();
        assert!(example.contains("'finance-modeling'"), "{example}");
        for auto_loaded in ["workmate-spreadsheet", "xlsx", "docx", "pptx", "pdf"] {
            assert!(!example.contains(auto_loaded), "{example}");
        }
    }

    #[tokio::test]
    async fn read_mode_returns_the_full_skill_body() {
        let result = tool().execute(serde_json::json!({ "name": "xlsx" })).await;
        assert!(result.success);
        let output = result.output.unwrap();
        assert!(output.starts_with("# xlsx\n"));
        assert!(output.contains("spreadsheet_edit"));
    }

    #[tokio::test]
    async fn unknown_skill_errors_with_valid_names() {
        let result = tool()
            .execute(serde_json::json!({ "name": "csv-wizardry" }))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap();
        assert!(error.contains("csv-wizardry"));
        for (name, _) in BUILTIN_SKILLS {
            assert!(error.contains(name), "error should list {name}");
        }
    }

    #[tokio::test]
    async fn project_skills_merge_and_override_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join(".glasswork").join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        std::fs::write(
            skills_dir.join("xlsx.md"),
            "# xlsx\n> House xlsx rules.\n\nHouse rules body.",
        )
        .unwrap();
        std::fs::write(
            skills_dir.join("memo-style.md"),
            "# memo-style\n> House memo format.\n\nMemo body.",
        )
        .unwrap();
        let tool = SkillReadTool::with_cwd(Some(dir.path().to_string_lossy().to_string()));

        let listing = tool.execute(serde_json::json!({})).await.output.unwrap();
        assert!(listing.contains("memo-style — House memo format."));
        assert!(listing.contains("xlsx — House xlsx rules."));
        assert!(listing.contains("pdf — "), "built-ins still listed");

        let xlsx = tool
            .execute(serde_json::json!({ "name": "xlsx" }))
            .await
            .output
            .unwrap();
        assert!(xlsx.contains("House rules body."));

        let memo = tool
            .execute(serde_json::json!({ "name": "memo-style" }))
            .await
            .output
            .unwrap();
        assert!(memo.contains("Memo body."));
    }

    #[tokio::test]
    async fn missing_project_directory_falls_back_to_builtins() {
        let tool = SkillReadTool::with_cwd(Some("/nonexistent/glasswork/project".to_string()));
        let result = tool.execute(serde_json::json!({ "name": "pdf" })).await;
        assert!(result.success);
        assert!(result.output.unwrap().contains("apply_pdf_edits"));
    }
}
