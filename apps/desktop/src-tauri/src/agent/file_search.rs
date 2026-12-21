//! Cross-platform project content search.
//!
//! File search is an agent capability, not a thin wrapper around a Unix
//! executable. Keeping traversal, matching, limits, and output here gives the
//! `search` facade the same contract on Windows, macOS, and Linux.

use crate::security::sandbox::SandboxedFs;
use regex::Regex;
use std::path::{Path, PathBuf};

const MAX_MATCHES: usize = 50;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Dependency, environment, build and cache trees, skipped by name at any
/// depth. The walk sorts every path and stops at `MAX_MATCHES`, so a tree
/// like these that sorts early fills the cap before the project's code.
const SKIPPED_DIRECTORIES: [&str; 13] = [
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    ".glasswork_python",
    ".venv",
    "venv",
    ".next",
    ".pnpm-store",
    "coverage",
];

/// Directories skipped only under a named parent: `(parent, child)`.
/// `.claude/worktrees` holds whole copies of the repository (in GlassWork's
/// own checkout, 27,450 files that sort ahead of the real code), while the
/// rest of `.claude` (commands, skills, settings) is project config a search
/// should still reach.
const SKIPPED_NESTED_DIRECTORIES: [(&str, &str); 1] = [(".claude", "worktrees")];

/// Search `root` for `pattern`, returning matching lines.
///
/// `fs` is the enforcement boundary, not a formality. Every candidate file
/// is checked before it is opened, so a search rooted at an allowed
/// directory still cannot return the contents of a blocked file that
/// happens to live inside it. This tool previously did no sandbox check at
/// all and was absent from the gate's path table, which made it the one
/// read surface that could return `~/.ssh/id_rsa` while `inspect` refused.
pub(crate) fn search(
    fs: &SandboxedFs,
    root: &Path,
    pattern: &str,
    include: Option<&str>,
) -> Result<String, String> {
    fs.authorize_path(root, crate::security::sandbox::FileOperation::List)?;
    if !root.exists() {
        return Err(format!("Search path does not exist: {}", root.display()));
    }
    let matcher = Regex::new(pattern).map_err(|error| {
        format!("Invalid search pattern: {error}. File search uses Rust regex; escape literal metacharacters (e.g. foo\\( to find foo().")
    })?;
    let include_matcher = include.map(glob_regex).transpose()?;
    let mut files = collect_files(root)?;
    files.sort();

    let mut matches = Vec::new();
    for path in files {
        // Skip rather than fail: one protected file inside an allowed tree
        // must not make the whole search useless.
        if !fs.may_read(&path) {
            continue;
        }
        if include_matcher.as_ref().is_some_and(|include| {
            !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| include.is_match(name))
        }) {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (line_index, line) in text.lines().enumerate() {
            if !matcher.is_match(line) {
                continue;
            }
            matches.push(format!(
                "{}:{}:{}",
                path.display(),
                line_index + 1,
                truncate_line(line)
            ));
            if matches.len() == MAX_MATCHES {
                return Ok(format!(
                    "{}\n[showing first {MAX_MATCHES} matches]",
                    matches.join("\n")
                ));
            }
        }
    }

    if matches.is_empty() {
        Ok("No matches found".to_string())
    } else {
        Ok(matches.join("\n"))
    }
}

fn collect_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    // Unreadable entries below the root are skipped, but a root that cannot
    // be read at all would otherwise answer "No matches found".
    if root.is_file() {
        std::fs::File::open(root).map_err(|error| {
            format!(
                "Could not read {}: {}",
                root.display(),
                crate::utils::describe_read_error(&error)
            )
        })?;
        return Ok(vec![root.to_path_buf()]);
    }
    if !root.is_dir() {
        return Err(format!(
            "Search path is not a file or directory: {}",
            root.display()
        ));
    }

    let mut files = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if directory == root => {
                return Err(format!(
                    "Could not list {}: {}",
                    root.display(),
                    crate::utils::describe_read_error(&error)
                ))
            }
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if is_skipped_directory(&directory, &entry.file_name()) {
                    continue;
                }
                directories.push(path);
            } else if file_type.is_file() {
                files.push(path);
            }
        }
    }
    Ok(files)
}

fn is_skipped_directory(parent: &Path, name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    SKIPPED_DIRECTORIES.contains(&name)
        || SKIPPED_NESTED_DIRECTORIES
            .iter()
            .any(|(skipped_parent, child)| {
                name == *child
                    && parent
                        .file_name()
                        .is_some_and(|parent| parent == std::ffi::OsStr::new(skipped_parent))
            })
}

/// A file-name glob: `*`, `?` and `{a,b}` alternation (`*.{ts,tsx}`, the
/// spelling shells and editors use). Everything else is literal.
fn glob_regex(glob: &str) -> Result<Regex, String> {
    let mut pattern = String::from("^");
    let mut open_braces = 0usize;
    for character in glob.chars() {
        match character {
            '*' => pattern.push_str(".*"),
            '?' => pattern.push('.'),
            '{' => {
                open_braces += 1;
                pattern.push_str("(?:");
            }
            ',' if open_braces > 0 => pattern.push('|'),
            '}' if open_braces > 0 => {
                open_braces -= 1;
                pattern.push(')');
            }
            other => pattern.push_str(&regex::escape(&other.to_string())),
        }
    }
    if open_braces > 0 {
        return Err(format!("Invalid include glob: unclosed '{{' in {glob}"));
    }
    pattern.push('$');
    Regex::new(&pattern).map_err(|error| format!("Invalid include glob: {error}"))
}

