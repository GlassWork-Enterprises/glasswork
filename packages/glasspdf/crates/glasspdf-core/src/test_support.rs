//! Test machinery the corpus shares: a child-process runner with a
//! deadline, and block-mean render goldens. It lives apart from the tests
//! so it moves with them when GlassPDF leaves the desktop crate.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ops::Range;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Every `.rs` file under `src/<dir>`, submodule directories included,
/// for the source locks: a flat `read_dir` would skip `write/`.
pub(super) fn rust_sources(dir: &str) -> Vec<PathBuf> {
    let mut pending = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(dir)];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().and_then(|value| value.to_str()) == Some("rs") {
                files.push(path);
            }
        }
    }
    assert!(!files.is_empty(), "no Rust sources under src/{dir}");
    files.sort();
    files
}

/// The production text of one source file, for the source locks: the file
/// minus each top-level `#[cfg(test)]` inline module. A `#[cfg(test)]` on a
/// `mod name;` declaration or a `use` removes nothing, and production code
/// after a test module is kept; cutting at the first `#[cfg(test)]` skipped
/// both. Each skip ends at the module's closing `}` in column 0, where
/// rustfmt (`cargo fmt --check` in CI) puts it.
pub(super) fn production_source(source: &str) -> String {
    let mut production = String::new();
    let mut lines = source.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let opens_test_module = line.trim_end() == "#[cfg(test)]"
            && lines.peek().is_some_and(|next| opens_inline_module(next));
        if opens_test_module {
            for skipped in lines.by_ref() {
                if skipped.trim_end() == "}" {
                    break;
                }
            }
        } else {
            production.push_str(line);
        }
    }
    production
}

/// One `fn` item with a body, for the per-function source locks.
pub(super) struct RustFn {
    /// `""`, `pub`, `pub(crate)`, `pub(super)`, ...
    pub visibility: String,
    pub name: String,
    /// A `#[cfg(test)]` among the attributes right above it.
    pub test_only: bool,
    /// From the `fn` line to the closing brace, both included.
    pub text: String,
}

/// Every `fn` with a body in rustfmt-formatted `source`, nested ones
/// included. rustfmt closes a body with a `}` at the indentation of its
/// `fn` line, which is where each text ends; an empty body stays on the
/// `fn` line as `{}`. Bodiless declarations (trait methods) are skipped.
pub(super) fn functions(source: &str) -> Vec<RustFn> {
    let item = regex::Regex::new(
        r"^(\s*)((?:pub(?:\([^)]*\))?\s+)?)(?:(?:const|async|unsafe)\s+)*fn\s+(\w+)",
    )
    .unwrap();
    let lines: Vec<&str> = source.lines().collect();
    let mut found = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        let Some(capture) = item.captures(line) else {
            continue;
        };
        let close = format!("{}}}", &capture[1]);
        let Some(open) = (start..lines.len()).find(|&index| {
            let line = lines[index].trim_end();
            line.ends_with('{') || line.ends_with(';') || line.ends_with("{}")
        }) else {
            continue;
        };
        let end = match lines[open].trim_end() {
            line if line.ends_with("{}") => open,
            line if line.ends_with(';') => continue,
            _ => match (open + 1..lines.len()).find(|&index| lines[index] == close) {
                Some(end) => end,
                None => continue,
            },
        };
        let test_only = lines[..start]
            .iter()
            .rev()
            .take_while(|line| line.trim_start().starts_with("#["))
            .any(|line| line.trim() == "#[cfg(test)]");
        found.push(RustFn {
            visibility: capture[2].trim().to_string(),
            name: capture[3].to_string(),
            test_only,
            text: lines[start..=end].join("\n"),
        });
    }
    found
}

/// `mod name {` with an optional `pub`/`pub(...)`, in column 0.
fn opens_inline_module(line: &str) -> bool {
    if line.starts_with(char::is_whitespace) {
        return false;
    }
    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["mod", _, "{"] => true,
        [visibility, "mod", _, "{"] => visibility.starts_with("pub"),
        _ => false,
    }
}

