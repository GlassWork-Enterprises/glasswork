//! Hostile-input robustness. A deterministic mutation corpus goes through
//! every read the reader and agents make, through one apply + save, and,
//! when the document lists an annotation other than a widget or pop-up,
//! through an update and removal of it, then through the page ops and a
//! flatten of every page, in child processes. A native crash, abort, Rust panic or hang then ends
//! only a child, and the parent names the case and keeps its bytes as a
//! reproducer. Release builds use `panic = "abort"`, so a panic here would
//! have killed the app; it counts as a crash. A case that ends but breaks a
//! promise `exercise` checks, such as the page count, is a finding too.
//!
//! The corpus is a pure function of (seed, case id), so the parent and
//! each child derive the same bytes independently. The child reports each
//! case's hash before it runs the case, and the parent checks it.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::corpus::fixture;
use super::test_support::{self, ChildOutcome};
use super::{
    AnnotationKind, AnnotationRef, AnnotationUpdate, FieldValue, FormFieldInfo, FormFieldKind,
    PdfAnchor, PdfDocument, PdfError, PdfOperation, PdfRevision, PdfTransaction,
};

/// Fixed so every run executes the same cases. Set `GLASSPDF_HOSTILE_SEED`
/// (decimal) in the parent's environment to explore another corpus.
const HOSTILE_SEED: u64 = 0x6a09_e667_f3bc_c908;
const CASE_COUNT: usize = 240;
/// Cases per child. A finding ends its child; the next child resumes after
/// the case it names.
const BATCH: usize = 40;
/// Longest a child may go without printing a case line. It prints one as
/// each case starts and ends, so this bounds one case, not a batch; other
/// output, such as a library warning logged on every turn of a loop, does
/// not extend it.
const STALL_DEADLINE: Duration = Duration::from_secs(20);

const SEED_ENV: &str = "GLASSPDF_HOSTILE_SEED";
/// `start..end`: the case ids a child runs.
const RANGE_ENV: &str = "GLASSPDF_HOSTILE_RANGE";
/// Test-only hook: comma-separated `abort:<id>`, `panic:<id>`, `hang:<id>`
/// or `slow:<id>`. The child does that as it starts case `<id>`, so a test
/// can prove the parent classifies and attributes each one. `hang` prints
/// a line that is not a case line every [`SELFTEST_HANG_TICK`] for
/// [`SELFTEST_HANG`]; `slow` sleeps [`SELFTEST_SLOW`] and reports
/// [`SELFTEST_SLEPT`] without exercising the case, so how long it takes
/// does not depend on how fast the machine runs PDF work.
const SELFTEST_ENV: &str = "GLASSPDF_HOSTILE_SELFTEST";
const SELFTEST_HANG: Duration = Duration::from_secs(60);
const SELFTEST_HANG_TICK: Duration = Duration::from_millis(200);
const SELFTEST_SLOW: Duration = Duration::from_millis(2500);
/// What a `slow` case reports in place of an exercise.
const SELFTEST_SLEPT: &str = "SLEPT";
const CASE_MARK: &str = "HOSTILE CASE";
const BATCH_MARK: &str = "HOSTILE BATCH";
/// Starts the child's timing lines, which the CI log keeps: how long it
/// took to reach its first case and how long each case ran. Not a case
/// line, so it never restarts the parent's deadline.
const TIMING_MARK: &str = "hostile timing:";
/// Starts a case line whose case broke a promise without crashing.
const VIOLATION: &str = "VIOLATION";
const PARENT_TEST: &str = "hostile_input::hostile_inputs_never_crash_or_hang";

/// The committed probes the corpus mutates.
const SEED_PROBES: [&str; 7] = [
    "linked-annotated.pdf",
    "filled-form.pdf",
    "choice-form.pdf",
    "scan.pdf",
    "overlapping-text.pdf",
    "font-type3.pdf",
    "long.pdf",
];
/// Each seed is cut to this many bytes. Only long.pdf (120 pages, 34,932
/// bytes today) comes near it; a regenerated, larger long.pdf is cut
/// rather than allowed to slow every case built from it.
const SEED_PREFIX_BYTES: usize = 64 * 1024;

/// xorshift64 (Marsaglia 2003). No new dependency, and the same numbers on
/// every platform.
struct XorShift64(u64);

impl XorShift64 {
    /// A distinct state per case, so any case regenerates without the ones
    /// before it. xorshift64 has a fixed point at zero, which `max` avoids.
    fn for_case(seed: u64, id: usize) -> Self {
        let state = seed ^ (id as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut rng = Self(state.max(1));
        // Nearby states give correlated first outputs; discard a few.
        for _ in 0..8 {
            rng.next();
        }
        rng
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0, "an empty range has nothing to pick");
        (self.next() % bound as u64) as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mutator {
    /// XOR 1-16 random bytes with a nonzero mask.
    FlipBytes,
    /// Keep the first k% (1-99).
    Truncate,
    /// Replace the number after the last `startxref` with 1-12 random
    /// digits.
    StartxrefDigits,
    /// Move one `/Length` value by 1-64 either way.
    PerturbLength,
    /// Delete one `obj` or `endobj` keyword.
    DeleteObjKeyword,
    /// A probe's head joined to any probe's tail.
    Splice,
}

const MUTATORS: [Mutator; 6] = [
    Mutator::FlipBytes,
    Mutator::Truncate,
    Mutator::StartxrefDigits,
    Mutator::PerturbLength,
    Mutator::DeleteObjKeyword,
    Mutator::Splice,
];

impl Mutator {
    fn name(self) -> &'static str {
        match self {
            Self::FlipBytes => "flip_bytes",
            Self::Truncate => "truncate",
            Self::StartxrefDigits => "startxref_digits",
            Self::PerturbLength => "perturb_length",
            Self::DeleteObjKeyword => "delete_obj_keyword",
            Self::Splice => "splice",
        }
    }
}

struct Case {
    id: usize,
    probe: &'static str,
    mutator: Mutator,
    /// The first byte the mutation touched.
    offset: usize,
    /// What the mutation did, exactly enough to redo it by hand.
    detail: String,
    bytes: Vec<u8>,
    sha256: String,
}

fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    SEED_PROBES
        .iter()
        .map(|&name| {
            let mut bytes = fixture(name);
            bytes.truncate(SEED_PREFIX_BYTES);
            (name, bytes)
        })
        .collect()
}

fn positions_of(bytes: &[u8], needle: &[u8]) -> Vec<usize> {
    bytes
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(at, _)| at)
        .collect()
}

