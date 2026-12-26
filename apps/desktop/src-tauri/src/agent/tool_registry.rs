//! Single source of truth for the agent's tool surface.
//!
//! Adding a new tool means adding one entry to `all_tools()`. Each entry
//! declares one `Capability` (what the tool IS); each run profile declares
//! a `ProfilePolicy` (what the mode ALLOWS and which tools it REQUIRES).
//! Adding a mode is one `policy_for` arm — no per-tool edits.
//!
//! The registry feeds:
//!
//! - The executor (which instantiates tools by name from `config.tools`)
//! - The orchestrator system prompt (lists available tools by name)
//! - The messaging relay (publishes the tool list to comms surfaces)
//! - The Workroom frontend (`workroom_tools_for_product` Tauri command)
//!
//! Previously these four call sites each had their own duplicated list,
//! and forgetting to update any one of them would silently break a
//! product surface. The registry replaces that ritual with a single
//! list.

use super::config::{AgentConfig, AgentRunProfile};
use super::gr_book_tools::GrBookContext;
use super::grounding::GroundingLedger;
use super::tools::Tool;
use super::types::{PermissionMode, ToolCategory};
use super::web_access::WebAccess;
use crate::security::sandbox::FileSandbox;
use parking_lot::Mutex;
use std::sync::Arc;
use tauri::AppHandle;

/// What a tool IS. Exactly one capability per tool; a tool gets a second
/// tag only when it genuinely needs two — none does today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// Baseline read/inspect/verify surface for broad work profiles. Narrow
    /// profiles may select an exact subset through `ProfilePolicy`.
    Core,
    /// Code and workspace mutation (shell, edits, writes, grep).
    Dev,
    /// Office artifact production (workbooks, PDFs).
    Office,
    /// Web research and cited document outputs.
    Research,
    /// The durable per-project GR book of sources (query + source management).
    GrBook,
    /// External services reached through MCP connectors. Available in
    /// every profile once configured: full access in Workroom, a
    /// read-only operation subset elsewhere (and in Plan mode). Connector
    /// reads register as citable evidence like web passages, but never
    /// count as a Grounded Research corpus retrieval.
    Connector,
}

/// What a profile ALLOWS (capabilities) and REQUIRES (tool names that are
/// always part of a run's surface).
struct ProfilePolicy {
    allowed: &'static [Capability],
    /// Optional exact ceiling inside the allowed capability set. This keeps
    /// narrow profiles enforceable in one place without scattering per-tool
    /// checks through callers.
    allowed_tools: Option<&'static [&'static str]>,
    required: &'static [&'static str],
}

fn policy_for(profile: AgentRunProfile) -> ProfilePolicy {
    use Capability::{Connector, Core, Dev, GrBook, Office, Research};
    match profile {
        AgentRunProfile::Workroom => ProfilePolicy {
            allowed: &[Core, Dev, Office, Research, GrBook, Connector],
            allowed_tools: None,
            required: &["todo_write", "artifact_outputs"],
        },
        AgentRunProfile::Workbench => ProfilePolicy {
            allowed: &[Core, Office, Research, GrBook, Connector],
            allowed_tools: Some(&[
                "todo_write",
                "skill_read",
                "result_slice",
                "calculator",
                "inspect",
                "search",
                "spreadsheet_edit",
                "open_docx",
                "inspect_docx",
                "apply_docx_edits",
                "verify_docx_edits",
                "save_docx",
                "open_pptx",
                "inspect_pptx",
                "apply_pptx_edits",
                "verify_pptx_edits",
                "save_pptx",
                "open_pdf",
                "inspect_pdf",
                "apply_pdf_edits",
                "verify_pdf_edits",
                "save_pdf",
                "pdf_export",
                "artifact_outputs",
                "connector_call",
            ]),
            required: &["todo_write", "artifact_outputs"],
        },
        // Grounded Research is a citation surface: no artifact mutation at
        // all (decided 2026-08-01 — docx/pptx removed ahead of the Work-mode
        // handoff UI; the GR prompt redirects artifact requests to Work).
        AgentRunProfile::GroundedResearch => ProfilePolicy {
            allowed: &[Core, GrBook, Connector],
            allowed_tools: None,
            required: &["todo_write", "gr_sources"],
        },
        AgentRunProfile::Chat => ProfilePolicy {
            allowed: &[Core, Research, Connector],
            allowed_tools: Some(&[
                "inspect",
                "search",
                "calculator",
                "connector_call",
                "result_slice",
            ]),
            required: &[],
        },
        // Code is a coding surface, not a document one. The capability set
        // alone would still admit calculator and skill_read (Core) and
        // python (Dev), so the exact ceiling — not the capability list — is
        // what holds this profile to five tools. Office/Research/GrBook
        // capabilities are absent outright, and connectors are deliberately
        // out of a coding run's reach.
        // Code deliberately ships no task-list tool (owner decision,
        // 2026-09-09): the pi.dev stance is that a to-do tool confuses more
        // than it helps, and a coding run that wants a durable checklist
        // writes one to a scratch file with `text_edit`. That also makes
        // `required` empty, so
        // `tool_names_for_run` appends nothing to a Code run's surface.
        AgentRunProfile::Code => ProfilePolicy {
            allowed: &[Core, Dev],
            allowed_tools: Some(&["result_slice", "shell", "inspect", "search", "text_edit"]),
            required: &[],
        },
    }
}

/// The tool surface for one profile under one permission mode. Every
/// caller that needs "which tools does this mode see" goes through here;
/// mode differences live in `policy_for` as data, not scattered branches.
pub fn manifest(
    profile: AgentRunProfile,
    permission_mode: PermissionMode,
) -> Vec<&'static ToolSpec> {
    let policy = policy_for(profile);
    all_tools()
        .iter()
        .filter(|spec| policy.allowed.contains(&spec.capability))
        .filter(|spec| {
            policy
                .allowed_tools
                .is_none_or(|names| names.contains(&spec.name))
        })
        .filter(|spec| tool_visible_for_mode(spec, permission_mode))
        .collect()
}

/// Whether a run's `shell` withholds secret-shaped environment variables
/// from its child processes. Every profile's does (2026-10-25, Jonathan),
/// and `python` always does, for the same reason:
/// Work used to keep them for finance scripts that read API keys from the
/// environment, but then `env` or `echo $MISTRAL_API_KEY` handed a key with
/// no vendor prefix, which outbound redaction cannot spot, to the model.
pub(crate) fn shell_scrubs_secret_env(_profile: AgentRunProfile) -> bool {
    true
}

/// Build context handed to each tool's `build` function.
pub struct ToolBuildContext<'a> {
    pub sandbox: &'a Arc<Mutex<FileSandbox>>,
    pub docx_server: &'a super::glass_docx_tools::SharedDocxServer,
    pub slides_server: &'a super::glass_slides_tools::SharedSlidesServer,
    /// The run's canonical GlassPDF server, bound to the run's Stop.
    pub pdf_server: &'a super::glass_pdf_tools::SharedPdfServer,
    pub working_directory: Option<String>,
    pub available_tool_names: &'a [String],
    pub app: &'a AppHandle,
    pub session_id: &'a str,
    /// This run's identity. `result_slice` reads oversized results under it:
    /// they belong to the run that stored them, not to the session id every
    /// surface reuses across runs.
    pub run_id: &'a str,
    pub project_id: Option<String>,
    pub profile: AgentRunProfile,
    /// Context window of the run's model (agent/context_window.rs); None for
    /// unknown models. GrBook retrieval sizes its defaults from this.
    pub context_window_tokens: Option<u32>,
    pub web_access: &'a Arc<WebAccess>,
    pub cancel_flag: &'a Arc<std::sync::atomic::AtomicBool>,
    /// Per-run grounding ledger, created unconditionally by the run host.
    /// `query_gr_book` records the citations it showed; the loop enforces
    /// grounding from it on Grounded Research runs only.
    pub grounding: &'a Arc<Mutex<GroundingLedger>>,
    /// The parent agent's config. Currently used by the subagent
    /// spawner (Commit 7 of the SDK-ideas push) so a child run inherits
    /// the parent's provider / model / API key by default. Other tools
    /// generally don't need this.
    pub parent_config: Option<&'a super::config::AgentConfig>,
    /// The run's candidate re-check for tools that allocate version names.
    pub publications: &'a Arc<super::tool_gate::PublicationRefusalCheck>,
    /// Subagent depth. 0 for the top-level run; child runs receive
    /// `parent_depth + 1`. The spawn tool refuses past `MAX_DEPTH`.
    pub depth: u32,
}

type ToolBoxed = Box<dyn Tool + Send + Sync>;
type ToolBuilder = fn(&ToolBuildContext) -> ToolBoxed;

#[derive(Clone, Copy)]
pub struct ToolSpec {
    pub name: &'static str,
    pub category: ToolCategory,
    /// Whether this tool appears in the Plan-mode manifest. Output selection
    /// is a run-lifecycle control rather than a planning read, so it stays
    /// hidden while planning even though it is categorized Read.
    pub plan_visible: bool,
    /// Whether the tool is only meaningful at the top level of a run.
    /// Subagents inherit the parent's outputs; selecting outputs there
    /// would fork the deliverable set.
    pub top_level_only: bool,
    pub capability: Capability,
    /// Input keys naming files this tool writes. The loop snapshots these
    /// paths before execution to emit FileChanged events and record
    /// artifact versions with an honest created/modified distinction.
    pub writable_path_keys: &'static [&'static str],
    /// Key in the tool's SUCCESS result JSON naming the file it wrote, for
    /// tools that derive their output path internally (versioned `_vNN`
    /// Office siblings when `outputPath` is omitted) — those writes carry
    /// no input key to snapshot, so the loop records the result path after
    /// execution instead. Convention for declaring tools: the read-only
    /// source input key is `path` and the tool never overwrites it, so a
    /// result path equal to the resolved source signals a read-only action
    /// and is ignored.
    pub result_path_key: Option<&'static str>,
    pub build: ToolBuilder,
}

