use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InstructionMetadata {
    pub(crate) applies_to: Vec<String>,
    pub(crate) body: String,
}

pub(crate) fn parse_instruction_metadata(content: &str) -> InstructionMetadata {
    let normalized = content.trim_start();
    if !normalized.starts_with("---") {
        return InstructionMetadata {
            applies_to: Vec::new(),
            body: content.trim().to_string(),
        };
    }

    let mut lines = normalized.lines();
    if lines.next() != Some("---") {
        return InstructionMetadata {
            applies_to: Vec::new(),
            body: content.trim().to_string(),
        };
    }

    let mut frontmatter = Vec::new();
    let mut body = Vec::new();
    let mut in_frontmatter = true;
    for line in lines {
        if in_frontmatter && line.trim() == "---" {
            in_frontmatter = false;
            continue;
        }
        if in_frontmatter {
            frontmatter.push(line.to_string());
        } else {
            body.push(line.to_string());
        }
    }

    if in_frontmatter {
        return InstructionMetadata {
            applies_to: Vec::new(),
            body: content.trim().to_string(),
        };
    }

    InstructionMetadata {
        applies_to: parse_apply_to(&frontmatter),
        body: body.join("\n").trim().to_string(),
    }
}

/// Path-like tokens named in a task, cleaned of quotes, trailing
/// punctuation and a `:line` suffix but NOT resolved: `normalize_target_paths`
/// is the one normalizer, so a token is resolved against the working
/// directory once. Resolving here as well joined a repo-relative path to a
/// subfolder cwd a second time and broke `applyTo` matching there.
pub(crate) fn infer_target_paths(task: &str) -> Vec<String> {
    let mut targets = HashSet::new();
    for raw in task.split_whitespace() {
        let token = raw
            .trim_matches(|ch: char| {
                matches!(
                    ch,
                    '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';'
                )
            })
            .trim_end_matches(['.', ':', '!', '?']);
        if token.is_empty()
            || token.starts_with("http://")
            || token.starts_with("https://")
            || token.starts_with('-')
        {
            continue;
        }
        let without_line = token
            .split_once(':')
            .and_then(|(candidate, suffix)| suffix.parse::<usize>().ok().map(|_| candidate))
            .unwrap_or(token);
        if !looks_like_path(without_line) {
            continue;
        }
        targets.insert(without_line.to_string());
        if targets.len() >= 32 {
            break;
        }
    }
    sorted_set(targets)
}

pub(crate) fn normalize_target_paths(
    target_paths: &[String],
    cwd: Option<&Path>,
    repo_root: Option<&Path>,
) -> Vec<String> {
    sorted_set(
        target_paths
            .iter()
            .filter_map(|target| {
                normalize_target_path(target, cwd.unwrap_or_else(|| Path::new(".")), repo_root)
            })
            .collect::<HashSet<_>>(),
    )
}

pub(crate) fn instruction_pattern_matches(pattern: &str, target: &str) -> bool {
    let pattern = normalize_glob_pattern(pattern);
    let target = target.trim_start_matches("./").replace('\\', "/");
    if pattern == "**" || pattern == "**/*" || pattern == "*" {
        return true;
    }
    if wildcard_match(&pattern, &target) {
        return true;
    }
    if let Some(stripped) = pattern.strip_prefix("**/") {
        return wildcard_match(stripped, &target)
            || target
                .rsplit('/')
                .next()
                .map(|basename| wildcard_match(stripped, basename))
                .unwrap_or(false);
    }
    if !pattern.contains('/') {
        return target
            .rsplit('/')
            .next()
            .map(|basename| wildcard_match(&pattern, basename))
            .unwrap_or(false);
    }
    false
}

pub(crate) fn sorted_set(values: HashSet<String>) -> Vec<String> {
    let mut values = values.into_iter().collect::<Vec<_>>();
    values.sort();
    values
}

fn parse_apply_to(frontmatter: &[String]) -> Vec<String> {
    let mut patterns = Vec::new();
    let mut reading_list = false;

    for line in frontmatter {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("applyTo:") {
            reading_list = value.trim().is_empty();
            patterns.extend(split_apply_to_value(value.trim()));
            continue;
        }
        if reading_list {
            if let Some(item) = trimmed.strip_prefix('-') {
                patterns.extend(split_apply_to_value(item.trim()));
                continue;
            }
            reading_list = false;
        }
    }

    sorted_set(
        patterns
            .into_iter()
            .map(|pattern| pattern.trim().to_string())
            .filter(|pattern| !pattern.is_empty())
            .collect::<HashSet<_>>(),
    )
}

