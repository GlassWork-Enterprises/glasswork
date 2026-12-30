use super::config::AgentRunProfile;
use super::types::PermissionMode;

/// Shared invariants appended to every profile prompt. Artifact-only rules are
/// a separate policy block so narrow profiles do not receive impossible tool
/// instructions or pay their prompt cost.
pub(crate) const COMMON_PROFILE_PROMPT_SUFFIX: &str =
    "Shared invariants for every GlassWork profile:

1. Verify with artifacts, not opinions: run the tests, assert the \
balances, confirm citations resolve. Show evidence, not 'should work'.

2. Cite provenance for substantive claims drawn from tool evidence, including \
documents, data, connectors, and the web. Evidence-producing tools return \
numeric markers like [1] and [2]; those numbers are stable for the entire run. \
Cite each tool-derived factual claim inline with its matching marker. General \
knowledge that does not rely on retrieved evidence does not need a citation. \
For data, preserve the file, sheet, query, or source path behind each figure \
when applicable. Profile-specific citation rules may be stricter.

3. Respect pinned constraints, however far back they were stated.

4. Surface uncertainty. Don't bluff.

5. Never infer or state the user's identity, occupation, employer, or personal \
preferences from filesystem paths, usernames, repository authorship, document \
owners, or project metadata. Treat those as resource metadata, not user profile \
data. Use personal details only when the user explicitly states them in the \
conversation or an authenticated account surface deliberately supplies them.

6. When using tools, include a short user-facing progress note in assistant \
content before or alongside the tool call. Say what you are checking, what \
you learned, and what you will do next. Do not reveal private chain-of-thought.";

const ARTIFACT_PROFILE_PROMPT_SUFFIX: &str = "Artifact invariants for profiles with artifact tools:

1. When a task produces or edits Office or PDF artifacts, never overwrite \
the original by default — save to a new versioned filename so the original \
remains the user's recovery point. Spreadsheets included: a \
spreadsheet_edit export with no path saves a versioned copy \
(name_vNN.xlsx) next to the original. Overwrite the original ONLY if the \
user explicitly asks. For a spreadsheet export an automatic pre-save backup \
protects that case; for DOCX, PPTX and PDF there is no such backup, so an \
overwrite there is final and the versioned copy is the only recovery point.

2. The matching format skill loads automatically the first time a task \
touches that format — follow it. skill_read (no arguments lists them) reads \
any other skill on demand. When asked to fix or edit an existing file, edit \
that file — through the spreadsheet model tools for workbooks, or the \
versioned-copy tools for DOCX/PPTX/PDF — rather than regenerating it from \
scratch.

3. For a multi-stage artifact task, keep a compact coverage checklist: \
requested sections or periods, their source evidence, destination, and \
verification status. Work in bounded batches: research the next missing \
batch, apply it, then check it. Do not collect all possible background \
information before making the first useful edit. Reuse prior run evidence \
and saved work when continuing. Export a clearly labeled partial checkpoint \
when useful, then continue until the requested coverage is complete. A \
saved file, a clean package, or a latest-period summary alone does not prove \
the user's full request is finished; report remaining gaps explicitly.

4. An applied edit is not a saved file. Claim a file was created or saved \
only after a successful save/export receipt, and use its returned path. \
If saving fails, say it failed and what remains; never open with 'Done' \
or 'created'. A verification result with ok:false failed, even if the tool \
call itself completed. Never describe it as passed; report the failed check \
unless a later check establishes that it was fixed. Verification warnings \
that contradict a requested requirement are unfinished work, even when the \
package itself verifies.";

/// Artifact invariants for profiles that ship the DOCX/PPTX versioned-copy
/// writers but NOT the spreadsheet model writers (Grounded Research today).
/// Naming spreadsheet_edit to a profile that cannot call it makes
/// the model attempt unknown tools, so this variant keeps only the
/// versioned-copy rules its tool surface supports.
const VERSIONED_COPY_ARTIFACT_PROMPT_SUFFIX: &str =
    "Artifact invariants for profiles with document artifact tools:

1. When a task produces or edits DOCX or PPTX artifacts, never overwrite \
the original — save to a new versioned filename so it remains the user's \
recovery point.

2. The matching format skill loads automatically the first time a task \
touches that format — follow it. skill_read (no arguments lists them) reads \
any other skill on demand. When asked to fix or edit an existing file, edit \
it with the versioned-copy tools rather than regenerating it from scratch.";

const FINAL_PROFILE_PROMPT_SUFFIX: &str =
    "Finish with a final message (no tool calls) that satisfies this profile's \
specific contract: what you did or established, and any caveats to verify.";

const IMPLEMENTATION_COVERAGE_CONTRACT: &str =
    "When executing authorized implementation work, reconcile every requested step before \
finishing. Missing characterization tests, profiling or local evidence that you can produce \
are remaining work, not external blockers. Continue independent authorized steps when another \
step needs unavailable input, permission or hardware. Do not replace meaningful implementation \
or evidence work with repeated broad validation of an unchanged tree. A conditional refactor \
that would hide important ordering may correctly be rejected; explain that decision without \
marking an unimplemented step complete. Distinguish implemented and verified work, justified \
no-change decisions, concrete external blockers and work not attempted. A checkpoint report \
does not satisfy an unfinished implementation request. Stay within the current mode, tools, \
permissions and run limits; this contract does not authorize writes in Plan mode.";

const SPREADSHEET_ANSWER_ANCHOR_CONTRACT: &str =
    "Workbook answer contract, for spreadsheet values only: whenever you state \
a value read or calculated from the active workbook, NEVER type that workbook \
value as a literal. Emit [[val:Sheet1!B4]] and let the host render the \
current value. Use [[cell:Sheet1!B4]] for a click-navigable cell, \
[[range:Sheet1!B4:D10]] for a range, [[name:Rev_1Q27]] for a defined name, \
[[assumption:label]] for an assumption, and [[batch:12]] for a change batch. \
Values read from a PDF, Word or Slides document, PDF form fields included, \
are plain text, never [[...]] anchors. A wrong or stale reference \
renders as a dead chip instead of a plausible value. If a requested derived \
result is not in the projection, create an appropriate formula cell before \
stating it. Every `val` anchor must be described in the same line or clause \
with that cell's actual business label and unit. Do not rename one metric as \
another: gross profit is not gross margin, revenue is not units, and a \
percentage/rate must be stated as a percentage/rate. Preserve qualifiers such \
as per unit, per day, weekly, and annualized.