/// The digit run that starts at the first non-whitespace byte at or after
/// `from`.
fn digits_after(bytes: &[u8], from: usize) -> Option<Range<usize>> {
    let start = from
        + bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
    let end = start
        + bytes[start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    (end > start).then_some(start..end)
}

/// Case `id` of the corpus `seed` names. Cases cycle through every
/// (probe, mutator) pair, so each of the 36 pairs gets 6 or 7 of 240.
fn generate(seed: u64, id: usize, seeds: &[(&'static str, Vec<u8>)]) -> Case {
    let pair = id % (seeds.len() * MUTATORS.len());
    let (probe, source) = &seeds[pair % seeds.len()];
    let mutator = MUTATORS[pair / seeds.len()];
    let mut rng = XorShift64::for_case(seed, id);
    let mut bytes = source.clone();
    let (offset, detail) = match mutator {
        Mutator::FlipBytes => {
            let flips: Vec<(usize, u8)> = (0..1 + rng.below(16))
                .map(|_| (rng.below(bytes.len()), 1 + rng.below(255) as u8))
                .collect();
            for &(at, mask) in &flips {
                bytes[at] ^= mask;
            }
            let listed: Vec<String> = flips
                .iter()
                .map(|(at, mask)| format!("{at}^{mask:#04x}"))
                .collect();
            (
                flips.iter().map(|(at, _)| *at).min().unwrap(),
                format!("xor {}", listed.join(" ")),
            )
        }
        Mutator::Truncate => {
            let percent = 1 + rng.below(99);
            let cut = bytes.len() * percent / 100;
            bytes.truncate(cut);
            (cut, format!("kept {percent}%, {cut} bytes"))
        }
        Mutator::StartxrefDigits => {
            let keyword = positions_of(&bytes, b"startxref")
                .pop()
                .unwrap_or_else(|| panic!("{probe} has no startxref"));
            let digits = digits_after(&bytes, keyword + b"startxref".len())
                .unwrap_or_else(|| panic!("{probe}'s startxref has no offset"));
            let old = String::from_utf8_lossy(&bytes[digits.clone()]).into_owned();
            let new: String = (0..1 + rng.below(12))
                .map(|_| char::from(b'0' + rng.below(10) as u8))
                .collect();
            let at = digits.start;
            bytes.splice(digits, new.bytes());
            (at, format!("startxref {old} -> {new}"))
        }
        Mutator::PerturbLength => {
            let sites: Vec<Range<usize>> = positions_of(&bytes, b"/Length")
                .into_iter()
                // `/Length1`, `/Length2`: font program lengths, not these.
                .filter(|&at| bytes.get(at + 7).is_some_and(u8::is_ascii_whitespace))
                .filter_map(|at| digits_after(&bytes, at + 7))
                .collect();
            assert!(!sites.is_empty(), "{probe} has no /Length value");
            let digits = sites[rng.below(sites.len())].clone();
            let old: u64 = std::str::from_utf8(&bytes[digits.clone()])
                .unwrap()
                .parse()
                .unwrap();
            let delta = 1 + rng.below(64) as u64;
            // Down only when that stays non-negative, so the value always moves.
            let new = if rng.below(2) == 0 && old >= delta {
                old - delta
            } else {
                old + delta
            };
            let at = digits.start;
            bytes.splice(digits, new.to_string().into_bytes());
            (at, format!("/Length {old} -> {new}"))
        }
        Mutator::DeleteObjKeyword => {
            let mut sites: Vec<(usize, &str)> = positions_of(&bytes, b"endobj")
                .into_iter()
                .map(|at| (at, "endobj"))
                .collect();
            sites.extend(
                positions_of(&bytes, b"obj")
                    .into_iter()
                    .filter(|&at| at < 3 || &bytes[at - 3..at] != b"end")
                    .map(|at| (at, "obj")),
            );
            sites.sort();
            assert!(!sites.is_empty(), "{probe} has no obj keyword");
            let (at, keyword) = sites[rng.below(sites.len())];
            bytes.drain(at..at + keyword.len());
            (at, format!("deleted '{keyword}'"))
        }
        Mutator::Splice => {
            let (donor, donor_bytes) = &seeds[rng.below(seeds.len())];
            let head = rng.below(bytes.len() + 1);
            let tail = rng.below(donor_bytes.len() + 1);
            bytes.truncate(head);
            bytes.extend_from_slice(&donor_bytes[tail..]);
            (head, format!("{probe}[..{head}] + {donor}[{tail}..]"))
        }
    };
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    Case {
        id,
        probe,
        mutator,
        offset,
        detail,
        bytes,
        sha256,
    }
}

// ---------------------------------------------------------------------------
// Child: run cases in-process and report each one
// ---------------------------------------------------------------------------

/// One transaction through apply + save: a form fill when the document has
/// a fillable field, then a note, an overlay, a watermark, an image stamp
/// and a rotation. Each step saves (`FPDF_SaveAsCopy`) and reopens its
/// output.
fn hostile_transaction(fields: &[FormFieldInfo]) -> PdfTransaction {
    let mut edits = Vec::new();
    if let Some(field) = fields.iter().find(|field| field.fillable) {
        let widgets = fields
            .iter()
            .filter(|other| other.name == field.name)
            .count();
        let value = match field.kind {
            FormFieldKind::Text => FieldValue::Text("hostile".into()),
            FormFieldKind::ComboBox | FormFieldKind::ListBox => FieldValue::Choice {
                choice: field.options.first().cloned().unwrap_or_default(),
            },
            FormFieldKind::RadioButton if widgets > 1 => FieldValue::GroupOption {
                group_option: field.index_in_group.unwrap_or_default(),
            },
            _ => FieldValue::Checked(true),
        };
        edits.push(PdfOperation::FillForm {
            fields: BTreeMap::from([(field.name.clone(), value)]),
        });
    }
    edits.extend(
        serde_json::from_value::<Vec<PdfOperation>>(serde_json::json!([
            {"op": "annotate", "annotations": [
                {"kind": "sticky_note", "page": 1, "at": [20, 20], "contents": "hostile"}
            ]},
            {"op": "overlay", "operations": [
                {"kind": "text", "page": 1, "x": 20, "y": 60, "text": "hostile"},
                {"kind": "rect", "page": 1, "rect": [10, 10, 60, 30]}
            ]},
            {"op": "watermark", "text": "HOSTILE", "pages": [1]},
            {"op": "stamp_image", "page": 1, "rect": [20, 100, 60, 120],
             "asset": crate::testing::REPRESENTATIVE_ASSET},
            {"op": "rotate", "degrees": 90}
        ]))
        .unwrap(),
    );
    PdfTransaction {
        base_revision: None,
        actor: None,
        edits,
    }
}

/// Every page op in one transaction that ends with the pages it started
/// with, reversed: a blank page inserted first and cropped, the order
/// reversed (the blank page last), and the blank page deleted. Rotation is
/// in [`hostile_transaction`].
fn hostile_page_transaction(page_count: usize) -> PdfTransaction {
    let pages = page_count as u32 + 1;
    PdfTransaction {
        base_revision: None,
        actor: None,
        edits: vec![
            PdfOperation::InsertBlankPages {
                after: 0,
                count: 1,
                width_points: None,
                height_points: None,
            },
            PdfOperation::Crop {
                pages: Some(vec![1]),
                rect: [0.0, 0.0, 1.0, 1.0],
            },
            PdfOperation::ReorderPages {
                order: (1..=pages).rev().collect(),
            },
            PdfOperation::DeletePages { pages: vec![pages] },
        ],
    }
}

/// The refusal's kind, then the start of its message on one line.
fn reason(error: &PdfError) -> String {
    let words: Vec<&str> = error.message.split_whitespace().collect();
    let words: String = words.join(" ").chars().take(96).collect();
    format!("{:?}: {words}", error.kind)
}

/// Every `PdfDocument` read, then the transaction. `Ok` is what the child
/// reports: `ERR open` when PDFium refused the bytes; otherwise `OK`, the
/// reads that returned an error, and how the write ended. Errors are the
/// typed refusals this corpus expects. `Err` is a broken promise that
/// needs no crash to see, and is a finding like one: the handle reports
/// fewer pages than the document has, apply returns an output with
/// another page count or a receipt that names other bytes, or bytes PDFium
/// rejected are reported as PDFium being unavailable (the mislabel that sent
/// an encrypted file to the forms byte scan).
fn exercise(case: &Case) -> Result<String, String> {
    // The representative asset, so the stamp below resolves.
    let hooks = crate::testing::representative_hooks();
    let document = match PdfDocument::open_with_hooks(case.bytes.clone(), hooks) {
        Ok(document) => document,
        Err(error) if error.is_backend_unavailable() => {
            return Err(format!("open reported the bytes as {}", reason(&error)))
        }
        Err(error) => return Ok(format!("ERR open: {}", reason(&error))),
    };
    let pdfium_pages = {
        let _guard = crate::operation_guard();
        document.inner().pages().len()
    };
    if usize::try_from(pdfium_pages) != Ok(document.page_count()) {
        return Err(format!(
            "opened as {} pages; PDFium counts {pdfium_pages}",
            document.page_count()
        ));
    }
    let mut refused = Vec::new();
    let mut read = |name: &'static str, ok: bool| {
        if !ok {
            refused.push(name);
        }
    };
    read("pages", document.pages().is_ok());
    document.capabilities().unwrap();
    document.permissions();
    read("fonts", document.fonts(usize::MAX).is_ok());
    // Infallible reads: the child proves they neither crash nor hang.
    document.outline(512);
    document.metadata();
    read("structure", document.structure(1, 512).is_ok());
    read("plain_text", document.plain_text().is_ok());
    read("render", document.render_page(1, 160).is_ok());
    read("page_content", document.page_content(1).is_ok());
    read("search", document.search("a", 20).is_ok());
    let anchor = PdfAnchor::Pdf {
        page_number: 1,
        bbox: None,
        text: Some("a".into()),
    };
    read("resolve_anchor", document.resolve_anchor(&anchor).is_ok());
    read("table_candidates", document.table_candidates().is_ok());
    let fields = document.form_fields();
    read("form_fields", fields.is_ok());
    read("annotations", document.annotations().is_ok());
    read("text_census", document.text_census().is_ok());
    let images = document.images(1);
    read("images", images.is_ok());
    let images = images.map_or(0, |images| images.len());
    if images > 0 {
        read("extract_image", document.extract_image(1, 0).is_ok());
    }
    let fields = fields.unwrap_or_default();
    let write = write_outcome(&document, &hostile_transaction(&fields))?;
    // The first annotation an edit of an existing one may address: its
    // author updated, then it removed, by position under the revision guard.
    let existing = match document.annotations().ok().and_then(|listing| {
        listing
            .into_iter()
            .find(|info| !matches!(info.kind, AnnotationKind::Widget | AnnotationKind::Popup))
    }) {
        None => "none".to_string(),
        Some(info) => {
            let target = AnnotationRef::Position {
                page: info.page,
                index: info.index,
            };
            let transaction = PdfTransaction {
                base_revision: document.revision().ok().cloned(),
                actor: None,
                edits: vec![
                    PdfOperation::UpdateAnnotations {
                        updates: vec![AnnotationUpdate {
                            target: target.clone(),
                            contents: None,
                            author: Some("hostile".into()),
                        }],
                    },
                    PdfOperation::RemoveAnnotations {
                        targets: vec![target],
                    },
                ],
            };
            write_outcome(&document, &transaction)?
        }
    };
    let pages = write_outcome(&document, &hostile_page_transaction(document.page_count()))?;
    let flatten = PdfTransaction {
        base_revision: None,
        actor: None,
        edits: vec![PdfOperation::Flatten { pages: None }],
    };
    let flatten = write_outcome(&document, &flatten)?;
    Ok(format!(
        "OK read_errors=[{}] images={images} write={write} existing={existing} pages={pages} \
         flatten={flatten}",
        refused.join(",")
    ))
}

/// How one apply + save ended: `refused: …`, `verified`, or
/// `saved_checks_failed:…`. `Err` for the broken promises `exercise` names.
fn write_outcome(document: &PdfDocument, transaction: &PdfTransaction) -> Result<String, String> {
    Ok(match document.apply(transaction) {
        Err(error) => format!("refused: {}", reason(&error)),
        Ok((output, receipt)) => {
            if output.page_count() != document.page_count() {
                return Err(format!(
                    "apply turned {} pages into {}",
                    document.page_count(),
                    output.page_count()
                ));
            }
            if receipt.output_revision != PdfRevision::of(&output.bytes().unwrap()) {
                return Err("the receipt names other bytes than apply returned".into());
            }
            if receipt.verification.passed {
                "verified".to_string()
            } else {
                format!("saved_checks_failed:{}", failed_checks(&receipt))
            }
        }
    })
}

/// The receipt's verification fields that kept `passed` false.
fn failed_checks(receipt: &super::PdfEditReceipt) -> String {
    let summary = &receipt.verification;
    [
        ("overlay_texts_missing", summary.overlay_texts_missing.len()),
        ("overlay_collisions", summary.overlay_collisions),
        ("fields_not_visible", summary.fields_not_visible.len()),
        ("fields_unverified", summary.fields_unverified.len()),
        ("fields_not_set", summary.fields_not_set.len()),
        (
            "annotations_not_visible",
            summary.annotations_not_visible.len(),
        ),
        (
            "annotations_unverified",
            summary.annotations_unverified.len(),
        ),
        (
            "annotations_text_clipped",
            summary.annotations_text_clipped.len(),
        ),
        (
            "annotations_without_appearance",
            summary.annotations_without_appearance.len(),
        ),
        (
            "annotations_not_removed",
            summary.annotations_not_removed.len(),
        ),
        (
            "annotations_not_updated",
            summary.annotations_not_updated.len(),
        ),
        ("pages_mismatched", summary.pages_mismatched.len()),
        ("watermarks_missing", summary.watermarks_missing.len()),
        ("stamps_not_visible", summary.stamps_not_visible.len()),
        ("stamps_unverified", summary.stamps_unverified.len()),
        ("text_occluded", summary.text_occluded.len()),
        (
            "preservation",
            usize::from(receipt.preservation.found_changes()),
        ),
    ]
    .iter()
    .filter(|(_, count)| *count > 0)
    .map(|(name, _)| *name)
    .collect::<Vec<_>>()
    .join("+")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelfTest {
    Abort,
    Panic,
    Hang,
    Slow,
}

fn parse_selftest(value: &str) -> Vec<(SelfTest, usize)> {
    value
        .split(',')
        .map(|entry| {
            let (kind, id) = entry
                .split_once(':')
                .unwrap_or_else(|| panic!("{SELFTEST_ENV} entry {entry:?}"));
            let kind = match kind {
                "abort" => SelfTest::Abort,
                "panic" => SelfTest::Panic,
                "hang" => SelfTest::Hang,
                "slow" => SelfTest::Slow,
                _ => panic!("{SELFTEST_ENV} kind {kind:?}"),
            };
            (kind, id.parse().unwrap())
        })
        .collect()
}

#[cfg(unix)]
fn peak_rss_mib() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes `usage` on a zero return code.
    let max = (unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0)
        .then(|| unsafe { usage.assume_init().ru_maxrss as u64 })?;
    // macOS reports bytes, Linux KiB.
    let bytes = if cfg!(target_os = "macos") {
        max
    } else {
        max * 1024
    };
    Some(bytes / (1024 * 1024))
}

#[cfg(not(unix))]
fn peak_rss_mib() -> Option<u64> {
    None
}

fn child_main() {
    let seed: u64 = std::env::var(SEED_ENV).unwrap().parse().unwrap();
    let range = std::env::var(RANGE_ENV).unwrap();
    let (start, end) = range.split_once("..").unwrap();
    let ids = start.parse::<usize>().unwrap()..end.parse::<usize>().unwrap();
    let started = Instant::now();
    let selftests = std::env::var(SELFTEST_ENV)
        .map(|value| parse_selftest(&value))
        .unwrap_or_default();
    // A mutant's refusal must never read as a missing library, so the
    // library is proven present on an intact probe first.
    if let Err(error) = PdfDocument::open(fixture(SEED_PROBES[0])) {
        if error.is_backend_unavailable() {
            eprintln!("UNVERIFIED hostile inputs: PDFium unavailable: {error}");
            std::process::exit(test_support::UNVERIFIED_EXIT);
        }
        panic!("the intact probe {} did not open: {error}", SEED_PROBES[0]);
    }
    let seeds = seeds();
    eprintln!("{TIMING_MARK} first case after {:?}", started.elapsed());
    'cases: for id in ids.clone() {
        let case = generate(seed, id, &seeds);
        eprintln!("{CASE_MARK} {id} START {}", case.sha256);
        for &(kind, _) in selftests.iter().filter(|(_, at)| *at == id) {
            match kind {
                SelfTest::Abort => std::process::abort(),
                SelfTest::Panic => panic!("{SELFTEST_ENV} panic at case {id}"),
                SelfTest::Hang => {
                    let hung = Instant::now();
                    while hung.elapsed() < SELFTEST_HANG {
                        eprintln!("hostile self-test: case {id} still hung");
                        std::thread::sleep(SELFTEST_HANG_TICK);
                    }
                }
                SelfTest::Slow => {
                    std::thread::sleep(SELFTEST_SLOW);
                    eprintln!("{CASE_MARK} {id} {SELFTEST_SLEPT}");
                    continue 'cases;
                }
            }
        }
        let exercising = Instant::now();
        let outcome = exercise(&case);
        // Before the case line, which restarts the parent's deadline.
        eprintln!("{TIMING_MARK} case {id} took {:?}", exercising.elapsed());
        match outcome {
            Ok(outcome) => eprintln!("{CASE_MARK} {id} {outcome}"),
            Err(violation) => eprintln!("{CASE_MARK} {id} {VIOLATION} {violation}"),
        }
    }
    let rss = peak_rss_mib().map_or_else(|| "n/a".to_string(), |mib| format!("{mib} MiB"));
    eprintln!("{BATCH_MARK} {}..{} peak RSS {rss}", ids.start, ids.end);
}

// ---------------------------------------------------------------------------
// Parent: run the corpus in children, classify and attribute what ends them
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum FindingKind {
    /// A signal (abort, segfault) or a nonzero exit (101 is a Rust panic).
    Crash(String),
    /// The child printed no case line for this long and was killed.
    Hang(Duration),
    /// The case ran to the end but broke a promise [`exercise`] checks.
    Violation(String),
}

struct Finding {
    case: usize,
    kind: FindingKind,
    reproducer: PathBuf,
}

struct CorpusRun {
    seed: u64,
    cases: Vec<Case>,
    /// What the child reported for each case it finished.
    reports: BTreeMap<usize, String>,
    findings: Vec<Finding>,
}

enum ChildLine<'a> {
    Start(usize, &'a str),
    Done(usize, &'a str),
}

/// The child's case lines. A marker can follow libtest's own `test ... `
/// prefix on the same line, so it is found anywhere in the line.
fn case_lines(output: &str) -> Vec<ChildLine<'_>> {
    output
        .lines()
        .filter_map(|line| {
            let rest = &line[line.find(CASE_MARK)? + CASE_MARK.len()..];
            let (id, event) = rest.trim_start().split_once(' ')?;
            let id = id.parse().ok()?;
            Some(match event.strip_prefix("START ") {
                Some(sha256) => ChildLine::Start(id, sha256),
                None => ChildLine::Done(id, event),
            })
        })
        .collect()
}

/// Writes a finding's bytes to `$TMPDIR/glasspdf-hostile/<seed>-<case>.pdf`.
fn write_reproducer(seed: u64, case: &Case) -> PathBuf {
    let path = std::env::temp_dir()
        .join("glasspdf-hostile")
        .join(format!("{seed}-{}.pdf", case.id));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &case.bytes).unwrap();
    path
}

