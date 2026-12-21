//! A filesystem adapter; document semantics stay in glassdocx-core.
use glassdocx_agent::*;
use glassdocx_core::*;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("version" | "--version") if args.len() == 1 => {
            print_json(&json!({"engine_version":env!("CARGO_PKG_VERSION"),"contract_version":CONTRACT_VERSION}))
        }
        Some("inspect") if args.len() == 2 => {
            let document = DocxDocument::open(read_source(Path::new(&args[1]))?)?;
            // Where the pictures sit and what each section's headers and
            // footers are, as a host's reader is told; null when the core
            // cannot read them.
            let image_placements = document.image_placements().ok().map(|i| i.placements);
            let sections = document.sections().ok();
            print_json(&json!({"revision":document.revision(),"descriptor":document.descriptor(),"image_placements":image_placements,"sections":sections}))
        }
        Some("create") if args.len() == 3 => {
            let spec: DocxCreateSpec = read_json(Path::new(&args[1]))?;
            let document = DocxDocument::create(&spec)?;
            publish_document(Path::new(&args[2]), &document, None)?;
            print_json(&json!({"output":args[2],"revision":document.revision()}))
        }
        Some("apply") if args.len() == 4 => {
            let source_path = Path::new(&args[1]);
            let source = read_source(source_path)?;
            let transaction = read_transaction(Path::new(&args[2]))?;
            let document = DocxDocument::open(source.clone())?;
            if transaction.base_revision.as_ref() != Some(document.revision()) {
                return Err("CLI apply requires the exact base_revision from inspect".into());
            }
            let (output, receipt) = document.apply(&transaction)?;
            verify_transaction(source, &transaction, output.source_bytes()).map_err(|e| e.to_string())?;
            publish_document(Path::new(&args[3]), &output, Some((source_path, document.revision())))?;
            print_json(&json!({"output":args[3],"receipt":receipt}))
        }
        Some("verify") if args.len() == 4 => {
            let transaction = read_transaction(Path::new(&args[2]))?;
            let receipt = verify_transaction(read_source(Path::new(&args[1]))?, &transaction, &read_source(Path::new(&args[3]))?).map_err(|e| e.to_string())?;
            print_json(&json!({"semantic_verified":true,"rendered_pages_verified":false,"receipt":receipt}))
        }
        Some("tools") if args.len() == 1 => print_json(&tool_catalog()),
        Some("mcp") if args.len() == 3 && args[1] == "--root" => mcp(Path::new(&args[2])),
        Some("conformance") => conformance(&args[1..]),
        _ => Err(format!("Usage: glassdocx inspect FILE | create SPEC.json OUTPUT.docx | apply SOURCE.docx TRANSACTION.json OUTPUT.docx | verify SOURCE.docx TRANSACTION.json OUTPUT.docx | tools | mcp --root DIRECTORY | {CONFORMANCE_USAGE}")),
    }
}
const CONFORMANCE_USAGE: &str = "conformance [--corpus DIRECTORY] [--report FILE]";
/// Runs the conformance kit against the in-memory reference host, adding one
/// case per .docx/.docm file directly inside the corpus directory. Prints the
/// report, writes it to the report file when given, and fails unless it passed.
fn conformance(args: &[String]) -> Result<(), String> {
    let mut corpus = BTreeMap::new();
    let mut report_path = None;
    let mut options = args.iter();
    while let Some(option) = options.next() {
        let value = options.next().ok_or(CONFORMANCE_USAGE)?;
        match option.as_str() {
            "--corpus" if corpus.is_empty() => {
                for entry in fs::read_dir(value).map_err(|e| format!("{value}: {e}"))? {
                    let path = entry.map_err(|e| e.to_string())?.path();
                    if path.is_file() && docx_extension(&path).is_ok() {
                        let name = path
                            .file_name()
                            .and_then(|v| v.to_str())
                            .ok_or("Corpus file names must be UTF-8")?;
                        corpus.insert(name.to_string(), read_source(&path)?);
                    }
                }
                if corpus.is_empty() {
                    return Err(format!("{value} holds no .docx or .docm files"));
                }
            }
            "--report" if report_path.is_none() => report_path = Some(PathBuf::from(value)),
            _ => return Err(format!("Usage: glassdocx {CONFORMANCE_USAGE}")),
        }
    }
    let report = conformance::run_conformance(corpus, |fixtures| {
        let host = conformance::MemoryHost {
            sources: fixtures.sources.clone(),
            ..Default::default()
        };
        DocxToolServer::new(host, Default::default())
    });
    let mut bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    if let Some(path) = report_path {
        fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    io::stdout()
        .lock()
        .write_all(&bytes)
        .map_err(|e| e.to_string())?;
    if !report.passed {
        let failed = report
            .cases
            .iter()
            .filter(|case| !case.passed && !case.host_specific)
            .count();
        return Err(format!("Conformance failed: {failed} case(s) did not pass"));
    }
    Ok(())
}
const MAX_JSON_BYTES: u64 = 2 * 1024 * 1024;
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err("JSON specification exceeds the CLI 2 MiB limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
fn read_transaction(path: &Path) -> Result<DocxTransaction, String> {
    let transaction: DocxTransaction = read_json(path)?;
    if transaction.edits.len() > DocxToolLimits::default().max_operations {
        return Err("The transaction exceeds the CLI operation limit".into());
    }
    Ok(transaction)
}
fn publish_document(
    path: &Path,
    document: &DocxDocument,
    source: Option<(&Path, &DocxRevision)>,
) -> Result<(), String> {
    let extension = if document.descriptor().format == DocxFormat::Docm {
        "docm"
    } else {
        "docx"
    };
    if path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
        != Some(extension)
    {
        return Err("Output extension must preserve the document's DOCX/DOCM format".into());
    }
    if let Some((source, revision)) = source {
        if DocxRevision::of(&read_source(source)?) != *revision {
            return Err("Source changed before publication; inspect and apply again".into());
        }
    }
    publish(path, document.source_bytes())
}

fn print_json(value: &Value) -> Result<(), String> {
    serde_json::to_writer_pretty(io::stdout().lock(), value).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
fn read_source(path: &Path) -> Result<Vec<u8>, String> {
    docx_extension(path)?;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let limit = MAX_SOURCE_BYTES as u64;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("DOCX source exceeds the CLI byte limit".into());
    }
    Ok(bytes)
}
fn publish(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        return Err(format!("Output already exists: {}", path.display()));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = None;
    for suffix in 0..1000 {
        let candidate = parent.join(format!(".glassdocx-{}-{suffix}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                temporary = Some((candidate, file));
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    let (temporary, mut file) = temporary.ok_or("Could not allocate an output staging file")?;
    let result = (|| {
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        fs::hard_link(&temporary, path)
            .map_err(|e| format!("Could not atomically publish output without overwriting: {e}"))
    })();
    let _ = fs::remove_file(&temporary);
    result
}
struct FileHost {
    root: PathBuf,
}
impl FileHost {
    fn asset(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self
            .root
            .join(reference)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !path.starts_with(&self.root) || !path.is_file() {
            return Err("Image asset is outside the authorized root or is not a file".into());
        }
        if !matches!(
            path.extension()
                .and_then(|v| v.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("png" | "jpg" | "jpeg")
        ) {
            return Err("Image asset must use .png, .jpg or .jpeg".into());
        }
        Ok(path)
    }
    fn source(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self
            .root
            .join(reference)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !path.starts_with(&self.root) || !path.is_file() {
            return Err("Source is outside the authorized root or is not a file".into());
        }
        docx_extension(&path)?;
        Ok(path)
    }
    fn output(&self, reference: &str) -> Result<PathBuf, String> {
        let requested = self.root.join(reference);
        let parent = requested
            .parent()
            .ok_or("Output has no parent")?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !parent.starts_with(&self.root) {
            return Err("Output is outside the authorized root".into());
        }
        let path = parent.join(requested.file_name().ok_or("Output has no file name")?);
        docx_extension(&path)?;
        if path.exists() {
            return Err("Output already exists; choose a new version".into());
        }
        Ok(path)
    }
    fn check_source(&self, intent: &DocxToolIntent) -> Result<(), String> {
        if let Some(reference) = &intent.source {
            let path = self.source(reference)?;
            if let Some(expected) = &intent.source_revision {
                if DocxRevision::of(&read_source(&path)?) != *expected {
                    return Err("Source changed outside this session; reopen before saving".into());
                }
            }
        }
        Ok(())
    }
}
fn docx_extension(path: &Path) -> Result<(), String> {
    match path
        .extension()
        .and_then(|v| v.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("docx" | "docm") => Ok(()),
        _ => Err("Source and output must use .docx or .docm".into()),
    }
}
impl DocxToolHost for FileHost {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        self.check_source(intent)?;
        for reference in &intent.asset_sources {
            self.asset(reference)?;
        }
        if let Some(destination) = &intent.destination {
            self.output(destination)?;
        }
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        read_source(&self.source(reference)?)
    }
    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let file = fs::File::open(self.asset(reference)?).map_err(|e| e.to_string())?;
        if file.metadata().map_err(|e| e.to_string())?.len() > max_bytes as u64 {
            return Err(format!("Image asset exceeds {max_bytes} bytes"));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > max_bytes {
            return Err("Image asset grew beyond its byte allowance".into());
        }
        Ok(bytes)
    }
    fn write_output(
        &mut self,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<DocxOutputRef, String> {
        self.check_source(intent)?;
        let document = DocxDocument::open(bytes.to_vec())?;
        let extension = if document.descriptor().format == DocxFormat::Docm {
            "docm"
        } else {
            "docx"
        };
        let path = if let Some(destination) = &intent.destination {
            self.output(destination)?
        } else {
            let original = intent
                .source
                .as_deref()
                .map(Path::new)
                .and_then(Path::file_stem)
                .and_then(|v| v.to_str())
                .unwrap_or("Document");
            (1..=9999)
                .map(|version| {
                    self.root
                        .join(format!("{original}_v{version:02}.{extension}"))
                })
                .find(|path| !path.exists())
                .ok_or("No versioned destination available")?
        };
        if path
            .extension()
            .and_then(|v| v.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
            != Some(extension)
        {
            return Err("Output extension must preserve the document's DOCX/DOCM format".into());
        }
        let reference = path.to_string_lossy().into_owned();
        if serde_json::to_vec(&reference)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_REFERENCE_BYTES
        {
            return Err(
                "The output reference exceeds the host result budget; choose a shorter destination"
                    .into(),
            );
        }
        self.check_source(intent)?;
        publish(&path, bytes)?;
        Ok(DocxOutputRef {
            reference,
            revision: DocxRevision::of(bytes),
        })
    }
    fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String> {
        let path = self.root.join(".glassdocx-audit.jsonl");
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err("Audit path is a symbolic link".into());
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, trace).map_err(|e| e.to_string())?;
        file.write_all(b"\n").map_err(|e| e.to_string())?;
        file.sync_data().map_err(|e| e.to_string())
    }
}
fn mcp(root: &Path) -> Result<(), String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err("MCP root must be a directory".into());
    }
    let mut session = McpSession::new(DocxToolServer::new(FileHost { root }, Default::default()));
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        // A caller cannot force an unbounded JSON allocation with a long line.
        let mut bytes = Vec::new();
        let count = (&mut input)
            .take(2 * 1024 * 1024 + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        if bytes.len() > 2 * 1024 * 1024 {
            return Err("MCP request exceeds the 2 MiB limit".into());
        }
        let response = match serde_json::from_slice(&bytes) {
            Ok(request) => session.handle(request),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Invalid JSON"}}),
            ),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response).map_err(|e| e.to_string())?;
            output.write_all(b"\n").map_err(|e| e.to_string())?;
            output.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "glassdocx-cli-test-{}-{}",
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
    fn source() -> DocxDocument {
        DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![DocxNewParagraph {
                text: "Original".into(),
                style: None,
            }],
            ..Default::default()
        })
        .unwrap()
    }
    #[test]
    fn exclusive_publication_never_overwrites_and_leaves_no_staging_file() {
        let directory = Directory::new();
        let output = directory.0.join("report.docx");
        publish(&output, b"original").unwrap();
        assert!(publish(&output, b"replacement").is_err());
        assert_eq!(fs::read(output).unwrap(), b"original");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }
    #[test]
    fn source_revision_destination_format_and_root_are_enforced() {
        let directory = Directory::new();
        let document = source();
        fs::write(directory.0.join("source.docx"), document.source_bytes()).unwrap();
        let mut host = FileHost {
            root: directory.0.canonicalize().unwrap(),
        };
        assert!(host.output("../outside.docx").is_err());
        assert!(host.output("wrong.txt").is_err());
        let mut intent = DocxToolIntent {
            action: DocxToolAction::Save,
            source: Some("source.docx".into()),
            asset_sources: Vec::new(),
            source_revision: Some(document.revision().clone()),
            destination: Some("output.docm".into()),
        };
        assert!(host.write_output(&intent, document.source_bytes()).is_err());
        intent.destination = None;
        let saved = host.write_output(&intent, document.source_bytes()).unwrap();
        assert!(saved.reference.ends_with("source_v01.docx"));
        fs::write(directory.0.join("source.docx"), b"changed").unwrap();
        assert!(host.write_output(&intent, document.source_bytes()).is_err());
    }
    #[test]
    fn image_resolution_enforces_root_format_and_preload_size() {
        let directory = Directory::new();
        let outside = Directory::new();
        fs::write(directory.0.join("logo.png"), b"asset").unwrap();
        fs::write(directory.0.join("wrong.txt"), b"asset").unwrap();
        fs::write(outside.0.join("private.png"), b"asset").unwrap();
        let mut host = FileHost {
            root: directory.0.canonicalize().unwrap(),
        };
        assert_eq!(host.resolve_asset("logo.png", 5).unwrap(), b"asset");
        assert!(host.resolve_asset("logo.png", 4).is_err());
        assert!(host.resolve_asset("wrong.txt", 100).is_err());
        assert!(host
            .resolve_asset(outside.0.join("private.png").to_str().unwrap(), 100)
            .is_err());
        let intent = DocxToolIntent {
            action: DocxToolAction::Open,
            source: None,
            asset_sources: vec![outside.0.join("private.png").to_string_lossy().into()],
            source_revision: None,
            destination: None,
        };
        assert!(host.authorize(&intent).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                outside.0.join("private.png"),
                directory.0.join("escape.png"),
            )
            .unwrap();
            assert!(host.resolve_asset("escape.png", 100).is_err());
        }
    }
    #[test]
    fn json_and_operation_budgets_are_enforced_before_publication() {
        let directory = Directory::new();
        let path = directory.0.join("spec.json");
        fs::write(&path, vec![b' '; MAX_JSON_BYTES as usize + 1]).unwrap();
        assert!(read_json::<DocxCreateSpec>(&path)
            .unwrap_err()
            .contains("2 MiB"));
        let operation = json!({"op":"insert_paragraph","after":null,"text":"One","style":null});
        fs::write(
            &path,
            serde_json::to_vec(&json!({"edits":vec![operation;129]})).unwrap(),
        )
        .unwrap();
        assert!(read_transaction(&path)
            .unwrap_err()
            .contains("operation limit"));
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }
    #[test]
    fn direct_cli_publication_checks_format_and_rereads_the_source() {
        let directory = Directory::new();
        let document = source();
        let input = directory.0.join("source.docx");
        fs::write(&input, document.source_bytes()).unwrap();
        assert!(publish_document(&directory.0.join("wrong.docm"), &document, None).is_err());
        assert!(publish_document(&directory.0.join("wrong.txt"), &document, None).is_err());
        fs::write(&input, b"concurrent edit").unwrap();
        let output = directory.0.join("output.docx");
        assert!(
            publish_document(&output, &document, Some((&input, document.revision())))
                .unwrap_err()
                .contains("Source changed")
        );
        assert!(!output.exists());
        assert_eq!(fs::read(&input).unwrap(), b"concurrent edit");
    }
    #[cfg(unix)]
    #[test]
    fn symlink_sources_and_audit_files_cannot_escape_the_root() {
        let root = Directory::new();
        let outside = Directory::new();
        let external = outside.0.join("secret.docx");
        fs::write(&external, source().source_bytes()).unwrap();
        std::os::unix::fs::symlink(&external, root.0.join("linked.docx")).unwrap();
        let mut host = FileHost {
            root: root.0.canonicalize().unwrap(),
        };
        assert!(host.source("linked.docx").is_err());
        std::os::unix::fs::symlink(&external, root.0.join(".glassdocx-audit.jsonl")).unwrap();
        assert!(host
            .record_trace(&DocxToolTrace {
                contract_version: CONTRACT_VERSION,
                tool: "test".into(),
                request: json!({}),
                result: json!({})
            })
            .is_err());
    }
}