/// GrBook tools construct their context from the build context directly.
/// `tool_names_for_run` drops GrBook-capability tools from runs without a
/// project, so `project_id` is present on every production path; a missing
/// one still degrades to a structured tool error, never a panic.
fn gr_book_context(ctx: &ToolBuildContext) -> Arc<GrBookContext> {
    Arc::new(
        GrBookContext::new(ctx.project_id.clone())
            .with_app(ctx.app.clone())
            .with_grounding(ctx.grounding.clone())
            .with_context_window(ctx.context_window_tokens)
            .with_embedding_policy(
                if ctx
                    .parent_config
                    .is_some_and(|config| config.max_budget_usd.is_some())
                {
                    crate::gr::embed::EmbeddingPolicy::LocalOnly
                } else {
                    crate::gr::embed::EmbeddingPolicy::Configured
                },
            )
            .with_web_access(ctx.web_access.clone()),
    )
}

/// All registered tools. Order is stable and used in the orchestrator
/// prompt.
pub fn all_tools() -> &'static [ToolSpec] {
    use super::facades::{InspectMask, InspectTool, SpreadsheetEditTool};
    use super::glass_pdf_tools::GlassPdfTool;
    use super::pdf_tools::PdfExportTool;
    use super::tools as t;
    use Capability::{Connector, Core, Dev, GrBook, Office, Research};

    // SAFETY: returning a static slice; entries are zero-sized closures + literal strings.
    &[
        ToolSpec {
            name: "artifact_outputs",
            plan_visible: false,
            top_level_only: true,
            category: ToolCategory::Read,
            capability: Office,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::artifact_outputs::ArtifactOutputsTool::new(
                    ctx.parent_config
                        .and_then(|config| config.conversation_run_id.clone()),
                    ctx.working_directory.clone(),
                ))
            },
        },
        ToolSpec {
            name: "todo_write",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::todo_tool::TodoWriteTool::new(
                    ctx.app.clone(),
                    ctx.session_id.to_string(),
                ))
            },
        },
        ToolSpec {
            name: "skill_read",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::skill_tools::SkillReadTool::with_cwd(
                    ctx.working_directory.clone(),
                ))
            },
        },
        ToolSpec {
            name: "result_slice",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::result_projection::ResultSliceTool::new(
                    ctx.run_id.to_string(),
                ))
            },
        },
        ToolSpec {
            name: "calculator",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |_| Box::new(super::calculator_tool::CalculatorTool::new()),
        },
        ToolSpec {
            name: "shell",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Dev,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                let shell = t::ShellTool::with_cwd(ctx.working_directory.clone())
                    .with_secret_env_scrub(shell_scrubs_secret_env(ctx.profile))
                    .stopped_by(ctx.cancel_flag.clone());
                // Code alone may leave a program running: it is where the
                // agent builds something the user then looks at.
                use tauri::Manager as _;
                let programs = (ctx.profile == AgentRunProfile::Code)
                    .then(|| {
                        ctx.app
                            .try_state::<Arc<crate::managed_programs::ProgramManager>>()
                    })
                    .flatten();
                Box::new(match programs {
                    Some(programs) => {
                        let thread_id = ctx
                            .parent_config
                            .and_then(|config| config.conversation_thread_id.as_deref())
                            .unwrap_or(ctx.session_id);
                        shell.with_programs(programs.inner().clone(), thread_id.to_string())
                    }
                    None => shell,
                })
            },
        },
        ToolSpec {
            name: "python",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Dev,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                let workspace = ctx
                    .working_directory
                    .as_ref()
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                Box::new(
                    super::python_tool::PythonTool::new(workspace.clone())
                        .with_bundled_stdlib()
                        .stopped_by(ctx.cancel_flag.clone()),
                )
            },
        },
        // `present_output` retired 2026-08-13 (2026-08-01 residual, soak
        // complete): one recorded use in its whole life — deliverables
        // flow through final answers and text_edit-written files, which
        // present automatically. The capped-read helpers it carried live
        // on in `agent/text_read.rs`.
        ToolSpec {
            name: "gr_sources",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: GrBook,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::gr_book_tools::UpdateGrBookSourcesTool::new(
                    gr_book_context(ctx),
                ))
            },
        },
        ToolSpec {
            name: "inspect",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(
                    InspectTool::new(
                        Some(ctx.app.clone()),
                        ctx.sandbox.clone(),
                        ctx.working_directory.clone(),
                        ctx.project_id.clone(),
                        ctx.parent_config
                            .and_then(|config| config.conversation_thread_id.clone()),
                        ctx.web_access.clone(),
                        InspectMask::for_profile(ctx.profile),
                    )
                    .stopped_by(ctx.cancel_flag.clone()),
                )
            },
        },
        ToolSpec {
            name: "spreadsheet_edit",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Office,
            // saveAs is the explicit-output shorthand (pre-snapshot); the
            // provenance-dependent default (versioned _vNN sibling, bound
            // path, Downloads) arrives via the result path, like save_docx.
            writable_path_keys: &["saveAs"],
            result_path_key: Some("path"),
            build: |ctx| {
                let run_id = ctx
                    .parent_config
                    .and_then(|config| config.conversation_run_id.as_deref())
                    .unwrap_or(ctx.session_id);
                Box::new(
                    SpreadsheetEditTool::new(
                        ctx.app.clone(),
                        ctx.sandbox.clone(),
                        ctx.working_directory.clone(),
                        ctx.project_id.clone(),
                        format!("agent:{run_id}"),
                        ctx.grounding.clone(),
                        ctx.parent_config
                            .and_then(|config| config.spreadsheet_model_scope.clone()),
                        ctx.publications.clone(),
                    )
                    .retaining_outputs(
                        ctx.parent_config
                            .and_then(super::salvage::WorkbookOutputOwner::from_config),
                    )
                    .stopped_by(ctx.cancel_flag.clone()),
                )
            },
        },
        ToolSpec {
            name: "search",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(
                    super::facades::SearchTool::new(
                        ctx.sandbox.clone(),
                        ctx.working_directory.clone(),
                        ctx.web_access.clone(),
                        super::facades::SearchMask::for_profile(ctx.profile),
                    )
                    .with_gr_context(gr_book_context(ctx))
                    .stopped_by(ctx.cancel_flag.clone()),
                )
            },
        },
        ToolSpec {
            name: "text_edit",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Dev,
            writable_path_keys: &["path"],
            result_path_key: None,
            build: |ctx| {
                Box::new(
                    super::facades::TextEditTool::new(
                        ctx.sandbox.clone(),
                        ctx.working_directory.clone(),
                    )
                    .with_web_access(ctx.web_access.clone())
                    .stopped_by(ctx.cancel_flag.clone()),
                )
            },
        },
        ToolSpec {
            name: "open_docx",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_docx_tools::GlassDocxTool::new(
                    "open_docx",
                    ctx.docx_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "inspect_docx",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_docx_tools::GlassDocxTool::new(
                    "inspect_docx",
                    ctx.docx_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "apply_docx_edits",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Research,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_docx_tools::GlassDocxTool::new(
                    "apply_docx_edits",
                    ctx.docx_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "verify_docx_edits",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_docx_tools::GlassDocxTool::new(
                    "verify_docx_edits",
                    ctx.docx_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "save_docx",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Research,
            writable_path_keys: &["destination"],
            result_path_key: Some("path"),
            build: |ctx| {
                Box::new(super::glass_docx_tools::GlassDocxTool::new(
                    "save_docx",
                    ctx.docx_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "open_pptx",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_slides_tools::GlassSlidesTool::new(
                    "open_pptx",
                    ctx.slides_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "inspect_pptx",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_slides_tools::GlassSlidesTool::new(
                    "inspect_pptx",
                    ctx.slides_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "apply_pptx_edits",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Research,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_slides_tools::GlassSlidesTool::new(
                    "apply_pptx_edits",
                    ctx.slides_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "verify_pptx_edits",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(super::glass_slides_tools::GlassSlidesTool::new(
                    "verify_pptx_edits",
                    ctx.slides_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "save_pptx",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Research,
            writable_path_keys: &["destination"],
            result_path_key: Some("path"),
            build: |ctx| {
                Box::new(super::glass_slides_tools::GlassSlidesTool::new(
                    "save_pptx",
                    ctx.slides_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "open_pdf",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| Box::new(GlassPdfTool::new("open_pdf", ctx.pdf_server.clone())),
        },
        ToolSpec {
            name: "inspect_pdf",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| Box::new(GlassPdfTool::new("inspect_pdf", ctx.pdf_server.clone())),
        },
        ToolSpec {
            name: "apply_pdf_edits",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Office,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| Box::new(GlassPdfTool::new("apply_pdf_edits", ctx.pdf_server.clone())),
        },
        ToolSpec {
            name: "verify_pdf_edits",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Read,
            capability: Core,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                Box::new(GlassPdfTool::new(
                    "verify_pdf_edits",
                    ctx.pdf_server.clone(),
                ))
            },
        },
        ToolSpec {
            name: "save_pdf",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Office,
            writable_path_keys: &["destination"],
            result_path_key: Some("path"),
            build: |ctx| Box::new(GlassPdfTool::new("save_pdf", ctx.pdf_server.clone())),
        },
        ToolSpec {
            name: "pdf_export",
            plan_visible: true,
            top_level_only: false,
            category: ToolCategory::Write,
            capability: Office,
            // Every write names its output in 'outputPath' or 'manifestPath'
            // (pre-snapshot); split fans out into 'outputDir' and stays
            // untracked. No action derives a destination.
            writable_path_keys: &["outputPath", "manifestPath"],
            result_path_key: None,
            build: |ctx| {
                Box::new(
                    PdfExportTool::with_cwd(ctx.sandbox.clone(), ctx.working_directory.clone())
                        .stopped_by(Some(ctx.cancel_flag)),
                )
            },
        },
        ToolSpec {
            name: "connector_call",
            plan_visible: true,
            top_level_only: false,
            // Read so Plan mode lists the read-only subset; full-mode calls
            // report Write through the tool's per-input category, and the
            // read_only flag + AlwaysAsk trust gate execution.
            category: ToolCategory::Read,
            capability: Connector,
            writable_path_keys: &[],
            result_path_key: None,
            build: |ctx| {
                use tauri::Manager;
                let manager = ctx
                    .app
                    .state::<std::sync::Arc<crate::mcp::ConnectorManager>>()
                    .inner()
                    .clone();
                let plan_mode = ctx
                    .parent_config
                    .map(|config| {
                        matches!(
                            config.effective_permission_mode(),
                            super::types::PermissionMode::Plan
                        )
                    })
                    .unwrap_or(false);
                let full_access = matches!(ctx.profile, AgentRunProfile::Workroom) && !plan_mode;
                // Connectors are global: every connected one reaches every
                // project's runs. The profile decides what a run may do
                // with them.
                if full_access {
                    Box::new(super::connector_tool::ConnectorCallTool::new(manager))
                } else {
                    Box::new(super::connector_tool::ConnectorCallTool::read_only(manager))
                }
            },
        },
    ]
}

/// Look up a single tool spec by name.
pub fn find_tool(name: &str) -> Option<&'static ToolSpec> {
    all_tools().iter().find(|t| t.name == name)
}

/// Generic fallback tools: the escape-hatch candidates for the dogfood
/// loop's struggle taxonomy (`agent::struggle`, evals/STRUGGLE_TAXONOMY.md).
/// A `python`/`shell` call that touches a document where a structured
/// document operation exists is the headline metric — it names the next
/// operation to build. Single owner of this grouping. The runtime
/// office-script nudge (`RunToolState::should_nudge_office_script`)
/// hard-codes the same names, so the struggle classifier's
/// `fallback_names_are_exactly_what_the_runtime_nudge_treats_as_generic`
/// test reads this list and drives the nudge with it in both directions:
/// drift fails there rather than relying on review.
pub fn fallback_tool_names() -> &'static [&'static str] {
    &["python", "shell"]
}

/// Structured document-operation tools: the typed ops the escape-hatch
/// metric measures against. Single owner of this grouping; the struggle
/// classifier and any future eval runner read it from here rather than
/// copying the list.
pub fn document_tool_names() -> &'static [&'static str] {
    &[
        "spreadsheet_edit",
        "open_docx",
        "inspect_docx",
        "apply_docx_edits",
        "verify_docx_edits",
        "save_docx",
        "open_pptx",
        "inspect_pptx",
        "apply_pptx_edits",
        "verify_pptx_edits",
        "save_pptx",
        "open_pdf",
        "inspect_pdf",
        "apply_pdf_edits",
        "verify_pdf_edits",
        "save_pdf",
        "pdf_export",
    ]
}

/// The mutation subset of [`document_tool_names`]: tools that write document
/// content, not just read or verify it. The workaround-sequence rule keys on
/// these — an agent that reads via `open_docx` but writes via `python` is
/// still composing by hand, so reads must not silence the rule. Kept honest
/// by `struggle::tests::document_write_tools_are_grouped`, which checks this
/// subset against each tool's own verb.
pub fn document_write_tool_names() -> &'static [&'static str] {
    &[
        "spreadsheet_edit",
        "apply_docx_edits",
        "save_docx",
        "apply_pptx_edits",
        "save_pptx",
        "apply_pdf_edits",
        "save_pdf",
        "pdf_export",
    ]
}

/// Names of every tool visible to a profile under the default permission
/// mode. This is the wire shape for the frontend manifest command and the
/// messaging relay.
pub fn tool_names_for_profile(profile: AgentRunProfile) -> Vec<&'static str> {
    manifest(profile, PermissionMode::Default)
        .into_iter()
        .map(|spec| spec.name)
        .collect()
}

pub fn tool_visible_for_mode(spec: &ToolSpec, permission_mode: PermissionMode) -> bool {
    !matches!(permission_mode, PermissionMode::Plan)
        || (matches!(spec.category, ToolCategory::Read) && spec.plan_visible)
}

/// The tools a retired name migrates to.
type Successors = fn() -> Vec<&'static str>;

/// Tools retired into canonical successors, each with what a saved config
/// naming it runs with instead. None is registered, [`tool_names_for_run`]
/// migrates through this table, and no model-facing text names one
/// (RETIRED NAME LOCK).
const RETIRED_TOOLS: [(&str, Successors); 3] = [
    ("docx_edit", || glassdocx_agent::TOOL_NAMES.to_vec()),
    ("pptx_edit", || glassslides_agent::TOOL_NAMES.to_vec()),
    // pdf_edit's edits went to the canonical five, its authoring and export
    // actions to pdf_export.
    ("pdf_edit", || {
        glasspdf_agent::TOOL_NAMES
            .into_iter()
            .chain([super::pdf_tools::PDF_EXPORT_TOOL])
            .collect()
    }),
];

/// `None` for a name that was never retired.
fn retired_tool_successors(name: &str) -> Option<Vec<&'static str>> {
    RETIRED_TOOLS
        .iter()
        .find(|(retired, _)| *retired == name)
        .map(|(_, successors)| successors())
}

/// Resolve the final tool names for one agent run. This keeps default tools,
/// profile-required tools, permission-mode visibility, and legacy aliases in
/// the registry instead of scattering that policy through the loop host.
pub fn tool_names_for_run(config: &AgentConfig, profile: AgentRunProfile) -> Vec<String> {
    let policy = policy_for(profile);
    let permission_mode = config.effective_permission_mode();
    // GrBook tools read the durable per-project source store; without a
    // project there is nothing to scope them to, so they drop out of the
    // run surface entirely. Pure check — no DB reads here.
    let has_project = config
        .project_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty());
    let known_specs = manifest(profile, permission_mode)
        .into_iter()
        .filter(|spec| has_project || spec.capability != Capability::GrBook)
        .filter(|spec| !spec.top_level_only || config.subagent_depth.unwrap_or(0) == 0)
        .collect::<Vec<_>>();
    let known = known_specs
        .iter()
        .map(|spec| spec.name)
        .collect::<std::collections::HashSet<_>>();
    let default_names = || {
        known_specs
            .iter()
            .map(|spec| spec.name.to_string())
            .collect::<Vec<_>>()
    };

    let raw = if config.tools.is_empty() {
        default_names()
    } else {
        config.tools.clone()
    };

    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    let mut unknown = Vec::new();
    // Saved settings migrate once into the canonical surface. The old name
    // is never registered or presented alongside its replacements.
    let raw = raw
        .into_iter()
        .flat_map(|name| match retired_tool_successors(&name) {
            Some(successors) => successors.into_iter().map(str::to_string).collect(),
            None => vec![name],
        });
    for name in raw {
        if known.contains(name.as_str()) {
            if seen.insert(name.clone()) {
                names.push(name);
            }
        } else {
            unknown.push(name);
        }
    }
    // A name that matches no tool is dropped silently, so a tool renamed on
    // one side of the registry simply vanishes from a run's surface with no
    // error. Say so: the run still proceeds with what remains, because a
    // stale saved config must not make a session unusable.
    if !unknown.is_empty() {
        tracing::warn!(
            "run config names {} tool(s) that do not exist and were ignored: {}",
            unknown.len(),
            unknown.join(", ")
        );
    }

    for required in policy.required {
        if known.contains(required) && seen.insert(required.to_string()) {
            names.push(required.to_string());
        }
    }

    if names.is_empty() {
        default_names()
    } else {
        names
    }
}

#[cfg(test)]
mod tests {

    /// CEILING LOCK — `policy_for` carries `allowed_tools` ceilings for the
    /// narrow profiles as hand-written name lists, beside the `all_tools()`
    /// registry this module calls the single source of truth. A tool renamed
    /// in one place and not the other silently disappears from that profile,
    /// with no error anywhere.
    #[test]
    fn every_profile_ceiling_names_a_real_tool() {
        let known: std::collections::HashSet<&str> =
            all_tools().iter().map(|spec| spec.name).collect();
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::Workbench,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            let policy = policy_for(profile);
            for name in policy.allowed_tools.unwrap_or(&[]) {
                assert!(
                    known.contains(name),
                    "{profile:?} allows {name:?}, which is not a registered tool"
                );
            }
            for name in policy.required {
                assert!(
                    known.contains(name),
                    "{profile:?} requires {name:?}, which is not a registered tool"
                );
            }
        }
    }

    /// A ceiling that excludes a REQUIRED tool would silently drop it.
    #[test]
    fn required_tools_survive_their_profile_ceiling() {
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::Workbench,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            let policy = policy_for(profile);
            if let Some(ceiling) = policy.allowed_tools {
                for name in policy.required {
                    assert!(
                        ceiling.contains(name),
                        "{profile:?} requires {name:?} but its ceiling excludes it"
                    );
                }
            }
        }
    }

    // TOOL SIZE LOCK budgets, in characters as `tool_definition_chars`
    // counts them. Each was the first measured sum rounded up to the next
    // 1,000. They go down only when a named trim lands; raise one only with
    // the printed table in the commit.
    const WORKBENCH_DOCX_TOOL_CHARS: usize = 62_000;
    const WORKBENCH_PPTX_TOOL_CHARS: usize = 36_000;
    const WORKBENCH_PDF_TOOL_CHARS: usize = 37_000;
    const WORKBENCH_SPREADSHEET_TOOL_CHARS: usize = 20_000;
    const WORKBENCH_CORE_TOOL_CHARS: usize = 20_000;
    const WORKBENCH_TOOL_CHARS: usize = 173_000;

    /// The definition of every tool the Workbench ceiling grants, as a run
    /// sends it: built without an app handle, in ceiling order. One arm per
    /// ceiling name, so a new tool with no arm panics here and no lock that
    /// reads model-facing text can miss it.
    fn workbench_tool_definitions() -> Vec<crate::llm::ToolDefinition> {
        use crate::agent::facades::{
            spreadsheet_edit_parameters_schema, AppFreeInspect, SearchMask, SearchTool,
            SPREADSHEET_EDIT_DESCRIPTION,
        };
        use crate::llm::ToolDefinition;

        const RUN: &str = "tool-size-lock";
        let profile = AgentRunProfile::Workbench;
        let ceiling = policy_for(profile)
            .allowed_tools
            .expect("Workbench has an exact tool ceiling");
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let trust = Arc::new(Mutex::new(
            crate::security::trust::TrustManager::without_stored_resource_rules(),
        ));
        let publications = Arc::new(super::super::tool_gate::PublicationRefusalCheck::new(
            AgentConfig::default(),
            RUN.into(),
            trust,
            sandbox.clone(),
        ));
        let docx = super::super::glass_docx_tools::server(
            sandbox.clone(),
            None,
            RUN.into(),
            RUN.into(),
            publications.clone(),
        );
        let slides = super::super::glass_slides_tools::server(
            sandbox.clone(),
            None,
            RUN.into(),
            RUN.into(),
            publications.clone(),
        );
        let pdf = super::super::glass_pdf_tools::server_with(
            sandbox.clone(),
            None,
            RUN.into(),
            RUN.into(),
            publications,
            crate::glass_pdf::hooks_for(None),
            false,
        );
        // What the run loop sends for a built tool.
        fn definition(tool: &dyn Tool) -> ToolDefinition {
            ToolDefinition {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                parameters: tool.parameters_schema(),
            }
        }

        ceiling
            .iter()
            .map(|&name| {
                let built = match name {
                "todo_write" => {
                    let entry = super::super::todo_tool::todo_write_manifest_entry();
                    ToolDefinition {
                        name: entry.name,
                        description: entry.description,
                        parameters: entry.parameters_schema,
                    }
                }
                "skill_read" => {
                    definition(&super::super::skill_tools::SkillReadTool::with_cwd(None))
                }
                "result_slice" => definition(
                    &super::super::result_projection::ResultSliceTool::new(RUN.into()),
                ),
                "calculator" => definition(&super::super::calculator_tool::CalculatorTool::new()),
                "inspect" => definition(&AppFreeInspect {
                    sandbox: sandbox.clone(),
                    default_cwd: None,
                    mask: super::super::facades::InspectMask::for_profile(profile),
                }),
                "search" => definition(&SearchTool::new(
                    sandbox.clone(),
                    None,
                    Arc::new(WebAccess::unrestricted()),
                    SearchMask::for_profile(profile),
                )),
                "spreadsheet_edit" => ToolDefinition {
                    name: name.to_string(),
                    description: SPREADSHEET_EDIT_DESCRIPTION.to_string(),
                    parameters: spreadsheet_edit_parameters_schema(),
                },
                "pdf_export" => {
                    definition(&super::super::pdf_tools::PdfExportTool::with_ocr_pinned(
                        sandbox.clone(),
                        None,
                        false,
                    ))
                }
                "artifact_outputs" => definition(
                    &super::super::artifact_outputs::ArtifactOutputsTool::new(None, None),
                ),
                // Read-only, as a Workbench run builds it.
                "connector_call" => {
                    definition(&super::super::connector_tool::ConnectorCallTool::read_only(
                        Arc::new(crate::mcp::ConnectorManager::new()),
                    ))
                }
                name if glassdocx_agent::TOOL_NAMES.contains(&name) => definition(
                    &super::super::glass_docx_tools::GlassDocxTool::new(name, docx.clone()),
                ),
                name if glassslides_agent::TOOL_NAMES.contains(&name) => definition(
                    &super::super::glass_slides_tools::GlassSlidesTool::new(name, slides.clone()),
                ),
                name if glasspdf_agent::TOOL_NAMES.contains(&name) => definition(
                    &super::super::glass_pdf_tools::GlassPdfTool::new(name, pdf.clone()),
                ),
                other => panic!(
                    "every Workbench ceiling tool is measured, but the Workbench definitions cannot \
                     build {other:?}: build it here and give it a family"
                ),
                };
                assert_eq!(built.name, name, "the builder built the wrong tool");
                built
            })
            .collect()
    }

    /// TOOL SIZE LOCK — every Workbench request carries the definition of
    /// every tool its ceiling grants, so description and schema growth is
    /// paid on every turn. This builds each ceiling tool without an app
    /// handle, measures it with the Metrics meter's own formula, prints the
    /// table largest first (`-- --nocapture`), and bounds each family and
    /// the total.
    ///
    /// It counts characters, not provider tokens. `connector_call` is
    /// measured with no connector configured; each connected server adds its
    /// tools to that description. `inspect` uses the Workbench mask, which
    /// advertises less than Workroom's, so the Workroom PDF cassette's
    /// `inspect` is larger than the one measured here. The PDF server and
    /// `pdf_export` are built with OCR pinned off, so no build probes the
    /// machine for an OCR engine; no definition depends on it.
    #[test]
    fn workbench_tool_definitions_stay_inside_their_size_budget() {
        use crate::agent::context_window::tool_definition_chars;

        let definitions = workbench_tool_definitions();
        let mut measured: Vec<(&str, &str, usize)> = Vec::new();
        for built in &definitions {
            let name = built.name.as_str();
            let family = match name {
                "spreadsheet_edit" => "spreadsheet",
                "pdf_export" => "pdf",
                name if glassdocx_agent::TOOL_NAMES.contains(&name) => "docx",
                name if glassslides_agent::TOOL_NAMES.contains(&name) => "pptx",
                name if glasspdf_agent::TOOL_NAMES.contains(&name) => "pdf",
                _ => "core",
            };
            measured.push((name, family, tool_definition_chars(built)));
        }

        measured.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)));
        println!("TOOL SIZE LOCK: Workbench tool definitions, chars");
        for (name, family, chars) in &measured {
            println!("{name:<20} {family:<12} {chars:>7}");
        }
        let sum = |family: &str| -> usize {
            measured
                .iter()
                .filter(|(_, f, _)| *f == family)
                .map(|(_, _, chars)| chars)
                .sum()
        };
        let total: usize = measured.iter().map(|(_, _, chars)| chars).sum();
        let mut over = Vec::new();
        for (label, chars, budget) in [
            (
                "WORKBENCH_DOCX_TOOL_CHARS",
                sum("docx"),
                WORKBENCH_DOCX_TOOL_CHARS,
            ),
            (
                "WORKBENCH_PPTX_TOOL_CHARS",
                sum("pptx"),
                WORKBENCH_PPTX_TOOL_CHARS,
            ),
            (
                "WORKBENCH_PDF_TOOL_CHARS",
                sum("pdf"),
                WORKBENCH_PDF_TOOL_CHARS,
            ),
            (
                "WORKBENCH_SPREADSHEET_TOOL_CHARS",
                sum("spreadsheet"),
                WORKBENCH_SPREADSHEET_TOOL_CHARS,
            ),
            (
                "WORKBENCH_CORE_TOOL_CHARS",
                sum("core"),
                WORKBENCH_CORE_TOOL_CHARS,
            ),
            ("WORKBENCH_TOOL_CHARS", total, WORKBENCH_TOOL_CHARS),
        ] {
            println!("{label:<33} {chars:>7} / {budget:>7}");
            if chars > budget {
                over.push(format!("{label}: {chars} chars > budget {budget}"));
            }
        }
        assert!(
            over.is_empty(),
            "Workbench tool definitions outgrew their budget: {}. Trim the description or \
             schema, or raise the constant only with the printed table (cargo test --lib \
             workbench_tool_definitions_stay_inside_their_size_budget -- --nocapture) in the \
             commit.",
            over.join("; ")
        );
    }

    /// Offline context baseline: emit the exact current tool definitions for
    /// Work and Code through the same constructors the size lock uses. The
    /// output is a compact measurement record only; it contains no prompts,
    /// file contents, credentials, or request bodies.
    #[test]
    fn tool_context_baseline_measurement() {
        use super::super::facades::{
            spreadsheet_edit_parameters_schema, AppFreeInspect, SearchMask, SearchTool,
            TextEditTool, SPREADSHEET_EDIT_DESCRIPTION,
        };
        use super::super::glass_docx_tools::GlassDocxTool;
        use super::super::glass_pdf_tools::GlassPdfTool;
        use super::super::glass_slides_tools::GlassSlidesTool;
        use super::super::gr_book_tools::{GrBookContext, UpdateGrBookSourcesTool};
        use super::super::python_tool::PythonTool;
        use super::super::shell_tools::ShellTool;
        use crate::agent::types::PermissionMode;
        use crate::llm::openai_compat::OpenAiCompatibleAdapter;
        use crate::llm::{Message, ToolDefinition};
        use serde_json::{json, Value};
        use std::collections::BTreeMap;
        use std::path::PathBuf;
        use std::sync::Arc;

        fn definition(tool: &dyn Tool) -> ToolDefinition {
            ToolDefinition {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                parameters: tool.parameters_schema(),
            }
        }

        fn openai_chat_tool_value(tool: &ToolDefinition) -> Value {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        }

        fn counts(value: &str) -> Value {
            json!({
                "bytes": value.len(),
                "characters": value.chars().count(),
                "token_estimate_chars_div_4": value.chars().count().div_ceil(4),
            })
        }

        const RUN: &str = "context-baseline";
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let trust = Arc::new(Mutex::new(
            crate::security::trust::TrustManager::without_stored_resource_rules(),
        ));
        let publications = Arc::new(super::super::tool_gate::PublicationRefusalCheck::new(
            AgentConfig::default(),
            RUN.into(),
            trust,
            sandbox.clone(),
        ));
        let docx = super::super::glass_docx_tools::server(
            sandbox.clone(),
            None,
            RUN.into(),
            RUN.into(),
            publications.clone(),
        );
        let slides = super::super::glass_slides_tools::server(
            sandbox.clone(),
            None,
            RUN.into(),
            RUN.into(),
            publications.clone(),
        );
        let pdf = super::super::glass_pdf_tools::server_with(
            sandbox.clone(),
            None,
            RUN.into(),
            RUN.into(),
            publications,
            crate::glass_pdf::hooks_for(None),
            false,
        );
        let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let build = |name: &'static str, profile: AgentRunProfile| -> ToolDefinition {
            match name {
                "artifact_outputs" => definition(
                    &super::super::artifact_outputs::ArtifactOutputsTool::new(None, None),
                ),
                "todo_write" => {
                    let entry = super::super::todo_tool::todo_write_manifest_entry();
                    ToolDefinition {
                        name: entry.name,
                        description: entry.description,
                        parameters: entry.parameters_schema,
                    }
                }
                "skill_read" => {
                    definition(&super::super::skill_tools::SkillReadTool::with_cwd(None))
                }
                "result_slice" => definition(
                    &super::super::result_projection::ResultSliceTool::new(RUN.into()),
                ),
                "calculator" => definition(&super::super::calculator_tool::CalculatorTool::new()),
                "shell" => definition(&ShellTool::with_cwd(Some(
                    fixture_root.to_string_lossy().into_owned(),
                ))),
                "python" => {
                    definition(&PythonTool::new(fixture_root.clone()).with_bundled_stdlib())
                }
                "gr_sources" => definition(&UpdateGrBookSourcesTool::new(Arc::new(
                    GrBookContext::new(Some("context-baseline".to_string())),
                ))),
                "inspect" => definition(&AppFreeInspect {
                    sandbox: sandbox.clone(),
                    default_cwd: None,
                    mask: super::super::facades::InspectMask::for_profile(profile),
                }),
                "search" => definition(&SearchTool::new(
                    sandbox.clone(),
                    None,
                    Arc::new(WebAccess::unrestricted()),
                    SearchMask::for_profile(profile),
                )),
                "text_edit" => definition(&TextEditTool::new(
                    sandbox.clone(),
                    Some(fixture_root.to_string_lossy().into_owned()),
                )),
                "spreadsheet_edit" => ToolDefinition {
                    name: name.to_string(),
                    description: SPREADSHEET_EDIT_DESCRIPTION.to_string(),
                    parameters: spreadsheet_edit_parameters_schema(),
                },
                "pdf_export" => {
                    definition(&super::super::pdf_tools::PdfExportTool::with_ocr_pinned(
                        sandbox.clone(),
                        None,
                        false,
                    ))
                }
                "connector_call" => {
                    definition(&super::super::connector_tool::ConnectorCallTool::new(
                        Arc::new(crate::mcp::ConnectorManager::new()),
                    ))
                }
                tool if glassdocx_agent::TOOL_NAMES.contains(&tool) => {
                    definition(&GlassDocxTool::new(tool, docx.clone()))
                }
                tool if glassslides_agent::TOOL_NAMES.contains(&tool) => {
                    definition(&GlassSlidesTool::new(tool, slides.clone()))
                }
                tool if glasspdf_agent::TOOL_NAMES.contains(&tool) => {
                    definition(&GlassPdfTool::new(tool, pdf.clone()))
                }
                other => panic!("context baseline cannot build registered tool {other:?}"),
            }
        };

        let mut profiles = BTreeMap::new();
        let mut serialized_request_captures = BTreeMap::new();
        for (label, profile) in [
            ("work", AgentRunProfile::Workroom),
            ("code", AgentRunProfile::Code),
        ] {
            let names = manifest(profile, PermissionMode::Default)
                .into_iter()
                .map(|spec| spec.name)
                .collect::<Vec<_>>();
            let mut tools = names
                .iter()
                .map(|name| {
                    let tool = build(name, profile);
                    assert_eq!(&tool.name, name);
                    let raw = serde_json::to_string(&tool).unwrap();
                    let provider = serde_json::to_string(&openai_chat_tool_value(&tool)).unwrap();
                    json!({
                        "name": name,
                        "definition": counts(&raw),
                        "openai_chat_tool": counts(&provider),
                    })
                })
                .collect::<Vec<_>>();
            tools.sort_by(|left, right| {
                right["openai_chat_tool"]["bytes"]
                    .as_u64()
                    .cmp(&left["openai_chat_tool"]["bytes"].as_u64())
                    .then_with(|| left["name"].as_str().cmp(&right["name"].as_str()))
            });
            let tool_array = serde_json::to_string(
                &names
                    .iter()
                    .map(|name| openai_chat_tool_value(&build(name, profile)))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let profile_prompt = super::super::profile_prompts::system_prompt(profile);
            let permission_block = super::super::profile_prompts::permission_mode_block(
                profile,
                PermissionMode::Default,
            )
            .unwrap_or_default();

            if profile == AgentRunProfile::Workroom {
                const DOCX_PROMPT: &str = "In memo.docx, insert a new paragraph reading exactly 'Approved.' immediately after the first paragraph.";
                let system = crate::agent::simple_loop::context_baseline_system_message(profile);
                let adapter = OpenAiCompatibleAdapter::new(crate::llm::providers::openai_config());
                let messages = [Message::system(system), Message::user(DOCX_PROMPT)];
                let treatment_names = [
                    "skill_read",
                    "inspect",
                    "artifact_outputs",
                    "open_docx",
                    "inspect_docx",
                    "apply_docx_edits",
                    "verify_docx_edits",
                    "save_docx",
                ];
                for (variant, capture_names) in [
                    ("control", names.as_slice()),
                    ("restricted_docx_treatment", treatment_names.as_slice()),
                ] {
                    let definitions = capture_names
                        .iter()
                        .map(|name| build(name, profile))
                        .collect::<Vec<_>>();
                    let body = adapter
                        .serialize_streamed_request_for_measurement(
                            "gpt-5.4",
                            &messages,
                            Some(&definitions),
                        )
                        .expect("fixed request should serialize");
                    let body_text = std::str::from_utf8(&body).expect("serde_json emits UTF-8");
                    serialized_request_captures.insert(
                        variant,
                        json!({
                            "route": "POST https://api.openai.com/v1/chat/completions",
                            "provider": "openai",
                            "model": "gpt-5.4",
                            "profile": "Workroom",
                            "permission_mode": "default",
                            "reasoning_setting_on_wire": null,
                            "starting_history_messages": 0,
                            "starting_tool_results": 0,
                            "initial_skill_messages": 0,
                            "task_fixture": "docx-atomic-01",
                            "task_prompt": counts(DOCX_PROMPT),
                            "tool_count": definitions.len(),
                            "tools": capture_names,
                            "serialized_initial_request": counts(body_text),
                        }),
                    );
                }
            }
            profiles.insert(
                label,
                json!({
                    "profile": format!("{profile:?}"),
                    "permission_mode": "default",
                    "tool_count": names.len(),
                    "profile_system_instructions": counts(&profile_prompt),
                    "permission_instructions": counts(permission_block),
                    "openai_chat_tools_array": counts(&tool_array),
                    "tools_ranked": tools,
                }),
            );
        }

        println!(
            "CONTEXT_BASELINE_JSON={}",
            serde_json::to_string(&json!({
                "schema_version": 1,
                "measurement_scope": "current default Work and Code profile definitions plus fixed-fixture OpenAI Chat Completions serialization",
                "provider_serialization": "OpenAI chat/completions adapter",
                "model_reference": "gpt-5.4",
                "profiles": profiles,
                "serialized_request_captures": serialized_request_captures,
                "notes": [
                    "Byte and character counts are exact for this checkout.",
                    "token_estimate_chars_div_4 is an estimator, not provider-reported usage.",
                    "Component counts are locally assembled values, not captured provider requests.",
                    "Serialized request captures use the production adapter boundary with fixed local fixture text; the body is counted but never printed or sent.",
                    "No credentials, private file contents, or serialized request body are recorded."
                ]
            }))
            .unwrap()
        );
    }

    /// RUN-STOP LOCK — the tools that run GlassPDF's long page walks and
    /// transactions take the run's cancel flag, so a Stop ends them at the
    /// next page. Building a tool needs an `AppHandle`, so this reads each
    /// builder's source: dropping its `.stopped_by(... cancel_flag ...)`
    /// fails here instead of letting a Stop wait out a 1,000-page census.
    /// The canonical PDF tools share one server per run, built by the run
    /// host, which must hand it the same flag. It also reads `inspect`'s
    /// PDF delegations in facades.rs, and the hooked adapters' opens, which
    /// must bind the hooks before the open's own page walk.
    #[test]
    fn pdf_walking_tools_take_the_run_cancel_flag() {
        let source = include_str!("tool_registry.rs");
        for (name, binding) in [
            ("inspect", ".stopped_by(ctx.cancel_flag.clone())"),
            ("pdf_export", ".stopped_by(Some(ctx.cancel_flag))"),
        ] {
            let spec = source
                .find(&format!("name: \"{name}\","))
                .unwrap_or_else(|| panic!("no ToolSpec named {name}"));
            let builder = &source[spec..];
            let builder = &builder[..builder.find("ToolSpec {").unwrap_or(builder.len())];
            assert!(
                builder.contains(binding),
                "{name}'s builder does not bind the run's cancel flag ({binding})"
            );
        }
        for name in glasspdf_agent::TOOL_NAMES {
            let spec = source
                .find(&format!("name: \"{name}\","))
                .unwrap_or_else(|| panic!("no ToolSpec named {name}"));
            let builder = &source[spec..];
            let builder = &builder[..builder.find("ToolSpec {").unwrap_or(builder.len())];
            assert!(
                builder.contains("ctx.pdf_server.clone()"),
                "{name} does not run on the run's shared PDF server"
            );
        }
        let host = include_str!("../commands/simple_loop.rs");
        let built = &host[host
            .find("glass_pdf_tools::server(")
            .expect("the run host builds the canonical PDF server")..];
        let built = &built[..built.find(';').unwrap_or(built.len())];
        assert!(
            built.contains("&cancel_flag"),
            "the run's PDF server is built without the run's Stop: {built}"
        );
        // inspect hands the flag on: every PDF-reading delegate it builds
        // and executes binds it, and its call into the native PDF reads
        // passes its own flag.
        let facades =
            crate::production_source::production_source(include_str!("facades.rs"), "facades.rs");
        let mut executed = 0;
        for constructor in ["DocumentReadTool::with_cwd("] {
            for (at, _) in facades.match_indices(constructor) {
                let rest = &facades[at..];
                let statement = &rest[..rest.find(';').unwrap_or(rest.len())];
                if let Some(execute) = statement.find(".execute(") {
                    executed += 1;
                    let chain = &statement[..execute];
                    assert!(
                        chain.contains(".stopped_by("),
                        "a {constructor} delegate in facades.rs executes without the run's \
                         Stop: {chain}"
                    );
                }
            }
        }
        assert_eq!(executed, 2, "facades.rs's PDF-reading delegates moved");
        // Opening bytes walks every page, so a hooked read opens with the
        // hooks: `open(..)` then `.with_hooks(..)` binds them after the walk.
        for (file, source) in [
            ("glass_pdf/paths.rs", include_str!("../glass_pdf/paths.rs")),
            ("agent/pdf_tools.rs", include_str!("pdf_tools.rs")),
            (
                "agent/glass_pdf_tools.rs",
                include_str!("glass_pdf_tools.rs"),
            ),
        ] {
            for (at, _) in source.match_indices("PdfDocument::open(") {
                let rest = &source[at..];
                let statement = &rest[..rest.find(';').unwrap_or(rest.len())];
                assert!(
                    !statement.contains(".with_hooks("),
                    "{file} binds hooks after open's page walk: {statement}"
                );
            }
        }
    }

    use super::*;

    const ALL_PROFILES: [AgentRunProfile; 5] = [
        AgentRunProfile::Workroom,
        AgentRunProfile::GroundedResearch,
        AgentRunProfile::Workbench,
        AgentRunProfile::Chat,
        AgentRunProfile::Code,
    ];

    #[test]
    fn canonical_docx_surface_migrates_saved_names_without_registering_aliases() {
        assert!(find_tool("docx_edit").is_none());
        for name in glassdocx_agent::TOOL_NAMES {
            assert!(find_tool(name).is_some(), "missing canonical tool {name}");
        }
        let config = AgentConfig {
            tools: vec!["docx_edit".into()],
            ..Default::default()
        };
        let migrated = tool_names_for_run(&config, AgentRunProfile::Workbench);
        for name in glassdocx_agent::TOOL_NAMES {
            assert!(migrated.iter().any(|entry| entry == name));
        }
        assert!(!migrated.iter().any(|entry| entry == "docx_edit"));
        let read_names: Vec<_> = manifest(AgentRunProfile::Workbench, PermissionMode::Plan)
            .iter()
            .map(|spec| spec.name)
            .collect();
        assert!(read_names.contains(&"open_docx"));
        assert!(read_names.contains(&"inspect_docx"));
        assert!(read_names.contains(&"verify_docx_edits"));
        assert!(!read_names.contains(&"apply_docx_edits"));
        assert!(!read_names.contains(&"save_docx"));
    }

    #[test]
    fn canonical_slides_surface_migrates_saved_names_without_registering_aliases() {
        assert!(find_tool("pptx_edit").is_none());
        for name in glassslides_agent::TOOL_NAMES {
            assert!(find_tool(name).is_some(), "missing canonical tool {name}");
        }
        let config = AgentConfig {
            tools: vec!["pptx_edit".into()],
            ..Default::default()
        };
        let migrated = tool_names_for_run(&config, AgentRunProfile::Workbench);
        for name in glassslides_agent::TOOL_NAMES {
            assert!(migrated.iter().any(|entry| entry == name), "lost {name}");
        }
        assert!(!migrated.iter().any(|entry| entry == "pptx_edit"));
        let read_names: Vec<_> = manifest(AgentRunProfile::Workbench, PermissionMode::Plan)
            .iter()
            .map(|spec| spec.name)
            .collect();
        assert!(read_names.contains(&"open_pptx"));
        assert!(read_names.contains(&"inspect_pptx"));
        assert!(read_names.contains(&"verify_pptx_edits"));
        assert!(!read_names.contains(&"apply_pptx_edits"));
        assert!(!read_names.contains(&"save_pptx"));
    }

    /// ALIAS LOCK — `pdf_edit` retired atomically: it is not registered, a
    /// saved config naming it migrates to the canonical five plus
    /// `pdf_export` (which took its authoring and export actions), and no
    /// run ever carries the old name beside the new ones.
    #[test]
    fn canonical_pdf_surface_migrates_saved_names_without_registering_aliases() {
        assert!(find_tool("pdf_edit").is_none());
        let successors: Vec<&str> = glasspdf_agent::TOOL_NAMES
            .into_iter()
            .chain([super::super::pdf_tools::PDF_EXPORT_TOOL])
            .collect();
        for name in &successors {
            assert!(find_tool(name).is_some(), "missing canonical tool {name}");
        }
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            let config = AgentConfig {
                tools: vec!["pdf_edit".into(), "open_pdf".into()],
                ..Default::default()
            };
            let migrated = tool_names_for_run(&config, profile);
            for name in &successors {
                assert_eq!(
                    migrated.iter().filter(|entry| entry == name).count(),
                    1,
                    "{profile:?}: {name} must appear exactly once in {migrated:?}"
                );
            }
            assert!(!migrated.iter().any(|entry| entry == "pdf_edit"));
        }
        for profile in ALL_PROFILES {
            for mode in [PermissionMode::Default, PermissionMode::Plan] {
                assert!(
                    !manifest(profile, mode)
                        .iter()
                        .any(|spec| spec.name == "pdf_edit"),
                    "{profile:?} {mode:?} still lists pdf_edit"
                );
            }
        }
        let read_names: Vec<_> = manifest(AgentRunProfile::Workbench, PermissionMode::Plan)
            .iter()
            .map(|spec| spec.name)
            .collect();
        for read in ["open_pdf", "inspect_pdf", "verify_pdf_edits"] {
            assert!(read_names.contains(&read), "Plan mode lost {read}");
        }
        for write in ["apply_pdf_edits", "save_pdf", "pdf_export"] {
            assert!(!read_names.contains(&write), "Plan mode lists {write}");
        }
    }

    /// Whether `text` names `name` as a whole identifier, so
    /// `apply_pdf_edits` does not count as naming `pdf_edit`.
    fn names_identifier(text: &str, name: &str) -> bool {
        let identifier = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        text.match_indices(name).any(|(at, _)| {
            !identifier(text[..at].chars().next_back())
                && !identifier(text[at + name.len()..].chars().next())
        })
    }

    /// RETIRED NAME LOCK — a model told about a tool that no longer exists
    /// calls it and gets "unknown tool". Every retired name migrates to
    /// registered successors, and no built-in skill, profile system prompt
    /// or tool definition names it.
    #[test]
    fn no_model_facing_text_names_a_retired_tool() {
        for (retired, successors) in RETIRED_TOOLS {
            assert!(find_tool(retired).is_none(), "{retired} is registered");
            assert_eq!(retired_tool_successors(retired), Some(successors()));
            for name in successors() {
                assert!(
                    find_tool(name).is_some(),
                    "{retired} migrates to unknown {name}"
                );
            }
        }
        let mut texts: Vec<(String, String)> = super::super::skill_tools::BUILTIN_SKILLS
            .iter()
            .map(|(name, body)| (format!("skill {name}"), (*body).to_string()))
            .collect();
        for profile in ALL_PROFILES {
            texts.push((
                format!("{profile:?} system prompt"),
                super::super::profile_prompts::system_prompt(profile),
            ));
        }
        // What a model is actually sent for each tool: its description and
        // its schema. The registry once kept a separate one-line summary
        // that nothing sent anywhere, and this lock read that instead.
        for definition in workbench_tool_definitions() {
            texts.push((
                format!("{}'s definition", definition.name),
                format!("{} {}", definition.description, definition.parameters),
            ));
        }
        for (label, text) in &texts {
            for (retired, _) in RETIRED_TOOLS {
                assert!(
                    !names_identifier(text, retired),
                    "{label} names the retired tool {retired}"
                );
            }
        }
        assert!(names_identifier("call pdf_edit now", "pdf_edit"));
        assert!(!names_identifier("apply_pdf_edits", "pdf_edit"));
    }

    #[test]
    fn registry_has_all_known_tools() {
        let names: Vec<&str> = all_tools().iter().map(|t| t.name).collect();
        // A floor count so future PRs don't silently shrink the surface.
        assert!(
            names.len() >= 14,
            "expected at least 14 tools, got {}",
            names.len()
        );
        // Sanity: a few critical tools are present.
        for required in [
            "shell",
            "python",
            "calculator",
            "inspect",
            "search",
            "text_edit",
            "spreadsheet_edit",
            "save_docx",
            "save_pptx",
            "save_pdf",
            "pdf_export",
            "gr_sources",
            "todo_write",
            "skill_read",
        ] {
            assert!(names.contains(&required), "missing tool: {required}");
        }
        // Retired 2026-08-13; a reappearance would be a merge accident.
        assert!(
            !names.contains(&"present_output"),
            "present_output is retired and must stay unregistered"
        );
    }

    #[test]
    fn spreadsheet_facades_have_one_predictable_owner() {
        let owner = std::any::type_name::<crate::agent::facades::InspectTool>();
        assert!(
            owner.ends_with("facades::InspectTool"),
            "the facades should live in the facades module, got {owner}"
        );
        assert!(
            !include_str!("mod.rs")
                .lines()
                .any(|line| line.trim() == "pub mod spreadsheet_tools;"),
            "the legacy spreadsheet_tools module must stay deleted"
        );
    }

    #[test]
    fn facade_names_are_scope_bound_and_workbench_visible() {
        // The names `inspect` and `spreadsheet_edit` are load-bearing, not
        // cosmetic: ToolGate::resource_scope_violation binds auto-trust to
        // the run's own resources by exactly these names, so renaming
        // either without rewriting the gate would let a prompt injection
        // point an auto-trusted reader at any model id it names. The gate
        // tests (tool_gate.rs) pin the demotion behavior; this pins the
        // name coupling and the trust posture.
        let inspect = find_tool("inspect").expect("inspect registered");
        assert!(matches!(inspect.category, ToolCategory::Read));
        assert!(
            inspect.writable_path_keys.is_empty(),
            "inspect writes nothing"
        );
        assert!(
            inspect.result_path_key.is_none(),
            "a render preview is not an artifact version"
        );
        assert!(
            crate::security::trust::RESOURCE_SCOPED_TRUSTED_TOOLS.contains(&"inspect"),
            "inspect must be auto-trusted in scope or self-verification prompts on every call"
        );

        let edit = find_tool("spreadsheet_edit").expect("spreadsheet_edit registered");
        assert!(matches!(edit.category, ToolCategory::Write));
        assert_eq!(
            edit.writable_path_keys,
            ["saveAs"],
            "explicit saveAs writes pre-snapshot"
        );
        assert_eq!(
            edit.result_path_key,
            Some("path"),
            "derived export destinations arrive via the result path"
        );

        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            let names = tool_names_for_profile(profile);
            assert!(names.contains(&"inspect"), "{profile:?} missing inspect");
            assert!(
                names.contains(&"spreadsheet_edit"),
                "{profile:?} missing spreadsheet_edit"
            );
        }
    }

    #[test]
    fn retired_spreadsheet_tools_are_unavailable() {
        // Stage A cutover: the ten pre-facade spreadsheet tools left the
        // model surface. Historical traces render their names via the
        // frontend's generic fallback; nothing in the registry may
        // resurrect them.
        for retired in [
            "spreadsheet_read",
            "workbook_inspect",
            "spreadsheet_model_open",
            "spreadsheet_model_query",
            "spreadsheet_model_inspect",
            "spreadsheet_model_render",
            "spreadsheet_model_check",
            "spreadsheet_model_apply",
            "spreadsheet_model_snapshot_restore",
            "spreadsheet_model_export",
        ] {
            assert!(
                find_tool(retired).is_none(),
                "{retired} must stay retired from the registry"
            );
        }
    }

    #[test]
    fn retired_python_calculator_tool_is_unavailable() {
        // Slice A0: IronCalc is the one calculation authority. The
        // Python-backed spreadsheet_model_calculate tool was retired, so it
        // must not be registered or reachable from any profile.
        assert!(
            find_tool("spreadsheet_model_calculate").is_none(),
            "spreadsheet_model_calculate must be retired"
        );
        for profile in ALL_PROFILES {
            assert!(
                !tool_names_for_profile(profile).contains(&"spreadsheet_model_calculate"),
                "spreadsheet_model_calculate must not appear in any profile"
            );
        }
    }

    #[test]
    fn writable_path_keys_cover_exactly_the_declared_writers() {
        // Behavior pin: the first four write the file named by their `path`
        // input in place; the Office document tools write the file named by
        // an explicit `outputPath`. Every other tool either reads, or
        // derives its output internally in a shape input keys cannot name
        // (the export tool's versioned-sibling/Downloads default when
        // 'path' is omitted, pdf split's outputDir fan-out). Growing this
        // set is a product decision.
        let writable: Vec<&str> = all_tools()
            .iter()
            .filter(|spec| !spec.writable_path_keys.is_empty())
            .map(|spec| spec.name)
            .collect();
        assert_eq!(
            writable,
            [
                "spreadsheet_edit",
                "text_edit",
                "save_docx",
                "save_pptx",
                "save_pdf",
                "pdf_export",
            ]
        );
    }

    #[test]
    fn result_path_keys_cover_exactly_the_derived_output_writers() {
        // Behavior pin: every tool here may choose a destination when its
        // explicit path is omitted, so the result JSON's `path` field is
        // authoritative. Growing this set is a product decision.
        let derived: Vec<(&str, Option<&str>)> = all_tools()
            .iter()
            .filter(|spec| spec.result_path_key.is_some())
            .map(|spec| (spec.name, spec.result_path_key))
            .collect();
        assert_eq!(
            derived,
            [
                ("spreadsheet_edit", Some("path")),
                ("save_docx", Some("path")),
                ("save_pptx", Some("path")),
                ("save_pdf", Some("path")),
            ]
        );
        // Each derived-output tool also pre-snapshots its explicit output.
        for (name, _) in derived {
            let spec = find_tool(name).expect("registered");
            let expected_path_keys: &[&str] = match name {
                "spreadsheet_edit" => &["saveAs"],
                "save_docx" => &["destination"],
                "save_pptx" => &["destination"],
                "save_pdf" => &["destination"],
                _ => panic!("Missing explicit output-path contract for {name}"),
            };
            assert_eq!(
                spec.writable_path_keys, expected_path_keys,
                "{name} must snapshot every explicit output path"
            );
        }
    }

    #[test]
    fn tool_names_are_unique() {
        let mut names: Vec<&str> = all_tools().iter().map(|t| t.name).collect();
        names.sort();
        let count = names.len();
        names.dedup();
        assert_eq!(names.len(), count, "duplicate tool names");
    }

    #[test]
    fn output_selection_is_required_for_work_but_not_plan_code_or_children() {
        let mut config = AgentConfig {
            tools: vec!["inspect".into()],
            ..AgentConfig::default()
        };
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            assert!(tool_names_for_run(&config, profile)
                .iter()
                .any(|name| name == "artifact_outputs"));
            assert!(!manifest(profile, PermissionMode::Plan)
                .iter()
                .any(|tool| tool.name == "artifact_outputs"));
        }
        assert!(!tool_names_for_run(&config, AgentRunProfile::Code)
            .iter()
            .any(|name| name == "artifact_outputs"));
        config.subagent_depth = Some(1);
        assert!(!tool_names_for_run(&config, AgentRunProfile::Workroom)
            .iter()
            .any(|name| name == "artifact_outputs"));
    }

    #[test]
    fn manifest_policy_fields_match_the_documented_tool_contract() {
        // Guards the field values themselves: an inverted predicate here
        // silently flips which tools reach subagent manifests.
        let outputs = all_tools()
            .iter()
            .find(|spec| spec.name == "artifact_outputs")
            .unwrap();
        assert!(!outputs.plan_visible);
        assert!(outputs.top_level_only);
        for spec in all_tools() {
            if spec.name == "artifact_outputs" {
                continue;
            }
            assert!(
                spec.plan_visible,
                "{} unexpectedly hidden from the plan-mode manifest",
                spec.name
            );
            assert!(
                !spec.top_level_only,
                "{} unexpectedly withheld from subagents",
                spec.name
            );
        }
    }

    #[test]
    fn policy_tables_reference_real_allowed_tools() {
        for profile in ALL_PROFILES {
            let policy = policy_for(profile);
            for required in policy.required {
                let spec = find_tool(required)
                    .unwrap_or_else(|| panic!("{profile:?} requires unknown tool {required}"));
                assert!(
                    policy.allowed.contains(&spec.capability),
                    "{profile:?} requires {required} but disallows its capability"
                );
                assert!(
                    policy
                        .allowed_tools
                        .is_none_or(|names| names.contains(required)),
                    "{profile:?} requires {required} but excludes it from its exact allowlist"
                );
            }
        }
    }

    #[test]
    fn workroom_gets_the_full_surface() {
        let workroom = tool_names_for_profile(AgentRunProfile::Workroom);
        assert!(workroom.len() >= 14, "Workroom should expose most tools");
        assert!(workroom.contains(&"calculator"));
        assert!(workroom.contains(&"inspect"));
        assert!(workroom.contains(&"search"));
        assert!(workroom.contains(&"text_edit"));
        assert!(workroom.contains(&"spreadsheet_edit"));
        assert!(workroom.contains(&"save_docx"));
        assert!(workroom.contains(&"save_pptx"));
        for name in glasspdf_agent::TOOL_NAMES {
            assert!(workroom.contains(&name), "Workroom missing {name}");
        }
        assert!(workroom.contains(&"pdf_export"));
        assert!(workroom.contains(&"gr_sources"));
    }

    #[test]
    fn workbench_manifest_is_artifact_scoped_not_full_workroom() {
        let workbench = tool_names_for_profile(AgentRunProfile::Workbench);
        assert!(workbench.contains(&"inspect"));
        assert!(workbench.contains(&"spreadsheet_edit"));
        assert!(workbench.contains(&"save_docx"));
        for name in glassslides_agent::TOOL_NAMES {
            assert!(workbench.contains(&name), "Workbench lacks {name}");
        }
        for name in glasspdf_agent::TOOL_NAMES {
            assert!(workbench.contains(&name), "Workbench missing {name}");
        }
        assert!(workbench.contains(&"pdf_export"));
        assert!(!workbench.contains(&"shell"));
        assert!(!workbench.contains(&"python"));
        assert!(workbench.contains(&"search"));
        assert!(!workbench.contains(&"gr_sources"));
        assert!(workbench.contains(&"connector_call"));
        assert!(
            workbench.len() < tool_names_for_profile(AgentRunProfile::Workroom).len(),
            "Workbench should not pay for Workroom's full tool surface"
        );
    }

    #[test]
    fn chat_manifest_is_exactly_the_basic_read_only_surface() {
        // result_slice joined 2026-08-20 with the bounded-results split:
        // any profile whose reads can oversize needs the retrieval half.
        assert_eq!(
            tool_names_for_profile(AgentRunProfile::Chat),
            [
                "result_slice",
                "calculator",
                "inspect",
                "search",
                "connector_call"
            ]
        );

        let config = AgentConfig {
            tools: vec![
                "search".to_string(),
                "inspect".to_string(),
                "calculator".to_string(),
                "text_edit".to_string(),
                "shell".to_string(),
                "connector_call".to_string(),
            ],
            ..AgentConfig::default()
        };
        let resolved = tool_names_for_run(&config, AgentRunProfile::Chat);

        assert!(resolved.contains(&"search".to_string()));
        assert!(resolved.contains(&"inspect".to_string()));
        assert!(resolved.contains(&"calculator".to_string()));
        assert!(!resolved.contains(&"text_edit".to_string()));
        assert!(!resolved.contains(&"shell".to_string()));
        assert!(resolved.contains(&"connector_call".to_string()));
    }

    #[test]
    fn code_manifest_is_exactly_the_five_tool_coding_surface() {
        // The ceiling, not the capability list, is what holds Code to five
        // tools: Core still contains calculator, skill_read and todo_write,
        // and Dev still contains python. Pinning the exact ordered list
        // makes any future widening a deliberate edit to this assertion.
        assert_eq!(
            tool_names_for_profile(AgentRunProfile::Code),
            ["result_slice", "shell", "inspect", "search", "text_edit"]
        );
        for excluded in [
            "todo_write",
            "python",
            "calculator",
            "skill_read",
            "connector_call",
            "spreadsheet_edit",
            "save_docx",
            "open_pptx",
            "inspect_pptx",
            "apply_pptx_edits",
            "verify_pptx_edits",
            "save_pptx",
            "open_pdf",
            "inspect_pdf",
            "apply_pdf_edits",
            "verify_pdf_edits",
            "save_pdf",
            "pdf_export",
            "gr_sources",
        ] {
            assert!(
                !tool_names_for_profile(AgentRunProfile::Code).contains(&excluded),
                "Code must not expose {excluded}"
            );
        }

        // A saved config naming tools above the ceiling cannot lift it.
        let config = AgentConfig {
            tools: vec![
                "shell".to_string(),
                "text_edit".to_string(),
                "python".to_string(),
                "docx_edit".to_string(),
                "pptx_edit".to_string(),
                "pdf_edit".to_string(),
                "connector_call".to_string(),
            ],
            project_id: Some("project-1".to_string()),
            ..AgentConfig::default()
        };
        let resolved = tool_names_for_run(&config, AgentRunProfile::Code);
        assert!(resolved.contains(&"shell".to_string()));
        assert!(resolved.contains(&"text_edit".to_string()));
        // Code is the one profile with no required tool, so nothing is
        // appended to a run that named a narrower set.
        assert!(!resolved.contains(&"todo_write".to_string()));
        assert!(!resolved.contains(&"python".to_string()));
        assert!(!resolved.contains(&"docx_edit".to_string()));
        assert!(
            !resolved.iter().any(|name| name.contains("pdf")),
            "{resolved:?}"
        );
        for name in glassslides_agent::TOOL_NAMES {
            assert!(!resolved.contains(&name.to_string()), "Code gained {name}");
        }
        assert!(!resolved.contains(&"connector_call".to_string()));
    }

    #[test]
    fn code_plan_mode_manifest_is_read_only() {
        let names: Vec<&str> = manifest(AgentRunProfile::Code, PermissionMode::Plan)
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        // Plan mode over Code keeps the reading half and drops the writer.
        assert_eq!(names, ["result_slice", "inspect", "search"]);
        assert!(
            !names.contains(&"text_edit"),
            "Plan mode must not ship the file writer"
        );
    }

    #[test]
    fn grounded_research_excludes_dev_and_office_tools() {
        let specs = manifest(AgentRunProfile::GroundedResearch, PermissionMode::Default);
        for spec in &specs {
            assert!(
                !matches!(
                    spec.capability,
                    Capability::Dev | Capability::Office | Capability::Research
                ),
                "Grounded Research should not see {}",
                spec.name
            );
        }
        let names: Vec<&str> = specs.iter().map(|spec| spec.name).collect();
        assert!(!names.contains(&"shell"));
        // Grounded Research has no workbook writer at all: the spreadsheet
        // model tools are Office capability, and the retired Research-tagged
        // spreadsheet_write is gone. GR is a citation surface.
        assert!(!names.contains(&"spreadsheet_edit"));
        assert!(!names.contains(&"save_docx"));
        assert!(!names.contains(&"apply_pptx_edits"));
        assert!(!names.contains(&"save_pptx"));
        assert!(!names.contains(&"spreadsheet_write"));
        assert!(names.contains(&"inspect"));
        assert!(names.contains(&"search"));
        assert!(names.contains(&"gr_sources"));
    }

    #[test]
    fn plan_mode_manifests_are_read_only() {
        for profile in ALL_PROFILES {
            for spec in manifest(profile, PermissionMode::Plan) {
                assert_eq!(
                    spec.category,
                    ToolCategory::Read,
                    "{profile:?} plan manifest leaked {}",
                    spec.name
                );
            }
        }
    }

    #[test]
    fn grounded_research_plan_mode_keeps_corpus_reads_drops_source_writes() {
        let names: Vec<&str> = manifest(AgentRunProfile::GroundedResearch, PermissionMode::Plan)
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        // Corpus retrieval rides `search` (Read); the source writer is
        // Write-category and drops out of Plan mode.
        assert!(names.contains(&"search"));
        assert!(!names.contains(&"gr_sources"));
    }

    #[test]
    fn connector_call_is_available_everywhere_with_read_only_narrow_profiles() {
        // Decided 2026-07-31: connectors reach every profile once
        // configured — full access in Workroom, a read-only operation
        // subset in Workbench/Grounded Research/Chat and in Plan mode
        // (enforced inside the tool via server readOnlyHint AND the local
        // write-verb check; hints demote, never promote). Trust stays
        // AlwaysAsk per call, so the human backstops annotation lies.
        for profile in ALL_PROFILES {
            if profile == AgentRunProfile::Code {
                // Code is the one exception, decided with the profile: a
                // coding run edits the repository in front of it and has no
                // business reaching email, calendars, or issue trackers.
                assert!(
                    !tool_names_for_profile(profile).contains(&"connector_call"),
                    "Code must not reach connectors"
                );
                continue;
            }
            assert!(
                tool_names_for_profile(profile).contains(&"connector_call"),
                "{profile:?} should list connector_call"
            );
        }
        // Read category so Plan mode lists the read-only subset; the
        // runtime per-input category reports Write for full-mode calls.
        let spec = find_tool("connector_call").expect("connector_call registered");
        assert_eq!(spec.category, ToolCategory::Read);
        assert!(tool_visible_for_mode(spec, PermissionMode::Plan));
    }

    #[test]
    fn calculator_schema_is_visible_in_every_applicable_profile() {
        let spec = find_tool("calculator").expect("calculator should be registered");
        assert_eq!(spec.category, ToolCategory::Read);
        assert!(tool_visible_for_mode(spec, PermissionMode::Plan));

        for profile in ALL_PROFILES {
            let names = tool_names_for_run(&AgentConfig::default(), profile);
            if profile == AgentRunProfile::Code {
                // Code's exact ceiling excludes calculator on purpose: a
                // coding run computes in the code it is writing, and every
                // tool in the schema costs tokens on every turn.
                assert!(
                    !names.contains(&"calculator".to_string()),
                    "Code's ceiling must keep calculator out"
                );
                continue;
            }
            assert!(
                names.contains(&"calculator".to_string()),
                "{profile:?} should expose calculator"
            );
        }

        let calculator = super::super::calculator_tool::CalculatorTool::new();
        let schema = calculator.parameters_schema();
        for property in ["mode", "calculations", "arguments"] {
            assert!(
                schema["properties"][property].is_object(),
                "calculator schema should expose '{property}'"
            );
        }
        assert_eq!(schema["required"], serde_json::json!(["mode"]));
        assert_eq!(
            schema["properties"]["mode"]["enum"],
            serde_json::json!(["expression", "finance"])
        );
        // Present value, future value, discounting and compounding were
        // removed in 2026-08: each was one exact expression, so the
        // operation form cost schema tokens in every profile and checked
        // nothing the expression does not. The mode-conditional oneOf
        // variants were removed 2026-08-18: OpenAI rejects any tool schema
        // with oneOf at the top level, so the finance argument shapes live
        // under 'arguments' and the conditional rules are runtime-enforced.
        assert!(
            schema.get("oneOf").is_none(),
            "top-level oneOf breaks OpenAI"
        );
        assert_eq!(
            schema["properties"]["operation"]["enum"],
            serde_json::json!(["npv", "irr"])
        );
        assert!(schema["properties"]["arguments"]["properties"]["cashFlows"].is_object());
        assert!(!schema.to_string().contains("presentValue"));
    }

    #[test]
    fn skill_read_is_core_and_visible_to_artifact_profiles() {
        let spec = find_tool("skill_read").expect("skill_read registered");
        assert_eq!(spec.capability, Capability::Core);
        assert_eq!(spec.category, ToolCategory::Read);
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
        ] {
            let policy = policy_for(profile);
            assert!(
                policy.allowed.contains(&spec.capability),
                "{profile:?} policy must allow skill_read's capability"
            );
            assert!(
                tool_names_for_profile(profile).contains(&"skill_read"),
                "{profile:?} manifest missing skill_read"
            );
        }
        assert!(!tool_names_for_profile(AgentRunProfile::Chat).contains(&"skill_read"));
        // Code allows Core but its ceiling excludes skill_read: the format
        // skills are Office guidance a coding run never needs.
        assert!(policy_for(AgentRunProfile::Code)
            .allowed
            .contains(&spec.capability));
        assert!(!tool_names_for_profile(AgentRunProfile::Code).contains(&"skill_read"));
    }

    #[test]
    fn run_tool_resolution_adds_profile_required_tools_and_drops_unknown_names() {
        let config = AgentConfig {
            tools: vec![
                "browser_open".to_string(),
                "search".to_string(),
                "inspect".to_string(),
                "gr_sources".to_string(),
            ],
            project_id: Some("project-1".to_string()),
            ..AgentConfig::default()
        };

        let names = tool_names_for_run(&config, AgentRunProfile::GroundedResearch);

        assert!(names.contains(&"search".to_string()));
        assert!(names.contains(&"inspect".to_string()));
        assert!(names.contains(&"todo_write".to_string()));
        assert!(names.contains(&"gr_sources".to_string()));
        assert!(!names.contains(&"browser_open".to_string()));
    }

    #[test]
    fn workroom_run_resolution_includes_gr_book_tools_when_project_present() {
        let config = AgentConfig {
            tools: vec![
                "gr_sources".to_string(),
                "search".to_string(),
                "inspect".to_string(),
            ],
            project_id: Some("project-1".to_string()),
            ..AgentConfig::default()
        };

        let names = tool_names_for_run(&config, AgentRunProfile::Workroom);

        assert!(names.contains(&"search".to_string()));
        assert!(names.contains(&"inspect".to_string()));
        assert!(names.contains(&"gr_sources".to_string()));
    }

    #[test]
    fn run_resolution_drops_gr_book_tools_without_a_project() {
        let config = AgentConfig {
            tools: vec!["gr_sources".to_string(), "search".to_string()],
            project_id: None,
            ..AgentConfig::default()
        };

        for profile in ALL_PROFILES {
            let names = tool_names_for_run(&config, profile);
            assert!(
                !names.contains(&"gr_sources".to_string()),
                "{profile:?} kept gr_sources without a project"
            );
            assert!(names.contains(&"search".to_string()));
        }
    }
}
