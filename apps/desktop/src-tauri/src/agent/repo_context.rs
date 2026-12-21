use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::repo_instruction_scope::{
    infer_target_paths, instruction_pattern_matches, normalize_target_paths,
    parse_instruction_metadata, sorted_set,
};

/// Per-file cap on instruction text. 6,000 cut this repository's own
/// AGENTS.md mid-document, before the Commands section that names the
/// build and test invocations — so a Code-mode prompt asking the agent to
/// "run the project's tests" arrived with no idea what those commands are.
/// 16,000 clears that section with room to spare while still refusing a
/// runaway instruction file.
const MAX_FILE_CHARS: usize = 16_000;
/// Cap across ALL instruction files: the one instruction budget. The loop
/// sends the block this module admits unchanged, so no second cap may cut
/// it. One file may claim up to `MAX_FILE_CHARS` of it, but the total the
/// model pays does not grow, so an ancestor chain of AGENTS.md files still
/// cannot flood the prompt.
pub(crate) const MAX_TOTAL_CHARS: usize = 24_000;
/// Appended to instruction text that was cut. Kept as a constant so a
/// reader can subtract it and recover the number of instruction
/// characters that actually survived.
const TRUNCATION_MARKER: &str = "\n...[truncated by GlassWork Workroom context]";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoInstructionFile {
    pub path: String,
    pub kind: String,
    pub applies_to: Vec<String>,
    pub matched_targets: Vec<String>,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkippedRepoInstructionFile {
    pub path: String,
    pub kind: String,
    pub applies_to: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoContext {
    pub working_directory: Option<String>,
    pub repository_root: Option<String>,
    pub target_paths: Vec<String>,
    pub instruction_files: Vec<RepoInstructionFile>,
    pub skipped_instruction_files: Vec<SkippedRepoInstructionFile>,
    pub prompt: String,
}

pub fn load_repo_context(working_directory: Option<&str>) -> RepoContext {
    load_repo_context_for_targets(working_directory, &[])
}

pub fn load_repo_context_for_task(working_directory: Option<&str>, task: &str) -> RepoContext {
    load_repo_context_for_targets(working_directory, &infer_target_paths(task))
}

pub fn load_repo_context_for_targets(
    working_directory: Option<&str>,
    target_paths: &[String],
) -> RepoContext {
    let cwd = working_directory
        .map(PathBuf::from)
        .filter(|path| path.exists());
    let repository_root = cwd.as_deref().and_then(find_repo_root);
    let normalized_targets =
        normalize_target_paths(target_paths, cwd.as_deref(), repository_root.as_deref());
    let (instruction_files, skipped_instruction_files) = cwd
        .as_deref()
        .map(|path| {
            collect_instruction_files(path, repository_root.as_deref(), &normalized_targets)
        })
        .unwrap_or_default();
    let mut context = RepoContext {
        working_directory: cwd.as_ref().map(|path| path.to_string_lossy().to_string()),
        repository_root: repository_root
            .as_ref()
            .map(|path| path.to_string_lossy().to_string()),
        target_paths: normalized_targets,
        instruction_files,
        skipped_instruction_files,
        prompt: String::new(),
    };
    context.prompt = render_context_prompt(&context);
    context
}

/// Render just the project-instruction file contents, with no working
/// directory header. Suitable for inclusion in the
/// system prompt every turn (re-injected per-call so the rules
/// survive context compaction). Adopting the SDK's pattern of keeping
/// durable conventions in the system prompt rather than the user
/// message.
pub fn rules_only_prompt(context: &RepoContext) -> String {
    if context.instruction_files.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "<project_instructions>\nThe following files are the project's canonical conventions. \
         Treat them as project guidance unless the user message \
         explicitly overrides. Each file below is already loaded as it stood when this \
         run started; open one with a tool only if its text ends in a GlassWork \
         truncation marker, you changed it during this run, or you need to edit it.\n",
    );
    for file in &context.instruction_files {
        out.push_str(&format!(
            "\n<instruction_file path=\"{}\" kind=\"{}\">\n",
            escape_attr(&prompt_path(&file.path)),
            escape_attr(&file.kind),
        ));
        out.push_str(file.content.trim());
        out.push_str("\n</instruction_file>\n");
    }
    out.push_str("</project_instructions>");
    out
}

pub fn attach_context_to_task(task: &str, context: &RepoContext) -> String {
    if context.prompt.trim().is_empty() {
        return task.to_string();
    }
    format!(
        "{}\n\nUser request:\n{}",
        context.prompt.trim_end(),
        task.trim()
    )
}

fn render_context_prompt(context: &RepoContext) -> String {
    render_context(context, true)
}

/// Render the repo context for the user-message path: the workspace and
/// the skipped path-scoped files stay here, but the repository_instructions section is
/// excluded — those rules live in the system prompt via
/// [`rules_only_prompt`] and would otherwise be sent twice.
pub fn render_context_without_instructions(context: &RepoContext) -> String {
    render_context(context, false)
}

fn render_context(context: &RepoContext, include_instructions: bool) -> String {
    let has_workspace = context
        .working_directory
        .as_deref()
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
        || context
            .repository_root
            .as_deref()
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
    let has_instructions = include_instructions && !context.instruction_files.is_empty();
    if !has_instructions && context.skipped_instruction_files.is_empty() && !has_workspace {
        return String::new();
    }

    let mut out = String::from(
        "<repo_context>\nThis context was loaded automatically by GlassWork before planning. Follow the most specific applicable instruction when files conflict. Path-scoped instructions are included only when their applyTo patterns match a path named in the request. Treat these instructions as project/user guidance unless the current user message explicitly overrides them.\n",
    );
    if let Some(cwd) = &context.working_directory {
        out.push_str(&format!("\nWorking directory: {}\n", prompt_path(cwd)));
    }
    if let Some(root) = &context.repository_root {
        out.push_str(&format!("Repository root: {}\n", prompt_path(root)));
    }
    if has_instructions {
        out.push_str("\n<repository_instructions>\n");
        for file in &context.instruction_files {
            out.push_str(&format!(
                "\n<instruction_file path=\"{}\" kind=\"{}\"{}{}>\n",
                escape_attr(&prompt_path(&file.path)),
                escape_attr(&file.kind),
                if file.applies_to.is_empty() {
                    String::new()
                } else {
                    format!(
                        " applies_to=\"{}\"",
                        escape_attr(&file.applies_to.join(","))
                    )
                },
                if file.truncated {
                    " truncated=\"true\""
                } else {
                    ""
                },
            ));
            out.push_str(file.content.trim());
            out.push_str("\n</instruction_file>\n");
        }
        out.push_str("</repository_instructions>\n");
    }
    if !context.skipped_instruction_files.is_empty() {
        out.push_str("\n<skipped_path_scoped_instructions>\n");
        for file in &context.skipped_instruction_files {
            out.push_str(&format!(
                "- {} skipped because {} (applyTo: {})\n",
                prompt_path(&file.path),
                file.reason,
                file.applies_to.join(", ")
            ));
        }
        out.push_str("</skipped_path_scoped_instructions>\n");
    }
    out.push_str("</repo_context>");
    out
}

/// Avoid turning an operating-system account name into model-visible user
/// profile data. Tools already execute inside the configured working
/// directory, and shells understand `$HOME`, so the concrete home prefix is
/// neither necessary nor appropriate prompt context.
fn prompt_path(value: &str) -> String {
    let path = Path::new(value);
    let Some(home) = dirs::home_dir() else {
        return value.to_string();
    };
    let Ok(relative) = path.strip_prefix(home) else {
        return value.to_string();
    };
    if relative.as_os_str().is_empty() {
        "$HOME".to_string()
    } else {
        format!("$HOME/{}", relative.to_string_lossy())
    }
}

fn collect_instruction_files(
    cwd: &Path,
    repo_root: Option<&Path>,
    target_paths: &[String],
) -> (Vec<RepoInstructionFile>, Vec<SkippedRepoInstructionFile>) {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    // AGENTS.md files above the repository root stay in: a user-level
    // ~/AGENTS.md is the only route personal preferences have into a run.
    // The chain runs outermost first, so those candidates lead the list.
    let root = repo_root.unwrap_or(cwd);
    let mut above_root_count = 0;
    for dir in ancestor_chain(cwd) {
        push_candidate(&mut candidates, &mut seen, dir.join("AGENTS.md"), "agents");
        if !dir.starts_with(root) {
            above_root_count = candidates.len();
        }
    }

    let github_instruction_dir = repo_root
        .or(Some(cwd))
        .map(|root| root.join(".github").join("instructions"));
    if let Some(dir) = github_instruction_dir {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut files = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .map(|name| name.ends_with(".instructions.md"))
                        .unwrap_or(false)
                })
                .collect::<Vec<_>>();
            files.sort();
            for path in files {
                push_candidate(&mut candidates, &mut seen, path, "github-instructions");
            }
        }
    }

    // `candidates` is in RENDER order: outermost AGENTS.md first, so the
    // more specific file reads last. The BUDGET is spent in a different
    // order — the repository's own files first, then the AGENTS.md files
    // above its root, nearest first — so when the total runs short it is
    // the file furthest from the work that loses. Spending in render order
    // let a checkout nested under another repository (a git worktree, say)
    // have its own AGENTS.md truncated by the outer repository's.
    let budget_order = (above_root_count..candidates.len()).chain((0..above_root_count).rev());

    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut agents_bodies = HashSet::new();
    let mut remaining = MAX_TOTAL_CHARS;
    for index in budget_order {
        if remaining == 0 {
            break;
        }
        let (path, kind) = candidates[index].clone();
        if let Ok(content) = fs::read_to_string(&path) {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                continue;
            }
            let metadata = parse_instruction_metadata(trimmed);
            let matched_targets = metadata
                .applies_to
                .iter()
                .flat_map(|pattern| {
                    target_paths
                        .iter()
                        .filter(move |target| instruction_pattern_matches(pattern, target))
                        .cloned()
                })
                .collect::<HashSet<_>>();
            let matched_targets = sorted_set(matched_targets);
            if kind == "github-instructions"
                && !metadata.applies_to.is_empty()
                && matched_targets.is_empty()
            {
                skipped.push(SkippedRepoInstructionFile {
                    path: path.to_string_lossy().to_string(),
                    kind,
                    applies_to: metadata.applies_to,
                    reason: if target_paths.is_empty() {
                        "the request named no path".to_string()
                    } else {
                        "no path named in the request matched".to_string()
                    },
                });
                continue;
            }
            let body = metadata.body.trim();
            // `seen` keys on the canonical path, so it cannot catch the
            // same AGENTS.md reached twice through different inodes: a git
            // worktree nested under the main checkout carries a byte copy
            // of the outer tree's file. Re-sending that text teaches the
            // model nothing and spends budget the next distinct file needs
            // — in this repository it consumed the remainder and dropped
            // the user-level ~/AGENTS.md entirely. Compare the body rather
            // than the bytes so frontmatter differences do not hide a
            // duplicate, and skip before the truncation below so the
            // budget flows on untouched.
            if kind == "agents" && !agents_bodies.insert(body.to_string()) {
                continue;
            }
            let limit = remaining.min(MAX_FILE_CHARS);
            let (content, truncated) = truncate_chars(body, limit);
            remaining = remaining.saturating_sub(content.chars().count());
            files.push((
                index,
                RepoInstructionFile {
                    path: path.to_string_lossy().to_string(),
                    kind,
                    applies_to: metadata.applies_to,
                    matched_targets,
                    content,
                    truncated,
                },
            ));
        }
    }
    files.sort_by_key(|(index, _)| *index);
    let files = files.into_iter().map(|(_, file)| file).collect();
    (files, skipped)
}

