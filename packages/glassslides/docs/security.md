# GlassSlides security

- **Bounded input.** Container caps are named constants (`MAX_SOURCE_BYTES`
  128 MiB, `MAX_PARTS`, `MAX_PART_BYTES`, `MAX_EXPANDED_BYTES`): oversized or
  zip-bomb-shaped inputs are refused before expansion. The desktop host also
  pre-checks `MAX_SOURCE_BYTES` before reading a file into memory.
- **No active content execution.** Macros/VBA are preserved as opaque bytes;
  nothing in the core interprets them. The preview never fetches external
  resources; text is XML-escaped before SVG rendering (injection-tested).
- **No host access.** The core never opens paths, sockets, or processes
  (`tests/boundary.rs` locks this). Fonts are bundled (`assets/fonts/`:
  Inter, Carlito and Liberation under the OFL, Caladea under Apache-2.0); no
  system font loading. An SVG embeds only the faces it draws.
- **Atomic admission.** `EditSession::apply_if` refuses over-budget or
  failed-verification candidates before the document, history, redo stack,
  or event journal changes — a refused edit leaves no trace to inspect.
- **Stale guards.** Transactions name a base revision; a stale revision or
  anchor is refused, never force-applied.
- **Host responsibilities** (GlassWork, above the core): file sandboxing,
  version placement, source-overwrite refusal, audit, and the agent tool
  byte budget (`PPTX_EDIT_BYTE_BUDGET` in `pptx_tools.rs`).
- **MCP root confinement** (`glassslides mcp --root`, an internal adapter):
  every source, picture and destination resolves through its symbolic
  links before the root check, at authorization and again just before
  publication; saves never replace a file; request lines are bounded at
  2 MiB; the audit file must not be a link
  (`test:an_mcp_session_refuses_paths_that_escape_its_root`). The check and
  the publication are separate steps, so a process that can rename
  directories inside the root between them can still redirect a save: the
  root is the trust boundary, not a sandbox.

## Reporting

Report suspected vulnerabilities privately, as GlassWork's
[security policy](https://github.com/GlassWork-Enterprises/glasswork/blob/main/SECURITY.md) describes: through GitHub private vulnerability
reporting or to security@glasswork.app. Do not put sensitive decks in fixtures
or public issues.
