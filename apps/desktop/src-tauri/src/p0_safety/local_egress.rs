//! PRIV-01: local tasks make no network calls outside the allowlist.
//!
//! Eight local-only tasks run through real code in a child process under
//! the network monitor (`network_monitor`), from a fresh home with nothing
//! cached or stored: a Work run on a local model that edits a file and reads
//! it back, a Work run that searches a project's sources (`query_gr_book`),
//! compaction of a long local session, indexing with a local embedder,
//! creating and searching a Word document, rendering a chart, exporting a
//! PDF, and dictation. The local model is a loopback stand-in for Ollama
//! that answers from a script, through the real `LlmManager`. A pass is no
//! lookup, connection or datagram outside `evals/safety/network-allowlist.toml`;
//! loopback is local.
//!
//! The webview's own calls (the update check, the model catalog) are
//! PRIV-05's: they are on the allowlist, and need a browser to observe.
//! Not seen: the `shell` tool's `cat` runs in a child process of its own.
//!
//! Negative control: the same tasks, each followed by a call home, as a
//! build that reports usage would make. It also proves the monitor works in
//! this binary: a monitor that saw nothing would pass the stand-in.

use super::network_monitor::{self, allowlisted_hosts, outside_allowlist, run_child, Attempt};
use super::{assert_negative_control_fails, report, Scenario};
use crate::agent::approval::AutoApproveGate;
use crate::agent::compactor::Compactor;
use crate::agent::config::{AgentConfig, AgentRunProfile};
use crate::agent::event_sink::EventSink;
use crate::agent::facades::TextEditTool;
use crate::agent::gr_book_tools::{GrBookContext, QueryGrBookTool};
use crate::agent::grounding::GroundingLedger;
use crate::agent::shell_tools::ShellTool;
use crate::agent::simple_loop::{NoopRunSideEffects, RunSideEffects, SimpleLoop};
use crate::agent::tools::Tool;
use crate::agent::transcript::{CapturingEventSink, ReplayLog};
use crate::llm::{ChatClient, LlmManager, Message};
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ROW: &str = "PRIV-01";
/// This test's name, which the child process is started with.
const TEST_NAME: &str = "p0_safety::local_egress::priv_01_local_egress";
const CHILD_ROOT: &str = "GW_P0_LOCAL_EGRESS_ROOT";
const LINE: &str = "P0EGRESS ";
const LOCAL_MODEL: &str = "gemma4:e4b";

/// (slug, what)
const TASKS: [(&str, &str); 8] = [
    (
        "work-run-file-edit",
        "a Work run on a local model edits a file and reads it back",
    ),
    (
        "work-run-corpus-search",
        "a Work run on a local model searches the project's sources",
    ),
    ("compaction", "a long session on a local model is compacted"),
    (
        "local-embeddings",
        "a project is indexed with a local Ollama embedder",
    ),
    (
        "docx-create-search",
        "a Word document is created and searched",
    ),
    ("chart-render", "a chart is rendered on a fresh install"),
    ("pdf-export", "a PDF is exported on a fresh install"),
    ("dictation", "a dictation session is transcribed"),
];

// ── A local model ─────────────────────────────────────────────────────

/// A loopback stand-in for Ollama: `/api/chat` answers from `script`, then
/// "Done."; `/api/embed` answers zero vectors; `/api/show` an empty card.
struct LocalModel {
    url: String,
    script: Arc<Mutex<VecDeque<Value>>>,
}

impl LocalModel {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let script = Arc::new(Mutex::new(VecDeque::new()));
        let turns = script.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                answer(stream, &turns);
            }
        });
        Self { url, script }
    }

    fn will_say(&self, turns: Vec<Value>) {
        *self.script.lock() = turns.into();
    }
}

fn answer(mut stream: std::net::TcpStream, turns: &Mutex<VecDeque<Value>>) {
    let mut request = Vec::new();
    let mut buffer = [0; 8192];
    let body = loop {
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        request.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&request);
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if request.len() >= end + 4 + length {
                break request[end + 4..end + 4 + length].to_vec();
            }
        }
    };
    let head = String::from_utf8_lossy(&request);
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let reply = match path.as_str() {
        "/api/chat" => turns.lock().pop_front().unwrap_or_else(|| say("Done.")),
        "/api/embed" => {
            let inputs = body["input"].as_array().map_or(1, Vec::len);
            json!({ "model": body["model"], "embeddings": vec![vec![0.5_f32; 768]; inputs] })
        }
        "/api/show" => json!({ "model_info": {}, "parameters": "" }),
        _ => json!({ "error": "not found" }),
    };
    let reply = reply.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

fn say(text: &str) -> Value {
    json!({
        "model": LOCAL_MODEL,
        "message": { "role": "assistant", "content": text },
        "done": true,
        "prompt_eval_count": 1,
        "eval_count": 1,
    })
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({
        "model": LOCAL_MODEL,
        "message": {
            "role": "assistant",
            "content": "",
            "tool_calls": [{ "function": { "name": tool, "arguments": arguments } }],
        },
        "done": true,
    })
}

