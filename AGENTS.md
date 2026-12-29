# AGENTS.md - GlassWork Development Guide

Keep this guide short and durable. Other instructions live only in `.github/instructions/*.instructions.md`, scoped by `applyTo`. Add no tool-specific instruction or planning files, including `CLAUDE.md`.

## Core Principles

1. Minimalism: build the smallest correct solution. Avoid needless code, speculative abstractions, unused dependencies, and cleverness that does not serve launch quality.
2. Explicitness: name, type, configure, and test important behavior. Avoid hard-coded assumptions, hidden routing, implicit permissions, and provider logic crossing boundaries.
3. Modularity: give modules clear contracts and responsibilities; keep them understandable, replaceable, and independently testable.
4. Extensibility: keep the core small and durable. Add workflows, providers, tools, policies, and UI through documented extension points where possible.

Apply them when writing, changing, or reviewing code.

## Increment Feedback Gate

After each increment, checkpoint, or review, answer these before picking the next slice:

1. **User outcome:** What user workflow is better now?
2. **Evidence:** What gates, real-file checks, measurements, or hand-tests prove it?
3. **Learning:** What assumption broke or changed?
4. **Plan adjustment:** What to remove, defer, split, or reorder?
5. **Next slice:** Is the next item still the highest-risk or highest-value work? If not, name its replacement and why.

Keep answers short and evidenced. Record round history in a changelog, never the active plan.

## Product Truth

- GlassWork is an open-source, model-agnostic desktop AI command center built on Tauri 2, React 18, TypeScript, Rust, SQLite, and direct/provider-routed HTTP.
- Workroom is the primary surface: delegated work, project context, optional terminal depth, git review, approvals, and task completion.
- Workbench is the second surface: an interactive artifact workspace (spreadsheet, word, slides modes).
- Naming: **Workbench is the surface AND the agent acting in it; Workmate is only the panel.** Workbench names the surface (nav tab, title-bar session tabs, Workbench Home, `workbench_sessions`/`workbench_events` storage, `workbench_*` commands, imports, handoffs) and the agent: `AgentRunProfile::Workbench` (wire id `workbench`; `workmate`/`data_analyst` are compat aliases), the "You are GlassWork in Workbench mode" prompt, chat copy ("Send to Workbench", "Stop Workbench run") and change-inspector attribution. Workmate names ONLY the chat + SQL/Python panel the GlassWork orb toggles ("Expand/Collapse Workmate"): `WorkmateChatDock`/`WorkmateCodePanel` and `workmate-*` panel testids. Frozen old spellings: thread keys `workmate:<id>`, run ids `workmate-run:<id>`, persisted run mode `'workmate'`, skill id `workmate-spreadsheet`. Never "fix" these either way.
- Workroom agent modes: Work, Plan (core Workroom behavior), Code, and Grounded Research (cited, source-grounded research; no standalone research tab).
- Code is a mode, not a surface: `AgentRunProfile::Code`, a five-tool ceiling (`result_slice`, `shell`, `inspect`, `search`, `text_edit`) with no task-list tool on purpose, and the `accept_edits` posture when Auto-apply is on — never `auto`, even under a project's `full_access`.
- Project and coding depth live inside Workroom: no top-level coding tab, in the app or launch docs.
- Composing in Workroom with NO project provisions the visible "Scratchpad" project (`ensure_scratchpad_project`, workspaces at `~/Desktop/GlassWork/Scratchpad/<date>`); the hidden per-session app-data workspace is only the provisioning-failure fallback. "Other threads" rows delete via a ledger purge in the session deletion transaction; project threads archive in that transaction.
- Settings covers model-provider API keys, connectors (add, enable, disable MCP servers; an enabled one serves every project), and storage under General. Launch is BYOK/local only: no account sign-in, credits or purchase UI. Add no other section without an explicit product decision.
- Onboarding must not ask users to pick folders or projects.
- Never claim durable Workroom task inboxes or restart-safe artifact galleries unless wired and tested.
- Agent DOCX/PPTX/PDF edits use each format's five canonical tools; retired `docx_edit`/`pptx_edit`/`pdf_edit` only migrate saved configs (`tool_registry::RETIRED_TOOLS`) and trust policies (`security/trust.rs`, migration 76): never register or teach them.
- The Glass Box promise: agent behavior must be visible through approvals, traces, citations, diffs, tool outputs, and audit logs; no hidden automation.

