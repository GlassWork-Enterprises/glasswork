//! `connector_call`: the agent's single gateway to MCP connectors.
//!
//! The tool registry is static, but connector tools only exist once a
//! server is connected — so the registry exposes exactly one proxy tool
//! whose description is rebuilt at run start from the live connector
//! sessions. The model discovers the current remote tool surface through
//! `tool_search` (this tool ships a deferred one-line summary per turn)
//! and invokes any remote tool as `{server, tool, arguments}`.
//!
//! Every call flows through the existing gate, approval and audit pipeline.
//! Local discovery has read intent; remote operations retain this profile's
//! normal approval policy. Read-only profiles and explicit probes additionally
//! require the server annotation and the local operation-name check.

use super::evidence::{stable_digest, EvidenceRecord};
use super::tools::{Tool, ToolIntent, ToolResourceIntent, ToolResult};
use super::types::ToolCategory;
use crate::mcp::{ConnectorManager, ConnectorSummary};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// Cap on tools listed per server in the description; real servers ship
/// 5-50 tools, and an unbounded list would flood the manifest.
const MAX_TOOLS_LISTED: usize = 40;
const MAX_TOOL_DESCRIPTION_CHARS: usize = 110;

/// Cap on the whole description, across every connected server.
///
/// The per-server caps bound one server at roughly 6 KB; they do nothing
/// about five servers at once. This description is part of the prompt
/// prefix of every turn, so the worst case has to be bounded by
/// something that does not grow with the user's connector count. Past
/// the cap, servers are still named — the model can see they exist and
/// call `list_tools` on them — but their tool catalogues are dropped.
const MAX_DESCRIPTION_CHARS: usize = 6_000;

pub struct ConnectorCallTool {
    manager: Arc<ConnectorManager>,
    description: String,
    /// True outside Workroom (Workbench/Grounded Research/Chat) and in
    /// every Plan-mode run: only operations the server marks readOnlyHint
    /// AND whose names pass the local write-verb check may run. Hints
    /// demote, never promote; per-call approval stays on top.
    read_only: bool,
}

#[derive(Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ConnectorAction {
    #[default]
    Call,
    List,
    Status,
}

/// Local discovery does not establish identity or access to remote resources.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConnectorReadiness {
    id: String,
    name: String,
    enabled: bool,
    status: crate::mcp::ConnectorStatus,
    resource_access: &'static str,
}

/// Connectors are global: every connected server is offered to every
/// project's runs. Which servers are connected is the user's on/off
/// choice in Settings -> Connectors.
impl ConnectorCallTool {
    pub fn new(manager: Arc<ConnectorManager>) -> Self {
        Self {
            description: describe(&manager.connected_summaries(), false),
            manager,
            read_only: false,
        }
    }

    pub fn read_only(manager: Arc<ConnectorManager>) -> Self {
        Self {
            description: describe(&manager.connected_summaries(), true),
            manager,
            read_only: true,
        }
    }
}

/// Reserved `tool` name that enumerates one server locally instead of
/// calling it.
const LIST_TOOLS: &str = "list_tools";

impl ConnectorCallTool {
    fn readiness(&self, server: Option<&str>) -> ToolResult {
        let records = match crate::storage::mcp_servers::list() {
            Ok(records) => records,
            Err(error) => {
                return ToolResult::error(format!("Could not read configured connectors: {error}"))
            }
        };
        let connectors: Vec<_> = records
            .into_iter()
            .filter(|record| server.is_none_or(|id| record.id == id))
            .map(|record| ConnectorReadiness {
                status: self.manager.status(&record.id),
                id: record.id,
                name: record.name,
                enabled: record.enabled,
                resource_access: "not_checked",
            })
            .collect();
        if server.is_some() && connectors.is_empty() {
            return ToolResult::error(
                "Connector is not configured. Use action:'list' before proposing setup.",
            );
        }
        ToolResult::ok(serde_json::json!({
            "connectors": connectors,
            "checkedAt": chrono::Utc::now().to_rfc3339(),
            "note": "Configured is not connected; connected means MCP handshake/tool discovery only. Check the exact resource with an advertised read-only tool and probe:true. A profile lookup does not establish repository, organization, or file access. Reuse configured connectors; do not request pasted credentials."
        }))
    }