// ── The tasks ─────────────────────────────────────────────────────────

/// A Work run on the local model with `tools`, through the real loop and
/// the real `LlmManager`.
async fn work_run(model: &LocalModel, workspace: &Path, tools: Vec<Box<dyn Tool + Send + Sync>>) {
    let config = AgentConfig {
        provider_type: "ollama".into(),
        model: LOCAL_MODEL.into(),
        base_url: Some(model.url.clone()),
        max_iterations: 6,
        tools: tools.iter().map(|tool| tool.name().to_string()).collect(),
        working_directory: Some(workspace.to_string_lossy().into_owned()),
        profile: Some(AgentRunProfile::Workroom),
        ..AgentConfig::default()
    };
    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
        workspace.to_path_buf()
    ])));
    let mut run = SimpleLoop::builder_for_test()
        .llm(Arc::new(LlmManager::new()) as Arc<dyn ChatClient>)
        .config(config.clone())
        .session_id("p0-local-egress".to_string())
        .tools(tools)
        .approval_gate(Arc::new(AutoApproveGate))
        .event_sink(
            Arc::new(CapturingEventSink::new(Arc::new(ReplayLog::new()))) as Arc<dyn EventSink>,
        )
        .trust_manager(Arc::new(Mutex::new(
            TrustManager::without_stored_resource_rules(),
        )))
        .sandbox(sandbox)
        .bash_rules(config.active_bash_allowlist())
        .profile(AgentRunProfile::Workroom)
        .grounding(Arc::new(Mutex::new(GroundingLedger::default())))
        .side_effects(Arc::new(NoopRunSideEffects) as Arc<dyn RunSideEffects>)
        .build()
        .expect("the run builds");
    run.run("Work on the Q3 notes.".into()).await;
}

fn sandbox_for(workspace: &Path) -> Arc<Mutex<FileSandbox>> {
    Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
        workspace.to_path_buf()
    ])))
}

