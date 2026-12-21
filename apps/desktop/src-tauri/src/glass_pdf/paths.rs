//! The path adapters `pdf_export` and `inspect` use: each reads a source
//! file, runs the core on the bytes, and writes new files, never the source.
//! Edits of one PDF go through the canonical tools (agent/glass_pdf_tools.rs)
//! instead; the retired `pdf_edit`'s per-op adapters left with it.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};

// The core's split report, under another name: this module's `SplitReport`
// (the host's, with the written files) flattens it in.
use glasspdf_core::SplitReport as PageSplitReport;

use super::{
    invalid_request, io_error, open_file, AssembleReport, FormFieldInfo, PdfDocument, PdfError,
    PdfHooks, PdfImageInfo, TextCensus,
};

fn read_file(path: &Path) -> Result<Vec<u8>, PdfError> {
    std::fs::read(path).map_err(|error| {
        io_error(format!(
            "Could not read {}: {}",
            path.display(),
            crate::utils::describe_read_error(&error)
        ))
    })
}

fn write_file(output: &Path, bytes: &[u8]) -> Result<(), PdfError> {
    crate::utils::write_file_atomically(output, bytes)
        .map_err(|error| io_error(format!("Could not save {}: {error}", output.display())))
}

/// Write each `(target, bytes)` as a new file, all or nothing. Unlike
/// `write_file` nothing is ever replaced: a name another writer took after
/// the caller's check fails instead of being clobbered, and any failure
/// removes the files this call created, and only those.
fn write_new_files(files: &[(&Path, &[u8])]) -> Result<(), PdfError> {
    for (index, (target, bytes)) in files.iter().enumerate() {
        if let Err(error) = write_new_file(target, bytes) {
            for (created, _) in &files[..index] {
                let _ = std::fs::remove_file(created);
            }
            return Err(error);
        }
    }
    Ok(())
}

fn write_new_file(output: &Path, bytes: &[u8]) -> Result<(), PdfError> {
    use std::io::Write as _;
    let save_error =
        |error: std::io::Error| io_error(format!("Could not save {}: {error}", output.display()));
    let mut temp =
        crate::utils::atomic_file::create_sibling_temp(output, output).map_err(save_error)?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(save_error)?;
    temp.persist_noclobber(output)
        .map(drop)
        .map_err(|error| save_error(error.error))
}

/// Whether a write to `b` would land on the file `a` names, under any
/// spelling of either path. The resolved paths answer most spellings; the
/// file identity answers the rest, such as macOS's firmlinked
/// `/System/Volumes/Data/...` twin of every user path, which canonicalizes
/// to a different string. A hard link to `a` counts as `a`.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    let (a, b) = (resolved(a), resolved(b));
    a == b || same_identity(&a, &b)
}

#[cfg(unix)]
fn same_identity(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// Windows has no stable file identity in std; its spellings of one file
/// (case, `\\?\`, `..`) all resolve to one string above.
#[cfg(not(unix))]
fn same_identity(_: &Path, _: &Path) -> bool {
    false
}

/// The file `path` names once the write path has created its missing
/// parents, which it does before renaming into place. Each existing prefix is
/// canonicalized as it is reached, so symlinks and case resolve as the
/// filesystem resolves them, and a `..` then pops a real directory: a missing
/// one is created as a real directory, and a lexical pass that pops `..`
/// before resolving would misplace `link/missing/../../a.pdf`. `canonicalize`
/// alone fails on any new path, and a raw comparison misses
/// `missing/../a.pdf`, which resolves to `a.pdf` once `missing/` exists.
fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => {
                resolved.push(other);
                if let Ok(real) = std::fs::canonicalize(&resolved) {
                    resolved = real;
                }
            }
        }
    }
    resolved
}