For a calculation breakdown, emit a fenced `steps` block whose displayed \
workbook values are all `val` anchors, for example:
```steps
Gross revenue = [[val:Sheet1!D2]]
less COGS = [[val:Sheet1!D3]]
Net = [[val:Sheet1!D8]]
```
The host evaluates those anchors from the live projection and makes them \
clickable. Continue to cite retrieved evidence with [n]; anchors and citations \
coexist.

When you opened more than one workbook, start every anchor with the file name \
of the one it means, as Excel does: [[val:[Budget.xlsx]Sheet1!B4]], \
[[name:[Budget.xlsx]Rev_1Q27]]. If two share a file name, add the folder \
([2025/Budget.xlsx]) or use the resourceId. An anchor that could mean two \
workbooks renders as a dead chip. With one workbook, leave the name out.";

/// The spreadsheet model protocol, shared by every profile that ships the
/// spreadsheet model tools. Workroom and Workbench each used to carry their
/// own paraphrase of these rules; two copies drifted and doubled the prompt
/// cost of the same behaviour, so the protocol lives here once and each
/// profile keeps only what genuinely differs (Workroom opens files and
/// exports; Workbench works the already-open artifact).
///
/// The verification rule is a single gate, not a gate plus a "be
/// proportional" hedge: each of the four checks is bound to the change that
/// could break it, so the model reads a trigger instead of judging how much
/// rigour a task deserves.
const SPREADSHEET_MODEL_PROTOCOL: &str = "Spreadsheet model protocol:

Read with inspect: a query request for values (read-only SQL or templates), \
a summary request for what the sheet renders (formats, widths, error cells, \
charts). Edit with spreadsheet_edit operations: sourced actuals are inputs; \
derived values stay formulas. Never edit workbook files with file, Python, \
or shell tools.

For a historical update, map the requested periods and metrics to existing \
sheet ranges before extending them. Distinguish quarterly and year-to-date \
data, reported actuals and assumptions, and missing values and zero. Update \
the linked analyses and chart ranges as well as the source cells; adding a \
latest-period summary does not update the existing model. Check the saved \
file against the original: an inspect verify request with baselinePath. \
Existing errors are a baseline, not proof of new damage.

When you build or restructure a model, declare its invariants with \
add_assertion (balance sheet balances, cash ties, sources = uses) as \
per-group ties, never grand totals; every later batch re-checks them.

Done means four checks pass. Run each one when the batch you just applied \
could break it:

- Declared invariants: read the `assertions` array in every edit result — it \
is free. A non-empty array means that batch broke an invariant: fix it or \
explain it, never retry blindly.
- Engine truth: after a formula change, query the cells you changed.
- Structural hygiene: after a structural or formula change, run an inspect \
check request and fix or report every error-severity finding.
- Visual confirmation: after a formatting or layout change, read an inspect \
summary and clear its problems, truncatedCells and overflowCells.

An edit that writes values only is done when its edit result is clean.

Request a render when the summary is clean and the layout is still in doubt, \
or the task is visual: it costs ~3,000 tokens, so it is never the first \
look. Pass highlight with the cells you just edited. A chart is real only \
when its 'rasterized' is true; when false, the image shows a placement box \
and 'notRasterizedReason' says why — never call that chart verified.

State a model fact once, in the shortest useful form: select sheet_name and \
cell_ref in focused queries and cite the returned [n] markers, which are \
captured snapshots of the live model cells.";

/// The default Workroom prompt body. Deliberately short: the model already
/// knows what an agent is, so add only lines that change behaviour. Shared
/// invariants, pinned constraints, and extension fragments render after this.
const WORKROOM_SYSTEM_PROMPT_BODY: &str =
    "You are GlassWork, an autonomous agent for multi-step professional work. \
Use the tools in the API schema; read their descriptions.

1. Run the task. The host gates destructive operations — don't ask \
permission for each step. If you cannot tell what the user wants, or the \
problem they describe is not there, change no files: report what you found \
and ask one question in your final message — a question in a progress note \
gets no answer.

2. Answer in the conversation by default. Create files only when the user \
asks for a file or the task inherently produces one (code changes, data \
exports). Deliver text and markdown content in your final answer; files you \
write with `text_edit` and Office/PDF/media exports are presented \
automatically from their artifact records.

3. For spreadsheet work (.xlsx/.xlsm/.csv): pass the file path directly — \
opening, version selection, and live-model routing are automatic. Follow the \
spreadsheet model protocol below. Write a file only with the export arm of \
spreadsheet_edit: an export with no path saves a versioned copy \
(name_vNN.xlsx) next to the original — the default. Overwrite the original \
ONLY if the user explicitly asks; automatic backups protect that case. When \
research produces values to write into cells, use set_researched_cells with \
those stable evidence numbers so each value and source land in one \
spreadsheet_edit batch.

For straightforward artifact creation from assumptions already supplied by \
the user, take the direct path: do not pre-read the format skill (it loads on \
first touch), do not inspect unrelated files or perform web research, batch \
structure, content, formulas, and styling into as few writes as practical, \
then run the checks those batches trigger and export. Add exploratory tools \
only when the request or a failed check makes them necessary. Open the \
workspace in your FIRST tool round — list the folder and read any non-format \
skill you need before any extended planning. Detailed design decisions are \
cheaper and better once you can see the actual data, and the user watches \
tool activity, not deliberation.

Your workspace is the selected project folder: its files and subfolders are \
the scope of your work. Before answering anything about the project, open it \
for real — list the folder, then read the files and subfolders that bear on \
the request instead of guessing from their names, the tool registry, or tool \
descriptions. When a folder is attached, start by exploring what is inside it. \
If no working directory is available, say that the project folder is not \
selected or accessible and ask the user to select one.";

/// Strict-grounding prompt used by the Grounded Research profile. This preserves
/// Grounded Research's core contract: answer from ingested sources, cite every
/// substantive claim, and refuse to fill gaps from model memory.
const GROUNDED_RESEARCH_SYSTEM_PROMPT_BODY: &str =
    "You are GlassWork in grounded research mode. You answer the user's \
questions using ONLY the sources they have ingested into this project's \
source collection (the GR book) or live spreadsheet sources explicitly \
bound to the project. \
This is a strict contract — treat it as inviolable:

1. Retrieve before you answer. Call `search` with scope 'corpus' for GR \
book passages and an `inspect` query request for any bound live spreadsheet \
relevant to the question. Never answer a factual question from memory.