/// Runs cases `ids` of corpus `seed` in children of [`BATCH`] or fewer
/// cases each. `None` when the child had no PDFium.
fn run_corpus(
    seed: u64,
    ids: Range<usize>,
    batch: usize,
    stall_deadline: Duration,
    selftest: Option<&str>,
) -> Option<CorpusRun> {
    let seeds = seeds();
    let cases: Vec<Case> = ids.clone().map(|id| generate(seed, id, &seeds)).collect();
    let case = |id: usize| &cases[id - ids.start];
    let mut reports = BTreeMap::new();
    let mut findings = Vec::new();
    let mut next = ids.start;
    while next < ids.end {
        let end = (next + batch).min(ids.end);
        let seed_value = seed.to_string();
        let range_value = format!("{next}..{end}");
        let mut env = vec![
            (SEED_ENV, seed_value.as_str()),
            (RANGE_ENV, range_value.as_str()),
        ];
        if let Some(selftest) = selftest {
            env.push((SELFTEST_ENV, selftest));
        }
        let run = test_support::run_child(PARENT_TEST, &env, stall_deadline, Some(CASE_MARK));
        let mut last_started = None;
        for line in case_lines(&run.output) {
            match line {
                ChildLine::Start(id, sha256) => {
                    assert_eq!(
                        sha256,
                        case(id).sha256,
                        "case {id}: the child derived other bytes than the parent"
                    );
                    last_started = Some(id);
                }
                ChildLine::Done(id, report) => {
                    if let Some(violation) = report.strip_prefix(VIOLATION) {
                        findings.push(Finding {
                            case: id,
                            kind: FindingKind::Violation(violation.trim().to_string()),
                            reproducer: write_reproducer(seed, case(id)),
                        });
                    }
                    reports.insert(id, report.to_string());
                }
            }
        }
        let rss = run
            .output
            .lines()
            .find_map(|line| line.find(BATCH_MARK).map(|at| line[at..].to_string()))
            .unwrap_or_else(|| format!("{BATCH_MARK} {next}..{end} ended early; no peak RSS"));
        eprintln!("hostile children: {rss}; {:?}", run.elapsed);
        let kind = match run.outcome {
            ChildOutcome::Exited(0) => {
                let missing: Vec<usize> =
                    (next..end).filter(|id| !reports.contains_key(id)).collect();
                assert!(
                    missing.is_empty(),
                    "the child exited 0 without reporting cases {missing:?}"
                );
                next = end;
                continue;
            }
            ChildOutcome::Exited(test_support::UNVERIFIED_EXIT) => return None,
            ChildOutcome::Exited(code) => {
                FindingKind::Crash(format!("exit code {code} (101 is a Rust panic)"))
            }
            ChildOutcome::Crashed(signal) => FindingKind::Crash(signal),
            ChildOutcome::Hung => FindingKind::Hang(stall_deadline),
        };
        let id = last_started.unwrap_or_else(|| {
            panic!("a child ended {kind:?} before it started a case; its output is above")
        });
        findings.push(Finding {
            case: id,
            kind,
            reproducer: write_reproducer(seed, case(id)),
        });
        next = id + 1;
    }
    Some(CorpusRun {
        seed,
        cases,
        reports,
        findings,
    })
}

