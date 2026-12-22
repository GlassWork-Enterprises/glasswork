//! Cross-platform project content search.
//!
//! File search is an agent capability, not a thin wrapper around a Unix
//! executable. Keeping traversal, matching, limits, and output here gives the
//! `search` facade the same contract on Windows, macOS, and Linux.

use crate::security::sandbox::SandboxedFs;
use regex::Regex;
use std::borrow::Cow;
use std::collections::BTreeMap;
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

/// How many skipped files the summary names, so the agent can open them.
const MAX_NAMED_FILES: usize = 5;

/// Why a file the caller may read was not searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SkippedKind {
    Word,
    Excel,
    PowerPoint,
    Pdf,
    OtherBinary,
    TooLarge,
    Unreadable,
    Link,
}

impl SkippedKind {
    /// The kind of a file whose content is not plain text.
    fn of_binary(path: &Path) -> Self {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" => Self::Word,
            "xls" | "xlsx" | "xlsm" | "xlsb" | "xltx" | "xltm" => Self::Excel,
            "ppt" | "pptx" | "pptm" | "pot" | "potx" | "potm" | "ppsx" => Self::PowerPoint,
            "pdf" => Self::Pdf,
            _ => Self::OtherBinary,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Word => "Word",
            Self::Excel => "Excel",
            Self::PowerPoint => "PowerPoint",
            Self::Pdf => "PDF",
            Self::OtherBinary => "other binary",
            Self::TooLarge => "too large",
            Self::Unreadable => "unreadable",
            Self::Link => "links (not followed)",
        }
    }

    /// Whether the summary names the file: only kinds `inspect` can open.
    fn is_named(self) -> bool {
        !matches!(self, Self::OtherBinary | Self::Unreadable | Self::Link)
    }
}

/// What one search did not look at. A file the sandbox blocks is never
/// counted or named here: only `protected` records that one was met.
#[derive(Debug, Default)]
struct Skipped {
    files: BTreeMap<SkippedKind, usize>,
    named: Vec<PathBuf>,
    folders: BTreeMap<String, usize>,
    unreadable_folders: usize,
    protected: bool,
}

impl Skipped {
    fn file(&mut self, kind: SkippedKind, path: &Path) {
        *self.files.entry(kind).or_default() += 1;
        if kind.is_named() && self.named.len() < MAX_NAMED_FILES {
            self.named.push(path.to_path_buf());
        }
    }

    /// The bracketed line under a result, or `None` when nothing was skipped.
    fn summary(&self, documents_via_inspect: bool) -> Option<String> {
        let mut parts = Vec::new();
        if !self.files.is_empty() {
            let counts: Vec<String> = self
                .files
                .iter()
                .map(|(kind, count)| format!("{count} {}", kind.label()))
                .collect();
            parts.push(format!("files: {}", counts.join(", ")));
        }
        if !self.folders.is_empty() {
            let names: Vec<String> = self
                .folders
                .iter()
                .map(|(name, count)| match count {
                    1 => name.clone(),
                    _ => format!("{name} ({count})"),
                })
                .collect();
            parts.push(format!("folders: {}", names.join(", ")));
        }
        if self.unreadable_folders > 0 {
            parts.push(format!("unreadable folders: {}", self.unreadable_folders));
        }
        if parts.is_empty() {
            return None;
        }
        let mut summary = format!("[not searched: {}.", parts.join("; "));
        if !self.named.is_empty() {
            let named_kinds: usize = self
                .files
                .iter()
                .filter(|(kind, _)| kind.is_named())
                .map(|(_, count)| count)
                .sum();
            let names: Vec<String> = self
                .named
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            // `inspect` refuses a DOCX and redirects to `open_docx`; saying so
            // here saves the agent that turn.
            summary.push_str(if !documents_via_inspect {
                " This mode's inspect opens text files only. Skipped: "
            } else if self.files.contains_key(&SkippedKind::Word) {
                " Open these with inspect (Word: open_docx): "
            } else {
                " Open these with inspect: "
            });
            summary.push_str(&names.join(", "));
            if named_kinds > names.len() {
                summary.push_str(&format!(" and {} more", named_kinds - names.len()));
            }
            summary.push('.');
        }
        summary.push(']');
        Some(summary)
    }
}

/// What a search found and what it did not look at. Callers decide what
/// counts as evidence from [`has_matches`](Self::has_matches), never from
/// the rendered text.
#[derive(Debug)]
pub(crate) struct FileSearchReport {
    matches: Vec<String>,
    skipped: Skipped,
}

impl FileSearchReport {
    pub(crate) fn has_matches(&self) -> bool {
        !self.matches.is_empty()
    }

