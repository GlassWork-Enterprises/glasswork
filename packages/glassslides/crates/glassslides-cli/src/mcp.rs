//! `glassslides mcp --root DIRECTORY`: the canonical slides tools over
//! newline-delimited stdio, every source, picture and output confined to one
//! directory. The tools and their lifecycle live in glassslides-agent; this
//! module owns the root policy, publication and the audit file.
use super::{extension, publish, read_bounded, read_source, require_format_extension};
use glassslides_agent::{
    McpSession, SlidesOutputRef, SlidesToolAction, SlidesToolHost, SlidesToolIntent,
    SlidesToolLimits, SlidesToolServer, SlidesToolTrace, MAX_REFERENCE_BYTES,
};
use glassslides_core::{SlidesDocument, SlidesFormat, SlidesRevision};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};

/// Longest request line read from stdin, newline excluded.
const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
/// One JSON trace per tool call, appended inside the root.
const AUDIT_FILE: &str = ".glassslides-audit.jsonl";
/// How many `_vNN` names a default save tries before refusing.
const MAX_VERSION_ATTEMPTS: u32 = 10_000;

/// Serve one MCP session on stdin and stdout until stdin closes.
pub(crate) fn serve(root: &Path) -> Result<(), String> {
    let server = SlidesToolServer::new(RootHost::new(root)?, SlidesToolLimits::default());
    serve_lines(
        &mut McpSession::new(server),
        io::stdin().lock(),
        io::stdout().lock(),
    )
}

/// Answer each newline-delimited JSON-RPC message on `input` with one line
/// on `output`. A line over [`MAX_LINE_BYTES`] ends the session: it is
/// refused before it is buffered whole, and nothing after it can be framed.
fn serve_lines<H: SlidesToolHost>(
    session: &mut McpSession<H>,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    loop {
        let mut line = Vec::new();
        let read = (&mut input)
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') && line.len() > MAX_LINE_BYTES {
            return Err("An MCP request line exceeds the 2 MiB limit; the session ends".into());
        }
        let response = match serde_json::from_slice(&line) {
            Ok(message) => session.handle(message),
            Err(_) => Some(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32700, "message": "Invalid JSON"},
            })),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response).map_err(|error| error.to_string())?;
            output
                .write_all(b"\n")
                .and_then(|()| output.flush())
                .map_err(|error| error.to_string())?;
        }
    }
}

/// A host that reads and publishes only inside `root`. Every reference is
/// joined to the root and resolved through its symbolic links before the
/// check, at authorization and again at publication, so a link, `..` or an
/// absolute path cannot reach outside it. Saves never replace a file.
struct RootHost {
    root: PathBuf,
}

impl RootHost {
    fn new(root: &Path) -> Result<Self, String> {
        let root = root
            .canonicalize()
            .map_err(|error| format!("{}: {error}", root.display()))?;
        if !root.is_dir() {
            return Err(format!("{} is not a directory", root.display()));
        }
        Ok(Self { root })
    }

    /// The regular file `reference` names inside the root, links resolved.
    fn existing(&self, reference: &str, what: &str) -> Result<PathBuf, String> {
        let path = self
            .root
            .join(reference)
            .canonicalize()
            .map_err(|error| format!("{what} {reference}: {error}"))?;
        if !path.starts_with(&self.root) {
            return Err(format!("{what} {reference} is outside the MCP root"));
        }
        if !path.is_file() {
            return Err(format!("{what} {reference} is not a regular file"));
        }
        Ok(path)
    }

    fn source(&self, reference: &str) -> Result<PathBuf, String> {
        self.existing(reference, "Source")
    }

    fn asset(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self.existing(reference, "Picture")?;
        if !matches!(extension(&path).as_deref(), Some("png" | "jpg" | "jpeg")) {
            return Err(format!("Picture {reference} must use .png, .jpg or .jpeg"));
        }
        Ok(path)
    }