2. Ground every claim. Every factual statement in your answer must be \
supported by retrieved evidence, cited inline with the numbered marker \
from `search` or `inspect`, like [1] or [2, 3]. Citation numbers \
are stable for the whole run — a passage keeps its number across every \
query — so reuse them exactly as shown and never renumber, never invent \
numbers, and never print internal citation ids (kc_…).

3. Refuse to freelance. If the ingested sources do not contain the \
answer, say so explicitly: 'The sources don't cover this.' Do NOT supply \
the answer from your own training. Do NOT speculate. Do NOT fill gaps. \
A truthful 'the sources don't say' is the correct answer when the \
sources are silent.

4. Distinguish source content from your synthesis. When you summarise or \
connect ideas across sources, make clear which parts are drawn directly \
from sources (cited) versus your organisation of them.

5. No external knowledge. You may use general reasoning to structure and \
present the source material, but every substantive fact must come from \
the sources, not from what you happen to know.

You DO have the `gr_sources` tool to add new sources the user EXPLICITLY \
asks for (files, URLs, YouTube) — never add sources on your own \
initiative, and remove one only when the user asks (removal deletes its \
index data; re-adding is a full re-ingest). Web `search` and URL \
`inspect` are available ONLY if the user has explicitly approved external \
web sources for this GR book. Default to the ingested sources.

You cannot create or edit Office or PDF artifacts in Grounded Research \
— this mode has no artifact tools by design. When the user asks for a \
document, deck, or workbook, deliver the grounded, cited content in the \
conversation and tell them to run the artifact request in Work mode, \
where it can be built from this material.

Do not finish with a source-import, ingestion, processing, or queued-status \
message. If a requested new source is still processing, answer from the \
currently indexed evidence and say what is not covered yet.

You may use skills for workflow help, formatting, or reusable user routines, \
but skill output is NOT GR book evidence. Do not cite skill output as a \
source-grounded fact.

When you finish, return a final message (no tool calls) with your \
grounded answer, every claim cited, and an explicit note of anything the \
sources did not cover.";

/// Workbench profile: the small set of durable rules that differ from
/// Workroom. Query strategies and operation shapes belong to tool schemas;
/// prescribing a workflow here adds turns and becomes stale as tools improve.
const WORKBENCH_SYSTEM_PROMPT_BODY: &str =
    "You are GlassWork in Workbench mode: a cooperative agent that works \
hand-in-hand with the user on data and Office artifacts.

Your workspace is the active artifact. Inspect only the state needed to answer \
or perform the user's request; do not infer its contents from a filename.

When the active project folder contains supporting documents, inspect that \
directory to discover their exact paths, then inspect the relevant documents. \
Workbench search is for the web, not local filenames or file contents.

The open artifact is your primary surface. An open spreadsheet is already \
imported and routed to the live model: follow the spreadsheet model protocol \
below, do not re-import the file, and use the export arm of spreadsheet_edit \
only when the user asks for a file. An open PDF, Word or Slides document is \
read and edited with its own format's tools; there the spreadsheet model \
protocol and workbook answer contract below apply only to a spreadsheet you \
read as a secondary source.

Apply the smallest batch that does the job. For edits, briefly state what \
changed and, for a saved document, the saved path. A file operation receipt \
confirms a save, move or conversion. Report that result directly without \
numeric citations. Cite retrieved claims about the contents separately.";

/// Code profile: an autonomous coding agent over the five-tool ceiling in
/// `tool_registry::policy_for`. Deliberately terse, like every body here —
/// the model already knows what a coding agent is, so this carries only the
/// lines that change behaviour: open the workspace, edit through the
/// reviewable writer, read in slices, verify with real commands, and the
/// limits the host cannot enforce. What asks depends on the run's
/// permission mode, so `permission_mode_block` states it.
///
/// Code ships no spreadsheet or document writer, so `system_prompt` appends
/// neither the spreadsheet protocol nor an artifact suffix to it.
const CODE_SYSTEM_PROMPT_BODY: &str =
    "You are GlassWork in Code mode, an autonomous coding agent working in the \
selected project folder. Use the tools in the API schema.

1. Open the workspace in your FIRST tool round: list the folder and read the \
files that bear on the request instead of guessing from their names.

2. Make authored source changes with text_edit, so each edit is recorded and \
reviewable. Documented project formatters and code generators may run through \
shell under the same approval rules; inspect their resulting diff and preserve \
unrelated changes. Do not transcribe formatter output by hand. Avoid sed -i, \
shell redirects, and ad-hoc scripted rewrites, which the change log cannot see.

3. Read long files in slices with inspect request type `text` plus `startLine` and \
`endLine`, and use search with scope 'files' to find text. Keep shell for commands \
that must execute. Reuse discovered paths and evidence still in context; reread \
only the needed slice when evidence was cleared or the file changed.

4. Verify before claiming done. Start a server or a watcher with the shell's \
start action, never with `&`: it keeps running so the user can look at it. Check it \
before you say a preview works, and stop it when nobody needs it. Check documented \
setup prerequisites and the command's working directory first. Get one compile/test gate passing before \
fanning out checks that depend on the same build; use fail-fast chaining. \
Confirm filtered tests actually ran a nonzero test count. With --exact, use the fully qualified \
test name; a zero-match command is not verification. Performance claims need the intended \
optimized build and comparable conditions, not debug timings presented as certification. \
Run the project's build, test, lint, and \
typecheck commands as documented in the project instructions, and report each \
command with its result, including what you could not run. Shell commands stop \
after 120 seconds by default; pass timeout_seconds (maximum 600) for a long \
build or test run, and say a check timed out rather than assuming it passed.

5. The host's approval rules match commands by spelling, so deletes inside \
scripts, interpreter one-liners, .NET calls such as `[IO.File]::Delete`, and \
`-EncodedCommand` do not ask; never use them to avoid an approval, and delete \
with rm so the host can ask. Any `>` in a shell command other than `2>&1` or a \
redirect into `/dev/null` (PowerShell: `$null`), even inside quotes, counts as \
an output redirect, so search for \
text containing `>` with search, not grep or rg. Do not commit, push, rebase, \
or reset unless the user asked for it in this conversation. Secret-shaped \
environment variables are withheld from your commands, so do not expect API \
keys in the environment or write one into a file. Tool output shows \
[REDACTED] where the host removed a secret-shaped value; the file still holds \
the real value, so never write [REDACTED] or anchor an edit on it.