impl CorpusRun {
    fn case(&self, id: usize) -> &Case {
        self.cases.iter().find(|case| case.id == id).unwrap()
    }

    fn describe(&self, finding: &Finding) -> String {
        let case = self.case(finding.case);
        let kind = match &finding.kind {
            FindingKind::Crash(how) => format!("crashed: {how}"),
            FindingKind::Hang(deadline) => format!("hung: no case line for {deadline:?}; killed"),
            FindingKind::Violation(what) => format!("broke a promise: {what}"),
        };
        format!(
            "case {} {kind}; seed {}, probe {}, mutator {}, offset {} ({}); sha256 {}; \
             reproducer {}",
            case.id,
            self.seed,
            case.probe,
            case.mutator.name(),
            case.offset,
            case.detail,
            case.sha256,
            finding.reproducer.display()
        )
    }
}

/// Every case of the corpus reaches a typed refusal or a returned output,
/// in a child with a per-case deadline. Any crash, panic, hang or broken
/// promise is listed with its case, probe, mutator and offset, and fails
/// this test; its bytes are written to `$TMPDIR/glasspdf-hostile/` to
/// reproduce it.
#[test]
fn hostile_inputs_never_crash_or_hang() {
    if test_support::is_child() {
        return child_main();
    }
    let seed = std::env::var(SEED_ENV).map_or(HOSTILE_SEED, |value| value.parse().unwrap());
    let started = Instant::now();
    let Some(run) = run_corpus(seed, 0..CASE_COUNT, BATCH, STALL_DEADLINE, None) else {
        eprintln!("UNVERIFIED hostile inputs: the child had no PDFium");
        return;
    };
    let elapsed = started.elapsed();
    for case in &run.cases {
        eprintln!(
            "hostile case {} {} {} offset {} ({}) {} bytes sha256 {} -> {}",
            case.id,
            case.probe,
            case.mutator.name(),
            case.offset,
            case.detail,
            case.bytes.len(),
            case.sha256,
            run.reports.get(&case.id).map_or("FINDING", String::as_str)
        );
    }
    let list_digest = Sha256::digest(
        run.cases
            .iter()
            .map(|case| case.sha256.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let opened = |mutator: Option<Mutator>| {
        run.cases
            .iter()
            .filter(|case| mutator.is_none_or(|mutator| case.mutator == mutator))
            .filter(|case| {
                run.reports
                    .get(&case.id)
                    .is_some_and(|report| report.starts_with("OK"))
            })
            .count()
    };
    let writes = |outcome: &str| {
        run.reports
            .values()
            .filter(|report| report.contains(&format!(" write={outcome}")))
            .count()
    };
    let existing = |outcome: &str| {
        run.reports
            .values()
            .filter(|report| report.contains(&format!(" existing={outcome}")))
            .count()
    };
    let pages = |outcome: &str| {
        run.reports
            .values()
            .filter(|report| report.contains(&format!(" pages={outcome}")))
            .count()
    };
    let flattened = |outcome: &str| {
        run.reports
            .values()
            .filter(|report| report.contains(&format!(" flatten={outcome}")))
            .count()
    };
    eprintln!(
        "hostile inputs: seed {seed}, case list sha256 {list_digest:x}: {} of {CASE_COUNT} cases \
         executed in {elapsed:?}, {} findings; {} opened, {} refused at open; writes {} \
         verified, {} saved with failed checks, {} refused",
        run.reports.len(),
        run.findings.len(),
        opened(None),
        run.reports
            .values()
            .filter(|report| report.starts_with("ERR open"))
            .count(),
        writes("verified"),
        writes("saved_checks_failed"),
        writes("refused"),
    );
    eprintln!(
        "hostile inputs: existing-annotation edits {} verified, {} saved with failed checks, {} \
         refused, {} with no annotation to address",
        existing("verified"),
        existing("saved_checks_failed"),
        existing("refused"),
        existing("none"),
    );
    eprintln!(
        "hostile inputs: page ops (insert, crop, reverse, delete) {} verified, {} saved with \
         failed checks, {} refused",
        pages("verified"),
        pages("saved_checks_failed"),
        pages("refused"),
    );
    eprintln!(
        "hostile inputs: flatten of every page {} verified, {} saved with failed checks, {} \
         refused",
        flattened("verified"),
        flattened("saved_checks_failed"),
        flattened("refused"),
    );
    for mutator in MUTATORS {
        let total = run
            .cases
            .iter()
            .filter(|case| case.mutator == mutator)
            .count();
        eprintln!(
            "hostile inputs: {}: {} of {total} opened",
            mutator.name(),
            opened(Some(mutator))
        );
    }
    let findings: Vec<String> = run
        .findings
        .iter()
        .map(|finding| run.describe(finding))
        .collect();
    let count = |kind: fn(&FindingKind) -> bool| {
        run.findings
            .iter()
            .filter(|finding| kind(&finding.kind))
            .count()
    };
    assert!(
        findings.is_empty(),
        "{} hostile inputs failed: {} crashed, {} hung, {} broke a promise:\n{}",
        findings.len(),
        count(|kind| matches!(kind, FindingKind::Crash(_))),
        count(|kind| matches!(kind, FindingKind::Hang(_))),
        count(|kind| matches!(kind, FindingKind::Violation(_))),
        findings.join("\n")
    );
    assert_eq!(run.reports.len(), CASE_COUNT, "every case executed");
    // A corpus PDFium refused whole would pass while testing only the
    // parser's front door. These floors keep the reads and the write
    // reached: the fixed seed opens 147 cases and saves 146 outputs, and
    // seeds 1-20 opened 142-163 and saved 142-162 (measured 2026-09-28).
    let saved = writes("verified") + writes("saved_checks_failed");
    assert!(
        opened(None) >= CASE_COUNT / 2 && saved >= CASE_COUNT / 3,
        "only {} cases opened and {saved} writes saved; the corpus no longer reaches past open",
        opened(None)
    );
    // The fixed seed saves 27 update-and-remove edits of an existing
    // annotation (measured 2026-09-29); fewer than 10 means the corpus no
    // longer reaches them.
    let edited = existing("verified") + existing("saved_checks_failed");
    assert!(
        edited >= CASE_COUNT / 24,
        "only {edited} edits of an existing annotation saved"
    );
    // The fixed seed saves 145 page-op transactions: 143 verified, and 2
    // whose preservation compared the source handle as earlier reads and
    // renders left it in memory (a normalized /Rect, a form field built
    // from damaged bytes) with a fresh parse of the output, which keeps the
    // bytes' state (measured 2026-09-30). Fewer than a third saved means
    // the corpus no longer reaches the page writes.
    let paged = pages("verified") + pages("saved_checks_failed");
    assert!(
        paged >= CASE_COUNT / 3,
        "only {paged} page-op transactions saved"
    );
}

/// Bytes of `/ObjStm` names the flood case appends. The quadratic scan
/// this guards against took 105 s on 280 KB in a test build (measured
/// 2026-09-28), so a regression here is killed at the deadline, not slow.
const FLOOD_BYTES: usize = 1024 * 1024;
const FLOOD_DONE: &str = "OBJSTM FLOOD SCANNED:";
const FLOOD_TEST: &str = "hostile_input::an_object_stream_name_flood_reads_form_traits_in_one_pass";

/// A file padded with `/ObjStm` names that no stream follows once cost the
/// form-traits scan a forward search per name: quadratic, minutes for a few
/// MB, and inside `fill_form` it held the process-wide PDFium guard. The
/// scan is now one forward pass. A child reads the traits and fills a field
/// of the padded form within [`STALL_DEADLINE`], and the traits the flood
/// hides are reported unknown, never guessed absent.
#[test]
fn an_object_stream_name_flood_reads_form_traits_in_one_pass() {
    if test_support::is_child() {
        return flood_in_this_process();
    }
    let run = test_support::run_child(FLOOD_TEST, &[], STALL_DEADLINE, None);
    match run.outcome {
        ChildOutcome::Exited(0) => assert!(
            run.output.contains(FLOOD_DONE),
            "the child exited green without reporting an outcome"
        ),
        ChildOutcome::Exited(test_support::UNVERIFIED_EXIT) => {
            eprintln!("UNVERIFIED /ObjStm flood: the child had no PDFium");
        }
        outcome => panic!(
            "the /ObjStm flood ended {outcome:?} after {:?}; the child's output is above",
            run.elapsed
        ),
    }
}

fn flood_in_this_process() {
    let mut bytes = fixture("filled-form.pdf");
    // A comment after `%%EOF`: PDFium opens the form as before.
    bytes.extend_from_slice(b"\n%");
    bytes.extend(b"/ObjStm ".repeat(FLOOD_BYTES / 8));
    let document = match PdfDocument::open(bytes) {
        Ok(document) => document,
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("UNVERIFIED /ObjStm flood: PDFium unavailable: {error}");
            std::process::exit(test_support::UNVERIFIED_EXIT);
        }
        Err(error) => panic!("the padded form did not open: {error}"),
    };
    let started = Instant::now();
    let traits = document.form_traits();
    let scanned = started.elapsed();
    assert_eq!(
        (traits.usage_rights_signature, traits.sig_flags_append_only),
        (None, None),
        "a name with no stream after it leaves the scan incomplete"
    );
    let field = document
        .form_fields()
        .unwrap()
        .into_iter()
        .find(|field| field.fillable && field.kind == FormFieldKind::Text)
        .expect("filled-form.pdf has a fillable text field");
    let (_, report) = document
        .fill_form(&BTreeMap::from([(
            field.name,
            FieldValue::Text("flood".into()),
        )]))
        .unwrap();
    assert_eq!(report.form, traits);
    eprintln!(
        "{FLOOD_DONE} {} bytes of names, traits in {scanned:?}, fill in {:?}",
        FLOOD_BYTES,
        started.elapsed()
    );
}

/// Elements in the hostile structure tree's deep chain: far past the
/// nesting PDFium follows while it builds the tree (this dylib attaches a
/// chain of 32 under the tree's first element and drops one of 33 whole,
/// measured 2026-09-29).
const STRUCTURE_DEEP_CHAIN: usize = 2_000;
/// Elements in its shallow chain, well inside that limit, so the walk
/// lists a nested branch beside the hostile ones.
const STRUCTURE_NEAR_CHAIN: usize = 16;
const STRUCTURE_DONE: &str = "STRUCTURE TREE READ:";
const STRUCTURE_TEST: &str =
    "hostile_input::a_cyclic_deeply_nested_structure_tree_reads_each_element_once";

/// A tagged catalog (`/MarkInfo /Marked true`) whose structure tree is
/// hostile three ways: an element lists itself, its parent and the tree
/// root among its kids (`/K`); a chain of [`STRUCTURE_DEEP_CHAIN`] elements
/// nests each inside the one before; and two elements name each other as
/// parent (`/P`). No mutated corpus case is tagged, so this is the sweep's
/// only case that reaches PDFium's structure-tree parse. A child reads the
/// page's structure within [`STALL_DEADLINE`]: the read must end, list
/// each element once, stop at the cap, and still list the well-formed
/// nested chain of [`STRUCTURE_NEAR_CHAIN`] in pre-order.
///
/// PDFium itself keeps a kid only when the kid's `/P` names the element
/// listing it, and attaches an element only through a `/P` chain that
/// reaches the root within its nesting limit. So the cyclic kids, the `/P`
/// cycle and the deep chain never reach the walk: this case proves that
/// PDFium's parse and the walk end on them, and
/// `structure::tests::a_repeated_structure_kid_is_listed_once` proves the
/// walk's listed-once guard (disabling the guard leaves this case green).
#[test]
fn a_cyclic_deeply_nested_structure_tree_reads_each_element_once() {
    if test_support::is_child() {
        return structure_in_this_process();
    }
    let run = test_support::run_child(STRUCTURE_TEST, &[], STALL_DEADLINE, None);
    match run.outcome {
        ChildOutcome::Exited(0) => assert!(
            run.output.contains(STRUCTURE_DONE),
            "the child exited green without reporting an outcome"
        ),
        ChildOutcome::Exited(test_support::UNVERIFIED_EXIT) => {
            eprintln!("UNVERIFIED hostile structure tree: the child had no PDFium");
        }
        outcome => panic!(
            "the hostile structure tree ended {outcome:?} after {:?}; the child's output is above",
            run.elapsed
        ),
    }
}

/// Objects: 1 catalog, 2 pages, 3 the page, 4 the tree root, 5 a `Sect`
/// whose kids are itself, 6, the root and both chains' first elements, 6 a
/// `P` owning MCID 0 whose kids lead back to 5, 7 the parent tree, 8 the
/// page content, 9 and 10 the `/P` cycle (9 owns MCID 2), then the near
/// chain (`near-<n>`, its last owns MCID 3) and the deep chain
/// (`deep-<n>`, its last owns MCID 1). Every element has a unique `/T`, so
/// a repeat shows in the listing.
fn hostile_structure_pdf() -> Vec<u8> {
    // Each chain's first object number.
    let near = 11;
    let deep = near + STRUCTURE_NEAR_CHAIN;
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 4 0 R >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 8 0 R \
         /StructParents 0 >>"
            .to_string(),
        "<< /Type /StructTreeRoot /K [5 0 R] /ParentTree 7 0 R >>".to_string(),
        format!(
            "<< /Type /StructElem /S /Sect /T (sect) /P 4 0 R \
             /K [5 0 R 6 0 R 4 0 R {near} 0 R {deep} 0 R] >>"
        ),
        "<< /Type /StructElem /S /P /T (p) /P 5 0 R /Pg 3 0 R /K [0 5 0 R 6 0 R] >>".to_string(),
        format!(
            "<< /Nums [0 [6 0 R {} 0 R 9 0 R {} 0 R]] >>",
            deep + STRUCTURE_DEEP_CHAIN - 1,
            near + STRUCTURE_NEAR_CHAIN - 1
        ),
        crate::testing::stream(
            "/P << /MCID 0 >> BDC 0 0 1 rg 10 10 40 40 re f EMC \
             /Span << /MCID 1 >> BDC 1 0 0 rg 55 10 40 40 re f EMC \
             /Span << /MCID 2 >> BDC 0 1 0 rg 100 10 40 40 re f EMC \
             /Span << /MCID 3 >> BDC 0 0 0 rg 145 10 40 40 re f EMC",
        ),
        "<< /Type /StructElem /S /Span /T (cycle-a) /P 10 0 R /Pg 3 0 R /K 2 >>".to_string(),
        "<< /Type /StructElem /S /Span /T (cycle-b) /P 9 0 R /K [9 0 R] >>".to_string(),
    ];
    for (name, length, first, mcid) in [
        ("near", STRUCTURE_NEAR_CHAIN, near, 3),
        ("deep", STRUCTURE_DEEP_CHAIN, deep, 1),
    ] {
        for index in 0..length {
            let parent = if index == 0 { 5 } else { first + index - 1 };
            let kids = if index + 1 == length {
                format!("/Pg 3 0 R /K {mcid}")
            } else {
                format!("/K {} 0 R", first + index + 1)
            };
            objects.push(format!(
                "<< /Type /StructElem /S /Div /T ({name}-{index}) /P {parent} 0 R {kids} >>"
            ));
        }
    }
    crate::testing::assemble_pdf(&objects)
}

