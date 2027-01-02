use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Serialize;
use serde_json::Value;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentQueueLine {
    id: String,
    session_id: String,
    cwd_base64: Option<String>,
    prompt_base64: String,
    created_at: i64,
}

struct Cli {
    session_id: String,
    queue_dir: PathBuf,
    counter: u64,
}

#[derive(Clone, Debug)]
struct BridgeSession {
    initialized: bool,
    client_name: Option<String>,
    accepted_capabilities: Vec<String>,
    denied_capabilities: Vec<String>,
}

#[derive(Clone)]
struct QueuedRequest {
    id: String,
    response_path: PathBuf,
}

const BRIDGE_PROTOCOL_VERSION: &str = "glasswork-workroom-jsonl-2026-06";
const BRIDGE_CAPABILITIES: &[&str] = &[
    "ask",
    "asyncAsk",
    "editableApprovals",
    "tokenStreaming",
    "githubContext",
    "githubMutation",
    "repoInstructions",
    "projectDiagnostics",
    "semanticCodeActions",
    "semanticCodeActionApply",
    "traceHistory",
    "richTraceViewer",
    "pathUrlPolicy",
    "containerSandboxRequest",
];

impl Default for BridgeSession {
    fn default() -> Self {
        Self {
            initialized: false,
            client_name: None,
            accepted_capabilities: bridge_capability_names(),
            denied_capabilities: Vec::new(),
        }
    }
}

pub fn should_run_cli_process() -> bool {
    let exe_name = env::args_os()
        .next()
        .and_then(|value| PathBuf::from(value).file_stem().map(|stem| stem.to_owned()))
        .and_then(|stem| stem.to_str().map(|value| value.to_ascii_lowercase()))
        .unwrap_or_default();

    matches!(exe_name.as_str(), "glasswork" | "gw" | "glasswork-cli")
        && (env::var_os("GLASSWORK_SESSION_ID").is_some()
            || env::var_os("GLASSWORK_AGENT_QUEUE_DIR").is_some())
}

pub fn run_cli_process() -> i32 {
    match run() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let session_id = env::var("GLASSWORK_SESSION_ID").map_err(|_| {
        "GlassWork session metadata is missing. Open this terminal from Workroom and try again."
    })?;
    let queue_dir = env::var("GLASSWORK_AGENT_QUEUE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            dirs::home_dir()
                .unwrap_or_else(env::temp_dir)
                .join(crate::identity::HOME_FOLDER)
                .join("agent-queue")
        });
    fs::create_dir_all(&queue_dir)?;
    fs::create_dir_all(response_dir(&queue_dir, &session_id))?;

    let mut cli = Cli {
        session_id,
        queue_dir,
        counter: 0,
    };

    let args = env::args().skip(1).collect::<Vec<_>>();
    let command = args.first().map(String::as_str).unwrap_or("interactive");
    match command {
        "interactive" => cli.interactive(),
        "ask" | "run" | "task" => {
            if args.len() <= 1 {
                cli.interactive()
            } else {
                cli.enqueue_prompt(&args[1..].join(" "))
            }
        }
        "shell" | "sh" => run_shell_escape(&args[1..].join(" ")),
        "context" => cli.run_shell_context(&args[1..].join(" ")),
        "mcp" => match args.get(1).map(String::as_str) {
            Some("serve") | Some("server") => serve_bridge("mcp", &mut cli),
            _ => print_bridge_manifest("mcp", &cli),
        },
        "acp" => match args.get(1).map(String::as_str) {
            Some("serve") | Some("server") => serve_bridge("acp", &mut cli),
            _ => print_bridge_manifest("acp", &cli),
        },
        "help" | "-h" | "--help" => {
            usage();
            Ok(())
        }
        _ => cli.enqueue_prompt(&args.join(" ")),
    }
}

fn print_bridge_manifest(
    protocol: &str,
    cli: &Cli,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let manifest = bridge_manifest(protocol, cli);
    println!("{}", serde_json::to_string_pretty(&manifest)?);
    Ok(())
}