## Design Rules

Desktop UI rules (Midnight Glass palette and tokens, translucency, title-bar session tabs and grouping, control sizing) live in `.github/instructions/design-rules.instructions.md`. Read it before any UI, styling, or layout change, even when it did not load itself.

## Commands

Use `corepack pnpm` for Node commands, and `$HOME/.cargo/bin/cargo` if `cargo` is not on `PATH`.

```bash
corepack pnpm install
corepack pnpm typecheck
corepack pnpm lint
corepack pnpm test
corepack pnpm build
corepack pnpm e2e

cd apps/desktop/src-tauri  # the cargo commands run here
cargo check
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --lib --tests
```

`tauri::generate_context!()` needs `dist/`: run `corepack pnpm build` or `mkdir -p dist` before Rust-only checks.

README.md lists build prerequisites (CMake for vendored `whisper.cpp`; Linux ALSA and Speech Dispatcher dev packages).

Latency benches, probes and gates: `docs/latency.md`.

## Architecture Boundaries

- `apps/desktop/src/`: React frontend, Zustand stores, Tauri API wrappers, and app UI.
- `src-tauri/src/commands/`: Tauri IPC handlers (see IPC Pattern).
- `src-tauri/src/storage/`: SQLite and keychain persistence. Migrations are append-only; never rewrite one. Multi-statement migrations use `apply_migration_multi`.
- Spreadsheet projections keep `value_type` beside `value_json`: tell errors from text (formula results included) by engine/source kind, never by string spelling.
- SQLite maintenance: `auto_vacuum` stays OFF on purpose. Startup auto-VACUUMs when dead space exceeds BOTH 25% of the file and 50MB; the Settings "Compact database" row runs it on demand (`db_compact`).
- `src-tauri/src/security/`: sandbox, trust policies, audit, and permission decisions. Security state must fail closed and surface persistence errors.
- `src-tauri/src/agent/`: server-side agent loop, tools, approvals, traces, repo context, profiles, and system prompts. Callable tools live here.
- `packages/glasspdf/`: `glasspdf-core` has one `PdfDocument` (bytes or a lazy reader in; passwords only from the host's `PdfPassword`, never tool input; boundary lock `core_boundary_names_no_host_layer`). Its `backend.rs` owns the one PDFium binding (hosts locate it via `configure_library_candidates`) and the guard every call takes; only `glasspdf-core` depends on pdfium-render (fork, vendor lock, `glasspdf-sdk.yml` CI; tests need `GLASSPDF_PDFIUM_LIB_DIR`). Branch on `PdfErrorKind`, never the message; classify each new failure site. `generate.py` regenerates the SDK corpus and its locked host copy (`src-tauri/fixtures/pdf/`). `src/glass_pdf/` is the thin host adapter (core re-export, path adapters, file revisions, `inspect_text`); Workroom citations read `text_layer`. `pdf_export` is host-only authoring and export.
- `packages/glassdocx/crates/glassdocx-core/`: GlassDocx engine (desktop `glass_docx` only re-exports it): retained OOXML semantics, anchors, typed operations with receipts, surgical save and styled creation. `package.rs` is format-agnostic OPC on purpose; `DocxDocument::create` is the only DOCX writer — never add a second. The SDK corpus (`glassdocx-core/fixtures/docx/`) and host copy (`src-tauri/fixtures/docx/`) are locked byte-for-byte: run `generate.py` in either, then copy changed files to the other.
- `packages/glassslides/crates/glassslides-core/`: GlassSlides PPTX engine (desktop `glass_slides` only re-exports it): retained OOXML slide semantics, stable part/shape anchors, typed revision-bound edits with receipts, render/inspect and verification. The SDK fixtures (`glassslides-core/fixtures/slides/`) and host copy (`src-tauri/fixtures/slides/`) are locked byte-for-byte; regenerate both with `generate.py`. The creation template `glassslides-core/assets/template.pptx` is generate.py's raw 4:3 template passed through `normalize_template.py` (16:9). It uses `glass-opc` (format-neutral OPC) directly; slide semantics stay in the core. `glassslides-cli` serves `glassslides-agent`'s tools over MCP. Preserve opaque parts and expose preview limits; never rebuild imported decks through a minimal writer.
- `src-tauri/src/spreadsheet/` and `sheet_core/`: the GlassSheet engine, still in the app crate; `tests/glasssheet_boundary_locks.rs` lists what it may reach. Wiring that needs Tauri or the agent goes in `src/glass_sheet/`. What is left to extract: `docs/glasssheet-extraction.md`.
- GlassPDF, GlassDocx, GlassSlides and GlassSheet are peer substrates, each reusable alone by UI and agents. A substrate core takes owned bytes and imports no Tauri, filesystem policy, agent code, React or other substrate; browser layout and host lifecycle stay above it. The `glasspdf*` and `glassdocx*` TS packages call no host IPC and import no React. Each `*-agent` crate owns its five canonical tool contracts; GlassWork's `agent/glass_*_tools.rs` adapters own their policy. GlassWork owns host policy, audit, sessions, version placement, external-app opening, cross-artifact handoff, and Workbench composition. `packages/paged-surface` may share viewport mechanics only; never merge PDF geometry with DOCX structure or spreadsheet semantics.
- `glass_tabular` is a small transfer contract, not a substrate: GlassPDF/GlassDocx emit a captured table with native anchors; GlassWork makes it a versioned XLSX opened in GlassSheet. PDF detection is conservative and discloses confidence; DOCX captures come from retained OOXML table structure.
- `src-tauri/src/llm/`: provider adapters. Keep OpenAI-compatible routing in shared config; never duplicate adapter logic.
- `src-tauri/src/mcp/`: MCP connector client. Connectors are configured, not compiled in; the agent reaches every one through the single `connector_call` tool.
- `packages/design-system/`: shared design tokens for desktop.

Account sign-in and managed models (both off at launch) talk to `https://api.glasswork.app` (account-service source: `apps/cloud-api`). All first-party source is Apache-2.0; BYOK keys and local Ollama models need no cloud.

## IPC Pattern

The frontend calls `await invoke('command_name', { request })`. A `#[tauri::command]` with more than a couple of arguments takes one typed request struct (`#[serde(rename_all = "camelCase")]`), validates it, calls the domain module, and maps errors explicitly.

## Contract Locks

Where two places must agree, a test reads one and checks the other; add a lock with any new duplicate:

- `src-tauri/tests/handler_registration.rs` — every `#[tauri::command]` is registered.
- `src-tauri/tests/contract_locks.rs` — every registered command has a frontend caller; every emitted `agent:*` event has a listener or a declared ledger-only reason; spreadsheet and image-preview extensions agree across IPC and Workbench routing; both package smokes set the credential-store override `storage/keychain.rs` reads (Windows before first launch, until `finally`); `RunFiles` matches the `files` union of `artifactVersionLatestForRuns` in `lib/tauri.ts` (RUN FILES LOCK); `docs/configuration.md` names exactly the sandbox blocklists (FILE SANDBOX DOC LOCK); the Code prompt's `<approvals>` state what `tool_gate.rs` asks in Code, and `WorkroomInput.tsx` and `WorkToolsMenu.tsx` repeat them (POSTURE LOCK); shell exit endings match the run row (EXIT LOCK); release preflight repeats CI's gates, none disabled (RELEASE LOCK); latency spans and gates stay wired (LATENCY LOCKS).
- `sheet_core/tokens.rs` — paint constants match the TypeScript grid (TOKEN LOCK), plus the SVG golden and the Playwright contract spec.
- `agent/spreadsheet_model_tools.rs` — the agent can reach every `SpreadsheetModelOperation` variant (OP LOCK).
- `agent/tool_registry.rs` — every profile ceiling names a real tool (CEILING LOCK); no skill, prompt or summary names a retired tool (RETIRED NAME LOCK).
- `agent/approval.rs` — `fixtures/approval/text_edit_inputs.json` holds only inputs `text_edit` takes, and `events.test.ts` feeds it to the approval card (TEXT_EDIT APPROVAL LOCK).
- `agent/facades.rs` — the `spreadsheet_edit` result equals `fixtures/spreadsheet/edit_result.json`, which the run-evidence vitest reads (RECEIPT LOCK).
- `src-tauri/tests/vendor_locks.rs` — every IronCalc Base 0.8.3 or Calamine 0.40.0 file that differs from the published crate (`UPSTREAM-SHA256SUMS`) is in `PATCHES.md` with its modification notice (pdfium-render's twin: `packages/glasspdf`); `NOTICE` and `resources/pdfium/README.md` name the one PDFium release `scripts/vendor-pdfium.sh` pins, and no workflow pins its own.
- `contract_locks.rs`, GlassPDF: SDK and host corpora match byte for byte; every `[patch]` entry names the one pdfium-render fork, which only glasspdf-core depends on; `test-support` is dev-only; the reader's capability fields, handle-error kinds, history limits and e2e mock answers agree with Rust; `inspect` names PDF failures as `glasspdf-agent` does.
- `slides_contract_locks.rs` — a lock names every type `glassSlides.ts` exports (a name alone passes: give a new type a field or variant comparison); op tags match exactly across TypeScript, the pptx skill (its calls, `inspect` verify included, parse against live schemas and name only tools granted where slides are edited), the test-only pptx_edit oracle and the registry; locked routing files pair every quoted `pptx` with `pptm`/`potx`; host fixtures match the package; `packages/glassslides/docs` cite `test:`/`e2e:` proof (with the core's `tests/docs_claims.rs`).
- `contract_locks.rs`, GlassDocx: `glassDocxService.ts` reads and the e2e mock sends every capability/limit/structure field, every `GlassDocx*Request` field matches `lib/ipc/glassDocx.ts`, and the reader command, Workbench routing, `inspect` and `artifact_verify` agree on `.docx`/`.docm`; the source read stays raw bytes; `docx_op_locks.rs`: core op tags agree with schema, skill, summary and TS builders.
- `chart_render/bundle.rs` — the committed chart bundle (`src-tauri/assets/chart-render`) matches its frontend sources' hashes; after changing one, run `pnpm build:chart-bundle`.
- `gr/embed.rs` — `grEmbedders.ts` repeats the local embedder prefixes; no local id routes to the cloud (PREFIX LOCK).
- `lib/visualPlan.test.ts` — the plan bridge script's SHA-256 is the plan frame's only `script-src` source and is in the app CSP's `script-src` (BRIDGE HASH LOCK); `e2e/visual-plan-bridge.spec.ts` runs it under that CSP.
- `llm/local_embeddings.rs` — `fixtures/gr_shipped_embedding_spaces.json` locks stored-id parameters; change parameters only under a new id. Legacy Ollama weights remain unpinned.

## Security Rules

- API keys live in the OS credential vault when available, with encrypted local fallback.
- Trust policies and audit logs persist in SQLite; load them only after DB initialization.
- Any command that writes security state (trust policies, API keys, connector secrets) must return an error when persistence fails.
- Full-access project permission can bypass normal prompts, but destructive behavior still needs explicit code paths, traceability, and clear UI copy.
- `security/sandbox.rs` owns protected locations (credential folders, key files by name or extension): file tools are checked by path, shell/Python by command text, not process isolation.

## Release Gates

Signed Tauri release builds need green CI: desktop lint, typecheck, tests, build and E2E, plus Rust format check, Clippy `-D warnings` and Rust tests. Release preflight adds `cargo audit`, licenses and `evals/safety/run.py --release`; macOS tag builds must be signed and notarized (`docs/release/signing-setup.md`).

Release and updater links point to the canonical repository, `GlassWork-Enterprises/glasswork`.