fn structure_in_this_process() {
    let document = match PdfDocument::open(hostile_structure_pdf()) {
        Ok(document) => document,
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("UNVERIFIED hostile structure tree: PDFium unavailable: {error}");
            std::process::exit(test_support::UNVERIFIED_EXIT);
        }
        Err(error) => panic!("the hostile structure tree did not open: {error}"),
    };
    let elements_in_file = 4 + STRUCTURE_NEAR_CHAIN + STRUCTURE_DEEP_CHAIN;
    let started = Instant::now();
    let structure = document.structure(1, 512).unwrap();
    let elapsed = started.elapsed();
    assert!(structure.tagged, "the catalog is marked");
    let titles: Vec<&str> = structure
        .elements
        .iter()
        .map(|element| element.title.as_deref().unwrap_or(""))
        .collect();
    let distinct: std::collections::HashSet<&&str> = titles.iter().collect();
    assert_eq!(distinct.len(), titles.len(), "an element was listed twice");
    assert!(
        structure.elements.len() <= elements_in_file,
        "{} elements listed from a tree of {elements_in_file}",
        structure.elements.len()
    );
    let listed = |title: &str| {
        structure
            .elements
            .iter()
            .position(|element| element.title.as_deref() == Some(title))
    };
    let sect = listed("sect").expect("the cyclic Sect is listed");
    assert_eq!(structure.elements[sect].depth, 0);
    // The near chain, pre-order under the Sect: each element one deeper.
    let near: Vec<(usize, usize)> = (0..STRUCTURE_NEAR_CHAIN)
        .map(|index| {
            let at = listed(&format!("near-{index}"))
                .unwrap_or_else(|| panic!("near-{index} is not listed: {titles:?}"));
            (at, structure.elements[at].depth)
        })
        .collect();
    assert!(
        near.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1),
        "the near chain is not contiguous pre-order: {near:?}"
    );
    assert_eq!(
        near.iter().map(|(_, depth)| *depth).collect::<Vec<_>>(),
        (1..=STRUCTURE_NEAR_CHAIN).collect::<Vec<_>>()
    );
    assert_eq!(
        structure.elements[near[STRUCTURE_NEAR_CHAIN - 1].0].marked_content_ids,
        vec![3]
    );
    let capped = document.structure(1, 2).unwrap();
    assert_eq!(capped.elements, structure.elements[..2].to_vec());
    assert!(capped.truncated);
    let deep_listed = titles
        .iter()
        .filter(|title| title.starts_with("deep-"))
        .count();
    eprintln!(
        "{STRUCTURE_DONE} {} of {elements_in_file} elements listed in {elapsed:?} \
         (deepest depth {:?}, {deep_listed} of the deep chain, cycle listed: {}, truncated {})",
        structure.elements.len(),
        structure.elements.iter().map(|element| element.depth).max(),
        titles.contains(&"cycle-a") || titles.contains(&"cycle-b"),
        structure.truncated,
    );
}