    /// True when the connected server exposes a remote tool of this
    /// name, so the reserved name defers to it.
    fn server_publishes(&self, server: &str, tool: &str) -> bool {
        self.manager
            .tools(server)
            .is_some_and(|tools| tools.iter().any(|info| info.name == tool))
    }

    /// The reserved local enumeration, unless the server publishes its own.
    fn is_list_tools(&self, server: &str, tool: &str) -> bool {
        tool == LIST_TOOLS && !self.server_publishes(server, LIST_TOOLS)
    }

    /// Whether the connected server marks `tool` read-only and its name
    /// agrees. False when either is unknown.
    fn operation_is_read_only(&self, server: &str, tool: &str) -> bool {
        let hint = self
            .manager
            .tools(server)
            .and_then(|tools| tools.into_iter().find(|info| info.name == tool))
            .and_then(|info| info.annotations)
            .and_then(|annotations| annotations.read_only_hint);
        crate::security::execution_policy::connector_operation_is_read_only(tool, hint)
    }

    /// One server's full tool list with parameter schemas, read from the
    /// live session. No network call, so no approval gate and no
    /// read-only restriction.
    fn list_tools(&self, server: &str) -> ToolResult {
        let Some(tools) = self.manager.tools(server) else {
            return ToolResult::error(format!(
                "'{server}' is not a connected connector; use a server id from this tool's description"
            ));
        };
        let listed: Vec<Value> = tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                    "annotations": tool.annotations,
                })
            })
            .collect();
        match serde_json::to_string_pretty(&serde_json::json!({
            "server": server,
            "toolCount": listed.len(),
            "tools": listed,
        })) {
            Ok(output) => ToolResult::ok(output),
            Err(error) => ToolResult::error(error.to_string()),
        }
    }
}