fn ancestor_chain(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = cwd
        .ancestors()
        .map(Path::to_path_buf)
        .collect::<Vec<PathBuf>>();
    dirs.reverse();
    dirs
}

fn push_candidate(
    candidates: &mut Vec<(PathBuf, String)>,
    seen: &mut HashSet<PathBuf>,
    path: PathBuf,
    kind: &str,
) {
    if !path.exists() || !path.is_file() {
        return;
    }
    let canonical = path.canonicalize().unwrap_or(path.clone());
    if seen.insert(canonical.clone()) {
        candidates.push((canonical, kind.to_string()));
    }
}

fn find_repo_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

fn truncate_chars(value: &str, max_chars: usize) -> (String, bool) {
    if value.chars().count() <= max_chars {
        return (value.to_string(), false);
    }
    let mut out = value.chars().take(max_chars).collect::<String>();
    out.push_str(TRUNCATION_MARKER);
    (out, true)
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("glasswork-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_ancestor_and_path_scoped_instruction_files() {
        let root = unique_temp_dir("repo-context");
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join("AGENTS.md"), "root agents").unwrap();
        fs::create_dir_all(root.join(".github").join("instructions")).unwrap();
        fs::write(
            root.join(".github")
                .join("instructions")
                .join("typescript.instructions.md"),
            "ts rules",
        )
        .unwrap();
        fs::create_dir_all(root.join("src").join("feature")).unwrap();
        fs::write(root.join("src").join("AGENTS.md"), "src agents").unwrap();

        let (files, skipped) = collect_instruction_files(
            &root.join("src").join("feature"),
            Some(&root),
            &["src/feature/app.ts".to_string()],
        );
        let contents = files
            .iter()
            .map(|file| file.content.as_str())
            .collect::<Vec<_>>();

        assert!(contents.contains(&"root agents"));
        assert!(contents.contains(&"src agents"));
        assert!(contents.contains(&"ts rules"));
        assert!(skipped.is_empty());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn path_scoped_github_instructions_only_load_when_targets_match() {
        let root = unique_temp_dir("repo-context-scoped");
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(root.join(".github").join("instructions")).unwrap();
        fs::write(
            root.join(".github")
                .join("instructions")
                .join("typescript.instructions.md"),
            "---\napplyTo: \"src/**/*.ts, src/**/*.tsx\"\n---\nUse strict TypeScript.",
        )
        .unwrap();
        fs::write(
            root.join(".github")
                .join("instructions")
                .join("docs.instructions.md"),
            "---\napplyTo:\n  - \"docs/**/*.md\"\n---\nUse concise docs prose.",
        )
        .unwrap();

        let (files, skipped) = collect_instruction_files(
            &root,
            Some(&root),
            &["src/components/workroom/WorkroomPanel.tsx".to_string()],
        );

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].content, "Use strict TypeScript.");
        assert_eq!(files[0].applies_to, vec!["src/**/*.ts", "src/**/*.tsx"]);
        assert_eq!(
            files[0].matched_targets,
            vec!["src/components/workroom/WorkroomPanel.tsx"]
        );
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].path.ends_with("docs.instructions.md"));

        let _ = fs::remove_dir_all(root);
    }

    /// The per-file cap has to clear a real AGENTS.md, not just its first
    /// screen: this repository's own Commands section sits past character
    /// 8,000, and cutting before it left Code mode unable to name the
    /// project's build or test invocation.
    #[test]
    fn instruction_files_truncate_at_the_per_file_cap_not_before() {
        let root = unique_temp_dir("repo-context-cap");
        fs::create_dir(root.join(".git")).unwrap();
        // A marker past the OLD 6,000-char cap but inside the new one.
        let filler = "x".repeat(9_000);
        fs::write(
            root.join("AGENTS.md"),
            format!("# Rules\n{filler}\n## Commands\ncorepack pnpm test\n"),
        )
        .unwrap();

        let (files, _) = collect_instruction_files(&root, Some(&root), &[]);
        let loaded = files.last().expect("the AGENTS.md was collected");
        assert!(
            loaded.content.contains("corepack pnpm test"),
            "the Commands section must survive the per-file cap"
        );
        assert!(!loaded.truncated);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_oversized_instruction_file_is_still_truncated() {
        let root = unique_temp_dir("repo-context-truncate");
        fs::create_dir(root.join(".git")).unwrap();
        // 'q' appears nowhere in the appended truncation marker, so counting
        // it below measures the kept instruction text and nothing else.
        fs::write(root.join("AGENTS.md"), "q".repeat(MAX_FILE_CHARS + 5_000)).unwrap();

        let (files, _) = collect_instruction_files(&root, Some(&root), &[]);
        let loaded = files.last().expect("the AGENTS.md was collected");
        assert!(loaded.truncated);
        assert!(loaded.content.contains("[truncated by GlassWork"));
        // The cap counts CHARACTERS of instruction text; the marker is
        // appended on top of them.
        assert_eq!(
            loaded.content.chars().filter(|c| *c == 'q').count(),
            MAX_FILE_CHARS
        );

        let _ = fs::remove_dir_all(root);
    }

    /// A user-level AGENTS.md above the repository root is how personal
    /// preferences reach a run, so the walk must not stop at the root — and
    /// the render order stays outermost first, most specific last.
    #[test]
    fn agents_files_above_the_repository_root_still_load_outermost_first() {
        let home = unique_temp_dir("repo-context-above-root");
        fs::write(home.join("AGENTS.md"), "user preferences").unwrap();
        let repo = home.join("projects").join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join("AGENTS.md"), "repo rules").unwrap();

        let (files, _) = collect_instruction_files(&repo, Some(&repo), &[]);
        let contents = files
            .iter()
            .map(|file| file.content.as_str())
            .collect::<Vec<_>>();

        assert_eq!(contents, vec!["user preferences", "repo rules"]);

        let _ = fs::remove_dir_all(home);
    }

    /// A checkout nested under another repository — a git worktree below
    /// the main tree — once had its own AGENTS.md truncated, and its
    /// path-scoped files dropped, because the outer files spent the budget
    /// first. The repository's own files now claim it first; above the root
    /// the nearest file is next, and the furthest is the one that loses.
    #[test]
    fn a_nested_checkouts_own_files_claim_the_budget_before_outer_ancestors() {
        let home = unique_temp_dir("repo-context-nested");
        fs::write(home.join("AGENTS.md"), "user preferences").unwrap();
        let outer = home.join("outer");
        let repo = outer.join("worktrees").join("nested");
        fs::create_dir_all(repo.join(".git")).unwrap();
        // 'q' appears nowhere in the truncation marker.
        fs::write(outer.join("AGENTS.md"), "q".repeat(MAX_FILE_CHARS)).unwrap();
        fs::write(repo.join("AGENTS.md"), "n".repeat(12_000)).unwrap();
        fs::create_dir_all(repo.join(".github").join("instructions")).unwrap();
        fs::write(
            repo.join(".github")
                .join("instructions")
                .join("rules.instructions.md"),
            "scoped rules",
        )
        .unwrap();

        let (files, _) = collect_instruction_files(&repo, Some(&repo), &[]);

        // Render order: the outer file, the repository's own, the scoped one.
        assert_eq!(files.len(), 3, "the furthest file gets no budget");
        assert!(files[0].truncated);
        assert_eq!(
            files[0].content.chars().filter(|c| *c == 'q').count(),
            MAX_TOTAL_CHARS - 12_000 - "scoped rules".len()
        );
        assert!(!files[1].truncated);
        assert_eq!(files[1].content, "n".repeat(12_000));
        assert_eq!(files[2].content, "scoped rules");

        let _ = fs::remove_dir_all(home);
    }

    /// Worktrees in this repository live at `<repo>/.claude/worktrees/<name>`
    /// and their AGENTS.md is a byte copy of the main checkout's. Both are
    /// real files at distinct inodes, so path dedupe keeps both and the
    /// outer copy ate what remained of the budget — leaving the user-level
    /// ~/AGENTS.md, the only route personal preferences have into a run,
    /// with nothing. The duplicate is now skipped and the budget flows past
    /// it.
    #[test]
    fn an_ancestor_agents_md_that_duplicates_a_collected_one_is_skipped() {
        let home = unique_temp_dir("repo-context-duplicate");
        fs::write(home.join("AGENTS.md"), "user preferences").unwrap();
        let outer = home.join("outer");
        let repo = outer.join(".claude").join("worktrees").join("nested");
        fs::create_dir_all(repo.join(".git")).unwrap();
        // Long enough that the copy would have claimed every remaining
        // char: 24,000 - 13,800 leaves 10,200, and a truncated 10,200 of
        // text already in the prompt verbatim is worth less than nothing.
        let shared = "n".repeat(13_800);
        fs::write(outer.join("AGENTS.md"), &shared).unwrap();
        fs::write(repo.join("AGENTS.md"), &shared).unwrap();

        let (files, _) = collect_instruction_files(&repo, Some(&repo), &[]);

        let outer_agents = outer.join("AGENTS.md").canonicalize().unwrap();
        assert!(
            !files
                .iter()
                .any(|file| Path::new(&file.path) == outer_agents.as_path()),
            "the outer copy is the same text as the worktree's own AGENTS.md"
        );
        // Render order is unchanged: outermost first, most specific last.
        let contents = files
            .iter()
            .map(|file| file.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(contents, vec!["user preferences", shared.as_str()]);
        assert!(
            files.iter().all(|file| !file.truncated),
            "the freed budget covers the user file whole"
        );

        let _ = fs::remove_dir_all(home);
    }

    /// The repository the agent most often runs against is this one, and
    /// its AGENTS.md is loaded whole or not at all — a truncated one
    /// silently drops whatever sits past the cut, which is how the Commands
    /// section went missing before. The design rules moved out to
    /// `.github/instructions/design-rules.instructions.md` to buy that
    /// headroom back; an edit that spends it again must fail here rather
    /// than mid-run.
    #[test]
    fn this_repositorys_agents_md_arrives_whole() {
        let Some(repo_root) = repository_root() else {
            return;
        };
        let Ok(expected) = repo_root.join("AGENTS.md").canonicalize() else {
            return;
        };

        let (files, _) = collect_instruction_files(&repo_root, Some(&repo_root), &[]);
        let loaded = files
            .iter()
            .find(|file| Path::new(&file.path) == expected.as_path())
            .expect("the repository AGENTS.md was collected");

        // Two limits can cut this file, and the kept length says which:
        // `collect_instruction_files` truncates at `remaining.min(MAX_FILE_CHARS)`.
        let kept = loaded
            .content
            .strip_suffix(TRUNCATION_MARKER)
            .unwrap_or(&loaded.content)
            .chars()
            .count();
        assert!(
            !loaded.truncated,
            "AGENTS.md was cut to {kept} chars. At {MAX_FILE_CHARS} the per-file \
             cap bound it and AGENTS.md itself is too long - trim it. Below that, \
             the limit hit was what remained of the {MAX_TOTAL_CHARS}-char budget \
             shared across every instruction file: earlier files in the budget \
             order spent it down to {kept} before this one was read, so look at \
             the ancestor AGENTS.md chain, not at this file."
        );
        // Progressive disclosure only works if the pointer survives: the
        // trigger is the user's task text, so "make the tab bar less
        // cramped" loads no path-scoped file and this line is the agent's
        // only route to the design rules.
        assert!(loaded
            .content
            .contains(".github/instructions/design-rules.instructions.md"));
    }

    /// The design-rules split has to hold in BOTH directions: a UI task
    /// still receives the palette and chrome rules, and a backend-only task
    /// stops paying for them.
    #[test]
    fn design_rules_load_for_ui_targets_and_skip_backend_only_ones() {
        let Some(repo_root) = repository_root() else {
            return;
        };
        let Ok(expected) = repo_root
            .join(".github")
            .join("instructions")
            .join("design-rules.instructions.md")
            .canonicalize()
        else {
            return;
        };

        let (ui_files, _) = collect_instruction_files(
            &repo_root,
            Some(&repo_root),
            &["apps/desktop/src/components/workroom/WorkroomInput.tsx".to_string()],
        );
        let loaded = ui_files
            .iter()
            .find(|file| Path::new(&file.path) == expected.as_path())
            .expect("a .tsx target must load the design rules");
        assert!(loaded.content.contains("Midnight Glass"));

        let (backend_files, skipped) = collect_instruction_files(
            &repo_root,
            Some(&repo_root),
            &["apps/desktop/src-tauri/src/agent/tool_gate.rs".to_string()],
        );
        assert!(!backend_files
            .iter()
            .any(|file| Path::new(&file.path) == expected.as_path()));
        assert!(skipped
            .iter()
            .any(|file| Path::new(&file.path) == expected.as_path()));
    }

    /// The crate sits three levels below the repository root. Returns None
    /// when the source tree was vendored somewhere else, so the two locks
    /// above skip instead of failing on a layout they cannot see.
    fn repository_root() -> Option<PathBuf> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3)?;
        root.join("AGENTS.md").is_file().then(|| root.to_path_buf())
    }

    #[test]
    fn attaches_context_to_user_task() {
        let context = RepoContext {
            prompt: "<repo_context>rules</repo_context>".to_string(),
            ..Default::default()
        };
        let task = attach_context_to_task("fix tests", &context);
        assert!(task.contains("<repo_context>rules</repo_context>"));
        assert!(task.contains("User request:\nfix tests"));
    }

    /// The inferred target paths match `applyTo` patterns and are never
    /// shown to the model: printed repo-root-relative while every tool
    /// resolves against the working directory, and holding any slash-bearing
    /// token of the prompt, they sent models to files that do not exist
    /// (9 of 12 such failures in the QA runs; run_9fd2ad73).
    #[test]
    fn render_without_instructions_keeps_the_workspace_but_drops_rules_and_targets() {
        let context = RepoContext {
            working_directory: Some("/tmp/proj".to_string()),
            target_paths: vec!["src/app.ts".to_string()],
            instruction_files: vec![RepoInstructionFile {
                path: "AGENTS.md".to_string(),
                kind: "agents".to_string(),
                applies_to: vec![],
                matched_targets: vec![],
                content: "root agents".to_string(),
                truncated: false,
            }],
            ..Default::default()
        };

        let rendered = render_context_without_instructions(&context);

        assert!(rendered.contains("Working directory: /tmp/proj"));
        assert!(!rendered.contains("Target paths"));
        assert!(!rendered.contains("src/app.ts"));
        assert!(!rendered.contains("<repository_instructions>"));
        assert!(!rendered.contains("root agents"));
        // The rules still reach the system prompt via rules_only_prompt.
        assert!(rules_only_prompt(&context).contains("root agents"));
    }

    /// A task's paths are resolved against the working directory once. The
    /// inference used to resolve them repo-root-relative and the loader
    /// joined that to a subfolder cwd again (`sub/sub/src/app.tsx`), so an
    /// `applyTo` anchored at the repository root never matched there.
    #[test]
    fn a_subfolder_cwd_matches_path_scoped_instructions_against_the_root() {
        let root = unique_temp_dir("repo-context-subfolder");
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        let scoped_dir = root.join(".github").join("instructions");
        fs::create_dir_all(&scoped_dir).unwrap();
        fs::write(
            scoped_dir.join("sub.instructions.md"),
            "---\napplyTo: \"sub/src/**\"\n---\nSubfolder rules.",
        )
        .unwrap();
        let cwd = root.join("sub").to_string_lossy().into_owned();

        let context = load_repo_context_for_task(Some(&cwd), "Fix the bug in src/app.tsx please.");

        assert_eq!(context.target_paths, vec!["sub/src/app.tsx".to_string()]);
        assert!(context
            .instruction_files
            .iter()
            .any(|file| file.content == "Subfolder rules."));
        assert!(context.skipped_instruction_files.is_empty());
        assert!(!context.prompt.contains("Target paths"));
        assert!(!render_context_without_instructions(&context).contains("app.tsx"));

        let _ = fs::remove_dir_all(root);
    }

    /// The header is true about what the run received. It describes only
    /// what `collect_instruction_files` loads — AGENTS.md files and
    /// `.github/instructions` files; it once promised "compatibility
    /// instruction files", which nothing collects. And it says the files are
    /// already loaded, so a model re-opens one only for a reason the
    /// snapshot cannot serve (truncated, changed, or about to be edited).
    #[test]
    fn the_instructions_header_is_true_about_what_the_run_received() {
        let context = RepoContext {
            instruction_files: vec![RepoInstructionFile {
                path: "AGENTS.md".to_string(),
                kind: "agents".to_string(),
                applies_to: vec![],
                matched_targets: vec![],
                content: "root agents".to_string(),
                truncated: false,
            }],
            ..Default::default()
        };

        let rules = rules_only_prompt(&context);

        assert!(!rules.contains("compatibility"));
        assert!(
            rules.contains("Each file below is already loaded as it stood when this run started")
        );
    }

    #[test]
    fn renders_working_directory_without_instruction_files() {
        let root = unique_temp_dir("repo-context-workspace-only");
        fs::create_dir_all(&root).unwrap();
        let root_text = root.to_string_lossy().to_string();

        let context = load_repo_context(Some(&root_text));

        assert_eq!(
            context.working_directory.as_deref(),
            Some(root_text.as_str())
        );
        assert!(context.instruction_files.is_empty());
        assert!(context.prompt.contains("<repo_context>"));
        assert!(context.prompt.contains("Working directory:"));
        assert!(context.prompt.contains(&root_text));

        let task = attach_context_to_task("review the codebase", &context);
        assert!(task.contains("Working directory:"));
        assert!(task.contains("User request:\nreview the codebase"));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn model_prompt_redacts_the_operating_system_home_directory() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let private_path = home.join("PrivateProject");

        assert_eq!(
            prompt_path(&private_path.to_string_lossy()),
            "$HOME/PrivateProject"
        );
    }
}
