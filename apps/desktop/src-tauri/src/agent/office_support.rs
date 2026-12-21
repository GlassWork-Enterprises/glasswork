use super::path_util::resolve_path;
#[cfg(test)]
use crate::ooxml::RunReplacement;
use crate::security::sandbox::{AccessDecision, FileOperation, FileSandbox};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct OfficeToolContext {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
}

impl OfficeToolContext {
    pub(crate) fn new(sandbox: Arc<Mutex<FileSandbox>>, default_cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd,
        }
    }

    pub(crate) fn resolve(&self, raw_path: &str) -> PathBuf {
        resolve_path(raw_path, self.default_cwd.as_deref())
    }

    pub(crate) fn check(&self, path: &Path, operation: FileOperation) -> Result<(), String> {
        let decision = self.sandbox.lock().check_path(path, operation);
        if decision == AccessDecision::Denied {
            Err(format!(
                "Access denied: {:?} access to '{}' is blocked by security policy",
                operation,
                path.display()
            ))
        } else {
            Ok(())
        }
    }
}

pub(crate) fn required_path(
    context: &OfficeToolContext,
    input: &serde_json::Value,
    key: &str,
) -> Option<PathBuf> {
    input
        .get(key)
        .and_then(|value| value.as_str())
        .map(|value| context.resolve(value))
}

/// Reject a generic `inspect` envelope, a bare `target`, or a `verify` query
/// kind at a retained-document inspector; routing it implicitly would skip
/// the generic tool's admission checks.
pub(crate) fn misplaced_inspect_request(
    tool_name: &str,
    input: &serde_json::Value,
) -> Option<String> {
    let format = match tool_name {
        "inspect_docx" => "docx",
        "inspect_pdf" => "pdf",
        "inspect_pptx" => "pptx",
        _ => return None,
    };
    let handle = format!("{format}_id");
    let verify_query = input
        .pointer("/query/kind")
        .and_then(serde_json::Value::as_str)
        == Some("verify");
    let target_only = input
        .get("target")
        .and_then(serde_json::Value::as_str)
        .is_some()
        && ![handle.as_str(), "revision", "query"]
            .iter()
            .any(|key| input.get(*key).is_some());
    let message = if verify_query {
        format!(
            "`verify` is not an inspect_{format} query. A saved file is verified with the tool named `inspect`: {{\"target\":\"/absolute/path/to/file.{format}\",\"request\":{{\"type\":\"verify\"}}}}. Edits still held on an open handle are verified with verify_{format}_edits. No inspection was performed."
        )
    } else if target_only {
        format!(
            "Send this target/request object to the tool named `inspect`. For saved-file verification, call `inspect` with {{\"target\":\"/absolute/path/to/file.{format}\",\"request\":{{\"type\":\"verify\"}}}}; keep verification options inside request. `{tool_name}` instead requires {handle}, revision, and query; obtain the handle/revision with open_{format}. No inspection was performed."
        )
    } else {
        return None;
    };
    Some(serde_json::json!({"code": "invalid_request", "message": message}).to_string())
}

/// GlassSlides reads only OOXML packages, so no tool edits a legacy binary
/// .ppt; the user must convert it first. No trailing period: text_edit
/// appends its own clause.
pub(crate) const LEGACY_PPT_HINT: &str = "GlassSlides refuses legacy .ppt files: ask the user to open it in \
                               PowerPoint or Keynote and save it as .pptx, then edit that copy with \
                               apply_pptx_edits";

/// The .doc and .rtf twin of [`LEGACY_PPT_HINT`]: GlassDocx reads only OOXML
/// packages, and Workbench opens both as Word sessions.
pub(crate) const LEGACY_DOC_HINT: &str = "GlassDocx refuses legacy .doc and .rtf files: ask the user to open it in \
                               Word, Pages or LibreOffice and save it as .docx, then edit that copy with \
                               apply_docx_edits";

pub(crate) type FieldAliases = &'static [(&'static str, &'static [&'static str])];

pub(crate) const DOCX_FIELD_ALIASES: FieldAliases = &[
    ("path", &["file", "document", "source"]),
    (
        "outputPath",
        &["output_path", "output", "output_file", "outputFile"],
    ),
    ("paragraphs", &["content", "text", "body"]),
    ("appendParagraphs", &["append_paragraphs"]),
    ("trackChanges", &["track_changes"]),
    ("edits", &["operations", "ops"]),
    ("baseRevision", &["base_revision", "revision"]),
];

pub(crate) const PPTX_FIELD_ALIASES: FieldAliases = &[
    ("path", &["file", "document", "source"]),
    (
        "outputPath",
        &["output_path", "output", "output_file", "outputFile"],
    ),
];