/// Render the connected tool surface into the tool description the model
/// reads. Reflects connections as of run start; connecting mid-run takes
/// effect on the next run.
fn describe(summaries: &[ConnectorSummary], read_only: bool) -> String {
    if summaries.is_empty() {
        return "Call a tool on a connected external service (MCP connector). \
                No connectors are connected right now — if the user asks for one, \
                first use action:'list' to inspect configured connectors and their real status. \
                Reconnect an existing connector through the app's connector controls instead of adding a duplicate. \
                If skill_read is available, read connector-management for setup and resource-access guidance."
            .to_string();
    }
    let mut lines = vec![if read_only {
        "Call a READ-ONLY tool on a connected external service (MCP connector). \
         This profile may only call operations the connector marks read-only \
         (searches, lists, gets); anything that sends, creates, or changes \
         data is refused here — the user can run it from Work mode. Pass the \
         connector's id as `server`, the tool name as `tool`, and the tool's \
         arguments object as `arguments`. Use action:'list' or 'status' for live local readiness, \
         and probe:true to record an exact resource check. Connection does not establish resource access. Connected at run start:"
            .to_string()
    } else {
        "Call a tool on a connected external service (MCP connector). \
         Pass the connector's id as `server`, the tool name as `tool`, and the \
         tool's arguments object as `arguments`. Use action:'list' or 'status' for live local readiness; \
         use probe:true with an advertised read-only operation to check the exact requested resource. \
         Connection alone does not establish resource access. Connected at run start:"
            .to_string()
    }];
    let mut budget = MAX_DESCRIPTION_CHARS.saturating_sub(lines[0].len());
    for (index, summary) in summaries.iter().enumerate() {
        // Past the budget, the remaining servers collapse into one line
        // of ids. They stay visible — the model can see they exist and
        // enumerate any of them with `list_tools` — but the description
        // stops growing with the number of connectors.
        if budget == 0 {
            let remaining: Vec<&str> = summaries[index..]
                .iter()
                .map(|summary| summary.id.as_str())
                .collect();
            lines.push(format!(
                "- {} more connected, tool lists omitted to bound the prompt: {}. Call list_tools on one to see its tools.",
                remaining.len(),
                remaining.join(", ")
            ));
            break;
        }

        let header = format!("- {} (server id: {})", summary.name, summary.id);
        budget = budget.saturating_sub(header.len());
        lines.push(header);

        let mut listed = 0;
        for tool in summary.tools.iter().take(MAX_TOOLS_LISTED) {
            let doc = tool
                .description
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(MAX_TOOL_DESCRIPTION_CHARS)
                .collect::<String>();
            let params = tool
                .input_schema
                .as_ref()
                .and_then(|schema| schema.get("properties"))
                .and_then(Value::as_object)
                .map(|props| props.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            let line = format!("  - {}({params}): {doc}", tool.name);
            if line.len() > budget {
                break;
            }
            budget -= line.len();
            lines.push(line);
            listed += 1;
        }
        if summary.tools.len() > listed {
            let note = format!(
                "  ...and {} more tools on this server — call list_tools on '{}' for the rest",
                summary.tools.len() - listed,
                summary.id
            );
            budget = budget.saturating_sub(note.len());
            lines.push(note);
        }
    }
    lines.join("\n")
}

fn connector_failure_message(server: &str, tool: &str, error: &str) -> String {
    format!("Connector {server}/{tool} failed: {error}. Recovery: call connector_call with action:'status' and server:{server:?} to check readiness; use tool:'list_tools' on that server to inspect argument schemas. Authentication or connection problems require user action in Settings > connectors. A remote operation may have completed before the failure was returned: check its state through a read-only lookup before retrying a write; do not duplicate sends or creates.")
}

#[async_trait]
impl Tool for ConnectorCallTool {
    fn name(&self) -> &str {
        "connector_call"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn category(&self) -> ToolCategory {
        // Read so Plan-mode manifests may list the read-only subset; the
        // per-input category below reports Write for full-mode calls, and
        // the read_only flag plus AlwaysAsk trust gate actual execution.
        ToolCategory::Read
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        let text = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or("");
        let local = matches!(text("action"), "list" | "status");
        // Anything not known to be a read counts as a write, which asks
        // before it runs even in Auto (`tool_gate`).
        let reads = self.read_only
            || local
            || self.is_list_tools(text("server"), text("tool"))
            || self.operation_is_read_only(text("server"), text("tool"));
        if reads {
            ToolIntent::new(ToolCategory::Read)
        } else {
            ToolIntent::new(ToolCategory::Write).with_resource(ToolResourceIntent::ConnectorWrite)
        }
    }

    fn side_effects(&self) -> &str {
        "Local list/status actions read connector configuration and connection state. \
         Remote calls send the arguments to the named external connector, which may read \
         or change data on that service (email, calendars, repositories, ...). \
         Requires approval under default permissions."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["call", "list", "status"], "default": "call", "description": "list reads configured/connected readiness locally; status reads one server. Neither contacts the provider or verifies resource access." },
                "server": {
                    "type": "string",
                    "description": "Connector server id, from the connected list in this tool's description."
                },
                "tool": {
                    "type": "string",
                    "description": "Name of the remote tool to invoke, or 'list_tools' to read that server's full tool list with parameter schemas (use this when a server's tools were omitted from this description)."
                },
                "arguments": {
                    "type": "object",
                    "description": "Arguments object matching the remote tool's schema."
                },
                "probe": { "type": "boolean", "description": "For call only: enforce an advertised read-only operation and return an access-check receipt bound to this server/tool/argument digest. Inspect returned data; success does not prove access to other resources." }
            },
            "required": []
        })
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let action = match serde_json::from_value::<ConnectorAction>(
            input
                .get("action")
                .cloned()
                .unwrap_or_else(|| Value::String("call".into())),
        ) {
            Ok(action) => action,
            Err(_) => {
                return ToolResult::error("Unknown connector action; use call, list, or status.")
            }
        };
        let server = input.get("server").and_then(Value::as_str).unwrap_or("");
        if action == ConnectorAction::List {
            return self.readiness(None);
        }
        if action == ConnectorAction::Status {
            return if server.is_empty() {
                ToolResult::error("status requires 'server'")
            } else {
                self.readiness(Some(server))
            };
        }
        let tool = input.get("tool").and_then(Value::as_str).unwrap_or("");
        if server.is_empty() || tool.is_empty() {
            return ToolResult::error("connector_call requires 'server' and 'tool'");
        }
        let arguments = input
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        if !arguments.is_object() {
            return ToolResult::error("'arguments' must be an object");
        }
        // Local enumeration, not a remote call: the description drops
        // tool catalogues once it hits its budget, and this is how the
        // model gets the dropped ones back. Read-only by construction.
        // A server that publishes its own `list_tools` keeps it — the
        // reserved name must never shadow a real remote tool.
        if self.is_list_tools(server, tool) {
            return self.list_tools(server);
        }
        let probe = input.get("probe").and_then(Value::as_bool).unwrap_or(false);
        if (self.read_only || probe) && !self.operation_is_read_only(server, tool) {
            return ToolResult::error(format!(
                "'{tool}' is not available here: this profile may only call \
                 operations the connector marks read-only (searches, lists, \
                 gets). A resource probe must stay read-only; normal writes require Work mode and its approval policy."
            ));
        }
        let result = match self.manager.call(server, tool, arguments.clone()).await {
            Ok(output) => ToolResult::ok(if output.is_empty() {
                "(connector returned no content)".to_string()
            } else {
                output
            }),
            Err(e) => ToolResult::error(connector_failure_message(server, tool, &e.to_string())),
        };
        if probe {
            probe_receipt(server, tool, &arguments, result)
        } else {
            result
        }
    }

    fn evidence_from_result(&self, input: &Value, result: &ToolResult) -> Vec<EvidenceRecord> {
        let Some(output) = result.output.as_deref().filter(|value| {
            !value.trim().is_empty() && *value != "(connector returned no content)"
        }) else {
            return Vec::new();
        };
        let server = input
            .get("server")
            .and_then(Value::as_str)
            .unwrap_or("connector");
        let tool = input
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("result");
        let arguments = input
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let call_key = stable_digest(&arguments.to_string());
        let location = format!("connector://{server}/{tool}/{call_key}");
        let focus = ["query", "q", "search", "text", "prompt"]
            .iter()
            .find_map(|key| arguments.get(*key).and_then(Value::as_str));
        EvidenceRecord::captured(
            "connector",
            format!("{server} · {tool}"),
            location,
            output,
            focus,
            serde_json::json!({
                "connectorServer": server,
                "connectorTool": tool,
                "arguments": arguments,
            }),
        )
        .into_iter()
        .collect()
    }
}