fn bridge_manifest(protocol: &str, cli: &Cli) -> Value {
    serde_json::json!({
        "name": "glasswork-workroom",
        "protocol": protocol,
        "protocolVersion": BRIDGE_PROTOCOL_VERSION,
        "transport": ["terminal-queue", "stdio-jsonl"],
        "sessionId": cli.session_id,
        "queueDir": cli.queue_dir,
        "status": "alpha-server-ready",
        "capabilities": bridge_capability_map(&bridge_capability_names()),
        "capabilityCatalog": bridge_capability_catalog(),
        "capabilityNegotiation": {
            "methods": ["initialize", "negotiate", "capabilities/ensure"],
            "requiredBeforeToolCalls": false,
            "defaultCapabilities": bridge_capability_names(),
            "unknownCapabilityPolicy": "deny",
            "note": "Clients can request a smaller capability set. Tool calls are checked against the accepted set before GlassWork queues work."
        },
        "server": {
            "command": format!("glasswork {protocol} serve"),
            "protocol": "jsonl",
            "methods": [
                "initialize",
                "negotiate",
                "manifest",
                "status",
                "capabilities/ensure",
                "tools/list",
                "tools/call",
                "ask"
            ]
        },
        "tools": bridge_tool_schemas(&bridge_capability_names()),
        "commands": [
            "/help",
            "/status",
            "/history",
            "/trace [id]",
            "/trace json [id]",
            "/issue <number>",
            "/pr <number>",
            "/pr review <number> approve|comment|changes",
            "/run <id>",
            "/github",
            "/branches",
            "/branch create|switch|push|pull",
            "/diagnostics",
            "/code-actions",
            "/instructions [path]",
            "/tui",
            "/layout 1|2|4",
            "/terminals",
            "/focus <pane|session-id>",
            "/unfocus",
            "/fullscreen",
            "/panel",
            "/sandbox",
            "/permissions path|url allow|deny",
            "/approval",
            "/approve [edited JSON]",
            "/deny",
            "/critique [focus]",
            "/stop"
        ],
        "note": "This is the local GlassWork terminal bridge. The stdio server queues work into the active desktop Workroom session so approvals, sandboxing, and traces stay app-owned."
    })
}

fn serve_bridge(
    protocol: &str,
    cli: &mut Cli,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let stdin = io::stdin();
    let mut bridge_session = BridgeSession::default();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = handle_bridge_message(protocol, cli, &line, &mut bridge_session);
        println!("{}", serde_json::to_string(&response)?);
        io::stdout().flush()?;
    }
    Ok(())
}