/// Set in a child's environment: the test it names does its work
/// in-process instead of spawning another child.
const CHILD_ENV: &str = "GLASSPDF_TEST_CHILD";
/// Test-only hook: a child sleeps this many seconds before its work, so a
/// test can prove the deadline reports a stall as a hang.
pub(super) const CHILD_STALL_ENV: &str = "GLASSPDF_TEST_CHILD_STALL_SECS";
pub(super) const STALL_MARKER: &str = "CHILD STALLING";
/// A child that could not reach PDFium exits with this, never with 0.
pub(super) const UNVERIFIED_EXIT: i32 = 3;
/// How long a child may take to make its first progress: process start,
/// the debug test binary's load and PDFium's, which a loaded machine has
/// stretched past a 5 s stall deadline. [`run_child`]'s deadline runs only
/// from that first progress on.
pub(super) const STARTUP_ALLOWANCE: Duration = Duration::from_secs(120);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ChildOutcome {
    /// Exited on its own: 0 green, 101 a failed assertion or panic,
    /// [`UNVERIFIED_EXIT`] no PDFium.
    Exited(i32),
    /// Ended by a signal it did not get from us (an abort, a segfault),
    /// as the platform describes the status.
    Crashed(String),
    /// Went the deadline without progress, so it was killed (SIGKILL on
    /// Unix). See [`run_child`] for what counts as progress.
    Hung,
}

pub(super) struct ChildRun {
    pub outcome: ChildOutcome,
    /// Everything the child wrote to stdout and stderr, in order.
    pub output: String,
    pub elapsed: Duration,
}

pub(super) fn is_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

pub(super) fn stall_if_asked() {
    let stall = std::env::var(CHILD_STALL_ENV)
        .ok()
        .and_then(|value| value.parse::<u64>().ok());
    if let Some(seconds) = stall {
        eprintln!("{STALL_MARKER} for {seconds}s");
        std::thread::sleep(Duration::from_secs(seconds));
    }
}

/// Runs one test of this binary in a fresh process and kills it once it
/// has gone `deadline` without progress. A native hang, abort or segfault
/// inside PDFium then fails only the child, and the parent reports which
/// one it was.
///
/// The deadline starts at the child's first progress, and until then
/// [`STARTUP_ALLOWANCE`] bounds the wait, so a slow start is not a stall.
/// With no `progress_marker`, progress is the first output (libtest's
/// `running 1 test`), and the deadline bounds the rest of the run. With
/// one, it restarts at each new line of output carrying the marker, so a
/// child that reports each unit of work (the hostile-input corpus prints a
/// case line as each case starts and ends) is judged per unit, not by a
/// total that would grow with the batch and the runner's speed. Other
/// output never restarts it, so a child hung in a loop that logs a warning
/// on every turn is still killed.
///
/// The child inherits this environment, the PDFium library variables
/// included. Output goes to a file rather than a pipe, so a chatty child
/// cannot block on a full pipe and pass for a hung one.
pub(super) fn run_child(
    test_name: &str,
    env: &[(&str, &str)],
    deadline: Duration,
    progress_marker: Option<&str>,
) -> ChildRun {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("child.log");
    let file = std::fs::File::create(&log).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test_name, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(file.try_clone().unwrap())
        .stderr(file);
    let started = Instant::now();
    let mut child = command.spawn().unwrap();
    let mut written = 0;
    let mut marks = 0;
    let mut last_progress: Option<Instant> = None;
    let outcome = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break match status.code() {
                Some(code) => ChildOutcome::Exited(code),
                None => ChildOutcome::Crashed(status.to_string()),
            };
        }
        let length = std::fs::metadata(&log).map_or(written, |metadata| metadata.len());
        if length != written {
            written = length;
            match progress_marker {
                Some(marker) => {
                    let seen = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default())
                        .matches(marker)
                        .count();
                    if seen > marks {
                        marks = seen;
                        last_progress = Some(Instant::now());
                    }
                }
                None => {
                    last_progress.get_or_insert_with(Instant::now);
                }
            }
        }
        let stalled = match last_progress {
            Some(at) => at.elapsed() >= deadline,
            None => started.elapsed() >= STARTUP_ALLOWANCE,
        };
        if stalled {
            child.kill().unwrap();
            child.wait().unwrap();
            break ChildOutcome::Hung;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let elapsed = started.elapsed();
    let output = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
    // Prefixed, so the child's own `test result:` line cannot pass for the
    // parent's in a CI log grep.
    for line in output.lines() {
        eprintln!("[child] {line}");
    }
    ChildRun {
        outcome,
        output,
        elapsed,
    }
}

