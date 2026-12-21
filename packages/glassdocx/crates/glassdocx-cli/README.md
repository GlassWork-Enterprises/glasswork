# glassdocx-cli

Command-line interface for GlassDocx: retained-document inspection and
editing plus a capability-scoped MCP server over the canonical agent tools.

The CLI owns source resolution, policy, and publication — the engine stays
bytes-in/bytes-out. Useful for scripting, conformance runs, and driving the
same five tools (`open_docx` … `save_docx`) that applications and agents use.
`glassdocx conformance` runs the conformance kit against an in-memory reference
host (`docs/conformance.md` in the workspace root).

Part of the [GlassDocx](../../README.md) workspace. Apache-2.0.
See `docs/api.md` in the workspace root.