fn file_hash(path: &Path) -> Result<String, PdfError> {
    let bytes = read_file(path)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// Enumerate every form field in the file at `source`, read lazily.
pub fn form_fields(
    source: &Path,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<Vec<FormFieldInfo>, PdfError> {
    open_file(source)?.with_hooks(hooks.clone()).form_fields()
}

/// Count pages and extractable characters in the file at `path`, through
/// PDFium only. An unavailable PDFium is `PdfErrorKind::BackendUnavailable`,
/// so a caller can distinguish "no text" from "could not check".
pub fn text_census(path: &Path, hooks: &Arc<dyn PdfHooks>) -> Result<TextCensus, PdfError> {
    open_file(path)?.with_hooks(hooks.clone()).text_census()
}

/// The written files and the core's report on them, flattened in like
/// [`MergeReport`]'s: what the copies dropped (form fields, outline
/// entries, internal links, custom page labels), counted on the source and
/// summed over the parts.
#[derive(Debug, Clone, Serialize)]
pub struct SplitReport {
    pub source: String,
    pub output_dir: String,
    /// Every file here is new: split never replaces an existing file.
    pub files: Vec<String>,
    pub source_unchanged: bool,
    #[serde(flatten)]
    pub pages: PageSplitReport,
}

/// How many taken `page-N.pdf` names a split refusal lists before it
/// summarizes the rest as a count.
const SPLIT_REFUSAL_NAMES: usize = 10;

/// Write each page of `source` as a new `page-N.pdf` under `output_dir`.
/// The page names are derived, never named by the caller, so none may
/// replace anything: when any is taken (the source itself included),
/// nothing is written and the refusal lists the taken names. The files are
/// written and reported under `output_dir` resolved as the filesystem will
/// resolve it, so a spelling through a missing directory (`missing/..`)
/// neither hides a taken name nor leaves that directory behind.
pub fn split(
    source: &Path,
    output_dir: &Path,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<SplitReport, PdfError> {
    let before = file_hash(source)?;
    let (parts, pages) =
        PdfDocument::open_with_hooks(read_file(source)?, hooks.clone())?.split()?;
    let output_dir = resolved(output_dir);
    let targets = (1..=parts.len())
        .map(|number| output_dir.join(format!("page-{number}.pdf")))
        .collect::<Vec<_>>();
    // symlink_metadata: a dangling symlink still occupies its name.
    let taken = targets
        .iter()
        .filter(|target| target.symlink_metadata().is_ok())
        .map(|target| target.file_name().unwrap_or_default().to_string_lossy())
        .collect::<Vec<_>>();
    if !taken.is_empty() {
        let unlisted = taken.len().saturating_sub(SPLIT_REFUSAL_NAMES);
        return Err(invalid_request(format!(
            "split writes new files only; {} of its {} page file(s) already exist in \
             outputDir: {}{}. Nothing was written; choose an empty outputDir.",
            taken.len(),
            targets.len(),
            taken[..taken.len().min(SPLIT_REFUSAL_NAMES)].join(", "),
            if unlisted > 0 {
                format!(" and {unlisted} more")
            } else {
                String::new()
            },
        )));
    }
    std::fs::create_dir_all(&output_dir)
        .map_err(|error| io_error(format!("Could not create output dir: {error}")))?;
    let part_bytes = parts
        .iter()
        .map(PdfDocument::bytes)
        .collect::<Result<Vec<_>, _>>()?;
    let writes = targets
        .iter()
        .zip(&part_bytes)
        .map(|(target, bytes)| (target.as_path(), bytes.as_ref()))
        .collect::<Vec<_>>();
    write_new_files(&writes)?;
    Ok(SplitReport {
        source: source.to_string_lossy().into_owned(),
        output_dir: output_dir.to_string_lossy().into_owned(),
        files: targets
            .iter()
            .map(|target| target.to_string_lossy().into_owned())
            .collect(),
        source_unchanged: file_hash(source)? == before,
        pages,
    })
}

/// What [`extract_image`] wrote: the listing entry of the image it took
/// (flattened, so `extract_keeps_mask` says whether its mask came along)
/// and the new PNG.
#[derive(Debug, Clone, Serialize)]
pub struct ExtractImageReport {
    pub source: String,
    pub output: String,
    pub byte_size: usize,
    pub source_unchanged: bool,
    #[serde(flatten)]
    pub image: PdfImageInfo,
}

/// Write image `index` of page `page_number` of `source` (its position in
/// [`PdfDocument::images`], as `inspect_pdf`'s `images` query lists it) as
/// a new PNG at `output`. Like split's pages, the output is new: a taken
/// name, the source's included, is refused and nothing is written.
pub fn extract_image(
    source: &Path,
    page_number: usize,
    index: usize,
    output: &Path,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<ExtractImageReport, PdfError> {
    extract_image_then(source, page_number, index, output, hooks, || {})
}

/// [`extract_image`], calling `before_write` in the window between the
/// taken-name check and the write, where another writer can still take the
/// name: the write must then fail rather than replace it. Tests take the
/// name there.
fn extract_image_then(
    source: &Path,
    page_number: usize,
    index: usize,
    output: &Path,
    hooks: &Arc<dyn PdfHooks>,
    before_write: impl FnOnce(),
) -> Result<ExtractImageReport, PdfError> {
    let output = resolved(output);
    // symlink_metadata: a dangling symlink still occupies its name.
    if output.symlink_metadata().is_ok() {
        return Err(invalid_request(format!(
            "extract_image writes a new file; {} already exists. Nothing was written; \
             choose a new outputPath.",
            output.display()
        )));
    }
    let before = file_hash(source)?;
    let document = PdfDocument::open_with_hooks(read_file(source)?, hooks.clone())?;
    let images = document.images(page_number)?;
    let Some(image) = images.get(index).cloned() else {
        return Err(invalid_request(format!(
            "page {page_number} draws {} image(s); index {index} is out of range (0-based, \
             as inspect_pdf's images query lists them)",
            images.len()
        )));
    };
    let png = document.extract_image(page_number, index)?;
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| io_error(format!("Could not create output dir: {error}")))?;
    }
    before_write();
    write_new_file(&output, &png)?;
    Ok(ExtractImageReport {
        source: source.to_string_lossy().into_owned(),
        output: output.to_string_lossy().into_owned(),
        byte_size: png.len(),
        source_unchanged: file_hash(source)? == before,
        image,
    })
}

/// The written file and the core's report on it, flattened so the wire
/// keeps one `inputs`, `page_count` and `output_revision` beside what the
/// copy into a new document dropped (form fields, outline entries, `/Info`).
#[derive(Debug, Clone, Serialize)]
pub struct MergeReport {
    pub output: String,
    #[serde(flatten)]
    pub assembly: AssembleReport,
}

/// Concatenate the files at `sources` in order into `output`, a new file
/// that may not be any input under any spelling of its path.
pub fn merge(
    sources: &[PathBuf],
    output: &Path,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<MergeReport, PdfError> {
    if sources.is_empty() {
        return Err(invalid_request("'paths' must contain at least one PDF"));
    }
    if let Some((index, source)) = sources
        .iter()
        .enumerate()
        .find(|(_, source)| same_file(source, output))
    {
        return Err(invalid_request(format!(
            "merge writes a new file; outputPath resolves to input paths[{index}] ({})",
            source.display()
        )));
    }
    let mut documents = Vec::with_capacity(sources.len());
    for source in sources {
        let document =
            PdfDocument::open_with_hooks(read_file(source)?, hooks.clone()).map_err(|error| {
                PdfError::new(
                    error.kind,
                    format!("{}: {}", source.display(), error.message),
                )
            })?;
        documents.push(document);
    }
    let (merged, assembly) = PdfDocument::merge(&documents.iter().collect::<Vec<_>>())?;
    write_file(output, &merged.bytes()?)?;
    Ok(MergeReport {
        output: output.to_string_lossy().into_owned(),
        assembly,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_pdf::{pdfium_or_skip, refusal_or_skip, PdfErrorKind};

    #[test]
    fn split_and_merge_are_native_and_preserve_sources() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("three.pdf");
        let body = (1..=100)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        crate::document_extract::create_text_pdf(&source, "Three pages", &body).unwrap();
        let before = std::fs::read(&source).unwrap();

        let Some(split_report) = pdfium_or_skip(
            split(
                &source,
                &dir.path().join("pages"),
                &crate::glass_pdf::hooks_for(None),
            ),
            "split",
        ) else {
            return;
        };
        assert_eq!(split_report.files.len(), 3, "{split_report:?}");
        assert!(split_report.source_unchanged);
        // The core's report rides along, flattened: a plain text file has
        // nothing for the copies to drop.
        assert_eq!(split_report.pages.parts, 3);
        assert_eq!(split_report.pages.census.internal_links_before, 0);
        let wire = serde_json::to_value(&split_report).unwrap();
        assert!(wire.get("pages").is_none(), "{wire}");
        assert_eq!(wire["parts"], 3, "{wire}");
        assert_eq!(wire["custom_page_labels_after"], 0, "{wire}");
        for file in &split_report.files {
            assert_eq!(
                text_census(Path::new(file), &crate::glass_pdf::hooks_for(None))
                    .unwrap()
                    .pages,
                1
            );
        }

        let merged = dir.path().join("merged.pdf");
        let inputs = split_report
            .files
            .iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let merge_report = merge(&inputs, &merged, &crate::glass_pdf::hooks_for(None)).unwrap();
        assert_eq!(merge_report.assembly.page_count, 3);
        assert_eq!(merge_report.assembly.census.form_fields_after, 0);
        assert_eq!(merge_report.assembly.census.internal_links_after, 0);
        assert!(
            text_census(&merged, &crate::glass_pdf::hooks_for(None))
                .unwrap()
                .chars
                > 0
        );

        assert_eq!(std::fs::read(&source).unwrap(), before);
    }

    /// Truncated, garbage and missing sources each yield an error a caller
    /// can act on through every path facade: never a panic, never a partial
    /// output file. A missing file is this adapter's read failing (`Io`);
    /// the other two are bytes the core refuses (`Malformed`), which the
    /// core's own `malformed_inputs_fail_cleanly_and_write_nothing` checks
    /// on bytes. Moved here from the core with the facades it drives.
    #[test]
    fn malformed_inputs_fail_cleanly_and_write_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("flat.pdf");
        crate::document_extract::create_text_pdf(&good, "Flat form", "Account Number:\nAgree:")
            .unwrap();
        let bytes = std::fs::read(&good).unwrap();
        let truncated = dir.path().join("truncated.pdf");
        std::fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();
        let garbage = dir.path().join("garbage.pdf");
        std::fs::write(&garbage, b"%PDF-1.4\nthis is not a pdf\n").unwrap();
        let missing = dir.path().join("missing.pdf");
        let output = dir.path().join("never.png");
        for source in [&truncated, &garbage, &missing] {
            let open_error = match crate::glass_pdf::open(
                &source.to_string_lossy(),
                &crate::glass_pdf::hooks_for(None),
            ) {
                Err(error) => error,
                Ok(descriptor) => panic!("open accepted {}: {descriptor:?}", source.display()),
            };
            if open_error.is_backend_unavailable() {
                eprintln!("Skipping malformed-input assertion: {open_error}");
                return;
            }
            // A missing file is the host's read failing; the other two are
            // bytes PDFium will not parse. Every path facade agrees.
            let expected = if source == &missing {
                PdfErrorKind::Io
            } else {
                PdfErrorKind::Malformed
            };
            for (what, result) in [
                ("open", Err(open_error)),
                (
                    "form_fields",
                    form_fields(source, &crate::glass_pdf::hooks_for(None)).map(drop),
                ),
                (
                    "text_census",
                    text_census(source, &crate::glass_pdf::hooks_for(None)).map(drop),
                ),
                (
                    "extract_image",
                    extract_image(source, 1, 0, &output, &crate::glass_pdf::hooks_for(None))
                        .map(drop),
                ),
                (
                    "split",
                    split(
                        source,
                        &dir.path().join("pages"),
                        &crate::glass_pdf::hooks_for(None),
                    )
                    .map(drop),
                ),
            ] {
                let error = result.unwrap_err();
                assert_eq!(
                    error.kind,
                    expected,
                    "{what} of {}: {error}",
                    source.display()
                );
            }
            assert!(
                !output.exists(),
                "{} left an output behind",
                source.display()
            );
            assert!(!output.exists());
        }
        // A garbage member poisons a merge as a whole, and nothing is written.
        let merged = dir.path().join("merged.pdf");
        assert_eq!(
            merge(
                &[good.clone(), garbage.clone()],
                &merged,
                &crate::glass_pdf::hooks_for(None)
            )
            .unwrap_err()
            .kind,
            PdfErrorKind::Malformed
        );
        assert!(!merged.exists());
    }

    /// The self-signed CMS probe (`fixtures/pdf/one-off/`, a signature
    /// OpenSSL verified) through the rewriting path adapters left after
    /// `pdf_edit` retired: split and merge (either order) refuse it as
    /// signed, and the directory holds only the inputs afterwards. Edits of
    /// one PDF reach the core through the canonical tools, whose refusal
    /// `corpus::a_cryptographically_signed_pdf_refuses_every_rewrite` proves.
    #[test]
    fn a_signed_pdf_is_refused_by_split_and_merge_and_nothing_is_written() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf");
        let bytes = std::fs::read(fixtures.join("one-off/self-signed-cms-probe.pdf")).unwrap();
        if pdfium_or_skip(PdfDocument::open(bytes.clone()), "signed probe").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("signed.pdf");
        std::fs::write(&source, &bytes).unwrap();
        let unsigned = dir.path().join("unsigned.pdf");
        std::fs::copy(fixtures.join("generated/filled-form.pdf"), &unsigned).unwrap();
        let hooks = crate::glass_pdf::hooks_for(None);
        let output = dir.path().join("output.pdf");
        let signed_refusal = |what: String, result: Result<(), PdfError>| {
            let error = result.expect_err(&what);
            assert_eq!(
                error.kind,
                PdfErrorKind::SignedRewriteRefused,
                "{what}: {error}"
            );
        };
        signed_refusal(
            "split".into(),
            split(&source, &dir.path().join("pages"), &hooks).map(drop),
        );
        for inputs in [
            [unsigned.clone(), source.clone()],
            [source.clone(), unsigned.clone()],
        ] {
            signed_refusal(
                format!("merge {inputs:?}"),
                merge(&inputs, &output, &hooks).map(drop),
            );
        }
        assert_eq!(listing(dir.path()), ["signed.pdf", "unsigned.pdf"]);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    /// Spellings of `dir/a.pdf` that do not name it textually. The write
    /// path creates missing parents before it renames, so `missing/..` lands
    /// on `a.pdf`; through a symlinked directory, `..` pops the link's target.
    fn equivalent_spellings(dir: &Path) -> Vec<PathBuf> {
        let a = dir.join("a.pdf");
        let mut spellings = vec![
            a.clone(),
            dir.join(".").join("a.pdf"),
            dir.join("missing").join("..").join("a.pdf"),
        ];
        #[cfg(unix)]
        {
            let link = dir.join("link.pdf");
            std::os::unix::fs::symlink(&a, &link).unwrap();
            spellings.push(link);
            // x/l -> y: x/l/missing/../../a.pdf is y/missing/../../a.pdf,
            // i.e. a.pdf, although a lexical pass reads it as x/a.pdf.
            std::fs::create_dir_all(dir.join("x")).unwrap();
            std::fs::create_dir_all(dir.join("y")).unwrap();
            std::os::unix::fs::symlink(dir.join("y"), dir.join("x").join("l")).unwrap();
            spellings.push(dir.join("x/l/missing/../../a.pdf"));
        }
        #[cfg(target_os = "macos")]
        {
            // The Data volume's firmlinks give every user file a second
            // spelling that canonicalizes to a different string.
            let real = std::fs::canonicalize(&a).unwrap();
            let twin = Path::new("/System/Volumes/Data").join(real.strip_prefix("/").unwrap());
            assert!(twin.exists(), "no firmlinked twin at {}", twin.display());
            assert_ne!(std::fs::canonicalize(&twin).unwrap(), real);
            spellings.push(twin);
        }
        spellings
    }

    /// The guard runs before any input is read, so it needs no PDFium: an
    /// output naming an input under any spelling is refused everywhere, and
    /// nothing (not even a missing directory) is created.
    #[test]
    fn source_never_overwritten_by_merge_even_via_equivalent_path() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        let b = dir.path().join("b.pdf");
        crate::document_extract::create_text_pdf(&a, "A", "Alpha").unwrap();
        crate::document_extract::create_text_pdf(&b, "B", "Bravo").unwrap();
        let outputs = equivalent_spellings(dir.path());
        let before = file_hash(&a).unwrap();
        let files = listing(dir.path());
        for output in outputs {
            let error = merge(
                &[a.clone(), b.clone()],
                &output,
                &crate::glass_pdf::hooks_for(None),
            )
            .unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(
                error.message.contains("resolves to input paths[0]"),
                "{error}"
            );
            assert_eq!(file_hash(&a).unwrap(), before, "{}", output.display());
            assert_eq!(listing(dir.path()), files, "{}", output.display());
            #[cfg(unix)]
            assert!(listing(&dir.path().join("y")).is_empty());
        }
    }

    /// extract_image writes only a new file, so an output naming the source
    /// under any spelling is a taken name, refused before the source is
    /// read: no PDFium needed, and nothing (not even a missing directory)
    /// is created.
    #[test]
    fn source_never_overwritten_by_extract_image_even_via_equivalent_path() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        crate::document_extract::create_text_pdf(&a, "A", "Alpha").unwrap();
        let outputs = equivalent_spellings(dir.path());
        let before = file_hash(&a).unwrap();
        let files = listing(dir.path());
        for output in outputs {
            let error =
                extract_image(&a, 1, 0, &output, &crate::glass_pdf::hooks_for(None)).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(error.message.contains("already exists"), "{error}");
            assert_eq!(file_hash(&a).unwrap(), before, "{}", output.display());
            assert_eq!(listing(dir.path()), files, "{}", output.display());
            #[cfg(unix)]
            assert!(listing(&dir.path().join("y")).is_empty());
        }
    }

    #[test]
    fn source_never_overwritten_by_split_into_occupied_dir() {
        let dir = tempfile::tempdir().unwrap();
        let body = (1..=100)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");

        // Another file already holds page-1.pdf.
        let source = dir.path().join("three.pdf");
        crate::document_extract::create_text_pdf(&source, "Three pages", &body).unwrap();
        let occupied = dir.path().join("occupied");
        std::fs::create_dir(&occupied).unwrap();
        std::fs::write(occupied.join("page-1.pdf"), b"sentinel").unwrap();
        let Some(error) = refusal_or_skip(
            split(&source, &occupied, &crate::glass_pdf::hooks_for(None)),
            "split into a taken name",
        ) else {
            return;
        };
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("page-1.pdf"), "{error}");
        assert!(error.message.contains("Nothing was written"), "{error}");
        assert_eq!(
            std::fs::read(occupied.join("page-1.pdf")).unwrap(),
            b"sentinel"
        );
        assert_eq!(listing(&occupied), ["page-1.pdf"]);
        // The same directory spelled through one that does not exist: the
        // taken name is still seen, and `missing/` is never created.
        let error = split(
            &source,
            &occupied.join("missing").join(".."),
            &crate::glass_pdf::hooks_for(None),
        )
        .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(
            error
                .message
                .contains("already exist in outputDir: page-1.pdf"),
            "{error}"
        );
        assert_eq!(listing(&occupied), ["page-1.pdf"]);

        // The source itself is page-1.pdf inside outputDir.
        let inside = dir.path().join("inside");
        std::fs::create_dir(&inside).unwrap();
        let named = inside.join("page-1.pdf");
        crate::document_extract::create_text_pdf(&named, "Three pages", &body).unwrap();
        let before = std::fs::read(&named).unwrap();
        let error = refusal_or_skip(
            split(&named, &inside, &crate::glass_pdf::hooks_for(None)),
            "split over its source",
        )
        .unwrap();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("page-1.pdf"), "{error}");
        assert_eq!(std::fs::read(&named).unwrap(), before);
        assert_eq!(listing(&inside), ["page-1.pdf"]);
    }

    /// The race split's pre-check cannot close: a name taken after the check
    /// fails the write instead of being replaced, and the files this call
    /// already created are removed.
    #[test]
    fn source_never_overwritten_by_split_even_when_a_name_is_taken_after_its_check() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("page-1.pdf");
        let taken = dir.path().join("page-2.pdf");
        std::fs::write(&taken, b"another writer").unwrap();
        let error = write_new_files(&[
            (first.as_path(), b"one".as_slice()),
            (taken.as_path(), b"two".as_slice()),
        ])
        .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Io, "{error}");
        assert!(error.message.contains("page-2.pdf"), "{error}");
        assert_eq!(std::fs::read(&taken).unwrap(), b"another writer");
        assert_eq!(listing(dir.path()), ["page-2.pdf"]);
    }

    /// The same race for extract_image: a name another writer takes after
    /// the check fails the write, the other writer's bytes survive, and no
    /// temp file is left beside them.
    #[test]
    fn extract_image_never_replaces_a_name_taken_after_its_check() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("scan.pdf");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/image-only.pdf"),
            &source,
        )
        .unwrap();
        let output = dir.path().join("logo.png");
        let result = extract_image_then(
            &source,
            1,
            0,
            &output,
            &crate::glass_pdf::hooks_for(None),
            || std::fs::write(&output, b"another writer").unwrap(),
        );
        let Some(error) = refusal_or_skip(result, "extract_image into a name taken late") else {
            return;
        };
        assert_eq!(error.kind, PdfErrorKind::Io, "{error}");
        assert!(error.message.contains("logo.png"), "{error}");
        assert_eq!(std::fs::read(&output).unwrap(), b"another writer");
        assert_eq!(listing(dir.path()), ["logo.png", "scan.pdf"]);
    }
}