/// Blocks per side of a golden's grid.
const GRID: u32 = 16;
/// Largest per-channel difference a block mean may drift before a golden
/// fails. Anti-aliasing moves a block mean by a few units; a missing mark
/// moves at least one channel of the blocks it covered by far more.
pub(super) const GOLDEN_TOLERANCE: u8 = 12;
const UPDATE_GOLDENS_ENV: &str = "GLASSPDF_UPDATE_GOLDENS";

/// A page render reduced to per-channel (R, G, B) means over a 16 x 16
/// grid. Per channel, not luma: pure yellow has luma ~226, so a yellow
/// highlight on white moves luma too little to catch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) struct RenderGolden {
    /// What was rendered: a committed probe, or how it was built from one.
    pub fixture: String,
    pub page: usize,
    pub width_px: u32,
    /// The raster's `[width, height]`, compared exactly.
    pub raster: [u32; 2],
    pub tolerance: u8,
    /// SHA-256 of the PDFium library that rendered the golden. The local
    /// dylib has no version string, so its hash is the only provenance
    /// that can be computed.
    pub dylib_sha256: String,
    pub generated_on: String,
    /// One string per grid row, top first: sixteen `rrggbb` block means.
    pub grid: Vec<String>,
}

/// A block whose mean moved past the tolerance on some channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockDrift {
    pub row: u32,
    pub column: u32,
    pub golden: [u8; 3],
    pub actual: [u8; 3],
}

impl std::fmt::Display for BlockDrift {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "row {} column {}: golden {} rendered {}",
            self.row,
            self.column,
            hex(self.golden),
            hex(self.actual)
        )
    }
}

fn hex([red, green, blue]: [u8; 3]) -> String {
    format!("{red:02x}{green:02x}{blue:02x}")
}

/// The pixels block `index` spans along a side of `side` pixels. Edges
/// fall on `index * side / GRID`, so every pixel is in exactly one block.
fn block_span(index: u32, side: u32) -> Range<u32> {
    index * side / GRID..(index + 1) * side / GRID
}

/// Per-channel means of each block, row-major.
pub(super) fn block_means(raster: &image::RgbImage) -> Vec<[u8; 3]> {
    let (width, height) = raster.dimensions();
    assert!(width >= GRID && height >= GRID, "{width}x{height} raster");
    let mut means = Vec::with_capacity((GRID * GRID) as usize);
    for row in 0..GRID {
        for column in 0..GRID {
            let mut sums = [0u64; 3];
            let mut count = 0u64;
            for y in block_span(row, height) {
                for x in block_span(column, width) {
                    let pixel = raster.get_pixel(x, y).0;
                    for channel in 0..3 {
                        sums[channel] += u64::from(pixel[channel]);
                    }
                    count += 1;
                }
            }
            means.push(sums.map(|sum| ((sum + count / 2) / count) as u8));
        }
    }
    means
}

/// Grid blocks, as `(row, column)`, that a raster-space pixel rectangle
/// `[x0, y0, x1, y1)` touches.
pub(super) fn blocks_touching(
    (width, height): (u32, u32),
    [x0, y0, x1, y1]: [u32; 4],
) -> Vec<(u32, u32)> {
    let overlaps = |span: Range<u32>, low: u32, high: u32| span.start < high && low < span.end;
    (0..GRID)
        .flat_map(|row| (0..GRID).map(move |column| (row, column)))
        .filter(|&(row, column)| {
            overlaps(block_span(row, height), y0, y1) && overlaps(block_span(column, width), x0, x1)
        })
        .collect()
}