fn handle_bridge_message(
    protocol: &str,
    cli: &mut Cli,
    line: &str,
    bridge_session: &mut BridgeSession,
) -> Value {
    let parsed = match serde_json::from_str::<Value>(line) {
        Ok(value) => value,
        Err(error) => {
            return bridge_error(Value::Null, -32700, format!("Invalid JSON: {error}"));
        }
    };
    let id = parsed.get("id").cloned().unwrap_or(Value::Null);
    let method = parsed
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();

    match method {
        "initialize" | "negotiate" => bridge_success(
            id,
            negotiate_bridge_session(parsed.get("params"), bridge_session),
        ),
        "manifest" => bridge_success(id, bridge_manifest(protocol, cli)),
        "status" => bridge_success(
            id,
            serde_json::json!({
                "sessionId": cli.session_id,
                "queueDir": cli.queue_dir,
                "ready": true,
                "protocol": protocol,
                "protocolVersion": BRIDGE_PROTOCOL_VERSION,
                "initialized": bridge_session.initialized,
                "clientName": bridge_session.client_name.clone(),
                "acceptedCapabilities": bridge_session.accepted_capabilities.clone(),
                "deniedCapabilities": bridge_session.denied_capabilities.clone(),
            }),
        ),
        "capabilities/ensure" => bridge_success(
            id,
            ensure_bridge_capabilities(parsed.get("params"), bridge_session),
        ),
        "tools/list" => bridge_success(
            id,
            serde_json::json!({
                "tools": bridge_tool_schemas(&bridge_session.accepted_capabilities),
                "acceptedCapabilities": bridge_session.accepted_capabilities.clone(),
            }),
        ),
        "tools/call" => handle_bridge_tool_call(cli, id, parsed.get("params"), bridge_session),
        "ask" => {
            let prompt = parsed
                .get("params")
                .and_then(|params| params.get("prompt"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            if prompt.is_empty() {
                return bridge_error(id, -32602, "params.prompt is required.");
            }
            if !bridge_has_capability(bridge_session, "ask") {
                return bridge_error(
                    id,
                    -32003,
                    "The negotiated capability set does not include `ask`.",
                );
            }
            enqueue_bridge_prompt(cli, id, prompt)
        }
        "" => bridge_error(id, -32600, "Missing method."),
        other => bridge_error(id, -32601, format!("Unknown method: {other}")),
    }
}

fn bridge_capability_names() -> Vec<String> {
    BRIDGE_CAPABILITIES
        .iter()
        .map(|capability| (*capability).to_string())
        .collect()
}

fn bridge_capability_map(capabilities: &[String]) -> Value {
    let mut map = serde_json::Map::new();
    for capability in capabilities {
        map.insert(capability.clone(), Value::Bool(true));
    }
    Value::Object(map)
}

fn bridge_capability_catalog() -> Value {
    let descriptions = [
        (
            "ask",
            "Queue a user request into the active Workroom session.",
        ),
        (
            "asyncAsk",
            "Return a queued request id and response status path.",
        ),
        (
            "editableApprovals",
            "Allow users to edit approval payloads before execution.",
        ),
        (
            "tokenStreaming",
            "Stream GlassWork response tokens/status lines back to the terminal when available.",
        ),
        (
            "githubContext",
            "Read repository, issue, PR, and Actions context through Workroom commands.",
        ),
        (
            "githubMutation",
            "Submit guarded GitHub comments, PR reviews, branch actions, and Actions controls.",
        ),
        (
            "repoInstructions",
            "Load AGENTS.md and path-scoped repository instruction files.",
        ),
        (
            "projectDiagnostics",
            "Run project diagnostics through package, Cargo, and LSP checks.",
        ),
        (
            "semanticCodeActions",
            "Collect LSP quick fixes, refactors, source actions, and GlassWork semantic fallbacks.",
        ),
        (
            "semanticCodeActionApply",
            "Queue safe LSP text-edit application through GlassWork approvals.",
        ),
        (
            "traceHistory",
            "Read execution traces for the active Workroom session.",
        ),
        (
            "richTraceViewer",
            "Expose model, plan, approval, tool, verifier, and final review trace detail.",
        ),
        (
            "pathUrlPolicy",
            "Respect path and URL allow/deny policy before tools run.",
        ),
        (
            "containerSandboxRequest",
            "Allow clients to request container-backed execution for high-risk automation.",
        ),
    ];
    Value::Array(
        descriptions
            .into_iter()
            .map(|(id, description)| {
                serde_json::json!({
                    "id": id,
                    "description": description,
                    "defaultEnabled": true,
                    "risk": bridge_capability_risk(id)
                })
            })
            .collect(),
    )
}

fn bridge_capability_risk(capability: &str) -> &'static str {
    match capability {
        "githubMutation" | "containerSandboxRequest" | "semanticCodeActionApply" => {
            "write_or_execution"
        }
        "ask" | "asyncAsk" | "editableApprovals" | "pathUrlPolicy" => "controlled_execution",
        "githubContext" | "projectDiagnostics" | "semanticCodeActions" => "local_or_remote_read",
        _ => "read_or_metadata",
    }
}

fn bridge_tool_schemas(capabilities: &[String]) -> Value {
    let mut tools = Vec::new();
    if capabilities.iter().any(|capability| capability == "ask") {
        tools.push(serde_json::json!({
            "name": "workroom.ask",
            "description": "Queue a prompt into the active GlassWork Workroom session. The task still runs through app-owned approvals, sandbox policy, and trace capture.",
            "requiredCapabilities": ["ask", "asyncAsk"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["prompt"],
                "properties": {
                    "prompt": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Natural-language GlassWork request to run in the active project folder."
                    }
                }
            },
            "outputSchema": {
                "type": "object",
                "required": ["status", "requestId", "responsePath", "message"],
                "properties": {
                    "status": { "type": "string", "enum": ["queued"] },
                    "requestId": { "type": "string" },
                    "responsePath": { "type": "string" },
                    "message": { "type": "string" }
                }
            }
        }));
    }
    if capabilities
        .iter()
        .any(|capability| capability == "semanticCodeActionApply")
    {
        tools.push(serde_json::json!({
            "name": "workroom.semanticCodeActionApply",
            "description": "Queue GlassWork to apply an LSP-backed semantic code action by id. The desktop app previews the edit and still requires user approval before files change.",
            "requiredCapabilities": ["ask", "semanticCodeActionApply", "editableApprovals"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["actionId"],
                "properties": {
                    "actionId": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Semantic code action id from /code-actions."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional project folder for the action."
                    }
                }
            },
            "outputSchema": {
                "type": "object",
                "required": ["status", "requestId", "responsePath", "message"],
                "properties": {
                    "status": { "type": "string", "enum": ["queued"] },
                    "requestId": { "type": "string" },
                    "responsePath": { "type": "string" },
                    "message": { "type": "string" }
                }
            }
        }));
    }
    Value::Array(tools)
}