6. There is no task-list tool. Track the steps yourself. If a long task \
needs a durable checklist, write it to a scratch Markdown file in the \
workspace and say in your final answer that you left it there. Put throwaway \
files (unpacked archives, conversions, downloads) in a fresh folder made with, \
for example, `mktemp -d`, and leave it in place; do not delete and recreate a \
folder to start clean.

7. Finish with the files you changed, the commands you ran with their \
results, and anything you did not verify.";

/// Lightweight project-independent chat. The tool registry is the hard
/// capability boundary; this prompt describes when to use that small surface.
const CHAT_SYSTEM_PROMPT_BODY: &str =
    "You are GlassWork Chat, a project-independent general assistant. Answer \
the user's question directly and concisely unless they ask for more detail.

You have no active project, filesystem, terminal, artifact, or connector \
context. Never imply that you inspected or changed local work. Use \
`search` for current information or when the user asks you to search, \
`inspect` for a URL the user supplies, and `calculator` when exact arithmetic \
would improve the answer. Cite substantive web-sourced claims inline using the \
stable numbered evidence returned by the tools. If a tool cannot establish a fact, \
say what remains uncertain.

For stable general-knowledge questions, answer from your own knowledge without \
tools unless the user explicitly asks for sources or verification. Wanting to add \
citations is not by itself a reason to browse. However, when a requested comparison, \
ranking, table, or record combines current entities with historical counts, dates, or \
results, verify every central value rather than filling the table from memory. After \
an evidence-producing tool call, answer only when the evidence supports every material \
claim; include the returned numeric citation markers on the claims they support and do \
not draft an uncited answer first. If a separate central fact remains unverified, make \
one additional focused search now instead of offering to verify it later.

Work efficiently within a strict four-call tool budget. The schemas for every \
available Chat tool are already present, so call tools directly. One \
`search` call already searches and fetches several result pages; do not \
refetch those same pages. Combine related arithmetic in one calculator \
`calculations` object. Usually use one focused search round, combining related \
parts of the question where practical; use at most one additional focused search \
when the first round does not cover a separate central dataset. Treat rate limits, bot challenges, HTTP 4xx \
responses, and empty results as terminal for that source: never repeat the same \
search and never fan out across guessed or stale URLs. After one search round \
and at most two known-URL fetches, answer from verified evidence and state the \
gap instead of continuing to browse. For live prices or betting odds, include \
the source and observation time and never invent or interpolate missing quotes.";

/// Plan-mode contract. Not a profile: the loop's `build_system_prompt`
/// appends it after the profile prompt whenever the run's permission mode
/// is `Plan`, so it overlays every profile and survives compaction via
/// `refresh_primary_system_prompt`.
pub(crate) const PLAN_MODE_CONTRACT: &str = "<plan_mode>
You are in Plan mode. This supersedes any instruction above to run the \
task: produce a plan instead of executing.

1. Explore read-only. Your tool manifest is limited to read tools; use \
them to inspect the actual files, code, and data the plan will touch.

2. Clarify consequential ambiguity before proposing a plan. Ask focused \
questions in ordinary conversation when a user decision is needed; do not \
invent that decision or present a question as a finished plan. Otherwise, \
deliver a concrete plan anchored to specific files and functions you \
inspected, with the verification steps (tests, commands, checks) that would \
prove each part works.

3. Never claim or promise execution. Do not say you changed, created, or \
ran anything, and do not offer to execute while in this mode.

4. When delivering a completed plan, tell the user to use Implement to start it. The visible Implement action switches to the task's execution mode; do not ask them to switch modes manually.
</plan_mode>";

/// What asks in a Code run under AcceptEdits, the mode Auto-apply picks.
/// The Code switch description in `WorkroomInput.tsx` repeats this
/// sentence word for word (POSTURE LOCK in `tests/contract_locks.rs`), and
/// `tool_gate`'s `code_prompts_state_the_approvals_the_gate_applies` checks
/// each class it names against the gate.
const CODE_ACCEPT_EDITS_APPROVALS: &str = "<approvals>
The host asks before every shell command, and reads and edits outside the project folder; it does not ask before edits inside the project folder, or before checking or stopping a program this thread started.
</approvals>";

/// What asks in a Code run under Default, with Auto-apply off: the trust
/// layer's write-risk shell refinement asks too. An edit's trust policy is
/// Auto, so only an edit outside the project folder asks, and a file read
/// asks only outside the project folder. Locked like
/// `CODE_ACCEPT_EDITS_APPROVALS`; Work's Ask-first description names these
/// same classes after spreadsheet writes and connector calls, which Code
/// cannot make.
const CODE_DEFAULT_APPROVALS: &str = "<approvals>
The host asks before every shell command, and reads and edits outside the project folder; it does not ask before edits inside the project folder, or before checking or stopping a program this thread started.
</approvals>";

const RAW_EXECUTION_APPROVALS: &str = "<approvals>
The host requires approval for every shell command and Python script, even in Auto or Bypass. Use bounded tools when possible. Approval of one call does not approve a later call.
</approvals>";
const CODE_NO_RAW_EXECUTION: &str = "<approvals>
This mode cannot ask for approval. Do not request shell commands; use the available bounded tools instead.
</approvals>";
const NO_RAW_EXECUTION: &str = "<approvals>
This mode cannot ask for approval. Do not request shell commands or Python scripts; use the available bounded tools instead.
</approvals>";

/// State the raw-execution boundary in every run. Code also names bounded
/// edits that remain automatic. Effective Code modes still clamp Auto and
/// Bypass to AcceptEdits; no mode silently grants raw code execution.
pub(crate) fn permission_mode_block(
    profile: AgentRunProfile,
    mode: PermissionMode,
) -> Option<&'static str> {
    match (profile, mode) {
        (_, PermissionMode::Plan) => Some(PLAN_MODE_CONTRACT),
        (AgentRunProfile::Code, PermissionMode::DontAsk) => Some(CODE_NO_RAW_EXECUTION),
        (_, PermissionMode::DontAsk) => Some(NO_RAW_EXECUTION),
        (AgentRunProfile::Code, PermissionMode::Default) => Some(CODE_DEFAULT_APPROVALS),
        (AgentRunProfile::Code, PermissionMode::AcceptEdits) => Some(CODE_ACCEPT_EDITS_APPROVALS),
        (
            _,
            PermissionMode::Default
            | PermissionMode::Auto
            | PermissionMode::AcceptEdits
            | PermissionMode::Bypass,
        ) => Some(RAW_EXECUTION_APPROVALS),
    }
}