fn encode_grid(means: &[[u8; 3]]) -> Vec<String> {
    means
        .chunks(GRID as usize)
        .map(|row| {
            row.iter()
                .map(|mean| hex(*mean))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn decode_grid(rows: &[String]) -> Vec<[u8; 3]> {
    assert_eq!(rows.len(), GRID as usize, "a golden grid has {GRID} rows");
    rows.iter()
        .flat_map(|row| {
            let blocks: Vec<&str> = row.split(' ').collect();
            assert_eq!(
                blocks.len(),
                GRID as usize,
                "a golden row has {GRID} blocks"
            );
            blocks.into_iter().map(|block| {
                let channel = |at: usize| u8::from_str_radix(&block[at..at + 2], 16).unwrap();
                [channel(0), channel(2), channel(4)]
            })
        })
        .collect()
}

/// Blocks whose mean differs from `golden` by more than `tolerance` on any
/// channel.
pub(super) fn drift(golden: &RenderGolden, raster: &image::RgbImage) -> Vec<BlockDrift> {
    let expected = decode_grid(&golden.grid);
    block_means(raster)
        .into_iter()
        .zip(expected)
        .enumerate()
        .filter(|(_, (actual, expected))| {
            (0..3).any(|channel| actual[channel].abs_diff(expected[channel]) > golden.tolerance)
        })
        .map(|(index, (actual, expected))| BlockDrift {
            row: index as u32 / GRID,
            column: index as u32 % GRID,
            golden: expected,
            actual,
        })
        .collect()
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/pdf/goldens")
        .join(format!("{name}.json"))
}

pub(super) fn load_golden(name: &str) -> RenderGolden {
    let path = golden_path(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}. Generate it with {UPDATE_GOLDENS_ENV}=1 and review the diff.",
            path.display()
        )
    });
    serde_json::from_slice(&bytes).unwrap()
}

/// SHA-256 of the PDFium library this process bound, when the binding
/// came from a known file.
pub(super) fn bound_dylib_sha256() -> Option<String> {
    let library = super::backend::bound_library()?;
    let bytes = std::fs::read(library).ok()?;
    Some(format!("{:x}", Sha256::digest(bytes)))
}

/// Compares a render with its committed golden and panics naming each
/// drifted block. With `GLASSPDF_UPDATE_GOLDENS=1` it instead rewrites the
/// golden from this render and prints what moved against the old one.
pub(super) fn check_golden(name: &str, fixture: &str, page: usize, raster: &image::RgbImage) {
    let dimensions = [raster.width(), raster.height()];
    if std::env::var(UPDATE_GOLDENS_ENV).as_deref() == Ok("1") {
        let dylib_sha256 = bound_dylib_sha256()
            .expect("golden provenance needs the bound PDFium library's path to hash");
        let golden = RenderGolden {
            fixture: fixture.into(),
            page,
            width_px: raster.width(),
            raster: dimensions,
            tolerance: GOLDEN_TOLERANCE,
            dylib_sha256,
            generated_on: chrono::Utc::now().format("%Y-%m-%d").to_string(),
            grid: encode_grid(&block_means(raster)),
        };
        let path = golden_path(name);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let old: RenderGolden = serde_json::from_slice(&bytes).unwrap();
                let moved = drift(
                    &RenderGolden {
                        tolerance: 0,
                        ..old.clone()
                    },
                    raster,
                );
                eprintln!(
                    "golden {name}: {} of {} blocks moved, {} past tolerance {}; raster {:?} -> {:?}",
                    moved.len(),
                    GRID * GRID,
                    drift(&old, raster).len(),
                    old.tolerance,
                    old.raster,
                    dimensions
                );
                for block in moved {
                    eprintln!("golden {name}: {block}");
                }
            }
            Err(_) => eprintln!("golden {name}: new"),
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut json = serde_json::to_string_pretty(&golden).unwrap();
        json.push('\n');
        std::fs::write(&path, json).unwrap();
        return;
    }
    let golden = load_golden(name);
    assert_eq!(
        (golden.fixture.as_str(), golden.page),
        (fixture, page),
        "{name}: the golden records a different input"
    );
    assert_eq!(golden.raster, dimensions, "{name}: raster size");
    let drifted = drift(&golden, raster);
    assert!(
        drifted.is_empty(),
        "{name}: {} blocks drifted past tolerance {} (golden rendered by PDFium sha256 {}, this \
         run by {}):\n{}",
        drifted.len(),
        golden.tolerance,
        golden.dylib_sha256,
        bound_dylib_sha256().unwrap_or_else(|| "an unknown library".into()),
        drifted
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// A Letter-size PDF of Helvetica text: `title`, then each line of `body`,
/// 42 lines a page, in the layout GlassWork's `create_text_pdf` writes. Lines
/// must be ASCII and at most 88 characters (that writer's wrap width), so the
/// two lay out a page the same way.
pub(super) fn text_pdf(title: &str, body: &str) -> Vec<u8> {
    const LINES_PER_PAGE: usize = 42;
    let escape = |line: &str| {
        assert!(
            line.is_ascii() && line.len() <= 88,
            "text_pdf takes short ASCII lines: {line:?}"
        );
        line.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    };
    let lines: Vec<String> = body.lines().map(escape).collect();
    let pages: Vec<&[String]> = if lines.is_empty() {
        vec![&[]]
    } else {
        lines.chunks(LINES_PER_PAGE).collect()
    };
    let kids = (0..pages.len())
        .map(|index| format!("{} 0 R", 4 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
    ];
    let title = escape(title);
    for (index, page) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + index * 2
        ));
        let mut content = format!("BT /F1 12 Tf 72 740 Td 16 TL ({title}) Tj T* ");
        for line in page.iter() {
            content.push_str(&format!("({line}) Tj T* "));
        }
        content.push_str("ET");
        objects.push(crate::testing::stream(&content));
    }
    crate::testing::assemble_pdf(&objects)
}