fn split_apply_to_value(value: &str) -> Vec<String> {
    let value = value.trim();
    if value.is_empty() {
        return Vec::new();
    }
    let unwrapped = value.trim_start_matches('[').trim_end_matches(']').trim();

    unwrapped
        .split(',')
        .map(|part| trim_quotes(part.trim()))
        .filter(|part| !part.is_empty())
        .collect()
}

fn trim_quotes(value: &str) -> String {
    value
        .trim_matches(|ch| matches!(ch, '"' | '\'' | '`'))
        .trim()
        .to_string()
}

fn normalize_target_path(target: &str, cwd: &Path, repo_root: Option<&Path>) -> Option<String> {
    let raw = target.trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    let absolute = if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    };
    let root = repo_root.unwrap_or(cwd);
    let relative = absolute
        .strip_prefix(root)
        .ok()
        .map(Path::to_path_buf)
        .or_else(|| {
            PathBuf::from(raw)
                .strip_prefix("./")
                .ok()
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(|| PathBuf::from(raw));
    let normalized = relative
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn looks_like_path(value: &str) -> bool {
    if value.contains('/') || value.starts_with("./") || value.starts_with("../") {
        return true;
    }
    Path::new(value)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            matches!(
                extension,
                "c" | "cc"
                    | "cpp"
                    | "cs"
                    | "css"
                    | "go"
                    | "html"
                    | "java"
                    | "js"
                    | "jsx"
                    | "json"
                    | "kt"
                    | "md"
                    | "mjs"
                    | "py"
                    | "rb"
                    | "rs"
                    | "sh"
                    | "sql"
                    | "swift"
                    | "toml"
                    | "ts"
                    | "tsx"
                    | "vue"
                    | "xml"
                    | "yaml"
                    | "yml"
            )
        })
        .unwrap_or(false)
}

fn normalize_glob_pattern(pattern: &str) -> String {
    let pattern = trim_quotes(pattern).replace('\\', "/");
    pattern.trim_start_matches("./").to_string()
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let pattern_chars = pattern.chars().collect::<Vec<_>>();
    let value_chars = value.chars().collect::<Vec<_>>();
    let mut p = 0usize;
    let mut v = 0usize;
    let mut star = None;
    let mut star_match = 0usize;

    while v < value_chars.len() {
        if p < pattern_chars.len()
            && (pattern_chars[p] == '?' || pattern_chars[p] == value_chars[v])
        {
            p += 1;
            v += 1;
        } else if p < pattern_chars.len() && pattern_chars[p] == '*' {
            star = Some(p);
            star_match = v;
            p += 1;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            star_match += 1;
            v = star_match;
        } else {
            return false;
        }
    }

    while p < pattern_chars.len() && pattern_chars[p] == '*' {
        p += 1;
    }
    p == pattern_chars.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_target_paths_from_user_task() {
        let targets = infer_target_paths(
            "Please fix `src/components/workroom/WorkroomPanel.tsx:42` and ./docs/MIGRATIONS.md.",
        );

        // Cleaned, not resolved: `normalize_target_paths` resolves them.
        assert_eq!(
            targets,
            vec![
                "./docs/MIGRATIONS.md".to_string(),
                "src/components/workroom/WorkroomPanel.tsx".to_string()
            ]
        );
    }

    #[test]
    fn parses_apply_to_frontmatter_shapes() {
        let inline =
            parse_instruction_metadata("---\napplyTo: \"src/**/*.ts, src/**/*.tsx\"\n---\nRules");
        assert_eq!(inline.applies_to, vec!["src/**/*.ts", "src/**/*.tsx"]);
        assert_eq!(inline.body, "Rules");

        let list =
            parse_instruction_metadata("---\napplyTo:\n  - \"docs/**/*.md\"\n---\nDocs rules");
        assert_eq!(list.applies_to, vec!["docs/**/*.md"]);
        assert_eq!(list.body, "Docs rules");
    }

    #[test]
    fn matches_common_instruction_globs() {
        assert!(instruction_pattern_matches(
            "src/**/*.tsx",
            "src/components/workroom/WorkroomPanel.tsx"
        ));
        assert!(instruction_pattern_matches("*.md", "docs/MIGRATIONS.md"));
        assert!(!instruction_pattern_matches(
            "docs/**/*.md",
            "src/components/workroom/WorkroomPanel.tsx"
        ));
    }
}