fn truncate_line(line: &str) -> String {
    const MAX_CHARS: usize = 1_000;
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root the walk cannot list is an error the agent can act on, not
    /// "No matches found"; macOS answers a privacy-blocked folder this way.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_root_is_an_error_not_no_matches() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path().join("locked");
        std::fs::create_dir(&root).expect("create root");
        std::fs::write(root.join("memo.txt"), "Revenue: 42\n").expect("write memo");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).expect("lock");
        let result = search(&SandboxedFs::unrestricted(), &root, "Revenue", None);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).expect("unlock");
        let error = result.expect_err("an unlistable root must not read as no matches");
        assert!(error.starts_with("Could not list "), "{error}");
    }

    #[test]
    fn searches_files_without_an_external_executable() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("memo.txt"), "alpha\nRevenue: 42\n")
            .expect("write memo");
        std::fs::write(directory.path().join("skip.md"), "Revenue: 10\n").expect("write markdown");

        let output = search(
            &SandboxedFs::unrestricted(),
            directory.path(),
            "Revenue: \\d+",
            Some("*.txt"),
        )
        .expect("search succeeds");
        assert!(output.contains("memo.txt:2:Revenue: 42"));
        assert!(!output.contains("skip.md"));
    }

    #[test]
    fn literal_function_names_require_escaped_regex_metacharacters() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("import.rs"),
            "model_import_warnings(\nread_worksheet_charts(\n",
        )
        .unwrap();
        for name in ["model_import_warnings", "read_worksheet_charts"] {
            let error = search(
                &SandboxedFs::unrestricted(),
                directory.path(),
                &format!("{name}("),
                None,
            )
            .unwrap_err();
            assert!(error.contains("escape literal metacharacters"));
            let result = search(
                &SandboxedFs::unrestricted(),
                directory.path(),
                &format!(r"{name}\("),
                None,
            )
            .unwrap();
            assert!(result.contains(&format!("{name}(")));
        }
    }

    /// run_1446cd91 searched `describe\(|it\(|test\(` with include
    /// `*.{ts,tsx,js,mjs,cjs}` and got "No matches found" although
    /// test/notes.test.ts held `describe(`: the braces were matched as
    /// literal text.
    #[test]
    fn include_globs_take_brace_alternation() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tests = directory.path().join("test");
        std::fs::create_dir(&tests).expect("create test dir");
        std::fs::write(
            tests.join("notes.test.ts"),
            "import { add } from '../src/notes';\ndescribe('notes', () => {});\n",
        )
        .expect("write test");
        std::fs::write(tests.join("notes.md"), "describe(the plan)\n").expect("write notes");
        std::fs::write(tests.join("helper.mjs"), "test('x', () => {});\n").expect("write mjs");

        let output = search(
            &SandboxedFs::unrestricted(),
            directory.path(),
            r"describe\(|it\(|test\(",
            Some("*.{ts,tsx,js,mjs,cjs}"),
        )
        .expect("search succeeds");
        assert!(output.contains("notes.test.ts:2:describe("), "{output}");
        assert!(output.contains("helper.mjs:1:test("), "{output}");
        assert!(!output.contains("notes.md"), "{output}");

        assert!(
            glob_regex("*.{ts,tsx").is_err(),
            "an unclosed brace is refused"
        );
        let literal = glob_regex("a,b}.txt").expect("commas and braces outside are literal");
        assert!(literal.is_match("a,b}.txt"));
    }

    /// Environment, build and worktree trees are skipped; the rest of
    /// `.claude` (commands, skills, settings) is still searched.
    #[test]
    fn skips_environment_build_and_worktree_directories() {
        let directory = tempfile::tempdir().expect("tempdir");
        let write = |relative: &str| {
            let path = directory.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).expect("create parent");
            std::fs::write(path, "needle\n").expect("write file");
        };
        for skipped in [
            ".venv/lib/site.py",
            "venv/lib/site.py",
            ".next/server/page.js",
            ".pnpm-store/v3/index.js",
            "coverage/index.html",
            ".claude/worktrees/lane/src/main.ts",
        ] {
            write(skipped);
        }
        write(".claude/commands/review.md");
        write("src/main.ts");
        write("worktrees/notes.md");

        let output = search(
            &SandboxedFs::unrestricted(),
            directory.path(),
            "needle",
            None,
        )
        .unwrap();
        let found: Vec<&str> = output
            .lines()
            .map(|line| line.trim_end_matches(":1:needle"))
            .collect();
        let suffixes = ["review.md", "main.ts", "notes.md"];
        assert_eq!(found.len(), suffixes.len(), "{output}");
        for suffix in suffixes {
            assert!(found.iter().any(|path| path.ends_with(suffix)), "{output}");
        }
        let shown = |relative: &[&str]| {
            let path: PathBuf = relative.iter().collect();
            output.contains(&path.display().to_string())
        };
        assert!(!shown(&["worktrees", "lane"]), "{output}");
        assert!(shown(&[".claude", "commands", "review.md"]), "{output}");
    }

    #[test]
    fn skips_binary_and_dependency_directories() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("binary.bin"), b"needle\0bytes")
            .expect("write binary");
        let dependencies = directory.path().join("node_modules");
        std::fs::create_dir(&dependencies).expect("create dependencies");
        std::fs::write(dependencies.join("index.js"), "needle").expect("write dependency");

        assert_eq!(
            search(
                &SandboxedFs::unrestricted(),
                directory.path(),
                "needle",
                None
            )
            .unwrap(),
            "No matches found"
        );
    }
}
