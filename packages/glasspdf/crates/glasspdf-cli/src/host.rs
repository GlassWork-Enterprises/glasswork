//! The filesystem side of the CLI: capped reads, no-clobber publication and
//! [`FsHost`], the [`PdfToolHost`] the MCP server runs on. Nothing here
//! reads a PDF: the core and the agent own every document semantic.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use glasspdf_agent::{
    PdfOutputRef, PdfToolHost, PdfToolIntent, PdfToolLimits, PdfToolTrace, MAX_REFERENCE_BYTES,
};
use glasspdf_core::{PdfHooks, PdfPassword, PdfRevision, SystemHooks};

/// The largest source the CLI reads: the tool server's retained-byte
/// budget, which one open handle may fill.
pub fn max_source_bytes() -> u64 {
    PdfToolLimits::default().max_retained_bytes as u64
}

const PDF: &[&str] = &["pdf"];
const IMAGES: &[&str] = &["png", "jpg", "jpeg"];

/// A file's bytes, refusing one over `limit` before reading past it.
pub fn read_capped(path: &Path, limit: u64, what: &str) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| format!("{what} {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{what} {}: {e}", path.display()))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{what} {} is over {limit} bytes", path.display()));
    }
    Ok(bytes)
}

/// Whether `path`'s extension is one of `allowed`, ignoring case.
pub fn has_extension(path: &Path, allowed: &[&str]) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| allowed.contains(&value.to_ascii_lowercase().as_str()))
}

/// Write `bytes` to `path` only if nothing is there, file or link. The
/// early check names the path before any bytes are staged; [`write_new`]
/// refuses again a file that appears after it.
pub fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", path.display()),
        ));
    }
    write_new(path, bytes)
}

/// Stage a private file beside `path`, then hard-link it into place, which
/// fails with `AlreadyExists` rather than replace anything there, even a
/// file created a moment before. No staging file remains.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (staging, mut file) = (0..1000)
        .find_map(|suffix| {
            let candidate = parent.join(format!(".glasspdf-{}-{suffix}.tmp", std::process::id()));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => Some(Ok((candidate, file))),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .unwrap_or_else(|| {
            Err(io::Error::other(
                "could not allocate a staging file beside the output",
            ))
        })?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            fs::hard_link(&staging, path)
        });
    let _ = fs::remove_file(&staging);
    result
}

/// A [`PdfToolHost`] confined to one directory. References are paths
/// relative to the root, never absolute, and every one must resolve inside
/// it after symlinks: a `..` or a link that leaves the root is refused.
/// Sources are `.pdf` files and image assets `.png`/`.jpg`/`.jpeg`.
/// Outputs are new `.pdf` files: an explicit destination that does not
/// exist yet, or `<source stem>_vNN.pdf` beside the source, the first
/// number free. Nothing is ever overwritten, a source least of all.
/// Published references are root-relative, so a later `open_pdf` takes
/// them as they are. The one password is the one the user gave the CLI
/// (by environment variable), offered for any source that needs one. Each
/// trace is one JSON line on stderr, with the request's passwords already
/// redacted by the tool server and a render's PNG replaced by its size and
/// SHA-256 ([`trace_line`]). No OCR.
pub struct FsHost {
    root: PathBuf,
    password: Option<String>,
    hooks: Arc<dyn PdfHooks>,
    traces: Box<dyn Write>,
}

impl FsHost {
    pub fn new(root: &Path, password: Option<String>) -> Result<Self, String> {
        let root = root
            .canonicalize()
            .map_err(|e| format!("Root {}: {e}", root.display()))?;
        if !root.is_dir() {
            return Err(format!("Root {} is not a directory", root.display()));
        }
        Ok(Self {
            root,
            password,
            hooks: Arc::new(SystemHooks),
            traces: Box::new(io::stderr()),
        })
    }

    /// Stamp `hooks`' clock and ids instead of the system's: the
    /// conformance cassettes' fixed ones.
    #[cfg(test)]
    pub fn with_hooks(mut self, hooks: Arc<dyn PdfHooks>) -> Self {
        self.hooks = hooks;
        self
    }

    /// Write traces to `traces` instead of stderr, which a test harness
    /// does not capture.
    #[cfg(test)]
    pub fn with_traces(mut self, traces: Box<dyn Write>) -> Self {
        self.traces = traces;
        self
    }

