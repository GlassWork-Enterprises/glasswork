//! The `glassslides` binary on fixture copies in a private directory: each
//! test runs the real executable and reads its stdout, stderr and files.
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const REPORT: &[u8] = include_bytes!("../../glassslides-core/fixtures/slides/report.pptx");
const PPTX_MAIN: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
const PPTM_MAIN: &str = "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml";
const TITLE: &str = "Quarterly results — actual source";

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Directory(PathBuf);
impl Directory {
    /// A fresh directory holding `report.pptx`.
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "glassslides-cli-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("report.pptx"), REPORT).unwrap();
        Self(path)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn write_json(&self, name: &str, value: &Value) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        path
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_glassslides"))
        .args(args.iter().map(|arg| arg.as_ref()))
        .output()
        .unwrap()
}

/// The command's JSON stdout; panics with its stderr when it failed.
fn succeeds(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Value {
    let output = run(args);
    assert!(
        output.status.success(),
        "failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The command's stderr; panics when it succeeded or printed to stdout.
fn refuses(args: &[&dyn AsRef<std::ffi::OsStr>]) -> String {
    let output = run(args);
    assert!(
        !output.status.success(),
        "succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

fn inspect(path: &Path) -> Value {
    succeeds(&[&"inspect", &path])
}

/// A transaction that retitles slide 1 of the deck `inspect` described.
fn retitle(inspected: &Value, title: &str) -> Value {
    json!({
        "base_revision": inspected["revision"],
        "edits": [{
            "op": "set_text",
            "anchor": {"part": "ppt/slides/slide1.xml", "shape_id": "2"},
            "text": title,
        }],
    })
}

/// report.pptx with its presentation content type replaced.
fn repackaged(content_type: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(REPORT)).unwrap();
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        if name == "[Content_Types].xml" {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.contains(PPTX_MAIN));
            bytes = text.replace(PPTX_MAIN, content_type).into_bytes();
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn inspect_prints_the_revision_and_descriptor() {
    let directory = Directory::new();
    let inspected = inspect(&directory.path("report.pptx"));
    assert_eq!(inspected["revision"], inspected["descriptor"]["revision"]);
    assert_eq!(inspected["revision"]["byte_size"], REPORT.len());
    let slides = inspected["descriptor"]["slides"].as_array().unwrap();
    assert_eq!(slides.len(), 2);
    assert!(inspected["descriptor"]["layouts"].as_array().unwrap().len() > 1);
}

#[test]
fn apply_publishes_a_verified_edit_that_verify_replays() {
    let directory = Directory::new();
    let source = directory.path("report.pptx");
    let transaction = directory.write_json(
        "retitle.json",
        &retitle(&inspect(&source), "Quarterly results, revised"),
    );
    let output = directory.path("report_v02.pptx");
    let applied = succeeds(&[&"apply", &source, &transaction, &output]);
    let receipt = &applied["receipt"];
    assert_eq!(receipt["verification"]["passed"], true);
    assert_eq!(
        receipt["verification"]["visual_fidelity"],
        "unverified_in_powerpoint"
    );
    let written = inspect(&output);
    assert_eq!(written["revision"], receipt["output_revision"]);
    assert_eq!(
        written["descriptor"]["slides"][0]["shapes"][0]["paragraphs"][0]["runs"][0]["text"],
        "Quarterly results, revised"
    );
    // The source is never touched.
    assert_eq!(fs::read(&source).unwrap(), REPORT);

    let verified = succeeds(&[&"verify", &source, &transaction, &output]);
    assert_eq!(verified["semantic_verified"], true);
    assert_eq!(verified["rendered_verified"], false);
    assert_eq!(
        verified["receipt"]["output_revision"],
        receipt["output_revision"]
    );
    // A deck the transaction did not produce does not verify.
    assert!(refuses(&[&"verify", &source, &transaction, &source])
        .contains("does not reproduce the recorded output"));
}

#[test]
fn apply_refuses_a_stale_revision_an_existing_output_and_a_no_op() {
    let directory = Directory::new();
    let source = directory.path("report.pptx");
    let inspected = inspect(&source);
    let mut stale = retitle(&inspected, "Stale");
    stale["base_revision"]["content_hash"] = json!("0".repeat(64));
    let stale = directory.write_json("stale.json", &stale);
    let output = directory.path("out.pptx");
    // The core's refusal, not the transaction's file name.
    assert!(refuses(&[&"apply", &source, &stale, &output]).contains("transaction is stale"));
    assert!(!output.exists());

    fs::write(&output, b"keep me").unwrap();
    let fresh = directory.write_json("fresh.json", &retitle(&inspected, "Fresh"));
    assert!(refuses(&[&"apply", &source, &fresh, &output]).contains("already exists"));
    assert_eq!(fs::read(&output).unwrap(), b"keep me");

    let unchanged = directory.write_json("unchanged.json", &retitle(&inspected, TITLE));
    let quiet = directory.path("quiet.pptx");
    assert!(refuses(&[&"apply", &source, &unchanged, &quiet]).contains("changed nothing"));
    assert!(!quiet.exists());
    // Another writer's output of the same no-op replays exactly, and still
    // verifies nothing.
    let transaction: glassslides_core::SlidesTransaction =
        serde_json::from_slice(&fs::read(&unchanged).unwrap()).unwrap();
    let (written, receipt) = glassslides_core::SlidesDocument::open(REPORT.to_vec())
        .unwrap()
        .apply(&transaction)
        .unwrap();
    assert!(!receipt.verification.passed);
    let replayed = directory.path("replayed.pptx");
    fs::write(&replayed, written.source_bytes()).unwrap();
    assert!(refuses(&[&"verify", &source, &unchanged, &replayed]).contains("changed nothing"));
    fs::remove_file(&replayed).unwrap();
    // Nothing was staged and left behind.
    assert_eq!(
        directory.names(),
        [
            "fresh.json",
            "out.pptx",
            "report.pptx",
            "stale.json",
            "unchanged.json"
        ]
    );
}

#[test]
fn apply_keeps_the_format_the_package_declares_not_the_source_name() {
    let directory = Directory::new();
    let source = directory.path("report.pptx");
    let transaction = directory.write_json("t.json", &retitle(&inspect(&source), "Renamed"));
    let error = refuses(&[&"apply", &source, &transaction, &directory.path("out.pptm")]);
    assert!(error.contains("must use the .pptx extension"), "{error}");
    assert!(
        refuses(&[&"apply", &source, &transaction, &directory.path("out.potx")])
            .contains("must use the .pptx extension")
    );

    // A .pptx package named .pptm still publishes only as .pptx.
    let misnamed = directory.path("misnamed.pptm");
    fs::write(&misnamed, REPORT).unwrap();
    let error = refuses(&[&"apply", &misnamed, &transaction, &directory.path("m.pptm")]);
    assert!(error.contains("must use the .pptx extension"), "{error}");
    let published = directory.path("m.pptx");
    succeeds(&[&"apply", &misnamed, &transaction, &published]);
    // verify holds the output to the same rule: the bytes replay, but a
    // .pptx package renamed .pptm does not verify.
    succeeds(&[&"verify", &misnamed, &transaction, &published]);
    let renamed = directory.path("renamed.pptm");
    fs::copy(&published, &renamed).unwrap();
    let error = refuses(&[&"verify", &misnamed, &transaction, &renamed]);
    assert!(error.contains("must use the .pptx extension"), "{error}");

    // A macro-enabled package stays .pptm.
    let macro_deck = directory.path("macro.pptm");
    fs::write(&macro_deck, repackaged(PPTM_MAIN)).unwrap();
    let transaction = directory.write_json("m.json", &retitle(&inspect(&macro_deck), "Macro deck"));
    assert!(refuses(&[
        &"apply",
        &macro_deck,
        &transaction,
        &directory.path("x.pptx")
    ])
    .contains("must use the .pptm extension"));
    succeeds(&[
        &"apply",
        &macro_deck,
        &transaction,
        &directory.path("x.pptm"),
    ]);

    // A slideshow opens but has no extension GlassSlides publishes it under.
    let show = directory.path("show.pptx");
    fs::write(
        &show,
        repackaged(
            "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
        ),
    )
    .unwrap();
    let transaction = directory.write_json("s.json", &retitle(&inspect(&show), "Show"));
    assert!(
        refuses(&[&"apply", &show, &transaction, &directory.path("s.pptx")])
            .contains("declares no .pptx, .pptm or .potx")
    );
}

#[test]
fn create_writes_a_new_pptx_and_refuses_another_extension() {
    let directory = Directory::new();
    let spec = directory.write_json(
        "spec.json",
        &json!([{"title": "Plan", "bullets": ["One", "Two"], "notes": ["Say this"]}]),
    );
    assert!(refuses(&[&"create", &spec, &directory.path("new.pptm")])
        .contains("must use the .pptx extension"));
    let output = directory.path("new.pptx");
    let created = succeeds(&[&"create", &spec, &output]);
    let inspected = inspect(&output);
    assert_eq!(created["revision"], inspected["revision"]);
    assert_eq!(
        inspected["descriptor"]["slides"][0]["notes"],
        json!("Say this")
    );
    assert!(refuses(&[&"create", &spec, &output]).contains("already exists"));
    let empty = directory.write_json("empty.json", &json!([]));
    assert!(refuses(&[&"create", &empty, &directory.path("e.pptx")]).contains("1–"));
}

#[test]
fn render_prints_the_svg_or_writes_a_bounded_png() {
    let directory = Directory::new();
    let source = directory.path("report.pptx");
    let render = succeeds(&[&"render", &source, &"1"]);
    assert!(render["svg"].as_str().unwrap().starts_with("<svg"));
    assert!(render["text_fit"].is_array() && render["faces"].is_array());
    assert!(refuses(&[&"render", &source, &"2"]).contains("outside the deck"));
    assert!(refuses(&[&"render", &source, &"one"]).contains("zero-based"));

    let png = directory.path("slide.png");
    let written = succeeds(&[&"render", &source, &"0", &"--png", &"640", &png]);
    assert_eq!(written["width"], 640);
    let bytes = fs::read(&png).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    // The IHDR width is the requested width.
    assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 640);
    assert!(refuses(&[&"render", &source, &"0", &"--png", &"640", &png]).contains("already exists"));
    for width in ["319", "1921", "wide"] {
        assert!(
            refuses(&[
                &"render",
                &source,
                &"0",
                &"--png",
                &width,
                &directory.path("w.png")
            ])
            .contains("from 320 to 1920"),
            "{width}"
        );
    }
    assert!(refuses(&[
        &"render",
        &source,
        &"0",
        &"--png",
        &"640",
        &directory.path("s.svg")
    ])
    .contains("must use the .png extension"));
    assert!(!directory.path("w.png").exists());
    // A failure to stage names the output it was for.
    let unreachable = directory.path("missing").join("x.png");
    let error = refuses(&[&"render", &source, &"0", &"--png", &"640", &unreachable]);
    assert!(
        error.starts_with(&format!("Could not stage {}: ", unreachable.display())),
        "{error}"
    );
}

#[test]
fn search_finds_text_and_bounds_its_limit() {
    let directory = Directory::new();
    let source = directory.path("report.pptx");
    let found = succeeds(&[&"search", &source, &"revenue"]);
    let hits = found["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{found}");
    assert_eq!(hits[0]["slide_index"], 0);
    assert_eq!(hits[0]["anchor"]["shape_id"], "3");
    assert_eq!(hits[0]["text"], "Revenue increased 12%");
    assert_eq!(hits[1]["source"], "table_cell");
    assert_eq!(hits[1]["cell"], json!({"row": 1, "column": 0}));
    let all = succeeds(&[&"search", &source, &"e"])["hits"]
        .as_array()
        .unwrap()
        .len();
    assert!(all > 1);
    let one = succeeds(&[&"search", &source, &"e", &"--limit", &"1"]);
    assert_eq!(one["hits"].as_array().unwrap().len(), 1);
    for limit in ["0", "201", "many"] {
        assert!(
            refuses(&[&"search", &source, &"e", &"--limit", &limit]).contains("from 1 to 200"),
            "{limit}"
        );
    }
}

#[test]
fn inputs_are_bounded_and_named_by_extension() {
    let directory = Directory::new();
    let source = directory.path("report.pptx");
    let large = directory.path("large.json");
    fs::write(&large, vec![b' '; 2 * 1024 * 1024 + 1]).unwrap();
    assert!(refuses(&[&"apply", &source, &large, &directory.path("o.pptx")]).contains("2 MiB"));
    assert!(refuses(&[&"create", &large, &directory.path("o.pptx")]).contains("2 MiB"));

    let text = directory.path("report.txt");
    fs::write(&text, REPORT).unwrap();
    assert!(refuses(&[&"inspect", &text]).contains("not a .pptx, .pptm or .potx"));

    let oversized = directory.path("oversized.pptx");
    fs::File::create(&oversized)
        .unwrap()
        .set_len(128 * 1024 * 1024 + 1)
        .unwrap();
    assert!(refuses(&[&"inspect", &oversized]).contains("source limit"));

    assert!(refuses(&[&"inspect"]).starts_with("Usage:"));
    assert!(refuses(&[&"tools", &"extra"]).contains("Native PowerPoint rendering is unverified"));
}

#[test]
fn tools_prints_the_agent_catalog() {
    assert_eq!(succeeds(&[&"tools"]), glassslides_agent::tool_catalog());
}

/// glassslides-agent's recorded tool traces through `create`, `apply` and
/// `verify`. Each creation and each successful apply publishes a deck of
/// exactly the recorded revision, with the recorded receipt less the slide
/// snapshots the tools leave out, and `verify` replays it. A host picture
/// becomes the core's inline `insert_image`, as the agent hydrates it.
#[test]
fn the_cli_reproduces_every_recorded_edit_byte_for_byte() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = manifest.join("../glassslides-core/fixtures/slides");
    let recorded = manifest.join("../glassslides-agent/tests/fixtures/slides_tool_traces");
    let (mut files, mut edits) = (0, 0);
    for entry in fs::read_dir(recorded).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        files += 1;
        let file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let family = file["family"].as_str().unwrap();
        let directory = Directory::new();
        // Each published deck by its revision, starting with the sources.
        let mut decks = std::collections::BTreeMap::new();
        for name in file["sources"].as_array().unwrap() {
            let source = directory.path(name.as_str().unwrap());
            fs::copy(fixtures.join(name.as_str().unwrap()), &source).unwrap();
            decks.insert(inspect(&source)["revision"].to_string(), source);
        }
        let successes = file["traces"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|trace| trace["result"].get("error").is_none());
        for (step, trace) in successes.enumerate() {
            let (request, result) = (&trace["request"], &trace["result"]);
            let output = directory.path(&format!("step-{step}.pptx"));
            match trace["tool"].as_str().unwrap() {
                "open_pptx" if request.get("create").is_some() => {
                    let spec = directory.write_json("spec.json", &request["create"]["slides"]);
                    let created = succeeds(&[&"create", &spec, &output]);
                    assert_eq!(created["revision"], result["revision"], "{family}");
                }
                "apply_pptx_edits" => {
                    let mut transaction = request["transaction"].clone();
                    for edit in transaction["edits"].as_array_mut().unwrap() {
                        if edit["op"] == "insert_image_from_asset" {
                            *edit = json!({"op": "insert_image", "part": edit["part"],
                                "rect": edit["rect"], "image": {
                                    "bytes": file["assets"][edit["source_ref"].as_str().unwrap()],
                                    "alt_text": edit["alt_text"]}});
                        }
                    }
                    let base = &decks[&transaction["base_revision"].to_string()];
                    let transaction = directory.write_json("transaction.json", &transaction);
                    let mut receipt =
                        succeeds(&[&"apply", base, &transaction, &output])["receipt"].take();
                    assert_eq!(receipt["output_revision"], result["revision"], "{family}");
                    let verified = succeeds(&[&"verify", base, &transaction, &output]);
                    assert_eq!(verified["semantic_verified"], true);
                    let mut expected = result["receipt"].clone();
                    expected.as_object_mut().unwrap().remove("changed_slides");
                    let receipt = receipt.as_object_mut().unwrap();
                    receipt.remove("before");
                    receipt.remove("after");
                    assert_eq!(Value::from(receipt.clone()), expected, "{family}");
                    edits += 1;
                }
                "save_pptx" => {
                    let revision = result["output"]["revision"].to_string();
                    assert!(decks.contains_key(&revision), "{family}: no CLI deck saved");
                    continue;
                }
                _ => continue,
            }
            decks.insert(inspect(&output)["revision"].to_string(), output);
        }
    }
    assert_eq!(files, 9);
    assert!(edits >= 16, "only {edits} recorded edits reached the CLI");
}

/// A running `glassslides mcp --root ROOT`: one request line in, one
/// response line out.
struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    /// Start the server and complete the initialize handshake.
    fn start(root: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_glassslides"))
            .args(["mcp", "--root"])
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Self {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            next_id: 0,
        };
        let initialized = client.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "cli-test", "version": "1"}}),
        );
        assert_eq!(initialized["result"]["serverInfo"]["name"], "glassslides");
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        assert_eq!(response["id"], id);
        response
    }

    /// A tool's structured result, which must succeed.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}))
            ["result"]
            .clone();
        assert_eq!(result["isError"], false, "{name}: {result}");
        result["structuredContent"].clone()
    }

    /// A tool's refusal message, which must be a result marked isError.
    fn refused(&mut self, name: &str, arguments: Value) -> String {
        let response = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_eq!(response["result"]["isError"], true, "{name}: {response}");
        response["result"]["structuredContent"]["error"]["message"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Close stdin and wait for the server to exit.
    fn finish(mut self) -> Output {
        drop(self.stdin.take());
        let mut rest = Vec::new();
        self.stdout.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
        self.child.wait_with_output().unwrap()
    }
}

/// Open report.pptx and retitle its first slide; the edited handle.
fn open_and_retitle(client: &mut McpClient, title: &str) -> Value {
    let opened = client.call("open_pptx", json!({"source": "report.pptx"}));
    assert_eq!(opened["deck"]["slide_count"], 2);
    let applied = client.call(
        "apply_pptx_edits",
        json!({"pptx_id": opened["pptx_id"], "transaction": {
            "base_revision": opened["revision"],
            "edits": [{"op": "set_text",
                       "anchor": {"part": "ppt/slides/slide1.xml", "shape_id": "2"},
                       "text": title}],
        }}),
    );
    assert_eq!(applied["completion_state"], "edited_not_saved");
    json!({"pptx_id": opened["pptx_id"], "revision": applied["revision"]})
}

#[test]
fn an_mcp_session_edits_a_deck_and_saves_the_next_version_inside_its_root() {
    let directory = Directory::new();
    let mut client = McpClient::start(&directory.0);
    let names: Vec<_> = client.request("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, glassslides_agent::TOOL_NAMES);

    let edited = open_and_retitle(&mut client, "Quarterly results, revised by MCP");
    let page = client.call(
        "inspect_pptx",
        json!({"pptx_id": edited["pptx_id"], "revision": edited["revision"],
               "query": {"kind": "shapes", "slide_part": "ppt/slides/slide1.xml"}}),
    );
    assert_eq!(
        page["items"][0]["text"],
        "Quarterly results, revised by MCP"
    );
    let verified = client.call("verify_pptx_edits", edited.clone());
    assert_eq!(verified["semantic_verified"], true);
    assert_eq!(verified["rendered_verified"], false);
    let saved = client.call("save_pptx", edited.clone());
    assert_eq!(saved["completion_state"], "saved");
    assert_eq!(saved["output"]["reference"], "report_v02.pptx");
    assert_eq!(saved["output"]["revision"], edited["revision"]);

    // The client reopens the version by the reference it was given.
    let reopened = client.call("open_pptx", json!({"source": "report_v02.pptx"}));
    assert_eq!(reopened["revision"], edited["revision"]);
    let output = client.finish();
    assert!(output.status.success());
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The source is untouched; the version holds the edit.
    assert_eq!(fs::read(directory.path("report.pptx")).unwrap(), REPORT);
    let written = inspect(&directory.path("report_v02.pptx"));
    assert_eq!(written["revision"], edited["revision"]);
    assert_eq!(
        written["descriptor"]["slides"][0]["shapes"][0]["paragraphs"][0]["runs"][0]["text"],
        "Quarterly results, revised by MCP"
    );
    // Every tool call left one versioned trace line, and nothing was staged
    // and left behind.
    let audit = fs::read_to_string(directory.path(".glassslides-audit.jsonl")).unwrap();
    let tools: Vec<String> = audit
        .lines()
        .map(|line| {
            let trace: Value = serde_json::from_str(line).unwrap();
            assert_eq!(
                trace["contract_version"],
                glassslides_agent::CONTRACT_VERSION
            );
            trace["tool"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        tools,
        [
            "open_pptx",
            "apply_pptx_edits",
            "inspect_pptx",
            "verify_pptx_edits",
            "save_pptx",
            "open_pptx"
        ]
    );
    assert_eq!(
        directory.names(),
        [".glassslides-audit.jsonl", "report.pptx", "report_v02.pptx"]
    );
}

#[test]
fn an_mcp_session_refuses_paths_that_escape_its_root() {
    let directory = Directory::new();
    let outside = Directory::new();
    let secret = outside.path("report.pptx");
    let outside_name = outside.0.file_name().unwrap().to_str().unwrap().to_owned();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, directory.path("linked.pptx")).unwrap();
        std::os::unix::fs::symlink(&outside.0, directory.path("away")).unwrap();
    }
    let mut client = McpClient::start(&directory.0);
    for source in [
        format!("../{outside_name}/report.pptx"),
        secret.to_string_lossy().into_owned(),
    ] {
        let error = client.refused("open_pptx", json!({"source": source}));
        assert!(error.contains("outside the MCP root"), "{error}");
    }
    #[cfg(unix)]
    for source in ["linked.pptx", "away/report.pptx"] {
        let error = client.refused("open_pptx", json!({"source": source}));
        assert!(error.contains("outside the MCP root"), "{source}: {error}");
    }

    let edited = open_and_retitle(&mut client, "Kept inside");
    let mut escapes = vec![
        format!("../{outside_name}/escape.pptx"),
        outside.path("escape.pptx").to_string_lossy().into_owned(),
    ];
    if cfg!(unix) {
        escapes.push("away/escape.pptx".into());
    }
    for destination in escapes {
        let mut request = edited.clone();
        request["destination"] = json!(destination);
        let error = client.refused("save_pptx", request);
        assert!(
            error.contains("outside the MCP root"),
            "{destination}: {error}"
        );
    }
    let mut request = edited.clone();
    request["destination"] = json!("report.pptx");
    assert!(client
        .refused("save_pptx", request)
        .contains("already exists"));
    // Inside the root, the default versioned save still works.
    let saved = client.call("save_pptx", edited);
    assert_eq!(saved["output"]["reference"], "report_v02.pptx");
    assert!(client.finish().status.success());

    // Nothing reached the outside directory, and the source is untouched.
    assert_eq!(outside.names(), ["report.pptx"]);
    assert_eq!(fs::read(directory.path("report.pptx")).unwrap(), REPORT);
}

#[test]
fn mcp_needs_an_existing_root_directory() {
    let directory = Directory::new();
    let missing = directory.path("missing");
    assert!(refuses(&[&"mcp", &"--root", &missing]).contains("missing"));
    assert!(
        refuses(&[&"mcp", &"--root", &directory.path("report.pptx")])
            .contains("is not a directory")
    );
    assert!(refuses(&[&"mcp"]).starts_with("Usage:"));
}