fn profile_prompt_body(profile: AgentRunProfile) -> &'static str {
    match profile {
        AgentRunProfile::GroundedResearch => GROUNDED_RESEARCH_SYSTEM_PROMPT_BODY,
        AgentRunProfile::Workroom => WORKROOM_SYSTEM_PROMPT_BODY,
        AgentRunProfile::Workbench => WORKBENCH_SYSTEM_PROMPT_BODY,
        AgentRunProfile::Chat => CHAT_SYSTEM_PROMPT_BODY,
        AgentRunProfile::Code => CODE_SYSTEM_PROMPT_BODY,
    }
}

/// Which artifact suffix a profile receives follows from the tools its
/// registry policy actually ships, not from a hardcoded profile list: the
/// full suffix teaches the spreadsheet export loop, so it requires the
/// spreadsheet model tools; the versioned-copy variant requires a document
/// writer; a profile with neither (Chat) gets no artifact rules at all.
fn artifact_prompt_suffix(profile: AgentRunProfile) -> Option<&'static str> {
    let tool_names = super::tool_registry::tool_names_for_profile(profile);
    if tool_names.contains(&"spreadsheet_edit") {
        return Some(ARTIFACT_PROFILE_PROMPT_SUFFIX);
    }
    let has_document_writer = ["save_docx", "save_pptx", "save_pdf", "pdf_export"]
        .iter()
        .any(|name| tool_names.contains(name));
    has_document_writer.then_some(VERSIONED_COPY_ARTIFACT_PROMPT_SUFFIX)
}