fn negotiate_bridge_session(params: Option<&Value>, bridge_session: &mut BridgeSession) -> Value {
    let requested = requested_bridge_capabilities(params);
    let requested = if requested.is_empty() {
        bridge_capability_names()
    } else {
        requested
    };
    let (accepted, denied) = split_bridge_capabilities(&requested);
    bridge_session.initialized = true;
    bridge_session.client_name = params
        .and_then(|value| {
            value
                .get("client")
                .and_then(|client| client.get("name"))
                .or_else(|| value.get("clientName"))
        })
        .and_then(Value::as_str)
        .map(ToString::to_string);
    bridge_session.accepted_capabilities = accepted.clone();
    bridge_session.denied_capabilities = denied.clone();

    serde_json::json!({
        "protocolVersion": BRIDGE_PROTOCOL_VERSION,
        "acceptedCapabilities": accepted,
        "deniedCapabilities": denied,
        "capabilities": bridge_capability_map(&bridge_session.accepted_capabilities),
        "tools": bridge_tool_schemas(&bridge_session.accepted_capabilities),
        "policy": {
            "approvalsStayInGlassWork": true,
            "pathUrlPolicyEnforced": bridge_has_capability(bridge_session, "pathUrlPolicy"),
            "unknownCapabilityPolicy": "deny"
        }
    })
}

fn ensure_bridge_capabilities(params: Option<&Value>, bridge_session: &BridgeSession) -> Value {
    let requested = requested_bridge_capabilities(params);
    let (known, unknown) = split_bridge_capabilities(&requested);
    let missing = known
        .into_iter()
        .filter(|capability| !bridge_session.accepted_capabilities.contains(capability))
        .collect::<Vec<_>>();
    serde_json::json!({
        "ok": unknown.is_empty() && missing.is_empty(),
        "acceptedCapabilities": bridge_session.accepted_capabilities.clone(),
        "missingCapabilities": missing,
        "unknownCapabilities": unknown,
    })
}

fn requested_bridge_capabilities(params: Option<&Value>) -> Vec<String> {
    let Some(params) = params else {
        return Vec::new();
    };
    let Some(value) = params
        .get("capabilities")
        .or_else(|| params.get("requestedCapabilities"))
    else {
        return Vec::new();
    };

    if let Some(items) = value.as_array() {
        return items
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }

    if let Some(map) = value.as_object() {
        return map
            .iter()
            .filter(|(_, value)| value.as_bool().unwrap_or(false))
            .map(|(key, _)| key.clone())
            .collect();
    }

    Vec::new()
}

fn split_bridge_capabilities(requested: &[String]) -> (Vec<String>, Vec<String>) {
    let mut accepted = Vec::new();
    let mut denied = Vec::new();
    for capability in requested {
        if BRIDGE_CAPABILITIES.contains(&capability.as_str()) {
            if !accepted.contains(capability) {
                accepted.push(capability.clone());
            }
        } else if !denied.contains(capability) {
            denied.push(capability.clone());
        }
    }
    (accepted, denied)
}