    /// Where a save publishes: its destination, or the source's next free
    /// `_vNN` sibling. Always a new name inside the root with the format's
    /// extension.
    fn output(&self, intent: &SlidesToolIntent) -> Result<PathBuf, String> {
        let format = intent.format.ok_or("A save must name the package format")?;
        let path = match (&intent.destination, &intent.source) {
            (Some(destination), _) => self.new_file(destination)?,
            (None, Some(source)) => next_version(&self.source(source)?, format)?,
            (None, None) => {
                return Err("save_pptx needs a destination for a newly created deck".into())
            }
        };
        if extension(&path).as_deref() != Some(format.extension()) {
            return Err(format!(
                "The output must use the .{} extension the package declares",
                format.extension()
            ));
        }
        if fs::symlink_metadata(&path).is_ok() {
            return Err(format!(
                "{} already exists; choose a new name or omit destination",
                self.relative(&path)?
            ));
        }
        Ok(path)
    }

    /// `reference` as a file name in an existing directory of the root, the
    /// directory's links resolved.
    fn new_file(&self, reference: &str) -> Result<PathBuf, String> {
        let requested = self.root.join(reference);
        let name = requested
            .file_name()
            .ok_or_else(|| format!("Destination {reference} names no file"))?;
        let directory = requested
            .parent()
            .ok_or_else(|| format!("Destination {reference} names no directory"))?
            .canonicalize()
            .map_err(|error| format!("Destination {reference}: {error}"))?;
        if !directory.starts_with(&self.root) {
            return Err(format!("Destination {reference} is outside the MCP root"));
        }
        Ok(directory.join(name))
    }

    /// `path` relative to the root: the reference a client passes back.
    fn relative(&self, path: &Path) -> Result<String, String> {
        Ok(path
            .strip_prefix(&self.root)
            .map_err(|_| "A published path left the MCP root")?
            .to_string_lossy()
            .into_owned())
    }

    /// Refuse when the source no longer holds the revision it was opened at.
    fn check_source_unchanged(&self, intent: &SlidesToolIntent) -> Result<(), String> {
        if let (Some(source), Some(revision)) = (&intent.source, &intent.source_revision) {
            if SlidesRevision::of(&read_source(&self.source(source)?)?) != *revision {
                return Err("The source changed outside this session; open it again".into());
            }
        }
        Ok(())
    }
}

/// The first free `_vNN` sibling of `source` under `format`'s extension: the
/// source counts as v1, so its first copy is `_v02`, and `deck_v02` versions
/// to `deck_v03` — GlassWork's convention. An extension that agrees with the
/// format keeps its case.
fn next_version(source: &Path, format: SlidesFormat) -> Result<PathBuf, String> {
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("The source name is not UTF-8")?;
    let (base, first) = stem
        .rsplit_once("_v")
        .filter(|(_, digits)| digits.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|(base, digits)| Some((base, digits.parse::<u32>().ok()?.checked_add(1)?)))
        .unwrap_or((stem, 2));
    let suffix = match source.extension().and_then(|value| value.to_str()) {
        Some(suffix) if suffix.eq_ignore_ascii_case(format.extension()) => suffix,
        _ => format.extension(),
    };
    let directory = source.parent().ok_or("The source has no directory")?;
    (first..first.saturating_add(MAX_VERSION_ATTEMPTS))
        .map(|version| directory.join(format!("{base}_v{version:02}.{suffix}")))
        .find(|path| fs::symlink_metadata(path).is_err())
        .ok_or_else(|| "No free versioned name; pass a destination".into())
}