    /// The text the agent reads. `documents_via_inspect` says whether this
    /// profile's `inspect` opens documents, so the summary never sends the
    /// agent to a read its profile refuses.
    pub(crate) fn render(&self, documents_via_inspect: bool) -> String {
        let mut lines = self.matches.clone();
        if self.matches.len() == MAX_MATCHES {
            lines.push(format!("[showing first {MAX_MATCHES} matches]"));
        }
        let summary = self.skipped.summary(documents_via_inspect);
        if self.matches.is_empty() {
            lines.push(if summary.is_some() || self.skipped.protected {
                "No matches found in the files searched. Some files were not searched, so the text may still exist.".to_string()
            } else {
                "No matches found".to_string()
            });
            if self.skipped.protected {
                lines.push("[protected files are not searched]".to_string());
            }
        }
        lines.extend(summary);
        lines.join("\n")
    }
}

/// Search `root` for `pattern`, returning matching lines and what was
/// skipped.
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
) -> Result<FileSearchReport, String> {
    fs.authorize_path(root, crate::security::sandbox::FileOperation::List)?;
    if !root.exists() {
        return Err(format!("Search path does not exist: {}", root.display()));
    }
    let matcher = Regex::new(pattern).map_err(|error| {
        format!("Invalid search pattern: {error}. File search uses Rust regex; escape literal metacharacters (e.g. foo\\( to find foo().")
    })?;
    let include_matcher = include.map(glob_regex).transpose()?;
    let mut skipped = Skipped::default();
    let mut files = collect_files(fs, root, include_matcher.as_ref(), &mut skipped)?;
    files.sort();

    let mut matches = Vec::new();
    for path in files {
        // Skip rather than fail: one protected file inside an allowed tree
        // must not make the whole search useless.
        if !fs.may_read(&path) {
            skipped.protected = true;
            continue;
        }
        let text = match read_plain_text(&path) {
            Ok(text) => text,
            Err(kind) => {
                skipped.file(kind, &path);
                continue;
            }
        };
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
                return Ok(FileSearchReport { matches, skipped });
            }
        }
    }
    Ok(FileSearchReport { matches, skipped })
}

/// A plain-text file's content, or why it cannot be searched as text.
fn read_plain_text(path: &Path) -> Result<String, SkippedKind> {
    // A PDF's text sits in compressed streams, so a PDF without a NUL byte
    // is no more searchable as text than one with.
    if SkippedKind::of_binary(path) == SkippedKind::Pdf {
        return Err(SkippedKind::Pdf);
    }
    let metadata = std::fs::metadata(path).map_err(|_| SkippedKind::Unreadable)?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(SkippedKind::TooLarge);
    }
    let bytes = std::fs::read(path).map_err(|_| SkippedKind::Unreadable)?;
    if bytes.contains(&0) {
        return Err(SkippedKind::of_binary(path));
    }
    Ok(match String::from_utf8_lossy(&bytes) {
        Cow::Borrowed(_) => String::from_utf8(bytes).unwrap_or_default(),
        Cow::Owned(text) => text,
    })
}

/// Finder's folder settings and Office's `~$` lock files are not content.
fn is_system_file(name: &str) -> bool {
    name == ".DS_Store" || name.starts_with("~$")
}

fn name_matches(include: Option<&Regex>, path: &Path) -> bool {
    include.is_none_or(|include| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| include.is_match(name))
    })
}