pub(crate) const PDF_FIELD_ALIASES: FieldAliases = &[
    ("action", &["operation", "op"]),
    ("path", &["file", "document", "source"]),
    (
        "outputPath",
        &["output_path", "output", "output_file", "outputFile"],
    ),
    ("outputDir", &["output_dir", "output_directory"]),
    ("paths", &["files", "inputs"]),
    ("text", &["content", "body"]),
    ("maxPages", &["max_pages"]),
];

pub(crate) const ARTIFACT_VERIFY_FIELD_ALIASES: FieldAliases = &[
    ("path", &["file", "document", "target", "source"]),
    ("expectedText", &["expected_text", "expectedStrings"]),
    ("render", &["screenshot"]),
    ("outputDir", &["output_dir", "output_directory"]),
];

#[cfg(test)]
pub(crate) const COMMENT_FIELD_ALIASES: FieldAliases = &[("text", &["body", "comment"])];

#[cfg(test)]
pub(crate) const SLIDE_FIELD_ALIASES: FieldAliases = &[
    ("title", &["heading"]),
    ("bullets", &["points", "content", "body"]),
    ("notes", &["speaker_notes", "speakerNotes"]),
];

#[cfg(test)]
const REPLACEMENT_FIELD_ALIASES: FieldAliases = &[
    ("find", &["search", "from"]),
    ("replace", &["to", "replacement", "replace_with"]),
    ("occurrence", &["occurence", "nth"]),
];

pub(crate) fn input_field_aliases(tool_name: &str, canonical: &str) -> &'static [&'static str] {
    let table = match tool_name {
        "docx_edit" => DOCX_FIELD_ALIASES,
        "pptx_edit" => PPTX_FIELD_ALIASES,
        "pdf_export" => PDF_FIELD_ALIASES,
        _ => return &[],
    };
    table
        .iter()
        .find(|(name, _)| *name == canonical)
        .map_or(&[], |(_, aliases)| aliases)
}

pub(crate) fn normalize_fields(value: &mut serde_json::Value, aliases: FieldAliases) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    for (canonical, alias_names) in aliases {
        if object.contains_key(*canonical) {
            continue;
        }
        for alias in *alias_names {
            if let Some(folded) = object.remove(*alias) {
                object.insert((*canonical).to_string(), folded);
                break;
            }
        }
    }
}

pub(crate) fn non_empty_string(input: &serde_json::Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(crate) fn read_lenient_bool(input: &serde_json::Value, key: &str) -> Option<bool> {
    let value = input.get(key)?;
    value
        .as_bool()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

#[cfg(test)]
pub(crate) fn string_list(
    value: Option<&serde_json::Value>,
    field: &str,
    problems: &mut Vec<String>,
) -> Vec<String> {
    match value {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::String(text)) => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect(),
        Some(serde_json::Value::Array(items)) => {
            let mut lines = Vec::new();
            for (index, item) in items.iter().enumerate() {
                match item {
                    serde_json::Value::String(text) => lines.push(text.clone()),
                    serde_json::Value::Number(number) => lines.push(number.to_string()),
                    serde_json::Value::Bool(flag) => lines.push(flag.to_string()),
                    _ => problems.push(format!("'{field}'[{index}] must be a string")),
                }
            }
            lines
        }
        Some(_) => {
            problems.push(format!(
                "Invalid '{field}' (must be an array of strings or one string)"
            ));
            Vec::new()
        }
    }
}

#[cfg(test)]
pub(crate) fn parse_replacements(
    input: &serde_json::Value,
    problems: &mut Vec<String>,
) -> Vec<RunReplacement> {
    let Some(value) = input.get("replacements") else {
        return Vec::new();
    };
    if value.is_null() {
        return Vec::new();
    }
    let Some(items) = value.as_array() else {
        problems.push(
            "Invalid 'replacements' (must be an array of {\"find\",\"replace\"} objects)"
                .to_string(),
        );
        return Vec::new();
    };
    let mut replacements = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let mut item = item.clone();
        normalize_fields(&mut item, REPLACEMENT_FIELD_ALIASES);
        let find = item.get("find").and_then(|value| value.as_str());
        let replace = item.get("replace").and_then(|value| value.as_str());
        let occurrence = parse_occurrence(&item, index, problems);
        match (find, replace) {
            (Some(""), Some(_)) => problems.push(format!(
                "replacements[{index}] has an empty 'find' (the exact text to replace)"
            )),
            (Some(find), Some(replace)) => replacements.push(RunReplacement {
                find: find.to_string(),
                replace: replace.to_string(),
                occurrence,
            }),
            _ => {
                let mut missing = Vec::new();
                if find.is_none() {
                    missing.push("'find'");
                }
                if replace.is_none() {
                    missing.push("'replace'");
                }
                problems.push(format!(
                    "replacements[{index}] is missing {}",
                    missing.join(" and ")
                ));
            }
        }
    }
    let mut seen_targets = Vec::new();
    for (index, replacement) in replacements.iter().enumerate() {
        let Some(occurrence) = replacement.occurrence else {
            continue;
        };
        let key = (replacement.find.as_str(), occurrence);
        if seen_targets.contains(&key) {
            problems.push(format!(
                "replacements[{index}] targets occurrence {occurrence} of {:?} twice; each \
                 occurrence can be targeted once per call",
                replacement.find
            ));
        } else {
            seen_targets.push(key);
        }
    }
    let mut mixed_finds = Vec::new();
    for (index, replacement) in replacements.iter().enumerate() {
        let find = replacement.find.as_str();
        if mixed_finds.contains(&find) {
            continue;
        }
        let mixes = replacements[..index].iter().any(|earlier| {
            earlier.find == replacement.find
                && earlier.occurrence.is_some() != replacement.occurrence.is_some()
        });
        if mixes {
            mixed_finds.push(find);
            problems.push(format!(
                "replacements[{index}] mixes occurrence-targeted and replace-all entries for \
                 {find:?}; target every occurrence explicitly or use replace-all alone"
            ));
        }
    }
    replacements
}