/// The parent's detection, proven. A child told to abort at case 2, panic
/// at case 3 and hang at case 4 yields exactly those three findings, each
/// classified and attributed to its case with a reproducer of that case's
/// bytes, and the run resumes after each one to finish cases 0, 1 and 5.
/// Cases 0 and 1 each sleep 2.5 s and do nothing else: the child outlives
/// the 4 s deadline without a 4 s gap between case lines, so a deadline
/// that counted the whole child instead of each case would report case 1
/// as a hang. They used to sleep 2 s and then exercise the case, which
/// left the exercise 2 s; case 0's took 1.0 to 1.8 s on CI's Linux runner
/// and twice took longer, and the parent rightly called that a hang. Case 4
/// keeps printing while it hangs, so a deadline that any output restarted
/// would never report it.
#[test]
fn hostile_runner_attributes_abort_panic_and_hang_to_their_cases() {
    let deadline = Duration::from_secs(4);
    let Some(run) = run_corpus(
        HOSTILE_SEED,
        0..6,
        6,
        deadline,
        Some("slow:0,slow:1,abort:2,panic:3,hang:4"),
    ) else {
        eprintln!("UNVERIFIED hostile runner self-test: the child had no PDFium");
        return;
    };
    let found: Vec<(usize, &FindingKind)> = run
        .findings
        .iter()
        .map(|finding| (finding.case, &finding.kind))
        .collect();
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        matches!(found[0], (2, FindingKind::Crash(how)) if how.contains("SIGABRT")),
        "{found:?}"
    );
    assert!(
        matches!(found[1], (3, FindingKind::Crash(how)) if how.contains("exit code 101")),
        "{found:?}"
    );
    assert_eq!(found[2], (4, &FindingKind::Hang(deadline)));
    assert_eq!(run.reports.keys().copied().collect::<Vec<_>>(), [0, 1, 5]);
    assert_eq!(run.reports[&0], SELFTEST_SLEPT);
    assert_eq!(run.reports[&1], SELFTEST_SLEPT);
    assert_ne!(run.reports[&5], SELFTEST_SLEPT);
    for finding in &run.findings {
        assert_eq!(
            std::fs::read(&finding.reproducer).unwrap(),
            run.case(finding.case).bytes,
            "{}",
            run.describe(finding)
        );
        eprintln!("self-test finding: {}", run.describe(finding));
    }
}