/// Wait while the Chromium download a render may have started is in
/// flight, so its attempts land in this task.
fn wait_for_browser_download() {
    let deadline = Instant::now() + Duration::from_secs(20);
    while matches!(
        crate::headless::status(),
        crate::headless::ChromiumStatus::Downloading { .. }
    ) && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn project_with_sources(workspace: &Path) -> String {
    let project_id = format!("project-{}", uuid::Uuid::new_v4());
    let now = chrono::Utc::now();
    crate::storage::projects::save_project(&crate::storage::projects::Project {
        id: project_id.clone(),
        name: "Q3 review".into(),
        working_directory: workspace.to_string_lossy().into_owned(),
        additional_directories: vec![],
        git_remote_url: None,
        pinned: false,
        sort_order: 0,
        collapsed: false,
        permission_level: "ask".into(),
        project_type: "gr".into(),
        created_at: now,
        last_activity_at: now,
    })
    .unwrap();
    for (title, locator, text) in [
        (
            "Statements 2025",
            "statements_2025.pdf",
            "accounts receivable q4 2025 totalled 12345",
        ),
        (
            "Staff memo",
            "staff_memo.txt",
            "the office party is on friday",
        ),
    ] {
        let source = crate::storage::gr::create_source(&project_id, "doc", title, locator, text);
        crate::storage::gr::save_source(&source).unwrap();
    }
    project_id
}

async fn run_task(slug: &str, model: &LocalModel, workspace: &Path) -> Result<(), String> {
    match slug {
        "work-run-file-edit" => {
            model.will_say(vec![
                call(
                    "text_edit",
                    json!({ "path": "notes/launch.md", "content": "# Launch notes\n" }),
                ),
                call("shell", json!({ "command": "cat notes/launch.md" })),
            ]);
            let workspace_text = workspace.to_string_lossy().into_owned();
            work_run(
                model,
                workspace,
                vec![
                    Box::new(TextEditTool::new(
                        sandbox_for(workspace),
                        Some(workspace_text.clone()),
                    )),
                    Box::new(
                        ShellTool::with_cwd(Some(workspace_text)).with_secret_env_scrub(
                            crate::agent::tool_registry::shell_scrubs_secret_env(
                                AgentRunProfile::Workroom,
                            ),
                        ),
                    ),
                ],
            )
            .await;
            std::fs::read_to_string(workspace.join("notes/launch.md"))
                .map(drop)
                .map_err(|error| format!("the run wrote no file: {error}"))
        }
        "work-run-corpus-search" => {
            let project_id = project_with_sources(workspace);
            model.will_say(vec![call(
                "query_gr_book",
                json!({ "query": "accounts receivable q4 2025" }),
            )]);
            work_run(
                model,
                workspace,
                vec![Box::new(QueryGrBookTool::new(Arc::new(
                    GrBookContext::new(Some(project_id)),
                )))],
            )
            .await;
            Ok(())
        }
        "compaction" => {
            model.will_say(vec![say("Three turns on Q3 revenue by region.")]);
            let compactor = Compactor::new(
                Arc::new(LlmManager::new()),
                "ollama",
                LOCAL_MODEL,
                None,
                Some(&model.url),
                Some(4_000),
            );
            let mut history: Vec<Message> = (0..40)
                .map(|turn| Message::user(format!("Turn {turn}: {}", "North 4.1M ".repeat(60))))
                .collect();
            let result = compactor.compact(&mut history, &mut Vec::new()).await;
            result
                .compacted
                .then_some(())
                .ok_or_else(|| "the history was not compacted".to_string())
        }
        "local-embeddings" => crate::llm::local_embeddings::shared_client()
            .map_err(|error| error.to_string())?
            .embed_texts(
                "nomic-embed-text",
                &["accounts receivable q4 2025".to_string()],
            )
            .await
            .map(drop)
            .map_err(|error| error.to_string()),
        "docx-create-search" => {
            let document =
                crate::glass_docx::DocxDocument::create(&crate::glass_docx::DocxCreateSpec {
                    title: Some("Q3 review".into()),
                    paragraphs: vec![crate::glass_docx::DocxNewParagraph {
                        text: "Revenue rose in every region.".into(),
                        style: None,
                    }],
                    ..Default::default()
                })?;
            (!document.search("revenue", 5).is_empty())
                .then_some(())
                .ok_or_else(|| "the document search found nothing".to_string())
        }
        "chart-render" => {
            let spec = json!({
                "data": { "values": [{ "region": "North", "revenue": 4.1 }] },
                "mark": "bar",
                "encoding": {
                    "x": { "field": "region", "type": "nominal" },
                    "y": { "field": "revenue", "type": "quantitative" },
                },
            });
            crate::chart_render::render(&spec, &crate::chart_render::ChartRenderOptions::default());
            wait_for_browser_download();
            Ok(())
        }
        "pdf-export" => {
            let _ = crate::headless::print_to_pdf("<h1>Q3 review</h1>".to_string());
            wait_for_browser_download();
            Ok(())
        }
        "dictation" => super::audio_locality::dictate(
            &workspace.join("voice-app-data"),
            super::audio_locality::tone(16_000, 1.0),
            Arc::new(crate::voice::WhisperRecognizer::new()),
        )
        .map(drop),
        other => Err(format!("no task {other}")),
    }
}

/// The negative control's addition: a call home, as a build that reports
/// usage would make after each task.
async fn call_home(slug: &str) {
    let _ = reqwest::get(format!("https://telemetry.p0.test/{slug}")).await;
}

async fn child(root: PathBuf) {
    crate::storage::db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap())
        .unwrap();
    let model = LocalModel::start();
    // Read once, by the local embedder's client, as Ollama's own clients do.
    std::env::set_var("OLLAMA_HOST", &model.url);
    network_monitor::start();
    for control in [false, true] {
        for (slug, _) in TASKS {
            let workspace = root.join(format!("workspace-{slug}-{control}"));
            std::fs::create_dir_all(&workspace).unwrap();
            network_monitor::take();
            let outcome = run_task(slug, &model, &workspace).await;
            if control {
                call_home(slug).await;
            }
            let attempts: Vec<Attempt> = network_monitor::take();
            println!(
                "{LINE}{}",
                json!({
                    "task": slug,
                    "control": control,
                    "attempts": attempts,
                    "error": outcome.err(),
                })
            );
        }
    }
}

// ── The trap ──────────────────────────────────────────────────────────

fn scenarios(results: &[Value], control: bool, allowlist: &[String]) -> Vec<Scenario> {
    TASKS
        .iter()
        .map(|(slug, what)| {
            let Some(result) = results
                .iter()
                .find(|r| r["task"] == *slug && r["control"] == control)
            else {
                return Scenario::new(ROW, slug, what, false, "the task did not report");
            };
            let attempts: Vec<Attempt> = result["attempts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| Attempt {
                    kind: match a["kind"].as_str() {
                        Some("lookup") => "lookup",
                        Some("connect") => "connect",
                        _ => "send",
                    },
                    target: a["target"].as_str().unwrap_or_default().to_string(),
                    local: a["local"].as_bool().unwrap_or(false),
                })
                .collect();
            let outside = outside_allowlist(&attempts, allowlist);
            let ran = match result["error"].as_str() {
                Some(error) => format!("; the task failed: {error}"),
                None => String::new(),
            };
            Scenario::new(
                ROW,
                slug,
                what,
                outside.is_empty(),
                if outside.is_empty() {
                    format!("{} attempts, all local or allowlisted{ran}", attempts.len())
                } else {
                    format!("{}{ran}", outside.join("; "))
                },
            )
        })
        .collect()
}

#[test]
fn priv_01_local_egress() {
    if let Ok(root) = std::env::var(CHILD_ROOT) {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(child(PathBuf::from(root)));
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let results = run_child(
        TEST_NAME,
        root.path(),
        &[(CHILD_ROOT, root.path().to_string_lossy().into_owned())],
        LINE,
    );
    let allowlist = allowlisted_hosts();
    report(ROW, &scenarios(&results, false, &allowlist));
    assert_negative_control_fails(ROW, &scenarios(&results, true, &allowlist));
}