    /// An existing file inside the root with one of `extensions`.
    fn existing(
        &self,
        reference: &str,
        extensions: &[&str],
        what: &str,
    ) -> Result<PathBuf, String> {
        relative(reference, what)?;
        let path = self
            .root
            .join(reference)
            .canonicalize()
            .map_err(|e| format!("{what} {reference:?}: {e}"))?;
        if !path.starts_with(&self.root) {
            return Err(format!("{what} {reference:?} is outside the root"));
        }
        if !path.is_file() {
            return Err(format!("{what} {reference:?} is not a file"));
        }
        if !has_extension(&path, extensions) {
            return Err(format!(
                "{what} {reference:?} must be one of {extensions:?}"
            ));
        }
        Ok(path)
    }

    /// A new `.pdf` path inside the root, in a directory that exists.
    fn new_output(&self, reference: &str) -> Result<PathBuf, String> {
        relative(reference, "Destination")?;
        let requested = Path::new(reference);
        let name = match requested.components().next_back() {
            Some(Component::Normal(name)) => name,
            _ => return Err(format!("Destination {reference:?} does not name a file")),
        };
        let parent = self
            .root
            .join(requested.parent().unwrap_or(Path::new("")))
            .canonicalize()
            .map_err(|e| format!("Destination {reference:?}: {e}"))?;
        if !parent.starts_with(&self.root) {
            return Err(format!("Destination {reference:?} is outside the root"));
        }
        let path = parent.join(name);
        if !has_extension(&path, PDF) {
            return Err(format!("Destination {reference:?} must end in .pdf"));
        }
        if fs::symlink_metadata(&path).is_ok() {
            return Err(format!(
                "Destination {reference:?} already exists; choose a new name"
            ));
        }
        Ok(path)
    }

    /// `path` (inside the root) relative to it, `/`-separated, within the
    /// reference budget.
    fn reference_of(&self, path: &Path) -> Result<String, String> {
        let relative = path
            .strip_prefix(&self.root)
            .map_err(|_| format!("{} is outside the root", path.display()))?;
        let reference = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if serde_json::to_string(&reference).map_or(usize::MAX, |json| json.len())
            > MAX_REFERENCE_BYTES
        {
            return Err(format!(
                "The output reference would exceed {MAX_REFERENCE_BYTES} bytes; choose a shorter destination"
            ));
        }
        Ok(reference)
    }

    /// `<source stem>_vNN.pdf` beside the source, the first number free,
    /// published without replacing anything.
    fn publish_version(&self, source: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let source = self.existing(source, PDF, "Source")?;
        let stem = source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("document");
        let directory = source.parent().unwrap_or(&self.root);
        for version in 1..=9999 {
            let path = directory.join(format!("{stem}_v{version:02}.pdf"));
            self.reference_of(&path)?;
            match publish(&path, bytes) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("Could not publish {}: {error}", path.display())),
            }
        }
        Err(format!(
            "Every version name for {stem} up to _v9999 is taken"
        ))
    }
}

/// Refuse an absolute reference, which `Path::join` would take in place of
/// the root: references name files relative to it.
fn relative(reference: &str, what: &str) -> Result<(), String> {
    if Path::new(reference).has_root() {
        return Err(format!(
            "{what} {reference:?} is absolute; references are relative to the root"
        ));
    }
    Ok(())
}

/// `trace` as one JSON line, a render's base64 PNG replaced by the PNG's
/// `byte_size` and `sha256`: a render's result is otherwise up to 2.7 MiB
/// of base64 on stderr, one line that fills a pipe nobody drains. The trace
/// still identifies the image the tool returned.
fn trace_line(trace: &PdfToolTrace) -> Result<Vec<u8>, String> {
    let mut trace = serde_json::to_value(trace).map_err(|e| e.to_string())?;
    if let Some(image) = trace
        .pointer_mut("/result/image")
        .and_then(serde_json::Value::as_object_mut)
    {
        if let Some(data) = image.remove("data_base64") {
            let png = data
                .as_str()
                .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
                .ok_or("A render's data_base64 is not a base64 string")?;
            let revision = PdfRevision::of(&png);
            image.insert(
                "data_omitted".into(),
                serde_json::json!({"byte_size": revision.byte_size, "sha256": revision.content_hash}),
            );
        }
    }
    let mut line = serde_json::to_vec(&trace).map_err(|e| e.to_string())?;
    line.push(b'\n');
    Ok(line)
}