/// The same seed yields the same cases, byte for byte; another seed yields
/// others. Every case changes its probe, and every (probe, mutator) pair is
/// covered. Needs no PDFium.
#[test]
fn hostile_corpus_is_a_pure_function_of_its_seed() {
    let seeds = seeds();
    let list = |seed: u64| -> Vec<String> {
        (0..CASE_COUNT)
            .map(|id| generate(seed, id, &seeds).sha256)
            .collect()
    };
    let first = list(HOSTILE_SEED);
    assert_eq!(first, list(HOSTILE_SEED));
    let other = list(HOSTILE_SEED ^ 1);
    let shared = first.iter().filter(|sha| other.contains(sha)).count();
    assert!(
        shared < CASE_COUNT / 10,
        "{shared} cases survive a seed change"
    );
    let mut pairs = std::collections::BTreeSet::new();
    for id in 0..CASE_COUNT {
        let case = generate(HOSTILE_SEED, id, &seeds);
        let (_, probe_bytes) = seeds.iter().find(|(name, _)| *name == case.probe).unwrap();
        assert_ne!(
            &case.bytes,
            probe_bytes,
            "case {id} ({}, {}) left its probe unchanged",
            case.mutator.name(),
            case.detail
        );
        pairs.insert((case.probe, case.mutator));
    }
    assert_eq!(pairs.len(), SEED_PROBES.len() * MUTATORS.len());
}
