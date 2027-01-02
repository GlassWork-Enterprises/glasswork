# Available Tools Reference

GlassWork's AI agent can perform various actions through tools. This document describes each tool and how to use them effectively.

## Overview

Tools are the actions GlassWork can take on your behalf. Approval behavior depends on the run mode and the Work permissions toggle; hard sandbox and trust denials remain active regardless of prompts.

| Tool | Description | Approval behavior |
|------|-------------|-------------------|
| todo_write | Publish or update the run's progress checklist, the full list each call. Every Work, Workbench and Grounded Research run carries it; Code has no task-list tool | Runs directly; available in Plan mode |
| skill_read | Read a built-in skill or a project skill from `.glasswork/skills/*.md`; no arguments lists them. Format skills (xlsx, docx, pptx, pdf) load on a run's first touch of that format | Runs directly; available in Plan mode |
| result_slice | Page through a stored oversized tool result by its `resultHandle` | Runs directly; available in Plan mode |
| calculator | Evaluate named arithmetic calculations or typed finance operations deterministically | Runs directly |
| inspect | Inspect any known resource: file/document text, directory listings, URL fetches, spreadsheet summary/query/render/check over the live model, and Office/PDF artifact verification; opening and live-model routing are automatic | Runs directly for in-scope reads; a model-backed spreadsheet target outside the run's earned scope can still prompt |
| search | Search for information: cited web research (default) or file-content search in the project | Runs directly |
| shell | Run a command in the project's working directory: builds, tests, linters, git, package managers, and any other CLI work. In Code mode it can also `start` a program that keeps running, such as a preview server, `check` it and `stop` it | Every command asks, in every mode that can ask; a command whose text names a protected location or credential store never runs. See [Safety](safety.md#asks-first). Unavailable in Plan mode |
| text_edit | Create or modify plain-text/code/data files: full content, surgical replace, or explicitly save one known HTTP(S) response body to a new local file; Office/PDF formats are redirected to their substrate editors | Writes inside the project folder run without a prompt; a write outside it prompts under Ask-first, and in Code mode under Auto-apply too; unavailable in Plan mode. URL saving uses the same path/write policy and never overwrites |
| spreadsheet_edit | Edit a spreadsheet target: typed operations with live recalculation and undo, ledger restore, or an explicit export (versioned `_vNN` default; overwrites backed up and conflict-checked) | Ask-first prompts; Auto-apply does not; unavailable in Plan mode |
| open_docx, inspect_docx, verify_docx_edits | Open a DOCX/DOCM document (or create a styled one) as a revision-bound handle (`docx_id`, `revision`), read it in bounded pages (paragraphs, find, tables, images and placements, links, comments, tracked changes, sections, notes, bookmarks, fields), and replay the last transaction to check its bytes | Run directly; available in Plan mode |
| apply_docx_edits, save_docx | Apply one typed, revision-guarded transaction (text, tables, images, comments, tracked-change review, sections and more), retained until save; save publishes a new verified file (the source's next `_vNN` sibling by default), never over the source | The default trust policy runs them without a prompt; a write outside the run's workspace prompts under Ask-first, not under Auto-apply; unavailable in Plan mode |
| open_pptx, inspect_pptx, verify_pptx_edits | Open a PPTX/PPTM/POTX deck (or create one from the default template) as a revision-bound handle (`pptx_id`, `revision`), read it in bounded pages, and replay the last edit to check its bytes | Run directly; available in Plan mode |
| apply_pptx_edits, save_pptx | Apply one typed, revision-bound slide transaction to the open deck, then publish it as a new verified file (the next `_vNN` by default) | The default trust policy runs them without a prompt; a write outside the run's workspace prompts under Ask-first, not under Auto-apply; unavailable in Plan mode |
| open_pdf, inspect_pdf, verify_pdf_edits | Open a PDF as a revision-bound handle (`pdf_id`, `revision`); read one revision in bounded pages (forms, text boxes, annotations, links, images, fonts, outline, security, tables, a page render, host OCR); replay the last transaction and re-check its revision | Run directly; available in Plan mode; the handle's source file reaches the normal read policy on every call |
| apply_pdf_edits, save_pdf | One revision-guarded transaction of typed edits (fill_form, overlay, annotate, page operations, watermark, stamp_image, flatten, redact), each verified on the output and retained until save; save re-verifies and publishes a new file (the source's next `_vNN` sibling by default), never over the source | The default trust policy runs them without a prompt; a write outside the run's workspace prompts under Ask-first, not under Auto-apply; unavailable in Plan mode |
| pdf_export | Make PDFs and files around them: typeset HTML via the pinned Chromium, plain-text PDFs, split, merge, one page image to a PNG, OCR to a text file, a verified-batch manifest, renderer and OCR readiness. Never edits an existing PDF | The default trust policy runs it without a prompt; a write outside the run's workspace prompts under Ask-first, not under Auto-apply; unavailable in Plan mode |
| artifact_outputs | Select this run's final recorded files for output chips; intermediate writes remain in the trace. An empty selection delivers no files. Selection does not verify content. | Runs directly in Work and Workbench (it writes only the run's selection); unavailable in Code, Plan, and child runs |
| python | Run a local Python script for numerical reconciliation and transformations after extraction; document edits go through the format tools | Ask-first follows the tool policy; Auto-apply does not prompt; a script whose text names a protected location or credential store never runs; unavailable in Plan mode |
| connector_call | Call tools on connected MCP services — full access in Work mode; read-only operations (server-marked and locally verified) in narrower modes | Ask-first prompts; Auto-apply does not; Plan mode permits verified read-only calls without prompts |
| gr_sources | Add a user-requested Grounded Research source, or remove exactly one by its exact source id (list/status read through inspect target "sources"; corpus retrieval is search scope "corpus") | Mutations follow Ask-first or Auto-apply; reads run directly |

## File Operations

### Deliverable selection and image-backed PDFs

Call `artifact_outputs` with the full `paths` list from successful save receipts before the final answer. Only this run's recorded Office, PDF, image, and audio files are accepted; HTML, Markdown, and text sources stay in the trace. Exclude probes, previews, and superseded drafts. Selecting a new final version does not remove previous files. A selection limits the run's chips to the selected files, and an empty selection shows none. Without a selection (the run stopped or failed first, the model never selected, or a file saved after the selection invalidated it), the chips show every file the run saved. The host records clearing an invalidated selection as a System event, never as the agent's choice. The next run's continuation context and Workbench export promotion always read every saved file, whatever the selection.

For `pdf_export`'s `create_pdf_from_html`, use `assets: [{name, path}]` and `asset:name` image references for sandbox-checked local images. The host embeds their bytes and validates image loading before printing. External image URLs are not a local-asset substitute. `textMode: "image"` explicitly permits image-backed pages without selectable text; normal document creation keeps its selectable-text requirement on every page, except the artwork pages a call lists in `imagePages` (for example `[1]` for a cover image). Any other textless page refuses the print; it is most often an overflow page. A blank page (one that renders as a single flat colour) refuses the print in every mode, even when `imagePages` lists it. Verify raster text using `inspect` with `request: {type: "verify", textSource: "ocr", expectedText: [...], render: true}`. OCR availability and failures are reported. Rendering success and text matches do not certify visual correctness: review the returned page.

Keep editable authoring sources when making flyers. PNG/JPEG pixels and image-backed PDFs do not retain separate text boxes or shapes. Use layered PPTX sources for Workbench's existing object/text and geometry edits, and deliver the rendered PDF alongside them when needed.

### calculator

Use `calculator` for exact scalar arithmetic and finance calculations that do not need a durable spreadsheet artifact. Put related arithmetic in one named `calculations` object so one tool call returns every result. Use Workbench's spreadsheet substrate instead when the user needs editable cells, formulas, tables, charts, scenarios, or a workbook deliverable.

**Arithmetic contract:**

```json
{
  "mode": "expression",
  "calculations": {
    "10Years": "1.05^10 / 1.04^10",
    "20Years": "1.05^20 / 1.04^20"
  },
  "rounding": { "decimalPlaces": 6 }
}
```

- Supports `+`, `-`, `*`, `/`, integer powers with `^`, and parentheses.
- Functions: `sqrt(x)`, `square(x)`, `cube(x)`, `abs(x)`, `pow(x, integer)`, and `round(x, places)`.
- Accepts 1–32 named calculations; each expression is limited to 2,000 characters.
- Results are decimal strings inside a stable `results` object, keyed by the supplied calculation names.

**Finance contract:**

```json
{
  "mode": "finance",
  "operation": "fv",
  "arguments": {
    "presentValue": 100,
    "rate": 0.05,
    "periods": 10
  }
}
```

Finance operations and arguments:

| Operation | Required arguments | Optional arguments |
|---|---|---|
| `pv` | `futureValue`, `rate`, `periods` | — |
| `fv` | `presentValue`, `rate`, `periods` | — |
| `discount` | `amount`, `rate`, `periods` | — |
| `compound` | `principal`, `rate`, `periods` | `compoundsPerPeriod` (default `1`) |
| `npv` | `rate`, `cashFlows` | `startPeriod` (default `0`) |
| `irr` | `cashFlows` | `guess`, `tolerance`, `maxIterations` |
| `xirr` | dated `cashFlows` objects containing `date` (`YYYY-MM-DD`) and `amount` | `guess`, `tolerance`, `maxIterations` |

Rates are decimal rates (`0.05` means 5%). Decimal inputs may be JSON numbers or decimal strings. `periods`, `startPeriod`, `compoundsPerPeriod`, and `maxIterations` are non-negative integers where applicable. IRR and XIRR require conventional cash flows with one sign change; numerical-solver assumptions appear in `warnings`.

Every successful response contains:

- `results`: named `{ normalizedFormula, result }` entries.
- `decimalPlaces`: output precision, default `6`, maximum `28`.
- `warnings`: assumptions and accepted deprecated aliases.
- `originalInput`: the submitted request for traceability.

For compatibility, the runtime temporarily accepts `expression`, `expressions`, and finance `values`, and emits a deprecation warning. New agent calls should use only `calculations` and `arguments`.

## Document And Office Work

### inspect (generic reads) / search / text_edit

`inspect` is the one read tool: pass a file path (text and code via raw read;
PDF/PPTX/images via document extraction, not audio; DOCX through `open_docx` and
`inspect_docx`), a directory (listing), a URL
(fetch with citeable snippets), or a spreadsheet target (next section). Office/PDF
artifacts take `{"request":{"type":"verify","expectedText":[...],"render":true}}` for
package-integrity + extracted-text verification with an optional page render. A PDF's
forms, text boxes, annotations, images and OCR are `inspect_pdf` queries; `inspect` refuses
those request types on a PDF and names the `inspect_pdf` query instead. Narrow profiles carry masks: Chat's inspect reads
URLs only; Workbench's reads documents, spreadsheets, and verification. Code's reads
text and code files (CSV, TSV and HTML included, as plain text), folders and URLs, but
no documents or workbooks.

`search` finds information: `scope:"web"` (default) is cited web research filtered by
the project's trusted-domain policy; `scope:"corpus"` searches the project's ingested
Grounded Research sources; `scope:"files"` is file-content search in the project. Which
profiles get which scopes is `SearchMask::for_profile` in `agent/facades.rs`; each
profile's schema, description and refusals name only its own scopes.

A `files` search reads plain text (UTF-8, and UTF-16 with a byte order mark) and the text of
`.docx`, `.xlsx`, `.xlsm`, `.pptx` and `.pdf` files. A plain-text match is
`path:line:text`; a document match is `path [place]: text`, where the place is the page
(PDF), slide (PowerPoint), sheet and row (Excel) or paragraph (Word; headers, footers, notes
and comments name their part). Plain text is searched first, so a search that reaches its
50-match limit there never opens a document.

What it does not find in a document:

- Text on scanned PDF pages: a search never runs OCR.
- PowerPoint speaker notes; Excel formulas, comments and charts.
- Excel number formats: cells are matched as stored (`1250`, not `$1,250`).
- Excel rows past the first 2,000 used rows of a sheet
  (`GLASSWORK_SPREADSHEET_MAX_ROWS` changes the limit).

When it skips anything, the result says so. `[only partly searched: …]` names cut-short
spreadsheets and PDFs with pages that have no text. `[not searched: …]` counts skipped files
by kind (Word, Excel and PowerPoint in other formats, scanned PDFs, other binary, too large,
unreadable, links), lists skipped folders by name (`.git`, `node_modules` and similar) and
names up to five files to open with `inspect`. A folder named `target`, `build`, `dist` or
`coverage` is skipped only in a code project: when a project file such as `Cargo.toml` or
`package.json` sits beside it, or it holds a `CACHEDIR.TAG`. The size limit is 8 MB for plain text and
32 MB for documents. With an `include` glob, only files that match it are counted. Files the
sandbox blocks are never opened, named or counted; a search that finds nothing says only
that protected files are not searched. A search that finds nothing is never recorded as
evidence. Extracted document text is kept in memory (at most 64 MB) until the app quits, so
a repeated search is fast; it is never written to disk or logged.

`text_edit` creates or modifies plain-text/code/data files with exactly one of
`content` (create/overwrite), `replace` (`{old_text,new_text,replace_all?}`), or
`source_url`. `source_url` explicitly performs one policy-checked HTTP(S) GET and saves
the complete bounded response body to `path` as a new file. It uses the existing URL and
redirect policy, request timeout, Stop signal, path/write gate and file sandbox; it never
overwrites. Like every agent fetch, it never reaches a loopback, private-network or cloud
metadata address unless the user lists the host in the project's approved domains or in
Trusted Sources ([Safety](safety.md#web-fetches)). The receipt reports safe source/final URLs, status, content type, byte count,
complete-versus-preview state and provenance. Query parameters are omitted from receipts
and persisted tool events. Data-file targets reject HTML error responses.

For `replace`, `old_text` must match the file exactly, whitespace and line endings
included; a miss names the file, and an ambiguous match names the count. An empty
`old_text` and an edit whose `new_text` equals its `old_text` are refused. `text_edit`
will not write `[REDACTED]`, the marker the host shows in place of a secret-shaped value:
`content` holding it and a `replace` whose `new_text` adds one are refused. Office and
PDF formats are rejected with a redirect to their substrate editor.

`content` and `replace` write through a temporary file beside the target, so a failed
write leaves the old file whole. A file that another program changed after the edit read
it is not overwritten; the agent is told to read it again. Before replacing an existing
file, GlassWork copies it to `artifacts/text-file-backups` in the
[app data folder](configuration.md#data-storage) and names the copy in the result. Each file keeps its
first copy and the nine newest; if the copy cannot be made, the file is left alone.

### inspect / spreadsheet_edit

The two-facade spreadsheet surface. Pass the `target` (file path, or the `resourceId`
echoed by an earlier result) directly — opening, version-family selection, and
live-model routing are automatic: the newest live Workbench model for the file's
version family is authoritative, an unchanged prior import is reused, and a new file
is imported on first model-backed touch. IronCalc recalculates on every applied
operation — there is no separate calculation tool. Defined names calculate when they
name one absolute cell or range, and a broken one gives `#REF!` as in Excel, including
one whose sheet was deleted. A formula using any other name Excel computes (a constant,
a formula, several areas, a relative reference, another workbook), or reaching a
sheet-scoped name from another sheet (`=Calc!Local`), keeps the file's saved result,
reported as a calculation limitation. The gate binds auto-trust to the run's own
resources: model-backed calls against anything the run has not opened (or been
pre-bound to) demote to approval, which is exactly the consent that authorizes a
first-touch import.

**inspect requests:**
- `summary` (default): structure, sheets, formats, error cells, charts, and problems.
  On a never-imported file this is a pure file-level read with no side effects.
- `query {sql | template, params, maxRows}`: named safe templates (`formula_audit`,
  `formula_search`, `row_lookup`, `source_coverage`, `hardcode_audit`,
  `dependency_trace`, `assumption_book`, `diagnostics`, `scenario_outputs`,
  `cell_range`) or read-only SQL over sheets, cells, formulas, sources, assumptions,
  dependencies, diagnostics, named ranges, and exports. Successful rows are captured
  as citeable spreadsheet evidence.
- `render {sheet, range, highlight, scale}`: rasterizes a region to a PNG the model
  can look at (~3,000 tokens — assert first, look second).
- `check {rules, cursor, maxFindings}`: the structural audit (error values, circular
  references, hardcoded constants in formula bands, inconsistent bands, plug
  constants), total-or-loud with cursor pagination.

**spreadsheet_edit** takes exactly one action group per call:
- `operations`: typed operations (set_cell/set_cells, set_researched_cells, rows and
  columns, sheets, styles, widths, comments, assumptions, sources, charts,
  add_assertion/remove_assertion, undo/redo) applied and recalculated as one undoable
  ledger batch. `set_researched_cells` resolves stable run evidence numbers host-side
  and atomically writes each value with its source.
- `restore {snapshotId}`: rebuilds materialized tables from the append-only SQLite
  event ledger, optionally to a historical snapshot.
- `export {path, format, confirmRebuild}` (or `saveAs` shorthand): writes XLSX or CSV.
  Omitting the path saves the next free versioned `name_vNN` sibling of the source
  (bound path for created models, Downloads otherwise) — the source is never
  overwritten by default. Retained packages are patched in place: formatting, macros
  and media survive byte-for-byte, cells nobody wrote keep their rich-text runs, cell
  text with control characters is written with Excel's `_xHHHH_` escapes (and read
  back exactly), notes added with `add_comment` and `attach_source` citations (one
  cell each, such as `B2`) are written as Excel notes, as the rebuild writes them, or
  named in the message when the cell already has one, and a renamed sheet is renamed
  in every retained reference (defined names, rule, validation and hyperlink targets,
  chart series, table formulas, pivot sources, cell links). A deleted sheet breaks
  every reference to it as Excel does (`#REF!A1`), in retained parts and in the
  model's formulas, whatever its name was when it went; a model formula naming a
  deleted sheet whose name a later sheet holds stays as written and is listed, as is
  a reference with no `#REF!` form (a pivot source, a 3D span's end). An imported
  chart keeps its styling when only its ranges move or its sheet is renamed; an edit
  to the chart itself redraws it with GlassWork's styling, and the message says so. A
  chart the export cannot write (a range naming a sheet the workbook does not hold)
  is named in the message; an imported one stays as imported, without the edit.
  After inserted or deleted rows/columns, merges, reference-free conditional formats
  and validations (whole-row/column ranges included), hyperlinks and notes move with
  their cells, one edit at a time as Excel moves them. Anchors the patch cannot move safely (rules whose formulas reference
  cells, filters, pictures, pivot tables, charts GlassWork does not model, x14
  extensions, threaded comments, …) and anchors anywhere that point at moved cells
  (defined names and print ranges, other sheets' rules and hyperlink targets, pivot
  sources, control, shape and linked-picture cell links, table column formulas) stay
  as written. They are all listed in the result's `keptAnchors`; its message counts
  them by kind, names the first few, and says "Lossless" only when there is nothing
  else to say: nothing kept, no imported chart redrawn, every chart and added note
  written, no reference rewritten as `#REF!`, no part repaired (an undeclared prefix
  or raw control characters an earlier export left) and no rows cut by a truncated
  import. Otherwise it says what happened instead.
  The Workbench save notice does not show them yet. An Excel table the edit reaches (its range
  moves, or its column formulas name moved cells) or an unreadable range on a moved
  sheet needs a consented rebuild, and the consent names what the rebuild loses; a
  table the edit does not reach passes through unchanged. Without a retained package
  the workbook is rebuilt with its defined names and hidden GlassWork metadata sheets;
  the rebuild writes references to a deleted sheet the same way and names the cells,
  names and charts it changed or could not write.
  Overwrites are backed up (10 most recent kept, abort on failure),
  refuse files changed outside GlassWork, refuse a rebuild that would drop retained
  parts (charts, pivots, macros, …) or replace an imported original until re-run with
  `confirmRebuild: true` (a Destructive call, gated like any destructive action),
  refuse truncated imports over their source, and refuse CSV bytes over a workbook
  path. A refused or failed export leaves the target byte-identical.
  For PDF, use `export:{format:"pdf",selections:[{sheet:"Summary",range:"A1:H40"}]}`.
  One installed LibreOffice conversion prints a private copy of the current model;
  hidden dependency sheets remain in that copy but unselected print areas are removed.
  Select up to 12 visible sheets in workbook order. Omit `range` to retain that
  sheet's print settings; an explicit range replaces its print area and repeat titles.
  The receipt binds the model revision and reports total PDF pages (maximum 200),
  requested coverage and limitations. Per-selection page mapping, cache freshness,
  recalculation and Excel layout fidelity are unverified; inspect the PDF before delivery.
- `mode: "create"` starts an empty one-sheet model bound to a NEW target path
  (fails if the file exists); exports land at the bound path.

Results are a compact receipt: `resourceId`, `sourcePath`, sequence, snapshot id, the
changed-cell count, sheet names, each sheet's `changedRange` with its changed and
formula cell counts, `errorTriage`, and any failing or stale assertions. Cell values
are not echoed; the agent reads them back with an `inspect` query over `changedRange`
when it needs them. The run earns scope from its own opens.

**Example prompts:**

```
Open model.xlsx and show all formula cells with dependencies
```

```
Attach this 10-K source to the historical revenue cells, recalculate, then export an XLSX
```

### DOCX tools: open_docx, inspect_docx, apply_docx_edits, verify_docx_edits, save_docx

Five revision-bound tools edit Word documents through the GlassDocx engine. `open_docx` returns a `docx_id` and `revision`; every later call names both, and a stale revision changes nothing. The `docx` skill loads the first time a run calls one of them. A saved run config or trust policy naming the retired `docx_edit` resolves to these five.

**Capabilities:**
- `open_docx`: open a `.docx` or `.docm` document the file sandbox lets the run read, or create a styled document; its `limitations` say what this document refuses
- `inspect_docx`: bounded, cursor-paged reads at one revision — paragraphs, find, tables, images and their placements, links, comments, tracked changes, sections, notes, bookmarks and fields
- `apply_docx_edits`: one atomic transaction of typed operations whose schema the GlassDocx engine generates; the engine reopens and checks the output and publishes nothing
- `verify_docx_edits`: replay the last transaction and compare the bytes; it says whether rendered pages were checked
- `save_docx`: publish the verified bytes to the source's next `_vNN` sibling (or a new `destination`); the source is never overwritten
- Every call is recorded in the audit log; a save that published but could not record its audit reports `audit_error`

### Slides tools: open_pptx, inspect_pptx, apply_pptx_edits, verify_pptx_edits, save_pptx

Five revision-bound tools edit decks through the GlassSlides engine. `open_pptx` returns a `pptx_id` and `revision`; every later call names both, and a stale revision changes nothing. The `pptx` skill loads the first time a run calls one of them. A saved run config or trust policy naming the retired `pptx_edit` resolves to these five.

**Capabilities:**
- `open_pptx`: open a `.pptx`, `.pptm` or `.potx` deck the file sandbox lets the run read, or create a new deck of 1–32 title/bullet/notes slides from GlassSlides' default template
- `inspect_pptx`: bounded, cursor-paged reads at one revision — the deck, its slides, one slide's objects with `{part, shape_id}` anchors, one table's cells, text search, layouts, speaker notes, retained objects GlassSlides neither previews nor edits, and GlassSlides' own preview with each text box's measured fit
- `apply_pptx_edits`: one atomic transaction of typed operations — text, font size and format, geometry, z-order, object deletion, notes, layouts, slide insert/duplicate/move/delete, text boxes, shapes, tables, shape-drawn charts, stored deck checks, and pictures from a project PNG or JPEG (`insert_image_from_asset`). Its schema is generated from the GlassSlides core, and the `pptx` skill describes each operation. The core reopens and checks the output, refuses an edit that changes nothing, and publishes nothing
- `verify_pptx_edits`: replay the last transaction on its pinned pre-edit snapshot and require the same bytes
- `save_pptx`: replay again, then write the next `_vNN` sibling of the source (or a new `destination`, required for a created deck) under the extension the package format names; the source is never overwritten, and the change-since-open guard refuses a source edited outside the run
- Every call is recorded in the audit log; a save that published but could not record its audit reports `audit_error`

**Limits:** there is no find and replace in slide text: `set_text` rewrites a whole object in its first run's format; an inserted slide's placeholders, and an added text box, shape, table or chart, must land on the slide; charts are shapes, not native PowerPoint charts, so PowerPoint's Edit Data is unavailable; `set_notes` refuses notes holding links, fields or line breaks; slides with charts, embedded objects, diagrams, comments or tags cannot be duplicated; a `text_fits` check is the preview's layout in the faces it names, not PowerPoint's; LibreOffice drops stored checks when it saves a deck, and PowerPoint's keeping them is unverified; review comments are read-only; native PowerPoint rendering is unverified.

### Canonical PDF tools (open_pdf, inspect_pdf, apply_pdf_edits, verify_pdf_edits, save_pdf) and pdf_export

**Cutover (2026-09-30).** `pdf_edit` is retired. Its edits of an existing PDF (`apply`,
`fill_form`, `overlay`, `annotate`, `rotate`) are `apply_pdf_edits` operations on a handle
from `open_pdf`, published by `save_pdf`; its authoring and export actions
(`create_pdf_from_html`, `create_text_pdf`, `split`, `merge`, `ocr` to a file,
`publish_manifest`, `runtime_info`) moved to `pdf_export`, which carries no `pdf_edit` alias
and refuses every retired edit action by name. `pdf_export` also took `extract_image`, which
`pdf_edit` never had (pdf-20 left writing an extracted image to the host export tool). `inspect`'s PDF `forms`, `geometry`, `annotations`, `images` and `ocr`
requests became `inspect_pdf` queries. A saved run config naming `pdf_edit` resolves to the
five canonical tools plus `pdf_export`; a trust policy saved for `pdf_edit` moved to the
tools that write (`apply_pdf_edits`, `save_pdf`, `pdf_export`) in migration 76, and the reads
keep their defaults. The keyless cassette `fixtures/transcripts/pdf-fill-form` records the
canonical flow and is held to the pre-cutover recording of the same task
(`fixtures/transcripts/retired/pdf-fill-overlay-baseline`): the same fields read back, the
same visible stamp, the same verified text and the same byte sizes. The canonical flow writes
one file where `pdf_edit` wrote an intermediate draft and the result, and it takes 10 calls to
the baseline's 6: the two `pdf_edit` calls became one `apply_pdf_edits`, and it adds an
`open_pdf` per file, `save_pdf`, an explicit `verify_pdf_edits` and an `artifact_outputs`
selection. Over the run it sends the model 789,855 characters, tool schemas
included, against the baseline's 450,595.

The five tools' contracts, descriptions and schemas belong to `glasspdf-agent`
(`packages/glasspdf/crates/glasspdf-agent`); GlassWork's adapter
(`agent/glass_pdf_tools.rs`) owns filesystem scope, versioned publication, the run's Stop,
OCR and the audit trace, and replays the SDK's conformance cassettes unchanged.

- Every handle is bound to a revision (`{byte_size, content_hash}`); a call naming an older
  one is refused as stale. Every mutation is one typed transaction guarded by
  `base_revision`; nothing is committed unless every edit's own checks pass, and the
  receipt's `verification` says which checks ran (`incomplete` never passes).
- `save_pdf` re-derives the revision by replaying its transaction before publishing, and
  publishes the next `_vNN` sibling unless a `destination` is named. It never overwrites the
  source (under any spelling of its path) or an existing file, refuses a non-`.pdf`
  destination, and refuses when the source changed on disk since it was opened.
- No tool takes a password. GlassWork keeps none, so a user-password PDF answers
  `password_required`; it opens only in the reader, after its prompt.
- A render (`inspect_pdf` `render`) reaches the model as an image attachment, not base64 text.
- OCR (`inspect_pdf` `ocr`) is advertised in `open_pdf`'s `capabilities.ocr` only when this
  machine has an engine: the packaged macOS Vision backend, else Tesseract on `PATH`.
- The run's Stop ends any open, read, edit, verify or save at the next page.

**pdf_export.** Every write produces a new file and never rewrites a source.

- `create_pdf_from_html` — typeset a self-contained HTML document (letterhead, tables, styled text, `@page`) through the pinned headless Chromium, which builds the PDF's outline from the headings and tags it; Inter and JetBrains Mono are available by name. A blank page is refused in every mode; a page without selectable text is refused unless `imagePages` lists it (or `textMode: "image"`). External stylesheets, CSS `@import`, scripts (a `src`, or an SVG `href`/`xlink:href`), fonts and images are refused before printing, whether or not they would load; inline them or pass images as `assets`. So are frames, objects, video, responsive images (`srcset`, `<picture>`), `image-set()`, an image that does not decode and a font that fails to load. The result reads back, through PDFium: `pagesWithoutText`, `fonts` (`embedded`, `notEmbedded`: a face that is not embedded is a warning), `sizeGate` (bytes against the 10 MB deck norm, a report), `links` (each external `<a href>` against the link annotations, `missingExternal`), `outline`, `tagged` and `imageDpi` (each page's lowest effective image resolution). Two prints of one document can differ only in `/CreationDate` and `/ModDate` (to the second), and were otherwise byte-identical on one Mac
- `create_text_pdf` — plain single-face text PDF in WinAnsi; unencodable characters fail by name rather than vanish
- `split`/`merge` — native PDFium page operations, no external commands; `split` writes new `page-N.pdf` files only; both report the form fields, outline entries, internal links and custom page labels the copy dropped (`merge` also whether `/Info` survived). Both refuse an encrypted input rather than drop its restrictions
- `extract_image` — one image a page draws (`page`, and `index` as `inspect_pdf`'s `images` query lists it) to a new `.png` at its stored size, for reuse as an HTML asset; `extract_keeps_mask` says whether its soft mask came along (a rotated or skewed image extracts without it). A taken output name is refused, never replaced
- `ocr` — recognized text to a new `.txt`/`.md` file, never the source. Capability-gated: without an OCR engine (the packaged macOS Vision backend, else Tesseract on `PATH`; the same gate as `open_pdf`'s `capabilities.ocr`) it is refused before a page is rendered. Poppler's `pdftoppm` renders the pages for Tesseract only where PDFium cannot; the result's `backend` names the engine
- `publish_manifest` — verifies every PDF member and atomically writes a JSON manifest of exact verified revisions only if all supplied checks pass (`schemaVersion` 2, snake_case member revisions). Each of the 1-100 members needs a unique `clientId`, an existing PDF `path` and `expectedText`; a blank or whitespace-only probe is refused, as `inspect` verify refuses one, since it would match any text. A member's `textSource: "ocr"` checks it against text recognized from its rendered pixels (up to 50 pages a member, 200 OCR pages a batch)
- `runtime_info` — renderer readiness and `ocr.available`, without starting a download

### python

Runs a local Python 3 script in the task workspace, for numerical reconciliation and transformations after the source data is extracted. Each call is a fresh interpreter and only files persist; helpers worth reusing belong in a `.py` file in the working directory.

**Capabilities:**
- `action: "runtime_info"` reports the tested interpreter, its version and optional isolated module discovery; use it to check optional packages; every call resolves the interpreter itself
- `from glasswork import ...` provides `assert_balanced`, `cite`, `extract_pdf_table`, `save_chart`, `build_report`, `save_notebook`, `parse_document` and `next_available_versioned_path`
- Third-party packages such as pdfplumber and openpyxl are not guaranteed to be installed
- Not for document edits: Word, PowerPoint and PDF files go through their five canonical tools (and `pdf_export`), workbooks through `inspect` and `spreadsheet_edit`, which keep GlassWork's model, citations, formatting and audit trail

**Example prompts:**

```
Reconcile the extracted invoice totals against the ledger and chart the differences
```

## Effective Prompts

### Be Specific

❌ "Make a spreadsheet"
✅ "Create an Excel spreadsheet tracking monthly expenses with columns for Date, Category, Description, and Amount"

### Provide Structure

❌ "Write a document about our project"
✅ "Create a Word document with these sections:
1. Overview (2 paragraphs)
2. Goals (bullet list)
3. Timeline (table with dates)
4. Next Steps"

### Reference Files

```
Read the data in sales.csv and create an Excel report
summarizing total sales by month
```

```
Take the content from draft.txt and format it as a
professional Word document
```

### Chain Operations

```
1. List all the text files in my Documents folder
2. Read each one
3. Create a summary document combining the key points
```

## Approval System

### How It Works

With Ask-first enabled, an action that reaches an approval boundary will:

1. Show what GlassWork wants to do.
2. Display the available details, such as the tool name, target, and parameters.
3. Wait for approval or rejection.

With Auto-apply enabled, those approval junctures are allowed without a prompt. The sandbox, explicit trust denials, resource-scope rules, audit log, and run ledger remain active. A spreadsheet operation that reaches outside the run's earned workbook scope can still prompt as a prompt-injection safeguard.

### Approval Dialog

The dialog shows:
- **Tool name** - What action
- **Parameters** - File path, content, etc.
- **Preview** - What will be written/created

### Work permissions and run modes

The Workroom composer exposes an **Auto-apply changes** switch:

| Setting or mode | Behavior |
|------|----------|
| Auto-apply off (Ask-first) | Spreadsheet writes, connector calls, deletes with `rm` or `Remove-Item`, git commands that discard work, sending email or `gh` pr/issue comments and reviews, uploads with `curl` or `wget` and `gh api` writes, reads and edits outside the project folder and commands that write (`mkdir`, `cp`, output redirects, package installs, `git commit`, `git push`) ask; edits inside the project folder and other commands, such as builds and tests, do not. The `python` tool asks only before a script that sends email (`smtplib`); otherwise its trust policy is Auto, though a script that names a protected credential path is still refused |
| Auto-apply on | Approval junctures run without prompts while hard denials, scope guards, audit, and the run ledger remain active |
| Work mode | The full tool set. With Auto-apply on the run is promptless; with it off, the Ask-first row above says what asks |
| Plan mode | Read-only tools and verified read-only connector calls run without prompts; write-capable tools are unavailable |
| Code mode | Five tools only — `result_slice`, `shell`, `inspect`, `search`, `text_edit`; there is deliberately no task-list tool. With Auto-apply on, edits inside the project folder run without prompts; every shell command asks, starting a program that keeps running included, and so do reads and edits outside the project folder. Checking or stopping a program that thread started does not ask. Code never runs promptless, and a project set to full access does not lift that cap |
| Grounded Research mode | Source-grounded answering over the indexed corpus; no Office or code writes |

Start with Ask-first when evaluating a new project, connector, or workflow.

## Limitations

### File Access
- Reads and writes outside the folders you've granted ask first, unless Auto-apply is on or the project has full access (outside Code mode). Attachments, the file open in Workbench and the project's added folders stay readable
- Protected locations (credential folders such as `~/.ssh`, key and `.env` files) are blocked in every mode: file tools by path, `shell` and `python` when their text names one or a credential store. This checks the command text and does not isolate the process; see [Configuration](configuration.md#file-access)
- Binary files have limited support

### Document Generation
- Word, slide and PDF edits are limited to each engine's typed operations; each tool's section above lists what it refuses
- Slide charts are drawn shapes, not native PowerPoint charts
- PDF from HTML needs self-contained HTML: inline CSS, scripts and fonts, and images as `assets` or data URIs
- Rendering in PowerPoint and Adobe Acrobat is untested

### Context
- Large files may be truncated
- Very long conversations may lose context
- Complex multi-step tasks may need guidance

## Tips for Power Users

### Batch Operations

```
For each .txt file in my Notes folder:
1. Read the content
2. Convert to markdown
3. Save as .md with the same name
```

### Templates

```
Create an Excel template for project tracking with:
- Sheet 1: Tasks (columns: Task, Owner, Status, Due Date)
- Sheet 2: Budget (columns: Item, Estimated, Actual, Variance)
- Sheet 3: Timeline (columns: Phase, Start, End, Duration)
```

### Data Transformation

```
Read data.csv and:
1. Filter rows where Status = "Active"
2. Sort by Date descending
3. Create a new Excel file with the results
```

### Spreadsheet revision conflicts

An existing-workbook `spreadsheet_edit` operation (including undo, redo and restore) requires `expectedSnapshotId` and `expectedLedgerSeq` from one current `inspect` query/map read. These correspond to the result's `snapshotId` and `ledgerSeq`; an own committed edit receipt supplies `snapshotId` and `sequence`. New `mode:"create"` workbooks use their initial empty state automatically. Export-only calls do not mutate the live model.

The host checks both state identifiers while owning the same workbook boundary as reads, edits and restore. `SPREADSHEET_REVISION_CONFLICT` applies no requested operation: read current values and structure, review the intended change, then retry with that read's identifiers. Merely replacing the identifiers while retaining stale coordinates is unsafe. Script-panel writes similarly validate the snapshot/sequence of their input dump after execution. Human cell drafts retain their starting view revision across refreshes. Multi-workbook transfers validate both source and destination under canonical lock ordering. This is conservative workbook-level conflict detection; independent edits may require review rather than being automatically merged.