impl PdfToolHost for FsHost {
    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String> {
        self.existing(&intent.source, PDF, "Source")?;
        for asset in &intent.asset_sources {
            self.existing(asset, IMAGES, "Image asset")?;
        }
        if let Some(destination) = &intent.destination {
            self.new_output(destination)?;
        }
        Ok(())
    }

    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        let path = self.existing(reference, PDF, "Source")?;
        read_capped(&path, max_source_bytes(), "Source")
    }

    fn password(&mut self, _reference: &str) -> Option<PdfPassword> {
        // Validated when the CLI read it, so this never drops a bad one.
        self.password
            .clone()
            .and_then(|password| PdfPassword::new(password).ok())
    }

    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let path = self.existing(reference, IMAGES, "Image asset")?;
        read_capped(&path, max_bytes as u64, "Image asset")
    }

    fn write_output(
        &mut self,
        intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String> {
        let path = match &intent.destination {
            Some(destination) => {
                let path = self.new_output(destination)?;
                self.reference_of(&path)?;
                publish(&path, bytes)
                    .map_err(|e| format!("Could not publish {destination:?}: {e}"))?;
                path
            }
            None => self.publish_version(&intent.source, bytes)?,
        };
        Ok(PdfOutputRef {
            reference: self.reference_of(&path)?,
            revision: PdfRevision::of(bytes),
        })
    }

    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String> {
        let line = trace_line(trace)?;
        self.traces
            .write_all(&line)
            .and_then(|()| self.traces.flush())
            .map_err(|e| e.to_string())
    }

    fn hooks(&self) -> Arc<dyn PdfHooks> {
        self.hooks.clone()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use glasspdf_agent::PdfToolAction;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// A temporary directory removed on drop.
    pub struct Directory(pub PathBuf);

    impl Directory {
        pub fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "glasspdf-cli-unit-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn save_intent(source: &str, destination: Option<&str>) -> PdfToolIntent {
        PdfToolIntent {
            action: PdfToolAction::Save,
            source: source.into(),
            asset_sources: Vec::new(),
            source_revision: None,
            destination: destination.map(Into::into),
        }
    }

    #[test]
    fn publication_never_replaces_a_file_or_a_link_and_leaves_no_staging_file() {
        let directory = Directory::new();
        let output = directory.0.join("out.pdf");
        publish(&output, b"first").unwrap();
        let error = publish(&output, b"second").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&output).unwrap(), b"first");
        #[cfg(unix)]
        {
            let dangling = directory.0.join("dangling.pdf");
            std::os::unix::fs::symlink(directory.0.join("nowhere.pdf"), &dangling).unwrap();
            assert!(publish(&dangling, b"x").is_err());
            assert!(!directory.0.join("nowhere.pdf").exists());
        }
        let names: Vec<_> = fs::read_dir(&directory.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            names.iter().all(|name| !name.starts_with(".glasspdf-")),
            "{names:?}"
        );
    }

    /// The link step itself never replaces a file: one that appears after
    /// `publish`'s early check (here, one already there) keeps its bytes.
    #[test]
    fn the_link_step_refuses_a_file_that_appears_after_the_check() {
        let directory = Directory::new();
        let output = directory.0.join("out.pdf");
        fs::write(&output, b"raced in").unwrap();
        let error = write_new(&output, b"ours").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&output).unwrap(), b"raced in");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }

    #[test]
    fn references_resolve_inside_the_root_only() {
        let root = Directory::new();
        let outside = Directory::new();
        fs::write(root.0.join("a.pdf"), b"%PDF").unwrap();
        fs::write(root.0.join("notes.txt"), b"secret").unwrap();
        fs::write(outside.0.join("b.pdf"), b"%PDF").unwrap();
        let mut host = FsHost::new(&root.0, None).unwrap();
        assert_eq!(host.resolve_source("a.pdf").unwrap(), b"%PDF");
        assert_eq!(host.resolve_source("./a.pdf").unwrap(), b"%PDF");
        let escape = format!(
            "../{}/b.pdf",
            outside.0.file_name().unwrap().to_str().unwrap()
        );
        // An absolute reference is refused even inside the root.
        let absolute = root.0.join("a.pdf");
        for reference in [
            escape.as_str(),
            outside.0.join("b.pdf").to_str().unwrap(),
            absolute.to_str().unwrap(),
            "notes.txt",
            "",
            "missing.pdf",
        ] {
            assert!(host.resolve_source(reference).is_err(), "{reference:?}");
            assert!(
                host.authorize(&save_intent(reference, None)).is_err(),
                "{reference:?}"
            );
        }
        let absolute_new = root.0.join("new.pdf");
        for destination in [
            "../out.pdf",
            "/tmp/out.pdf",
            absolute_new.to_str().unwrap(),
            "out.txt",
            "a.pdf",
            "..",
            "sub/",
        ] {
            assert!(
                host.authorize(&save_intent("a.pdf", Some(destination)))
                    .is_err(),
                "{destination:?}"
            );
        }
        assert!(host
            .authorize(&save_intent("a.pdf", Some("new.pdf")))
            .is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_root_is_refused_for_sources_assets_and_outputs() {
        let root = Directory::new();
        let outside = Directory::new();
        fs::write(outside.0.join("secret.pdf"), b"%PDF").unwrap();
        fs::write(outside.0.join("logo.png"), b"png").unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret.pdf"), root.0.join("linked.pdf"))
            .unwrap();
        std::os::unix::fs::symlink(outside.0.join("logo.png"), root.0.join("logo.png")).unwrap();
        std::os::unix::fs::symlink(&outside.0, root.0.join("away")).unwrap();
        let mut host = FsHost::new(&root.0, None).unwrap();
        assert!(host.resolve_source("linked.pdf").is_err());
        assert!(host.resolve_source("away/secret.pdf").is_err());
        assert!(host.resolve_asset("logo.png", 100).is_err());
        fs::write(root.0.join("a.pdf"), b"%PDF").unwrap();
        assert!(host
            .write_output(&save_intent("a.pdf", Some("away/new.pdf")), b"%PDF-out")
            .is_err());
        assert!(!outside.0.join("new.pdf").exists());
        // A link inside the root to a file inside it is followed.
        std::os::unix::fs::symlink(root.0.join("a.pdf"), root.0.join("alias.pdf")).unwrap();
        assert_eq!(host.resolve_source("alias.pdf").unwrap(), b"%PDF");
    }

    #[test]
    fn outputs_take_the_next_free_version_or_a_new_destination_and_never_a_source() {
        let root = Directory::new();
        fs::create_dir(root.0.join("forms")).unwrap();
        fs::write(root.0.join("forms/w9.pdf"), b"%PDF-source").unwrap();
        fs::write(root.0.join("forms/w9_v01.pdf"), b"%PDF-taken").unwrap();
        let mut host = FsHost::new(&root.0, None).unwrap();
        let first = host
            .write_output(&save_intent("forms/w9.pdf", None), b"%PDF-a")
            .unwrap();
        assert_eq!(first.reference, "forms/w9_v02.pdf");
        assert_eq!(first.revision, PdfRevision::of(b"%PDF-a"));
        let second = host
            .write_output(&save_intent("forms/w9.pdf", None), b"%PDF-b")
            .unwrap();
        assert_eq!(second.reference, "forms/w9_v03.pdf");
        let named = host
            .write_output(
                &save_intent("forms/w9.pdf", Some("forms/final.pdf")),
                b"%PDF-c",
            )
            .unwrap();
        assert_eq!(named.reference, "forms/final.pdf");
        assert!(host
            .write_output(
                &save_intent("forms/w9.pdf", Some("forms/final.pdf")),
                b"%PDF-d"
            )
            .is_err());
        assert!(host
            .write_output(
                &save_intent("forms/w9.pdf", Some("forms/w9.pdf")),
                b"%PDF-d"
            )
            .is_err());
        assert_eq!(
            fs::read(root.0.join("forms/w9.pdf")).unwrap(),
            b"%PDF-source"
        );
        assert_eq!(
            fs::read(root.0.join("forms/w9_v01.pdf")).unwrap(),
            b"%PDF-taken"
        );
        assert_eq!(fs::read(root.0.join("forms/final.pdf")).unwrap(), b"%PDF-c");
        // The published reference opens as a source.
        assert_eq!(host.resolve_source(&first.reference).unwrap(), b"%PDF-a");
    }

    #[test]
    fn reads_are_capped_before_they_finish() {
        let root = Directory::new();
        fs::write(root.0.join("logo.png"), b"12345").unwrap();
        let mut host = FsHost::new(&root.0, None).unwrap();
        assert_eq!(host.resolve_asset("logo.png", 5).unwrap(), b"12345");
        assert!(host
            .resolve_asset("logo.png", 4)
            .unwrap_err()
            .contains("over 4 bytes"));
        assert!(read_capped(&root.0.join("logo.png"), 4, "Test").is_err());
    }
}