/// A host's path adapters, as far as the core's own tests need files: read
/// the source, run the core on its bytes, write the output only when the
/// core succeeded. What only a host adds (refusing an output that names the
/// source, atomic no-clobber writes, reporting the source unchanged, `Io`
/// for a missing file) is GlassWork's adapter, `glass_pdf::paths`, and is
/// tested there.
pub(super) mod files {
    use super::super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// A core report for a write that went to `output`.
    #[derive(Debug)]
    pub struct Written<R> {
        pub report: R,
    }

    fn document(path: &Path) -> Result<PdfDocument, PdfError> {
        PdfDocument::open(std::fs::read(path).map_err(|error| PdfError::io(error.to_string()))?)
    }

    fn write<R>(
        source: &Path,
        output: &Path,
        edit: impl FnOnce(PdfDocument) -> Result<(PdfDocument, R), PdfError>,
    ) -> Result<Written<R>, PdfError> {
        let (written, report) = edit(document(source)?)?;
        std::fs::write(output, written.bytes()?).unwrap();
        Ok(Written { report })
    }

    pub fn overlay(
        source: &Path,
        output: &Path,
        ops: &[OverlayOp],
    ) -> Result<Written<OverlayReport>, PdfError> {
        write(source, output, |document| document.overlay(ops))
    }

    pub fn fill_form(
        source: &Path,
        output: &Path,
        values: &BTreeMap<String, FieldValue>,
    ) -> Result<Written<FillReport>, PdfError> {
        write(source, output, |document| document.fill_form(values))
    }

    pub fn annotate(
        source: &Path,
        output: &Path,
        ops: &[AnnotationOp],
    ) -> Result<Written<AnnotateReport>, PdfError> {
        write(source, output, |document| document.annotate(ops))
    }

    pub fn rotate(
        source: &Path,
        output: &Path,
        degrees: i64,
    ) -> Result<Written<RotateReport>, PdfError> {
        write(source, output, |document| document.rotate(degrees, None))
    }

    pub fn apply(
        source: &Path,
        output: &Path,
        transaction: &PdfTransaction,
    ) -> Result<Written<PdfEditReceipt>, PdfError> {
        write(source, output, |document| document.apply(transaction))
    }

    pub fn annotations(path: &Path) -> Result<Vec<AnnotationInfo>, PdfError> {
        document(path)?.annotations()
    }

    pub fn form_fields(path: &Path) -> Result<Vec<FormFieldInfo>, PdfError> {
        document(path)?.form_fields()
    }

    pub fn text_census(path: &Path) -> Result<TextCensus, PdfError> {
        document(path)?.text_census()
    }

    pub fn page_content(path: &str, page_number: usize) -> Result<PdfPageContent, PdfError> {
        document(Path::new(path))?.page_content(page_number)
    }

    pub fn render_page(path: &str, page_number: usize, width: u32) -> Result<Vec<u8>, PdfError> {
        document(Path::new(path))?.render_page(page_number, width)
    }