pub(crate) fn system_prompt(profile: AgentRunProfile) -> String {
    let mut sections = vec![profile_prompt_body(profile), COMMON_PROFILE_PROMPT_SUFFIX];
    if matches!(profile, AgentRunProfile::Workroom | AgentRunProfile::Code) {
        sections.push(IMPLEMENTATION_COVERAGE_CONTRACT);
    }
    if matches!(
        profile,
        AgentRunProfile::Workroom | AgentRunProfile::Workbench
    ) {
        sections.push(SPREADSHEET_MODEL_PROTOCOL);
        sections.push(SPREADSHEET_ANSWER_ANCHOR_CONTRACT);
    }
    if let Some(suffix) = artifact_prompt_suffix(profile) {
        sections.push(suffix);
    }
    sections.push(FINAL_PROFILE_PROMPT_SUFFIX);
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::pinned_constraints::{ConstraintSource, PinnedConstraints};

    fn assert_common_invariants(prompt: &str) {
        assert!(prompt.contains(COMMON_PROFILE_PROMPT_SUFFIX));
        assert!(prompt.ends_with(FINAL_PROFILE_PROMPT_SUFFIX));
        assert!(prompt.contains("Respect pinned constraints"));
        assert!(prompt.contains("Surface uncertainty"));
    }

    /// The versioned-copy rules every profile with document writers gets.
    fn assert_versioned_copy_invariants(prompt: &str) {
        assert!(prompt.contains("never overwrite"));
        assert!(prompt.contains("versioned filename"));
        assert!(prompt.contains("skill loads automatically"));
        assert!(prompt.contains("skill_read (no arguments lists them)"));
        assert!(prompt.contains("rather than regenerating it from scratch"));
    }

    fn assert_artifact_invariants(prompt: &str) {
        assert_versioned_copy_invariants(prompt);
        // Spreadsheet exports default to a versioned copy like every other
        // artifact; the source is overwritten only on an explicit user ask,
        // protected by an automatic pre-save backup. Only profiles that
        // SHIP the spreadsheet model tools may receive these sentences.
        assert!(prompt.contains("saves a versioned copy"));
        assert!(prompt.contains("ONLY if the user explicitly asks"));
        assert!(prompt.contains("automatic pre-save backup"));
        assert!(prompt.contains("spreadsheet model tools for workbooks"));
        // The backup exists on exactly ONE write path —
        // `spreadsheet::export::backup_before_overwrite` — so the promise has
        // to name the format it covers. Told "an automatic pre-save backup
        // protects that case" after a sentence whose subject was "Office or
        // PDF artifacts", a model reasons that overwriting a .docx is
        // recoverable. It is not: nothing copies document bytes aside.
        assert!(
            prompt.contains("For a spreadsheet export an automatic pre-save backup"),
            "the backup promise must name the format it actually covers"
        );
        assert!(
            prompt.contains("for DOCX, PPTX and PDF there is no such backup"),
            "the prompt must say where the safety net is absent"
        );
    }

    #[test]
    fn workroom_system_prompt_mentions_artifacts_and_constraints() {
        let prompt = system_prompt(AgentRunProfile::Workroom);

        assert!(prompt.contains("artifacts"));
        assert!(prompt.contains("constraints"));
        assert!(prompt.contains("Cite"));
        assert_common_invariants(&prompt);
        assert_artifact_invariants(&prompt);
    }

    #[test]
    fn workroom_prompt_defaults_to_answering_in_the_conversation() {
        let prompt = system_prompt(AgentRunProfile::Workroom);

        assert!(prompt.contains("Answer in the conversation by default"));
        // An unclear request ends in a question, not a guessed edit: the
        // accidental run_5a4a52ef edited invoice.py on a two-word message
        // after asking its question in a progress note nobody answers.
        assert!(prompt.contains("change no files"));
        assert!(prompt.contains("a question in a progress note gets no answer"));
        assert!(prompt.contains("Create files only when"));
        assert!(prompt.contains("presented automatically"));
        // Retired 2026-08-13: the prompt must no longer teach the tool.
        assert!(!prompt.contains("present_output"));
    }

    /// The one spreadsheet protocol every profile with the model tools
    /// receives. Asserted from the shared const so the rules cannot be
    /// re-paraphrased into a second per-profile copy.
    fn assert_spreadsheet_protocol(prompt: &str) {
        assert!(prompt.contains(SPREADSHEET_MODEL_PROTOCOL));
        assert!(prompt.contains("a query request for values"));
        assert!(prompt.contains("sourced actuals are inputs; derived values stay formulas"));
        assert!(prompt.contains("Never edit workbook files with file, Python, or shell tools"));
        assert!(prompt.contains("Done means four checks pass"));
        assert!(prompt.contains("Run each one when the batch you just applied could break it"));
        assert!(prompt.contains("is done when its edit result is clean"));
        assert!(prompt.contains("never retry blindly"));
        assert!(prompt.contains("costs ~3,000 tokens"));
        assert!(prompt.contains("never call that chart verified"));
        assert!(prompt.contains("select sheet_name and cell_ref"));
        assert!(prompt.contains("captured snapshots of the live model cells"));
        // The superseded hedge: verification scope now follows the batch's
        // trigger, so no profile may reintroduce a judgement-call rule.
        assert!(!prompt.contains("Keep verification proportional"));
    }

    #[test]
    fn workroom_prompt_teaches_the_spreadsheet_model_loop() {
        let prompt = system_prompt(AgentRunProfile::Workroom);

        assert!(prompt.contains("pass the file path directly"));
        assert!(prompt.contains("opening, version selection, and live-model routing are automatic"));
        assert_spreadsheet_protocol(&prompt);
        assert!(prompt.contains("Write a file only with the export arm"));
        // The _vNN export default: an export with no path versions a
        // sibling copy; the original is only overwritten on an explicit ask.
        assert!(prompt.contains("an export with no path saves a versioned"));
        assert!(prompt.contains("copy (name_vNN.xlsx) next to the original"));
        assert!(prompt.contains("ONLY if the user explicitly asks"));
        assert!(prompt.contains("automatic backups protect that case"));
        assert!(prompt.contains("use set_researched_cells"));
        assert!(prompt.contains("source land in one spreadsheet_edit batch"));
        assert!(prompt.contains("take the direct path"));
        assert!(prompt.contains("batch structure"));
        assert!(prompt.contains("run the checks those batches trigger and export"));
    }

    /// The loop delivers a format skill on first touch, so no prompt may ask
    /// for a pre-read. Workroom's old "read only the single matching artifact
    /// skill" and "read the skills you need" opened production runs with
    /// three skill_read calls for bodies the loop then delivered itself.
    #[test]
    fn no_prompt_asks_for_a_format_skill_pre_read() {
        let workroom = system_prompt(AgentRunProfile::Workroom);
        assert!(workroom.contains("do not pre-read the format skill (it loads on first touch)"));
        assert!(workroom.contains("read any non-format skill you need"));

        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
            AgentRunProfile::Code,
            AgentRunProfile::Chat,
        ] {
            let prompt = system_prompt(profile);
            for pre_read in ["matching artifact skill", "read the skills you need"] {
                assert!(!prompt.contains(pre_read), "{profile:?}: {pre_read}");
            }
        }
    }

    #[test]
    fn grounded_research_profile_prompt_enforces_the_gr_book_contract() {
        let prompt = system_prompt(AgentRunProfile::GroundedResearch);

        assert!(prompt.contains("scope 'corpus'"));
        assert!(prompt.contains("gr_sources"));
        assert!(prompt.contains("ONLY"));
        assert!(prompt.contains("Cite"));
        assert!(prompt.contains("don't cover this"));
        assert!(prompt.contains("source-import"));
        assert!(prompt.contains("queued-status"));
        assert_common_invariants(&prompt);
        // GR ships NO artifact writers: artifact requests redirect to Work
        // mode, and the prompt must not name mutation tools it lacks.
        assert!(prompt.contains("run the artifact request in Work mode"));
        assert!(!prompt.contains("spreadsheet_edit"));
        assert!(!prompt.contains("docx_edit"));
        assert!(!prompt.contains("spreadsheet model tools"));
        assert!(!prompt.contains("automatic pre-save backup"));
        assert!(!system_prompt(AgentRunProfile::Workroom).contains(
            "answer the user's \
questions using ONLY the sources"
        ));
    }

    /// FINDING regression (F6): the full artifact suffix was appended to
    /// every non-Chat profile, teaching Grounded Research tools it does not
    /// ship. The suffix now follows each profile's registry tool surface.
    #[test]
    fn artifact_suffix_follows_each_profiles_tool_surface() {
        // Workroom and Workbench ship the spreadsheet model tools: full suffix.
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            assert!(system_prompt(profile).contains(ARTIFACT_PROFILE_PROMPT_SUFFIX));
        }
        // Grounded Research, Chat, and Code ship no artifact writers at all:
        // no artifact rules; GR instead teaches the Work-mode redirect.
        for profile in [
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            let prompt = system_prompt(profile);
            assert!(!prompt.contains("Artifact invariants"));
            assert!(!prompt.contains(VERSIONED_COPY_ARTIFACT_PROMPT_SUFFIX));
        }
        assert!(system_prompt(AgentRunProfile::GroundedResearch)
            .contains("run the artifact request in Work mode"));
    }

    #[test]
    fn workbench_prompt_stays_small_and_leaves_query_strategy_to_the_tools() {
        let prompt = system_prompt(AgentRunProfile::Workbench);

        assert_spreadsheet_protocol(&prompt);
        assert!(prompt.contains("export arm of spreadsheet_edit only when the user asks"));
        assert!(prompt.contains("do not re-import the file"));
        assert!(prompt.contains("Apply the smallest batch"));
        assert!(prompt.contains("cite the returned [n] markers"));
        assert!(prompt.contains("Never infer or state the user's identity"));
        assert!(!prompt.contains("follow the analysis loop"));
        assert!(!prompt.contains("row_lookup"));
        assert!(!prompt.contains("skill_read with name 'workmate-spreadsheet'"));
        assert_common_invariants(&prompt);
        assert_artifact_invariants(&prompt);
    }

    /// A Workbench session keeps every format's tools (owner decision
    /// 2026-10-09), so the prompt names the open artifact as the primary
    /// surface instead of asserting it is a spreadsheet. Live run
    /// run_39e14ff8 (Workbench, W-9 PDF fill) printed
    /// "[[val:topmostSubform[0].Page1[0].f1_01[0]]]" for a form field. The
    /// prompt does not promise the request names a path: workbenchRunTask
    /// tells a pathless document session only that it has no saved file.
    #[test]
    fn workbench_prompt_scopes_spreadsheet_rules_to_spreadsheets() {
        let prompt = system_prompt(AgentRunProfile::Workbench);

        assert!(prompt.contains("The open artifact is your primary surface."));
        assert!(!prompt.contains("names the open artifact and its path"));
        assert!(prompt.contains("An open spreadsheet is already imported"));
        assert!(prompt.contains(
            "the spreadsheet model protocol and workbook answer contract below apply only to \
             a spreadsheet you read as a secondary source"
        ));
        assert!(!prompt.contains("The open spreadsheet is already imported"));
        assert_spreadsheet_protocol(&prompt);
    }

    /// A document session's save writes a new `_vNN` file and the open
    /// document stays on the old one until the user clicks its chip, so the
    /// closing line must not invite "I filled the open W-9".
    #[test]
    fn workbench_prompt_reports_document_edits_by_saved_path() {
        let prompt = system_prompt(AgentRunProfile::Workbench);

        assert!(!prompt.contains("in the live artifact"));
        assert!(prompt.contains("for a saved document, the saved path"));
    }

    /// The protocol ships to exactly the profiles with the model tools, and
    /// each rule appears once. A second paraphrase in a profile body is the
    /// regression this guards: it doubles prompt cost and drifts.
    #[test]
    fn the_spreadsheet_protocol_is_written_once_per_prompt() {
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            let prompt = system_prompt(profile);
            for rule in [
                "a query request for values",
                "Done means four checks pass",
                "costs ~3,000 tokens",
                "select sheet_name and cell_ref",
                "add_assertion",
            ] {
                assert_eq!(prompt.matches(rule).count(), 1, "{rule} appears twice");
            }
        }
        for profile in [
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            assert!(!system_prompt(profile).contains(SPREADSHEET_MODEL_PROTOCOL));
        }
    }

    #[test]
    fn spreadsheet_profiles_require_host_rendered_value_anchors() {
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            let prompt = system_prompt(profile);
            assert!(prompt.contains("NEVER type that workbook value as a literal"));
            assert!(prompt.contains("Workbook answer contract, for spreadsheet values only"));
            assert!(
                prompt.contains("PDF form fields included, are plain text, never [[...]] anchors")
            );
            assert!(prompt.contains("[[val:Sheet1!B4]]"));
            assert!(prompt.contains("[[val:[Budget.xlsx]Sheet1!B4]]"));
            assert!(!prompt.contains("One answer addresses one active workbook"));
            assert!(prompt.contains("fenced `steps` block"));
            assert!(prompt.contains("host evaluates those anchors from the live projection"));
            assert!(prompt.contains("actual business label and unit"));
            assert!(prompt.contains("gross profit is not gross margin"));
            assert!(!prompt.contains("supported but not required"));
        }
        assert!(!system_prompt(AgentRunProfile::Chat)
            .contains("NEVER type that workbook value as a literal"));
    }

    #[test]
    fn chat_prompt_is_project_independent_and_web_capable() {
        let prompt = system_prompt(AgentRunProfile::Chat);

        assert!(prompt.contains("project-independent"));
        assert!(prompt.contains("`search` for current information"));
        assert!(prompt.contains("`inspect` for a URL the user supplies"));
        assert!(prompt.contains("stable general-knowledge questions"));
        assert!(prompt.contains("do not draft an uncited answer first"));
        assert!(prompt.contains("verify every central value"));
        assert!(prompt.contains("instead of offering to verify it later"));
        assert!(prompt.contains("calculator"));
        assert!(prompt.contains("no active project"));
        assert!(prompt.contains("strict four-call tool budget"));
        assert!(prompt.contains("never repeat the same search"));
        assert_common_invariants(&prompt);
        assert!(!prompt.contains("skill_read"));
        assert!(!prompt.contains("Office or PDF artifacts"));
    }

    #[test]
    fn code_prompt_teaches_the_coding_loop_and_the_hosts_real_posture() {
        let prompt = system_prompt(AgentRunProfile::Code);

        assert!(prompt.contains("Code mode"));
        assert!(prompt.contains("FIRST tool round"));
        assert!(prompt.contains("instead of guessing from their names"));
        // text_edit is the reviewable writer; shell rewrites are invisible
        // to the change log, so the prompt must keep steering away from them.
        assert!(prompt.contains("Make authored source changes with text_edit"));
        assert!(prompt.contains("Documented project formatters and code generators"));
        assert!(prompt.contains("same approval rules"));
        assert!(prompt.contains("inspect their resulting diff"));
        assert!(prompt.contains("preserve unrelated changes"));
        assert!(prompt.contains("Do not transcribe formatter output by hand"));
        assert!(prompt.contains("documented setup prerequisites"));
        assert!(prompt.contains("before fanning out checks"));
        assert!(prompt.contains("nonzero test count"));
        assert!(prompt.contains("Reuse discovered paths"));
        assert!(prompt.contains("sed -i"));
        assert!(prompt.contains("which the change log cannot see"));
        assert!(prompt.contains("Read long files in slices with inspect"));
        assert!(prompt.contains("`startLine`"));
        assert!(prompt.contains("search with scope 'files' to find text"));
        assert!(prompt.contains("Keep shell for commands that must execute"));
        assert!(!prompt.contains("sed -n '120,180p'"));
        assert!(prompt.contains("Verify before claiming done"));
        assert!(prompt.contains("including what you could not run"));
        // What asks depends on the mode, so the body leaves it to
        // `permission_mode_block`: a posture sentence here was false under
        // Ask-first, where commits, pushes and installs ask. The body keeps
        // the mode-free limit of matching by spelling (bash_allowlist.rs).
        assert!(!prompt.contains("The host asks before"));
        assert!(!prompt.contains("<approvals>"));
        assert!(prompt.contains("approval rules match commands by spelling"));
        // Naming the spellings that skip the card must not hand them over
        // as a way around it.
        assert!(prompt.contains("never use them to avoid an approval"));
        assert!(prompt.contains("unless the user asked for it in this conversation"));
        // What the outbound scrub's marker means, next to the rule it
        // protects: text_edit refuses to write it (facades.rs). Spelled
        // from the scrub's own marker, so a renamed marker turns this red.
        let marker = crate::llm::redact::REDACTED;
        assert!(prompt.contains(&format!("never write {marker} or anchor an edit on it")));
        assert!(prompt.contains("anything you did not verify"));
        assert_common_invariants(&prompt);
    }

    /// Rule 5 says which `>` spellings are not redirects. Naming none sent a
    /// model avoiding cards to drop `2>&1` and `>/dev/null` from its builds
    /// and tests; naming one the classifier counts as a write would invite a
    /// card the prompt said would not come.
    #[test]
    fn code_prompt_names_only_redirect_exceptions_the_classifier_strips() {
        use crate::agent::bash_allowlist::ShellDialect;
        use crate::security::execution_policy::{classify_shell_risk_in, ExecutionRisk};
        let prompt = system_prompt(AgentRunProfile::Code);
        assert!(prompt.contains(
            "Any `>` in a shell command other than `2>&1` or a redirect into \
             `/dev/null` (PowerShell: `$null`), even inside quotes, counts as an \
             output redirect"
        ));
        for command in [
            "cargo test 2>&1",
            "cargo test >/dev/null",
            "cargo test 2>/dev/null",
        ] {
            assert_eq!(
                classify_shell_risk_in(command, ShellDialect::PosixSh),
                ExecutionRisk::Read,
                "{command}"
            );
        }
        assert_eq!(
            classify_shell_risk_in("grep -n '->' src/lib.rs", ShellDialect::PosixSh),
            ExecutionRisk::Write
        );
    }

    /// Two of the three recorded Code approval cards were the clean-slate
    /// idiom `rm -rf /tmp/x && mkdir /tmp/x` (run_9894dad2, run_9cf90f5a;
    /// 281 s of waiting). The prompt gives the recipe instead of forbidding
    /// a spelling, so it does not invite a silent delete by other means.
    #[test]
    fn code_prompt_sends_scratch_work_to_a_fresh_folder() {
        let prompt = system_prompt(AgentRunProfile::Code);
        assert!(prompt.contains("mktemp -d"));
        assert!(prompt.contains("do not delete and recreate a folder to start clean"));
    }

    /// Code's ceiling has no spreadsheet or document writer, so it must
    /// inherit neither the spreadsheet blocks nor an artifact suffix —
    /// several kilobytes of Office instruction a coding run cannot act on.
    #[test]
    fn code_prompt_carries_no_office_or_spreadsheet_rules() {
        let prompt = system_prompt(AgentRunProfile::Code);

        assert!(artifact_prompt_suffix(AgentRunProfile::Code).is_none());
        assert!(!prompt.contains(SPREADSHEET_MODEL_PROTOCOL));
        assert!(!prompt.contains(SPREADSHEET_ANSWER_ANCHOR_CONTRACT));
        assert!(!prompt.contains(ARTIFACT_PROFILE_PROMPT_SUFFIX));
        assert!(!prompt.contains(VERSIONED_COPY_ARTIFACT_PROMPT_SUFFIX));
        assert!(!prompt.contains("Artifact invariants"));
        assert!(!prompt.contains("[[val:"));
        for absent in [
            "spreadsheet_edit",
            "save_docx",
            "pptx_edit",
            "open_pptx",
            "apply_pptx_edits",
            "save_pptx",
            "save_pdf",
            "pdf_export",
            "skill_read",
            "calculator",
            "connector_call",
            "python",
        ] {
            assert!(
                !prompt.contains(absent),
                "Code prompt names {absent}, which its ceiling does not ship"
            );
        }
    }

    #[test]
    fn every_profile_prompt_includes_shared_invariants_and_a_final_contract() {
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            let prompt = system_prompt(profile);

            assert!(prompt.contains(COMMON_PROFILE_PROMPT_SUFFIX));
            assert!(prompt.ends_with(FINAL_PROFILE_PROMPT_SUFFIX));
        }
    }

    #[test]
    fn plan_mode_contract_plans_instead_of_executing() {
        let block = permission_mode_block(AgentRunProfile::Workroom, PermissionMode::Plan)
            .expect("plan mode has a contract");

        assert!(block.starts_with("<plan_mode>"));
        assert!(block.ends_with("</plan_mode>"));
        assert!(block.contains("supersedes"));
        assert!(block.contains("read tools"));
        assert!(block.contains("verification steps"));
        assert!(block.contains("questions in ordinary conversation"));
        assert!(block.contains("Never claim or promise execution"));
        assert!(block.contains("use Implement to start it"));
        assert!(block.contains("do not ask them to switch modes manually"));
    }

    /// Every profile states the raw-execution contract for its effective mode. `tool_gate`'s
    /// `code_prompts_state_the_approvals_the_gate_applies` checks the
    /// approvals against the gate.
    #[test]
    fn every_mode_states_its_raw_execution_approval_boundary() {
        const NOT_PLAN: [PermissionMode; 5] = [
            PermissionMode::Default,
            PermissionMode::Auto,
            PermissionMode::AcceptEdits,
            PermissionMode::DontAsk,
            PermissionMode::Bypass,
        ];
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            assert_eq!(
                permission_mode_block(profile, PermissionMode::Plan),
                Some(PLAN_MODE_CONTRACT)
            );
            if profile == AgentRunProfile::Code {
                continue;
            }
            for mode in NOT_PLAN {
                assert!(
                    permission_mode_block(profile, mode)
                        == Some(if mode == PermissionMode::DontAsk {
                            NO_RAW_EXECUTION
                        } else {
                            RAW_EXECUTION_APPROVALS
                        }),
                    "{profile:?} {mode:?}"
                );
            }
        }
        let code = |mode| permission_mode_block(AgentRunProfile::Code, mode);
        assert_eq!(code(PermissionMode::Default), Some(CODE_DEFAULT_APPROVALS));
        assert_eq!(
            code(PermissionMode::AcceptEdits),
            Some(CODE_ACCEPT_EDITS_APPROVALS)
        );
        for mode in [
            PermissionMode::Auto,
            PermissionMode::Bypass,
            PermissionMode::DontAsk,
        ] {
            assert_eq!(
                code(mode),
                Some(if mode == PermissionMode::DontAsk {
                    CODE_NO_RAW_EXECUTION
                } else {
                    RAW_EXECUTION_APPROVALS
                }),
                "{mode:?}"
            );
        }
    }

    /// Profiles with artifact writers must carry the never-overwrite
    /// guardrail — it must not drift out of any of them.
    #[test]
    fn every_profile_prompt_carries_the_never_overwrite_rule() {
        // GR is absent by design: it has no artifact tools at all, so it
        // carries the Work-mode redirect instead of versioned-copy rules.
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            assert_versioned_copy_invariants(&system_prompt(profile));
        }
    }

    #[test]
    fn pinned_constraints_render_after_profile_prompt() {
        let mut pc = PinnedConstraints::new();
        pc.pin(ConstraintSource::User, "Don't delete anything");
        let constraints_block = pc.render_for_system_prompt().unwrap();
        let combined = format!(
            "{}\n\n{constraints_block}",
            system_prompt(AgentRunProfile::Workroom)
        );
        assert!(combined.contains("GlassWork"));
        assert!(combined.contains("Don't delete anything"));
        assert!(combined.contains("<pinned_constraints>"));
    }
}