/// Every file under `root` that `include` admits. Links and folders that
/// are not entered go into `skipped`, unless the sandbox blocks them.
fn collect_files(
    fs: &SandboxedFs,
    root: &Path,
    include: Option<&Regex>,
    skipped: &mut Skipped,
) -> Result<Vec<PathBuf>, String> {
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
        return Ok(if name_matches(include, root) {
            vec![root.to_path_buf()]
        } else {
            Vec::new()
        });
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
            Err(_) => {
                if fs.may_read(&directory) {
                    skipped.unreadable_folders += 1;
                } else {
                    skipped.protected = true;
                }
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                // A link to a folder could hold a match under any name.
                if name_matches(include, &path) || path.is_dir() {
                    if fs.may_read(&path) {
                        skipped.file(SkippedKind::Link, &path);
                    } else {
                        skipped.protected = true;
                    }
                }
                continue;
            }
            if file_type.is_dir() {
                if is_skipped_directory(&directory, &entry.file_name()) {
                    if fs.may_read(&path) {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        *skipped.folders.entry(name).or_default() += 1;
                    } else {
                        skipped.protected = true;
                    }
                    continue;
                }
                directories.push(path);
            } else if file_type.is_file()
                && name_matches(include, &path)
                && !is_system_file(&entry.file_name().to_string_lossy())
            {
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

    fn search(
        fs: &SandboxedFs,
        root: &Path,
        pattern: &str,
        include: Option<&str>,
    ) -> Result<String, String> {
        super::search(fs, root, pattern, include).map(|report| report.render(true))
    }

    fn search_all(root: &Path, pattern: &str) -> String {
        search(&SandboxedFs::unrestricted(), root, pattern, None).expect("search succeeds")
    }

    /// Skipped files are counted by kind and named, with matches or without.
    #[test]
    fn skipped_files_and_folders_are_reported() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        for name in ["a.docx", "b.docx", "model.xlsx", "deck.pptx", "logo.png"] {
            std::fs::write(root.join(name), b"PK\0needle").expect("write binary");
        }
        // This PDF holds no NUL byte: its extension decides.
        std::fs::write(root.join("letter.pdf"), "%PDF-1.7 needle").expect("write pdf");
        std::fs::write(root.join("~$a.docx"), b"\0").expect("write lock file");
        std::fs::write(root.join(".DS_Store"), b"\0").expect("write finder file");
        let large = std::fs::File::create(root.join("large.log")).expect("create large");
        large.set_len(MAX_FILE_BYTES + 1).expect("size large");
        std::fs::create_dir(root.join("node_modules")).expect("create folder");

        let none = search_all(root, "absent");
        assert!(
            none.starts_with("No matches found in the files searched."),
            "{none}"
        );
        let counts = "[not searched: files: 2 Word, 1 Excel, 1 PowerPoint, 1 PDF, \
                      1 other binary, 1 too large; folders: node_modules.";
        assert!(none.contains(counts), "{none}");
        assert!(
            none.contains("Open these with inspect (Word: open_docx): "),
            "{none}"
        );
        assert!(none.contains("a.docx"), "{none}");
        assert!(none.contains(" and 1 more."), "{none}");

        std::fs::write(root.join("memo.txt"), "needle\n").expect("write memo");
        let found = search_all(root, "needle");
        assert!(found.contains("memo.txt:1:needle"), "{found}");
        assert!(found.contains(counts), "{found}");
    }

    /// Code's inspect opens no documents, so its summary must not say so.
    #[test]
    fn the_summary_follows_what_the_profiles_inspect_opens() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("a.docx"), b"PK\0").expect("write docx");
        let report = super::search(
            &SandboxedFs::unrestricted(),
            directory.path(),
            "absent",
            None,
        )
        .expect("search succeeds");
        assert!(!report.has_matches());
        let output = report.render(false);
        assert!(!output.contains("Open these with"), "{output}");
        assert!(output.contains("a.docx"), "{output}");
    }

    #[test]
    fn an_include_glob_limits_the_counts() {
        let directory = tempfile::tempdir().expect("tempdir");
        for name in ["a.docx", "logo.png"] {
            std::fs::write(directory.path().join(name), b"PK\0").expect("write binary");
        }
        let run = |include| {
            search(
                &SandboxedFs::unrestricted(),
                directory.path(),
                "absent",
                Some(include),
            )
            .expect("search succeeds")
        };
        assert_eq!(run("*.rs"), "No matches found");
        let output = run("*.docx");
        assert!(output.contains("files: 1 Word."), "{output}");
    }

    /// A blocked file is never named or counted: the result says only that
    /// protected files are not searched.
    #[test]
    fn a_blocked_file_is_never_named_or_counted() {
        let directory = tempfile::tempdir().expect("tempdir");
        let blocked = directory.path().join("id_rsa");
        std::fs::write(&blocked, b"needle\0").expect("write key");
        assert!(!SandboxedFs::unrestricted().may_read(&blocked));

        let output = search_all(directory.path(), "needle");
        assert!(!output.contains("id_rsa"), "{output}");
        assert!(!output.contains("not searched: "), "{output}");
        assert!(
            output.ends_with("[protected files are not searched]"),
            "{output}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_and_links_are_counted() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("tempdir");
        let locked = directory.path().join("locked.txt");
        std::fs::write(&locked, "needle\n").expect("write locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("lock");
        std::os::unix::fs::symlink(&locked, directory.path().join("link.txt")).expect("link");
        let output = search_all(directory.path(), "needle");
        assert!(
            output.contains("files: 1 unreadable, 1 links (not followed)."),
            "{output}"
        );
    }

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
        assert!(output.contains(".venv"), "{output}");
        let found: Vec<&str> = output
            .lines()
            .filter(|line| !line.starts_with("[not searched: "))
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
            search_all(directory.path(), "needle"),
            "No matches found in the files searched. Some files were not searched, so the \
             text may still exist.\n\
             [not searched: files: 1 other binary; folders: node_modules.]"
        );
    }
}