    /// Each page of `source` as `page-N.pdf` in `output_dir`, which must not
    /// exist yet.
    pub fn split(source: &Path, output_dir: &Path) -> Result<Vec<PathBuf>, PdfError> {
        let (parts, _) = document(source)?.split()?;
        std::fs::create_dir(output_dir).unwrap();
        parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                let file = output_dir.join(format!("page-{}.pdf", index + 1));
                std::fs::write(&file, part.bytes()?).unwrap();
                Ok(file)
            })
            .collect()
    }

    /// `sources` concatenated into `output`; returns its page count.
    pub fn merge(sources: &[PathBuf], output: &Path) -> Result<usize, PdfError> {
        let documents = sources
            .iter()
            .map(|source| document(source))
            .collect::<Result<Vec<_>, _>>()?;
        let (merged, _) = PdfDocument::merge(&documents.iter().collect::<Vec<_>>())?;
        std::fs::write(output, merged.bytes()?).unwrap();
        Ok(merged.page_count())
    }
}

mod tests {
    use super::*;

    /// The deadline is real: a child told to stall past it is killed and
    /// reported as hung, not waited on. The stall marker proves the child
    /// reached the hook rather than timing out while it started, and an
    /// end before [`STARTUP_ALLOWANCE`] proves the deadline, not the
    /// allowance, ended it.
    #[test]
    fn child_runner_reports_a_stalled_child_as_a_hang() {
        let stall = 600;
        let run = run_child(
            "corpus::corpus_truncated_file_never_hangs",
            &[(CHILD_STALL_ENV, &stall.to_string())],
            Duration::from_secs(5),
            None,
        );
        assert_eq!(run.outcome, ChildOutcome::Hung, "{}", run.output);
        assert!(run.output.contains(STALL_MARKER), "{}", run.output);
        assert!(run.elapsed < STARTUP_ALLOWANCE, "{:?}", run.elapsed);
    }

    /// Time before a child's first progress line is startup, not a stall:
    /// a child that sleeps 2 s before it prints its first marker outlives a
    /// 1 s deadline and still ends on its own.
    #[test]
    fn child_runner_does_not_count_startup_against_the_deadline() {
        let run = run_child(
            "corpus::corpus_truncated_file_never_hangs",
            &[(CHILD_STALL_ENV, "2")],
            Duration::from_secs(1),
            Some(crate::corpus::TRUNCATED_REFUSED),
        );
        match run.outcome {
            ChildOutcome::Exited(0) => {
                assert!(
                    run.output.contains(crate::corpus::TRUNCATED_REFUSED),
                    "{}",
                    run.output
                );
            }
            ChildOutcome::Exited(UNVERIFIED_EXIT) => {
                eprintln!("UNVERIFIED child startup allowance: the child had no PDFium");
            }
            outcome => panic!("a slow start ended {outcome:?}: {}", run.output),
        }
    }

    #[test]
    fn block_means_average_each_channel_over_exact_block_bounds() {
        let mut raster = image::RgbImage::from_pixel(32, 48, image::Rgb([255, 255, 255]));
        // Top-left block is 2 x 3 pixels; paint one pixel of it pure blue.
        raster.put_pixel(1, 2, image::Rgb([0, 0, 255]));
        let means = block_means(&raster);
        assert_eq!(means.len(), 256);
        // Red and green drop by 255/6; blue does not move. Luma would move ~36.
        assert_eq!(means[0], [213, 213, 255]);
        assert!(means[1..].iter().all(|mean| *mean == [255, 255, 255]));
        let golden = RenderGolden {
            fixture: "synthetic".into(),
            page: 1,
            width_px: 32,
            raster: [32, 48],
            tolerance: GOLDEN_TOLERANCE,
            dylib_sha256: String::new(),
            generated_on: String::new(),
            grid: encode_grid(&vec![[255, 255, 255]; 256]),
        };
        assert_eq!(decode_grid(&golden.grid), vec![[255, 255, 255]; 256]);
        assert_eq!(
            drift(&golden, &raster),
            vec![BlockDrift {
                row: 0,
                column: 0,
                golden: [255, 255, 255],
                actual: [213, 213, 255],
            }]
        );
        assert_eq!(blocks_touching((32, 48), [0, 0, 2, 3]), vec![(0, 0)]);
        assert_eq!(
            blocks_touching((32, 48), [1, 2, 3, 4]),
            vec![(0, 0), (0, 1), (1, 0), (1, 1)]
        );
    }
}