fn probe_receipt(
    server: &str,
    tool: &str,
    arguments: &Value,
    mut result: ToolResult,
) -> ToolResult {
    let receipt = serde_json::json!({
        "server": server,
        "tool": tool,
        "argumentsDigest": stable_digest(&arguments.to_string()),
        "checkedAt": chrono::Utc::now().to_rfc3339(),
        "operationStatus": if result.success { "succeeded" } else { "failed" },
        "resourceAccess": "inspect_response_for_requested_resource",
        "errorCause": if result.success { Value::Null } else { Value::String("unclassified_provider_error".into()) },
        "note": "This receipt applies only to this operation and arguments. Profile access does not imply repository/organization access. A not-found response alone cannot distinguish missing permission from a missing resource.",
        "response": result.output,
        "error": result.error,
    });
    result.output = Some(receipt.to_string());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpToolInfo;

    #[test]
    fn connection_discovery_never_claims_resource_access() {
        let readiness = ConnectorReadiness {
            id: "existing".into(),
            name: "Existing connector".into(),
            enabled: true,
            status: crate::mcp::ConnectorStatus::Connected { tool_count: 2 },
            resource_access: "not_checked",
        };
        let value = serde_json::to_value(readiness).unwrap();
        assert_eq!(value["status"]["state"], "connected");
        assert_eq!(value["resourceAccess"], "not_checked");
        assert!(value.get("endpoint").is_none());
    }

    #[test]
    fn successful_profile_probe_does_not_verify_a_repository() {
        let profile = probe_receipt(
            "service",
            "get_profile",
            &serde_json::json!({}),
            ToolResult::ok("profile"),
        );
        let repository = probe_receipt(
            "service",
            "get_repository",
            &serde_json::json!({"owner":"organization","repo":"private"}),
            ToolResult::error("not found"),
        );
        let profile: Value = serde_json::from_str(profile.output.as_deref().unwrap()).unwrap();
        let repository: Value =
            serde_json::from_str(repository.output.as_deref().unwrap()).unwrap();
        assert_eq!(profile["operationStatus"], "succeeded");
        assert_eq!(repository["operationStatus"], "failed");
        assert_ne!(profile["argumentsDigest"], repository["argumentsDigest"]);
        assert_eq!(repository["errorCause"], "unclassified_provider_error");
        assert_eq!(
            repository["resourceAccess"],
            "inspect_response_for_requested_resource"
        );
    }

    #[tokio::test]
    async fn probes_cannot_turn_writes_into_reads() {
        let tool = ConnectorCallTool::new(Arc::new(ConnectorManager::new()));
        let result = tool
            .execute(serde_json::json!({"server":"service","tool":"create_issue","probe":true}))
            .await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("probe must stay read-only"));
        assert_eq!(
            tool.intent(&serde_json::json!({"action":"list"})).category,
            ToolCategory::Read
        );
    }

    /// The gate asks before a connector write in every mode, so anything not
    /// known to be a read must say Write: an unmarked tool, a write verb a
    /// server marked read-only, an unknown server.
    #[test]
    fn only_a_known_read_declares_itself_a_read() {
        let info = |name: &str, hint: Option<bool>| -> McpToolInfo {
            serde_json::from_value(serde_json::json!({
                "name": name, "annotations": { "readOnlyHint": hint }
            }))
            .unwrap()
        };
        let tool = ConnectorCallTool::new(Arc::new(ConnectorManager::connected_for_test(
            "mail",
            vec![
                info("search", Some(true)),
                info("lookup", None),
                info("send_message", Some(true)),
            ],
        )));
        let category = |server: &str, name: &str| {
            tool.intent(&serde_json::json!({ "server": server, "tool": name }))
                .category
        };
        let write = tool.intent(&serde_json::json!({"server":"mail", "tool":"send_message"}));
        assert_eq!(write.resource, ToolResourceIntent::ConnectorWrite);
        assert_eq!(category("mail", "search"), ToolCategory::Read);
        assert_eq!(category("mail", LIST_TOOLS), ToolCategory::Read);
        assert_eq!(category("mail", "lookup"), ToolCategory::Write);
        assert_eq!(category("mail", "send_message"), ToolCategory::Write);
        assert_eq!(category("other", "search"), ToolCategory::Write);
    }

    fn summary(id: &str, tools: Vec<McpToolInfo>) -> ConnectorSummary {
        ConnectorSummary {
            id: id.to_string(),
            name: format!("{id} server"),
            tools,
        }
    }

    #[test]
    fn empty_description_discovers_before_setup() {
        let text = describe(&[], false);
        assert!(text.contains("No connectors are connected"));
        assert!(text.contains("action:'list'"));
        assert!(text.contains("instead of adding a duplicate"));
    }

    #[test]
    fn description_lists_servers_tools_and_parameter_names() {
        let tools = vec![McpToolInfo {
            annotations: None,
            name: "search_issues".to_string(),
            description: Some("Search issues in a repository".to_string()),
            input_schema: Some(serde_json::json!({
                "type": "object",
                "properties": {"query": {"type": "string"}, "repo": {"type": "string"}}
            })),
        }];
        let text = describe(&[summary("github", tools)], false);
        assert!(text.contains("server id: github"));
        assert!(text.contains("search_issues("));
        assert!(text.contains("query"));
        assert!(text.contains("repo"));
    }

    /// The description rides in the prompt prefix of every turn, so its
    /// worst case must not grow with the number of connectors the user
    /// happens to have connected.
    #[test]
    fn the_description_is_bounded_however_many_connectors_are_connected() {
        let wordy = |index: usize| McpToolInfo {
            name: format!("tool_number_{index}"),
            description: Some("x".repeat(MAX_TOOL_DESCRIPTION_CHARS * 2)),
            input_schema: Some(serde_json::json!({
                "type": "object",
                "properties": {"alpha": {"type": "string"}, "beta": {"type": "string"}}
            })),
            annotations: None,
        };
        let servers: Vec<ConnectorSummary> = (0..8)
            .map(|server| {
                summary(
                    &format!("server-{server}"),
                    (0..MAX_TOOLS_LISTED).map(wordy).collect(),
                )
            })
            .collect();

        let text = describe(&servers, false);

        assert!(
            text.len() <= MAX_DESCRIPTION_CHARS + 400,
            "description grew to {} chars",
            text.len()
        );
        // Every server id is still visible even when its catalogue is
        // dropped, and the model is told how to get the rest.
        for server in 0..8 {
            assert!(
                text.contains(&format!("server-{server}")),
                "server-{server} disappeared from the description"
            );
        }
        assert!(text.contains("list_tools"));
    }

    #[tokio::test]
    async fn list_tools_enumerates_a_server_without_calling_it() {
        let manager = Arc::new(ConnectorManager::new());
        let tool = ConnectorCallTool::new(manager);

        // No session for this id, so the reserved name reports that
        // rather than attempting a remote call.
        let result = tool
            .execute(serde_json::json!({"server": "ghost", "tool": "list_tools"}))
            .await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("not a connected connector"));
    }

    #[tokio::test]
    async fn execute_rejects_missing_fields() {
        let tool = ConnectorCallTool::new(Arc::new(ConnectorManager::new()));
        let result = tool.execute(serde_json::json!({"server": "x"})).await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("requires"));
    }

    #[tokio::test]
    async fn execute_reports_unconnected_server_as_structured_error() {
        let tool = ConnectorCallTool::new(Arc::new(ConnectorManager::new()));
        let result = tool
            .execute(serde_json::json!({"server": "ghost", "tool": "anything"}))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap();
        assert!(
            error.contains("not connected")
                && error.contains("action:'status'")
                && error.contains("before retrying a write")
        );
    }

    #[test]
    fn connector_results_become_immutable_evidence() {
        let tool = ConnectorCallTool::new(Arc::new(ConnectorManager::new()));
        let result = ToolResult::ok("Issue 123 was closed on July 10.");

        let evidence = tool.evidence_from_result(
            &serde_json::json!({
                "server": "github",
                "tool": "search_issues",
                "arguments": { "query": "closed issue 123" }
            }),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].source_type, "connector");
        assert!(evidence[0]
            .location
            .starts_with("connector://github/search_issues/"));
        assert_eq!(evidence[0].passage_text, "Issue 123 was closed on July 10.");
        assert_eq!(evidence[0].metadata["connectorServer"], "github");
    }
}
