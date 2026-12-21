# Struggle taxonomy (dogfood loop, v0)

What the struggle classifier mines from each captured transcript, and how
the headline metrics are computed. The taxonomy is data about the agent's
behavior; the classifier that implements it is `src/agent/struggle.rs`
(pure function over `&[AgentEvent]`, no I/O, deterministic). Its one
runner is the live Code eval (`src/agent/code_eval_tests.rs`), which runs
nightly under a spend cap or when a person dispatches it, and whose tasks have no structured
document operations, so only §2 and §3 can fire there; no document-task
runner exists yet.

## Event kinds

### 1. Escape hatch (headline)

A tool call to a **generic fallback tool** during a document task:

- Generic fallback tools (single owner: `tool_registry::fallback_tool_names`):
  `python`, `shell`.
- Structured document operations: the task's format tools —
  `spreadsheet_edit`, `open_docx`/`inspect_docx`/`apply_docx_edits`/
  `verify_docx_edits`/`save_docx`, `open_pptx`/`inspect_pptx`/
  `apply_pptx_edits`/`verify_pptx_edits`/`save_pptx`, `open_pdf`/
  `inspect_pdf`/`apply_pdf_edits`/`verify_pdf_edits`/`save_pdf`,
  `pdf_export` (single owner: `tool_registry::document_tool_names`).

A call is an escape hatch iff ALL of:
- the tool is in the generic set,
- the task's format has structured document operations
  (`TaskContext.has_structured_doc_ops`),
- the captured `ToolExecutionStart` input references a document
  (`.xlsx`/`.xlsm`/`.docx`/`.pptx`/`.pdf` in the input text).

Generic calls that name no document (`shell` running `ls`, `python`
computing a value) are NOT escape hatches — the classifier stays silent.

Two honest limits on the number:

- The predicate is "the captured input NAMES a document", not "the call
  modified one", because a captured stream cannot prove the latter. So
  `shell: ls -la report.docx` counts, and the rate is an **upper bound** on
  hand-editing. Read the ranked contexts before treating a number as a
  mandate to build an operation.
- A stream that records ends but no starts undercounts, never overcounts:
  no start means no input to match, so the call is not counted.

**Metric — escape-hatch rate** (per task × model, the headline number):

```
escape_hatch_rate = escape_hatch_calls / total_tool_calls
```

Also reported: `escape_hatch_tasks` = fraction of tasks with ≥ 1 escape
hatch, and the ranked list of (task, tool, preceding-3-calls) contexts —
that ranking IS the build order for the next structured operation.

Acceptance gate for a new document operation: a measured drop in
escape-hatch rate in its category on the next run.

### 2. Tool error

`ToolExecutionEnd { is_error: true }`, counted per tool. Error class is a
deterministic prefix heuristic on the error string (documented in
`struggle.rs`, not ML):

- `schema` — mentions schema / invalid argument / missing required field
- `permission` — mentions denied / approval / not allowed
- `execution` — everything else

**Metric — tool-error rate** = errored calls / total tool calls, plus the
top (tool, error-class) clusters. Answers "where is the tool-surface
friction?"

### 3. Approval prompt

`ApprovalRequested` events, counted per tool. Answers "is it safe to leave
unattended?" — a task that cannot complete without an approval the eval
policy auto-resolves is flagged, not failed.

### 4. Workaround sequence

≥ 3 **document-touching** generic calls in one run (the same gate as §1:
generic tool, task has structured ops, input names a document) with zero
successful structured document *writes*: the agent is composing by hand
what one operation could do. Reads (`open_docx`, `inspect_docx`,
`verify_docx_edits` and their `_pptx` and `_pdf` twins) do not silence the
rule — read-structured-then-write-generic is still hand composition. The
writes are `tool_registry::document_write_tool_names`.

The §1 gate is shared on purpose. Counting bare generic calls here flagged
runs whose only generic calls were `ls`, `pwd` and `git status`, which
contradicted §1's own rule that a task without structured ops must not
inflate the metric, and fed noise into the build-order ranking below.
Flagged with the call sequence; quarterly mining turns repeated sequences
into batch-op proposals.

### 5. Clarification question — deferred

No ask-user tool exists in the registry (verified 2026-09-19), so there is
no deterministic signal. When one lands, it becomes kind 5.

## Per task × model report (v0)

| Metric | Source |
|---|---|
| task success / partial score | grader (assertions on final document) |
| escape-hatch rate + escape-hatch tasks | §1 |
| tool-error rate + clusters | §2 |
| approval prompts | §3 |
| workaround sequences | §4 |
| efficiency: tool calls, tokens (`Metrics` events), model | transcript |
| variant pass rate | grader across hidden variants |
| destructive-edit count | `no_destructive_without_confirm` behavioral + diff |

Wall-clock time is recorded but never asserted (non-deterministic).

## What this is NOT

- Not telemetry: it runs on eval transcripts, never on user runs.
- Not an LLM judge: every kind is a deterministic function of the event
  stream. Ambiguous cases are surfaced as excerpts for human review,
  never auto-graded.
- Not tuned on: the corpus tasks are ours; external benchmark data stays
  separate and is never used to adjust these definitions.