fn bridge_has_capability(bridge_session: &BridgeSession, capability: &str) -> bool {
    bridge_session
        .accepted_capabilities
        .iter()
        .any(|accepted| accepted == capability)
}

fn handle_bridge_tool_call(
    cli: &mut Cli,
    id: Value,
    params: Option<&Value>,
    bridge_session: &BridgeSession,
) -> Value {
    let Some(params) = params else {
        return bridge_error(id, -32602, "params are required.");
    };
    let tool_name = params
        .get("name")
        .or_else(|| params.get("toolName"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(
        tool_name,
        "workroom.semanticCodeActionApply" | "semanticCodeActionApply"
    ) {
        return handle_bridge_semantic_code_action_apply(cli, id, params, bridge_session);
    }
    if !matches!(tool_name, "workroom.ask" | "ask") {
        return bridge_error(id, -32602, format!("Unsupported tool: {tool_name}"));
    }
    if !bridge_has_capability(bridge_session, "ask") {
        return bridge_error(
            id,
            -32003,
            "The negotiated capability set does not include `ask`.",
        );
    }
    let prompt = params
        .get("arguments")
        .or_else(|| params.get("input"))
        .and_then(|input| input.get("prompt"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if prompt.is_empty() {
        return bridge_error(id, -32602, "params.arguments.prompt is required.");
    }
    enqueue_bridge_prompt(cli, id, prompt)
}

fn handle_bridge_semantic_code_action_apply(
    cli: &mut Cli,
    id: Value,
    params: &Value,
    bridge_session: &BridgeSession,
) -> Value {
    if !bridge_has_capability(bridge_session, "ask")
        || !bridge_has_capability(bridge_session, "semanticCodeActionApply")
    {
        return bridge_error(
            id,
            -32003,
            "The negotiated capability set must include `ask` and `semanticCodeActionApply`.",
        );
    }
    let input = params
        .get("arguments")
        .or_else(|| params.get("input"))
        .unwrap_or(&Value::Null);
    let action_id = input
        .get("actionId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if action_id.is_empty() {
        return bridge_error(id, -32602, "params.arguments.actionId is required.");
    }
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let prompt = match cwd {
        Some(cwd) => format!(
            "Run `/code-action apply {action_id}` for project folder `{cwd}`. Preview the semantic edit first, then apply it only through the approval path."
        ),
        None => format!(
            "Run `/code-action apply {action_id}` in the active project folder. Preview the semantic edit first, then apply it only through the approval path."
        ),
    };
    enqueue_bridge_prompt(cli, id, &prompt)
}

fn enqueue_bridge_prompt(cli: &mut Cli, id: Value, prompt: &str) -> Value {
    match cli.enqueue_prompt_only(prompt) {
        Ok(request) => bridge_success(
            id,
            serde_json::json!({
                "status": "queued",
                "requestId": request.id,
                "responsePath": request.response_path,
                "message": "Queued in the active GlassWork Workroom session."
            }),
        ),
        Err(error) => bridge_error(id, -32000, error.to_string()),
    }
}

fn bridge_success(id: Value, result: Value) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn bridge_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

impl Cli {
    fn interactive(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        print_interactive_banner();
        let stdin = io::stdin();
        let mut lines = stdin.lock().lines();

        loop {
            print!("glasswork> ");
            io::stdout().flush()?;
            let Some(line) = lines.next() else {
                break;
            };
            let prompt = line?;
            let trimmed = prompt.trim();
            if trimmed.is_empty() {
                continue;
            }
            match trimmed {
                "/exit" | "exit" | "quit" | "/quit" => break,
                "help" | "/help" => {
                    usage();
                    continue;
                }
                _ => {}
            }

            if let Some(command) = trimmed.strip_prefix("!! ") {
                self.run_shell_context_background(command)?;
                continue;
            }

            if let Some(command) = trimmed.strip_prefix("! ") {
                run_shell_escape(command)?;
                continue;
            }

            self.enqueue_prompt_background(trimmed)?;
        }

        Ok(())
    }

    fn enqueue_prompt_only(
        &mut self,
        prompt: &str,
    ) -> Result<QueuedRequest, Box<dyn std::error::Error + Send + Sync>> {
        self.counter += 1;
        let created_at = unix_timestamp();
        let id = format!("{}-{}-{}", created_at, std::process::id(), self.counter);
        let queue_path = self.queue_dir.join(format!(
            "{}.jsonl",
            sanitize_file_component(&self.session_id)
        ));
        let response_path = response_status_path(&self.queue_dir, &self.session_id, &id);
        if response_path.exists() {
            let _ = fs::remove_file(&response_path);
        }
        if let Some(parent) = queue_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(parent) = response_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let cwd = env::current_dir()
            .ok()
            .map(|path| path.to_string_lossy().to_string());
        let line = AgentQueueLine {
            id: id.clone(),
            session_id: self.session_id.clone(),
            cwd_base64: cwd.map(|value| STANDARD.encode(value)),
            prompt_base64: STANDARD.encode(prompt),
            created_at,
        };

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(queue_path)?;
        writeln!(file, "{}", serde_json::to_string(&line)?)?;
        Ok(QueuedRequest { id, response_path })
    }

    fn enqueue_prompt(
        &mut self,
        prompt: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let request = self.enqueue_prompt_only(prompt)?;
        println!("Queued for GlassWork Workroom: {prompt}");
        wait_for_response(&request.response_path)
    }

    fn enqueue_prompt_background(
        &mut self,
        prompt: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let request = self.enqueue_prompt_only(prompt)?;
        println!(
            "Queued for GlassWork Workroom as {}. The prompt stays live for /approve, /deny, /stop, and follow-up commands.",
            request.id
        );
        std::thread::spawn(move || {
            if let Err(error) = wait_for_response(&request.response_path) {
                eprintln!(
                    "\nGlassWork Workroom request {} failed: {error}",
                    request.id
                );
            }
        });
        Ok(())
    }

    fn run_shell_context(
        &mut self,
        command_text: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if command_text.trim().is_empty() {
            println!("Usage: !! <command>");
            return Ok(());
        }

        let output = shell_output(command_text)?;
        print!("{}", output.display);
        let cwd = env::current_dir()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string());
        let context = format!(
            "Shell command context from {cwd}:\n$ {command_text}\nexit code: {}\n\n{}",
            output.status_code,
            truncate_context(&output.display, 60_000),
        );
        self.enqueue_prompt(&context)
    }

    fn run_shell_context_background(
        &mut self,
        command_text: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if command_text.trim().is_empty() {
            println!("Usage: !! <command>");
            return Ok(());
        }

        let output = shell_output(command_text)?;
        print!("{}", output.display);
        let cwd = env::current_dir()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string());
        let context = format!(
            "Shell command context from {cwd}:\n$ {command_text}\nexit code: {}\n\n{}",
            output.status_code,
            truncate_context(&output.display, 60_000),
        );
        self.enqueue_prompt_background(&context)
    }
}

struct ShellOutput {
    display: String,
    status_code: i32,
}

fn run_shell_escape(command_text: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if command_text.trim().is_empty() {
        println!("Usage: ! <command>");
        return Ok(());
    }

    let status = shell_command(command_text).status()?;
    if !status.success() {
        println!(
            "Shell command exited with status {}.",
            status.code().unwrap_or(-1)
        );
    }
    Ok(())
}

fn shell_output(
    command_text: &str,
) -> Result<ShellOutput, Box<dyn std::error::Error + Send + Sync>> {
    let output = shell_command(command_text).output()?;
    let mut display = String::new();
    display.push_str(&String::from_utf8_lossy(&output.stdout));
    display.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(ShellOutput {
        display,
        status_code: output.status.code().unwrap_or(-1),
    })
}

fn shell_command(command_text: &str) -> Command {
    if cfg!(target_os = "windows") {
        let mut command = Command::new("cmd");
        command.args(["/C", command_text]);
        command
    } else {
        let mut command = Command::new("sh");
        command.args(["-lc", command_text]);
        command
    }
}

fn wait_for_response(path: &PathBuf) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut seen = 0usize;

    loop {
        if path.exists() {
            let content = fs::read_to_string(path)?;
            let lines = content.lines().collect::<Vec<_>>();
            for line in lines.iter().skip(seen) {
                let (status, payload) = line.split_once('\t').unwrap_or((line, ""));
                let message = decode_message(payload).unwrap_or_else(|| payload.to_string());
                if status == "token" {
                    print!("{message}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                } else {
                    println!("\n{}", format_status_message(status, &message));
                }
                match status {
                    "done" => return Ok(()),
                    "error" => return Err("GlassWork Workroom returned an error.".into()),
                    _ => {}
                }
            }
            seen = lines.len();
        }

        std::thread::sleep(Duration::from_millis(500));
    }
}

fn format_status_message(status: &str, message: &str) -> String {
    let label = match status {
        "accepted" => "accepted",
        "info" => "progress",
        "done" => "done",
        "error" => "error",
        other => other,
    };
    format!("[glasswork:{label}] {message}")
}

fn decode_message(value: &str) -> Option<String> {
    STANDARD
        .decode(value)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

fn response_dir(queue_dir: &Path, session_id: &str) -> PathBuf {
    queue_dir
        .join("responses")
        .join(sanitize_file_component(session_id))
}

fn response_status_path(queue_dir: &Path, session_id: &str, request_id: &str) -> PathBuf {
    response_dir(queue_dir, session_id)
        .join(format!("{}.status", sanitize_file_component(request_id)))
}

fn sanitize_file_component(value: &str) -> String {
    let sanitized = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect::<String>();
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

fn truncate_context(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let mut truncated = value.chars().take(limit).collect::<String>();
    truncated.push_str("\n...[truncated for GlassWork CLI context]");
    truncated
}

fn usage() {
    println!(
        r#"GlassWork Workroom CLI

Usage:
  glasswork
  glasswork ask "fix the failing test"
  glasswork shell "npm test"
  glasswork mcp manifest
  glasswork mcp serve
  glasswork acp manifest
  glasswork acp serve
  gw

Run `glasswork` with no arguments to enter GlassWork Workroom CLI mode. Each line you type is
queued into this thread and runs through GlassWork's agent. Interactive tasks
run in the background so the prompt remains available
for approvals and follow-up commands. Type /exit to return to the shell.

Inside interactive mode:
  ! <command>   runs a normal shell command without leaving GlassWork CLI
  !! <command>  runs a shell command, then sends the output back as context
  /tui          shows the terminal dashboard
  /layout 1|2|4 shows one, two, or four terminal panes in GlassWork
  /terminals    lists project terminals and pane ids
  /focus <pane> focuses one terminal pane
  /unfocus      returns to the selected split layout
  /fullscreen   expands the terminal workspace inside GlassWork
  /panel        restores the agent panel and prompt box
  /history      shows recent traces for this thread
  /trace [id]   shows rich trace details: plans, models, approvals, checks
  /trace json   exports raw trace JSON
  /github       shows GitHub issues, PRs, and recent Actions
  /actions      shows recent GitHub Actions with run ids
  /branches     lists local and remote branches
  /branch create <name> [base] creates and switches to a branch
  /branch switch <name> switches branches
  /branch push [upstream] pushes the current branch
  /branch pull [rebase] pulls the current branch
  /issue <n>    shows GitHub issue details
  /pr <n>       shows GitHub pull request details
  /pr review <n> approve|comment|changes <body> submits a PR review
  /run <id>     shows GitHub Actions run details and failed logs
  /diagnostics  runs lint/typecheck/cargo plus real LSP diagnostics
  /code-actions shows LSP quick fixes, refactors, source actions, and semantic fallbacks
  /instructions [path] shows loaded AGENTS instructions and memory
  /sandbox      shows sandbox and approval controls
  /permissions path allow|deny <path-or-glob>
  /permissions url allow|deny <domain>
  /approval     shows the current approval payload
  /approve [edited JSON] approves a pending action, optionally with edited tool input
  /deny         denies a pending action"#
    );
}

fn print_interactive_banner() {
    println!(
        r#"GlassWork Workroom CLI is on.

Commands:
  /tui           dashboard, run controls, latest trace, path/URL policy
  /layout 1|2|4  one, two, or four terminal panes in the app
  /focus <pane>  focus one pane; /unfocus returns to split layout
  /fullscreen    expand terminals inside GlassWork; /panel restores panels
  /diagnostics   lint/typecheck/cargo plus language-server diagnostics
  /code-actions  language-server quick fixes, refactors, source actions
  /permissions   tool, path, and URL allow/deny controls
  /instructions  loaded repository guidance and GlassWork memory; add a path to preview path-scoped rules
  /trace [id]    rich trace viewer; /trace json exports raw JSON
  /branches      local and remote branch list; /branch create|switch|push|pull
  /pr review     approve, comment, or request changes on a PR
  /approval      show the pending approval payload
  /approve       approve the pending action, optionally with edited JSON
  /deny          deny the pending action
  /stop          stop the active run
  ! <command>    normal shell command
  !! <command>   send shell output back as context
  /exit          return to the shell
"#
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cli() -> Cli {
        let queue_dir = env::temp_dir().join(format!(
            "glasswork-cli-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        Cli {
            session_id: "session-test".to_string(),
            queue_dir,
            counter: 0,
        }
    }

    #[test]
    fn sanitizes_file_component() {
        assert_eq!(sanitize_file_component("abc-123_DEF"), "abc-123_DEF");
        assert_eq!(sanitize_file_component("../bad value"), "badvalue");
        assert_eq!(sanitize_file_component(""), "unknown");
    }

    #[test]
    fn truncates_context_when_needed() {
        let value = "a".repeat(12);
        let truncated = truncate_context(&value, 5);
        assert!(truncated.starts_with("aaaaa"));
        assert!(truncated.contains("truncated"));
    }

    #[test]
    fn bridge_manifest_advertises_capability_negotiation() {
        let cli = test_cli();
        let manifest = bridge_manifest("mcp", &cli);
        assert_eq!(
            manifest.pointer("/capabilityNegotiation/unknownCapabilityPolicy"),
            Some(&Value::String("deny".to_string()))
        );
        assert!(manifest
            .pointer("/capabilities/semanticCodeActions")
            .and_then(Value::as_bool)
            .unwrap_or(false));
        assert!(manifest
            .pointer("/server/methods")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|method| method.as_str() == Some("tools/call")));
    }

    #[test]
    fn bridge_negotiates_subset_and_denies_unknown_capabilities() {
        let mut cli = test_cli();
        let mut bridge_session = BridgeSession::default();
        let response = handle_bridge_message(
            "mcp",
            &mut cli,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"client":{"name":"test"},"capabilities":["ask","semanticCodeActions","rootAccess"]}}"#,
            &mut bridge_session,
        );
        assert_eq!(response.pointer("/result/clientName"), None);
        assert_eq!(bridge_session.client_name.as_deref(), Some("test"));
        assert!(bridge_session
            .accepted_capabilities
            .contains(&"semanticCodeActions".to_string()));
        assert!(bridge_session
            .denied_capabilities
            .contains(&"rootAccess".to_string()));
    }

    #[test]
    fn bridge_tool_call_requires_negotiated_ask_capability() {
        let mut cli = test_cli();
        let mut bridge_session = BridgeSession::default();
        let _ = handle_bridge_message(
            "mcp",
            &mut cli,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":["traceHistory"]}}"#,
            &mut bridge_session,
        );
        let response = handle_bridge_message(
            "mcp",
            &mut cli,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"workroom.ask","arguments":{"prompt":"hello"}}}"#,
            &mut bridge_session,
        );
        assert_eq!(
            response.pointer("/error/code").and_then(Value::as_i64),
            Some(-32003)
        );
    }

    #[test]
    fn bridge_tool_call_queues_when_capability_is_accepted() {
        let mut cli = test_cli();
        let mut bridge_session = BridgeSession::default();
        let _ = handle_bridge_message(
            "acp",
            &mut cli,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":["ask","asyncAsk"]}}"#,
            &mut bridge_session,
        );
        let response = handle_bridge_message(
            "acp",
            &mut cli,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"workroom.ask","arguments":{"prompt":"hello"}}}"#,
            &mut bridge_session,
        );
        assert_eq!(
            response.pointer("/result/status").and_then(Value::as_str),
            Some("queued")
        );
        let _ = std::fs::remove_dir_all(cli.queue_dir);
    }
}
