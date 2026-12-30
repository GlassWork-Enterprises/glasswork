// GlassWork agent module: minimalist core.
//
// Optional orchestration features live behind the extension boundary. The
// default GlassWork agent is `SimpleLoop`: one model, one trajectory, tools
// called inline.
//
// Keep durable agent architecture notes in the root AGENTS.md.

mod admission_audit;
pub mod approval;
pub(crate) mod approval_waits;
mod approved_input;
#[cfg(test)]
mod artifact_verify_formula_tests;
pub mod artifact_verify_tool;
pub mod bash_allowlist;
pub mod calculator_tool;
mod capped_output;
#[cfg(test)]
mod code_eval_performance;
#[cfg(test)]
mod code_eval_tests;
#[cfg(test)]
mod code_mode_runner;
pub mod compactor;
mod completion_review;
pub mod config;
pub mod connector_tool;
pub mod context_window;
pub(crate) mod document_drafts;
pub mod document_tools;
#[cfg(test)]
mod docx_context_eval_tests;
// Run-lifecycle control: registered in the tool registry, but withheld from
// plan-mode and subagent manifests (see ToolSpec policy fields).
mod artifact_outputs;
#[cfg(test)]
pub mod docx_tools;
pub mod event_sink;
pub mod evidence;
pub mod facades;
mod file_search;
#[cfg(test)]
mod file_search_document_tests;
mod financial_citation;
pub mod glass_docx_tools;
pub mod glass_pdf_tools;
pub mod glass_slides_tools;
pub mod gr_book_tools;
pub mod grounding;
pub mod history_repair;
pub mod hooks;
pub mod model_registry;
mod numeric_cell_claim;
#[cfg(test)]
mod office_format_tests;
pub(crate) mod office_support;
pub mod outbound_send;
pub mod path_util;
pub mod pdf_tools;
#[cfg(test)]
mod pdf_transcript_cassette;
pub mod pinned_constraints;
#[cfg(test)]
pub mod pptx_tools;
pub mod profile_prompts;
pub mod python_tool;
pub mod render;
pub mod repo_context;
mod repo_instruction_scope;
pub mod resources;
pub mod result_projection;
pub mod run_control;
pub mod run_queue;
mod run_tool_state;
pub mod salvage;
pub mod service_usage;
pub mod shell_tools;
pub mod simple_loop;
pub(crate) mod simple_loop_context;
pub mod skill_tools;
pub mod spreadsheet_model_tools;
pub mod stop_policy;
pub mod struggle;
pub mod tauri_approval;
#[cfg(test)]
pub(crate) mod test_trust;
pub mod text_read;
pub mod todo_tool;
pub mod tool_activity;
pub mod tool_gate;
pub mod tool_registry;
pub mod tools;
pub mod transcript;
#[cfg(test)]
mod transcript_replay_tests;
pub mod types;
pub mod web_access;
pub mod web_research;
pub mod workbook_tools;

pub use config::{AgentConfig, AgentRunProfile};
pub use simple_loop::{RunOutcome, SimpleLoop};
pub use tools::{classify_shell_command, Tool, ToolResult};
pub use types::*;
