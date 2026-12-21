//! An internal, unpublished filesystem adapter over glassslides-core. It owns
//! path policy and exclusive publication; slide semantics stay in the core.
//! Native PowerPoint rendering is unverified: `render` draws GlassSlides' own
//! preview, and `verify` replays an edit through the core, never PowerPoint.
//! `tools` and `mcp` serve glassslides-agent's canonical tools.
use glassslides_agent::tool_catalog;
use glassslides_core::*;
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

mod mcp;

const USAGE: &str = "Usage: glassslides inspect FILE
       glassslides create SPEC.json OUTPUT.pptx
       glassslides apply SOURCE TRANSACTION.json OUTPUT
       glassslides verify SOURCE TRANSACTION.json OUTPUT
       glassslides render FILE SLIDE_INDEX [--png WIDTH OUTPUT.png]
       glassslides search FILE QUERY [--limit N]
       glassslides tools
       glassslides mcp --root DIRECTORY
Decks are .pptx, .pptm or .potx; an output keeps the format its package declares.
SLIDE_INDEX is zero-based. Outputs are never overwritten.
tools prints the agent tool catalog; mcp serves those tools on stdio, confined
to DIRECTORY.
Internal and unpublished. Native PowerPoint rendering is unverified.";

/// Specifications and transactions are read up to this many bytes.
const MAX_JSON_BYTES: u64 = 2 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["inspect", file] => {
            let document = open(Path::new(file))?;
            print_json(
                &json!({"revision": document.revision(), "descriptor": document.descriptor()}),
            )
        }
        ["create", spec, output] => {
            let slides: Vec<SlidesCreateSlide> = read_json(Path::new(spec))?;
            let document = SlidesDocument::create(&slides)?;
            publish_created(Path::new(output), &document)?;
            print_json(&json!({"output": output, "revision": document.revision()}))
        }
        ["apply", source, transaction, output] => {
            let source_path = Path::new(source);
            let bytes = read_source(source_path)?;
            let transaction: SlidesTransaction = read_json(Path::new(transaction))?;
            let document = SlidesDocument::open(bytes.clone())?;
            // The core refuses a transaction whose base_revision is not
            // exactly this source's revision.
            let (written, receipt) = document.apply(&transaction)?;
            if !receipt.verification.passed {
                return Err(failed(&receipt));
            }
            verify_slides_transaction(bytes, &transaction, written.source_bytes())
                .map_err(|error| error.to_string())?;
            publish_edit(
                Path::new(output),
                &written,
                source_path,
                document.revision(),
            )?;
            print_json(&json!({"output": output, "receipt": receipt}))
        }
        ["verify", source, transaction, output] => {
            let transaction: SlidesTransaction = read_json(Path::new(transaction))?;
            let output_path = Path::new(output);
            let output = open(output_path)?;
            require_format_extension(output_path, &output)?;
            let receipt = verify_slides_transaction(
                read_source(Path::new(source))?,
                &transaction,
                output.source_bytes(),
            )
            .map_err(|error| error.to_string())?;
            if !receipt.verification.passed {
                return Err(failed(&receipt));
            }
            print_json(&json!({
                "semantic_verified": true,
                "rendered_verified": false,
                "receipt": receipt,
            }))
        }
        ["render", file, index] => {
            let render = open(Path::new(file))?.render(slide_index(index)?)?;
            print_json(&json!(render))
        }
        ["render", file, index, "--png", width, output] => {
            let output = Path::new(output);
            require_extension(output, "png")?;
            let width = render_width(width)?;
            let png = open(Path::new(file))?.render_png(slide_index(index)?, width)?;
            publish(output, &png)?;
            print_json(&json!({"output": output, "width": width}))
        }
        ["search", file, query] => search(file, query, RESOURCE_LIMITS.max_search_hits),
        ["search", file, query, "--limit", limit] => search(file, query, search_limit(limit)?),
        ["tools"] => print_json(&tool_catalog()),
        ["mcp", "--root", root] => mcp::serve(Path::new(root)),
        _ => Err(USAGE.into()),
    }
}

fn open(path: &Path) -> Result<SlidesDocument, String> {
    Ok(SlidesDocument::open(read_source(path)?)?)
}

fn search(file: &str, query: &str, limit: usize) -> Result<(), String> {
    let hits = open(Path::new(file))?.search(query, limit);
    print_json(&json!({"hits": hits}))
}

fn failed(receipt: &SlidesEditReceipt) -> String {
    format!(
        "Verification failed; no file was written: {}",
        receipt.verification.checks.join("; ")
    )
}

fn slide_index(text: &str) -> Result<usize, String> {
    text.parse()
        .map_err(|_| format!("SLIDE_INDEX must be a zero-based slide number, not '{text}'"))
}

fn render_width(text: &str) -> Result<u32, String> {
    let (min, max) = (
        RESOURCE_LIMITS.min_render_width,
        RESOURCE_LIMITS.max_render_width,
    );
    text.parse()
        .ok()
        .filter(|width| (min..=max).contains(width))
        .ok_or_else(|| format!("WIDTH must be a whole number of pixels from {min} to {max}"))
}