#[cfg(test)]
fn parse_occurrence(
    item: &serde_json::Value,
    index: usize,
    problems: &mut Vec<String>,
) -> Option<usize> {
    let value = item.get("occurrence")?;
    if value.is_null() {
        return None;
    }
    let parsed = value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        .or_else(|| {
            value
                .as_f64()
                .filter(|number| number.fract() == 0.0 && *number >= 0.0)
                .map(|number| number as u64)
        })
        .filter(|number| *number >= 1);
    match parsed {
        Some(number) => Some(number as usize),
        None => {
            problems.push(format!(
                "replacements[{index}] has invalid 'occurrence' {value} (a 1-based match \
                 index in document order; omit it to replace every occurrence)"
            ));
            None
        }
    }
}

pub(crate) fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
}

/// The LibreOffice executable, as a path `Command::new` can run.
///
/// Found by file checks, never by spawning: `soffice --version` starts
/// LibreOffice. A hit is cached for the life of the process; a miss is not,
/// so installing LibreOffice takes effect without restarting GlassWork.
pub(crate) fn office_binary() -> Option<&'static str> {
    static FOUND: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(found) = FOUND.get() {
        return Some(found);
    }
    let candidates = office_candidates(
        std::env::var_os("PATH").as_deref(),
        dirs::home_dir().as_deref(),
    );
    let found = first_executable(&candidates)?;
    Some(FOUND.get_or_init(|| found))
}

/// Where LibreOffice may live, most preferred first: `PATH`, then the
/// standard install locations. A GUI-launched app inherits a minimal `PATH`
/// and LibreOffice.app never adds `soffice` to it, so on macOS the bundle
/// paths are the ones that normally hit.
fn office_candidates(path_var: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Vec<PathBuf> {
    let path_dirs: Vec<PathBuf> = path_var
        .map(|value| std::env::split_paths(value).collect())
        .unwrap_or_default();
    let mut candidates = Vec::new();
    for name in ["soffice", "libreoffice"] {
        let file_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        candidates.extend(path_dirs.iter().map(|dir| dir.join(&file_name)));
    }
    if cfg!(target_os = "macos") {
        const BUNDLE_BINARY: &str = "Applications/LibreOffice.app/Contents/MacOS/soffice";
        candidates.push(Path::new("/").join(BUNDLE_BINARY));
        candidates.extend(home.map(|home| home.join(BUNDLE_BINARY)));
    }
    if cfg!(windows) {
        for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
            candidates.extend(
                std::env::var_os(variable)
                    .map(|root| PathBuf::from(root).join("LibreOffice/program/soffice.exe")),
            );
        }
    }
    candidates
}