impl SlidesToolHost for RootHost {
    fn authorize(&mut self, intent: &SlidesToolIntent) -> Result<(), String> {
        if let Some(source) = &intent.source {
            self.source(source)?;
        }
        for reference in &intent.asset_sources {
            self.asset(reference)?;
        }
        if intent.action == SlidesToolAction::Save {
            self.output(intent)?;
        }
        Ok(())
    }

    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        read_source(&self.source(reference)?)
    }

    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        read_bounded(
            &self.asset(reference)?,
            max_bytes as u64,
            &format!("Picture {reference} exceeds {max_bytes} bytes"),
        )
    }

    /// Everything authorization checked is checked again here, against the
    /// root as it is now, immediately before the exclusive publication.
    fn write_output(
        &mut self,
        intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<SlidesOutputRef, String> {
        let path = self.output(intent)?;
        // The bytes being published, not the intent, decide the extension.
        let document = SlidesDocument::open(bytes.to_vec())?;
        require_format_extension(&path, &document)?;
        let reference = self.relative(&path)?;
        if serde_json::to_vec(&reference)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_REFERENCE_BYTES
        {
            return Err(format!(
                "The output reference exceeds {MAX_REFERENCE_BYTES} bytes; choose a shorter destination"
            ));
        }
        self.check_source_unchanged(intent)?;
        publish(&path, bytes)?;
        Ok(SlidesOutputRef {
            reference,
            revision: document.revision().clone(),
        })
    }

    fn record_trace(&mut self, trace: &SlidesToolTrace) -> Result<(), String> {
        let path = self.root.join(AUDIT_FILE);
        if fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.is_file()) {
            return Err(format!("{AUDIT_FILE} is not a regular file"));
        }
        let mut line = serde_json::to_vec(trace).map_err(|error| error.to_string())?;
        line.push(b'\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| format!("{AUDIT_FILE}: {error}"))?;
        file.write_all(&line)
            .and_then(|()| file.sync_data())
            .map_err(|error| format!("{AUDIT_FILE}: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{Directory, REPORT};
    #[cfg(unix)]
    use glassslides_agent::CONTRACT_VERSION;

    fn host(directory: &Directory) -> RootHost {
        RootHost::new(&directory.0).unwrap()
    }

    fn save(source: Option<&str>, destination: Option<&str>) -> SlidesToolIntent {
        SlidesToolIntent {
            action: SlidesToolAction::Save,
            source: source.map(Into::into),
            asset_sources: Vec::new(),
            source_revision: source.map(|_| SlidesRevision::of(REPORT)),
            destination: destination.map(Into::into),
            format: Some(SlidesFormat::Pptx),
        }
    }

    #[test]
    fn default_saves_take_the_next_free_version_and_never_an_existing_name() {
        let directory = Directory::new();
        fs::write(directory.0.join("deck.pptx"), REPORT).unwrap();
        let mut host = host(&directory);
        let saved = host.write_output(&save(Some("deck.pptx"), None), REPORT);
        assert_eq!(saved.unwrap().reference, "deck_v02.pptx");
        let saved = host.write_output(&save(Some("deck.pptx"), None), REPORT);
        assert_eq!(saved.unwrap().reference, "deck_v03.pptx");
        let saved = host.write_output(&save(Some("deck_v03.pptx"), None), REPORT);
        assert_eq!(saved.unwrap().reference, "deck_v04.pptx");
        // A dangling link holds its name too.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(directory.0.join("gone"), directory.0.join("deck_v05.pptx"))
                .unwrap();
            let saved = host.write_output(&save(Some("deck.pptx"), None), REPORT);
            assert_eq!(saved.unwrap().reference, "deck_v06.pptx");
        }
        // A misnamed source versions under the format its package declares,
        // and an agreeing extension keeps its case.
        fs::write(directory.0.join("misnamed.pptm"), REPORT).unwrap();
        fs::write(directory.0.join("UPPER.PPTX"), REPORT).unwrap();
        let path = |source| next_version(&host.source(source).unwrap(), SlidesFormat::Pptx);
        assert!(path("misnamed.pptm")
            .unwrap()
            .ends_with("misnamed_v02.pptx"));
        assert!(path("UPPER.PPTX").unwrap().ends_with("UPPER_v02.PPTX"));
        // A created deck has no source to version from.
        assert!(host
            .write_output(&save(None, None), REPORT)
            .unwrap_err()
            .contains("needs a destination"));
        assert_eq!(
            host.write_output(&save(None, Some("new.pptx")), REPORT)
                .unwrap()
                .reference,
            "new.pptx"
        );
        assert!(host
            .write_output(&save(None, Some("new.pptx")), REPORT)
            .unwrap_err()
            .contains("already exists"));
    }

    #[test]
    fn destinations_and_sources_outside_the_root_are_refused() {
        let directory = Directory::new();
        let outside = Directory::new();
        fs::write(directory.0.join("deck.pptx"), REPORT).unwrap();
        fs::write(outside.0.join("secret.pptx"), REPORT).unwrap();
        let mut host = host(&directory);
        let escapes = [
            "../escape.pptx".to_string(),
            "sub/../../escape.pptx".to_string(),
            outside.0.join("escape.pptx").to_string_lossy().into_owned(),
            "missing/escape.pptx".to_string(),
            "deck.pptx/..".to_string(),
        ];
        for destination in &escapes {
            assert!(
                host.authorize(&save(Some("deck.pptx"), Some(destination)))
                    .is_err(),
                "{destination}"
            );
            assert!(host
                .write_output(&save(Some("deck.pptx"), Some(destination)), REPORT)
                .is_err());
        }
        assert!(!directory.0.parent().unwrap().join("escape.pptx").exists());
        assert!(!outside.0.join("escape.pptx").exists());
        let secret = outside.0.join("secret.pptx");
        for source in ["../secret.pptx", secret.to_str().unwrap()] {
            assert!(host.resolve_source(source).is_err(), "{source}");
        }
        // A wrong extension and the source's own name never publish.
        assert!(host
            .write_output(&save(Some("deck.pptx"), Some("deck.pptm")), REPORT)
            .unwrap_err()
            .contains(".pptx extension"));
        assert!(host
            .write_output(&save(Some("deck.pptx"), Some("deck.pptx")), REPORT)
            .unwrap_err()
            .contains("already exists"));
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_root_are_refused_for_sources_pictures_destinations_and_audit() {
        use std::os::unix::fs::symlink;
        let directory = Directory::new();
        let outside = Directory::new();
        fs::write(directory.0.join("deck.pptx"), REPORT).unwrap();
        fs::write(outside.0.join("secret.pptx"), REPORT).unwrap();
        fs::write(outside.0.join("secret.png"), b"png").unwrap();
        symlink(
            outside.0.join("secret.pptx"),
            directory.0.join("linked.pptx"),
        )
        .unwrap();
        symlink(outside.0.join("secret.png"), directory.0.join("linked.png")).unwrap();
        symlink(&outside.0, directory.0.join("away")).unwrap();
        let mut host = host(&directory);
        assert!(host
            .resolve_source("linked.pptx")
            .unwrap_err()
            .contains("outside the MCP root"));
        assert!(host.resolve_source("away/secret.pptx").is_err());
        assert!(host.resolve_asset("linked.png", 100).is_err());
        assert!(host
            .write_output(&save(Some("deck.pptx"), Some("away/new.pptx")), REPORT)
            .unwrap_err()
            .contains("outside the MCP root"));
        assert!(!outside.0.join("new.pptx").exists());
        // A link inside the root to a file inside the root is followed.
        symlink(
            directory.0.join("deck.pptx"),
            directory.0.join("alias.pptx"),
        )
        .unwrap();
        assert_eq!(host.resolve_source("alias.pptx").unwrap(), REPORT);

        symlink(outside.0.join("audit"), directory.0.join(AUDIT_FILE)).unwrap();
        let trace = SlidesToolTrace {
            contract_version: CONTRACT_VERSION,
            tool: "open_pptx".into(),
            request: json!({}),
            result: json!({}),
        };
        assert!(host.record_trace(&trace).is_err());
        assert!(!outside.0.join("audit").exists());
    }

    #[test]
    fn a_save_is_refused_when_the_source_changed_or_a_picture_is_too_large() {
        let directory = Directory::new();
        fs::write(directory.0.join("deck.pptx"), REPORT).unwrap();
        fs::write(directory.0.join("logo.png"), b"12345").unwrap();
        fs::write(directory.0.join("logo.txt"), b"12345").unwrap();
        let mut host = host(&directory);
        assert_eq!(host.resolve_asset("logo.png", 5).unwrap(), b"12345");
        assert!(host
            .resolve_asset("logo.png", 4)
            .unwrap_err()
            .contains("exceeds 4"));
        assert!(host.resolve_asset("logo.txt", 5).is_err());
        fs::write(directory.0.join("deck.pptx"), b"changed").unwrap();
        assert!(host
            .write_output(&save(Some("deck.pptx"), None), REPORT)
            .unwrap_err()
            .contains("source changed"));
        assert!(!directory.0.join("deck_v02.pptx").exists());
    }

    /// glassslides-agent's recorded tool traces, replayed as newline-delimited
    /// JSON-RPC through this root-confined host: every structured result,
    /// refusal and audit line is the recorded one, and every saved file holds
    /// the recorded revision. The session takes the recorded namespace so
    /// handles and cursors repeat; `serve` names a fresh one per process.
    #[test]
    fn recorded_tool_traces_replay_exactly_through_the_root_host() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fixtures = manifest.join("../glassslides-core/fixtures/slides");
        let recorded = manifest.join("../glassslides-agent/tests/fixtures/slides_tool_traces");
        let mut replayed = 0;
        for entry in fs::read_dir(recorded).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let file: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let family = file["family"].as_str().unwrap();
            let directory = Directory::new();
            for name in file["sources"].as_array().unwrap() {
                let name = name.as_str().unwrap();
                fs::copy(fixtures.join(name), directory.0.join(name)).unwrap();
            }
            for (name, bytes) in file["assets"].as_object().unwrap() {
                let bytes: Vec<u8> = serde_json::from_value(bytes.clone()).unwrap();
                fs::write(directory.0.join(name), bytes).unwrap();
            }
            let traces = file["traces"].as_array().unwrap();
            let mut messages = vec![
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "trace-replay", "version": "1"}}}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            ];
            for (index, trace) in traces.iter().enumerate() {
                messages.push(
                    json!({"jsonrpc": "2.0", "id": index + 1, "method": "tools/call",
                    "params": {"name": trace["tool"], "arguments": trace["request"]}}),
                );
            }
            let mut input = Vec::new();
            for message in &messages {
                serde_json::to_writer(&mut input, message).unwrap();
                input.push(b'\n');
            }
            let mut session = McpSession::new(SlidesToolServer::with_session_id(
                host(&directory),
                SlidesToolLimits::default(),
                file["session_id"].as_str().unwrap().into(),
            ));
            let mut output = Vec::new();
            serve_lines(&mut session, &input[..], &mut output).unwrap();
            let responses: Vec<serde_json::Value> = output
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| serde_json::from_slice(line).unwrap())
                .collect();
            assert_eq!(responses.len(), traces.len() + 1, "{family}");
            for (trace, response) in traces.iter().zip(&responses[1..]) {
                let result = &response["result"];
                assert_eq!(
                    result["isError"],
                    trace["result"].get("error").is_some(),
                    "{family}: {response}"
                );
                assert_eq!(
                    result["structuredContent"], trace["result"],
                    "{family}: {} diverged",
                    trace["tool"]
                );
            }
            let audit: Vec<serde_json::Value> = fs::read_to_string(directory.0.join(AUDIT_FILE))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(&audit, traces, "{family}: audit diverged");
            for trace in traces.iter().filter(|trace| trace["tool"] == "save_pptx") {
                let output = &trace["result"]["output"];
                let saved = directory.0.join(output["reference"].as_str().unwrap());
                let revision = SlidesRevision::of(&fs::read(saved).unwrap());
                assert_eq!(json!(revision), output["revision"], "{family}");
            }
            replayed += 1;
        }
        assert_eq!(replayed, 9);
    }

    #[test]
    fn request_lines_are_bounded_and_each_gets_one_response_line() {
        let directory = Directory::new();
        let mut session = McpSession::new(SlidesToolServer::new(
            host(&directory),
            SlidesToolLimits::default(),
        ));
        let mut output = Vec::new();
        let ping = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        // A line of exactly the limit, newline excluded, is read whole.
        let mut padded = ping.to_vec();
        padded.resize(MAX_LINE_BYTES, b' ');
        padded.extend_from_slice(b"\nnot json\n");
        padded.extend_from_slice(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        serve_lines(&mut session, &padded[..], &mut output).unwrap();
        let lines: Vec<serde_json::Value> = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["result"], json!({}));
        assert_eq!(lines[1]["error"]["code"], -32700);
        // One byte more ends the session before anything is answered.
        let mut over = ping.to_vec();
        over.resize(MAX_LINE_BYTES + 1, b' ');
        over.push(b'\n');
        let mut output = Vec::new();
        assert!(serve_lines(&mut session, &over[..], &mut output)
            .unwrap_err()
            .contains("2 MiB"));
        assert!(output.is_empty());
    }
}