fn search_limit(text: &str) -> Result<usize, String> {
    let max = RESOURCE_LIMITS.max_search_hits;
    text.parse()
        .ok()
        .filter(|limit| (1..=max).contains(limit))
        .ok_or_else(|| format!("--limit must be a whole number from 1 to {max}"))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = read_bounded(
        path,
        MAX_JSON_BYTES,
        "JSON input exceeds the CLI 2 MiB limit",
    )?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

fn read_source(path: &Path) -> Result<Vec<u8>, String> {
    require_deck_extension(path)?;
    read_bounded(
        path,
        MAX_SOURCE_BYTES as u64,
        &format!("Presentation exceeds the {MAX_SOURCE_BYTES}-byte source limit"),
    )
}

/// The file's bytes, reading at most one byte past `limit` to refuse it.
fn read_bounded(path: &Path, limit: u64, refusal: &str) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(refusal.into());
    }
    Ok(bytes)
}

fn require_deck_extension(path: &Path) -> Result<(), String> {
    match extension(path).as_deref() {
        Some("pptx" | "pptm" | "potx") => Ok(()),
        _ => Err(format!(
            "{} is not a .pptx, .pptm or .potx presentation",
            path.display()
        )),
    }
}

fn require_extension(path: &Path, required: &str) -> Result<(), String> {
    if extension(path).as_deref() == Some(required) {
        return Ok(());
    }
    Err(format!(
        "{} must use the .{required} extension",
        path.display()
    ))
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
}

/// Refuse `path` unless its extension is the one `document`'s package format
/// requires.
fn require_format_extension(path: &Path, document: &SlidesDocument) -> Result<(), String> {
    let format = document
        .format()
        .ok_or("The package declares no .pptx, .pptm or .potx presentation content type")?;
    if extension(path).as_deref() != Some(format.extension()) {
        return Err(format!(
            "{} must use the .{} extension: the package declares that format, PowerPoint refuses a file whose extension disagrees with it, and GlassSlides does not convert formats",
            path.display(),
            format.extension()
        ));
    }
    Ok(())
}

/// Publish a newly created deck at `path`.
fn publish_created(path: &Path, document: &SlidesDocument) -> Result<(), String> {
    require_format_extension(path, document)?;
    publish(path, document.source_bytes())
}

/// Publish an edit's result at `path` only while `source` still holds the
/// revision the edit was based on.
fn publish_edit(
    path: &Path,
    written: &SlidesDocument,
    source: &Path,
    base_revision: &SlidesRevision,
) -> Result<(), String> {
    require_format_extension(path, written)?;
    if SlidesRevision::of(&read_source(source)?) != *base_revision {
        return Err("Source changed before publication; inspect and apply again".into());
    }
    publish(path, written.source_bytes())
}

fn print_json(value: &Value) -> Result<(), String> {
    serde_json::to_writer_pretty(io::stdout().lock(), value).map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

/// Write `bytes` to `path` without ever replacing a file: stage them beside
/// it, then hard-link the staged file into place, which fails when `path`
/// exists.
fn publish(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        return Err(format!("Output already exists: {}", path.display()));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = None;
    for suffix in 0..1000 {
        let candidate = parent.join(format!(".glassslides-{}-{suffix}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                staged = Some((candidate, file));
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(staging_failed(path, error)),
        }
    }
    let (staged, mut file) = staged.ok_or("Could not allocate an output staging file")?;
    let result = (|| {
        file.write_all(bytes)
            .map_err(|error| staging_failed(path, error))?;
        file.sync_all()
            .map_err(|error| staging_failed(path, error))?;
        drop(file);
        fs::hard_link(&staged, path).map_err(|error| {
            format!(
                "Could not publish {} without overwriting: {error}",
                path.display()
            )
        })
    })();
    let _ = fs::remove_file(&staged);
    result
}

fn staging_failed(path: &Path, error: io::Error) -> String {
    format!("Could not stage {}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    pub(crate) const REPORT: &[u8] =
        include_bytes!("../../glassslides-core/fixtures/slides/report.pptx");

    /// A fresh empty directory, removed on drop.
    pub(crate) struct Directory(pub(crate) PathBuf);
    impl Directory {
        pub(crate) fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "glassslides-cli-unit-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn publication_never_overwrites_and_leaves_no_staging_file() {
        let directory = Directory::new();
        let output = directory.0.join("deck.pptx");
        publish(&output, b"original").unwrap();
        assert!(publish(&output, b"replacement")
            .unwrap_err()
            .contains("already exists"));
        assert_eq!(fs::read(&output).unwrap(), b"original");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }

    #[test]
    fn an_edit_is_not_published_when_its_source_changed_after_it_was_read() {
        let directory = Directory::new();
        let source = directory.0.join("source.pptx");
        fs::write(&source, REPORT).unwrap();
        let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let output = directory.0.join("output.pptx");
        fs::write(&source, b"concurrent edit").unwrap();
        assert!(
            publish_edit(&output, &document, &source, document.revision())
                .unwrap_err()
                .contains("Source changed")
        );
        assert!(!output.exists());
        fs::write(&source, REPORT).unwrap();
        publish_edit(&output, &document, &source, document.revision()).unwrap();
        assert_eq!(fs::read(&output).unwrap(), REPORT);
    }
}