/// The first candidate that is an executable file. The result is handed to
/// callers as a `&str`, so a candidate that is not valid UTF-8 is skipped.
fn first_executable(candidates: &[PathBuf]) -> Option<String> {
    candidates
        .iter()
        .filter(|candidate| is_executable_file(candidate))
        .find_map(|candidate| candidate.to_str().map(str::to_string))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

#[cfg(test)]
mod inspect_request_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn misplaced_inspect_request_redirects_generic_envelopes_bare_targets_and_verify_queries() {
        for format in ["docx", "pdf", "pptx"] {
            let tool = format!("inspect_{format}");
            let generic = json!({"target":"/missing/file", "request":{"type":"verify"}});
            assert!(misplaced_inspect_request(&tool, &generic).is_some());
            // A bare target is the generic envelope without its request.
            assert!(misplaced_inspect_request(&tool, &json!({"target":"/missing/file"})).is_some());
            for key in [format!("{format}_id"), "revision".into(), "query".into()] {
                let mut mixed = generic.clone();
                mixed[&key] = json!("invalid canonical value");
                assert!(misplaced_inspect_request(&tool, &mixed).is_none());
            }
            let structure = json!({"target":"/missing/file", "query":{"kind":"structure"}});
            assert!(misplaced_inspect_request(&tool, &structure).is_none());
            for input in [json!({}), json!({"request":{"type":"verify"}})] {
                assert!(misplaced_inspect_request(&tool, &input).is_none());
            }
            assert!(misplaced_inspect_request(&format!("save_{format}"), &generic).is_none());

            // `verify` is not a query kind: name the tools that verify.
            let verify_query = json!({
                format!("{format}_id"): "x",
                "revision": {"byte_size": 1, "content_hash": "0"},
                "query": {"kind": "verify", "expectedText": ["a"]},
            });
            let message = misplaced_inspect_request(&tool, &verify_query).unwrap();
            for expected in [
                format!("`verify` is not an inspect_{format} query"),
                format!("verify_{format}_edits"),
                "tool named `inspect`".to_string(),
            ] {
                assert!(message.contains(&expected), "{message}");
            }
        }
    }
}

#[cfg(test)]
mod office_binary_tests {
    use super::*;

    /// An executable stand-in for `soffice`, so no test depends on what is
    /// installed on this machine.
    fn fake_binary(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn first_executable_takes_the_earliest_candidate_that_exists() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing/soffice");
        let preferred = dir.path().join("preferred/soffice");
        let fallback = dir.path().join("fallback/soffice");
        fake_binary(&preferred);
        fake_binary(&fallback);
        assert_eq!(
            first_executable(&[missing.clone(), preferred.clone(), fallback]),
            Some(preferred.to_str().unwrap().to_string())
        );
        assert_eq!(first_executable(&[missing]), None);
        assert_eq!(first_executable(&[]), None);
    }

    #[test]
    fn first_executable_rejects_directories_and_non_executable_files() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("soffice");
        std::fs::create_dir(&directory).unwrap();
        assert_eq!(first_executable(&[directory]), None);
        #[cfg(unix)]
        {
            let plain = dir.path().join("plain");
            std::fs::write(&plain, b"not a program").unwrap();
            assert_eq!(first_executable(&[plain]), None);
        }
    }

    #[test]
    fn candidates_search_path_for_soffice_before_libreoffice() {
        let path_var = std::env::join_paths([Path::new("/first"), Path::new("/second")]).unwrap();
        let candidates = office_candidates(Some(&path_var), None);
        let exe = std::env::consts::EXE_SUFFIX;
        let expected: Vec<PathBuf> = ["/first/soffice", "/second/soffice"]
            .into_iter()
            .chain(["/first/libreoffice", "/second/libreoffice"])
            .map(|path| PathBuf::from(format!("{path}{exe}")))
            .collect();
        assert_eq!(candidates[..4], expected[..]);
    }

    /// The regression: a GUI-launched macOS app has a minimal `PATH` (or
    /// none) and LibreOffice.app is not on it.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_finds_the_app_bundle_without_any_path() {
        let home = tempfile::tempdir().unwrap();
        let system = Path::new("/Applications/LibreOffice.app/Contents/MacOS/soffice");
        let user = home
            .path()
            .join("Applications/LibreOffice.app/Contents/MacOS/soffice");
        assert_eq!(
            office_candidates(None, Some(home.path())),
            vec![system.to_path_buf(), user.clone()]
        );
        // End to end through the injected list: only the per-user bundle
        // exists, and a minimal PATH still resolves to it.
        fake_binary(&user);
        let minimal_path = std::ffi::OsStr::new("/usr/bin:/bin");
        let candidates: Vec<PathBuf> = office_candidates(Some(minimal_path), Some(home.path()))
            .into_iter()
            .filter(|candidate| candidate != system)
            .collect();
        assert_eq!(
            first_executable(&candidates),
            Some(user.to_str().unwrap().to_string())
        );
    }
}
