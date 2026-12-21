# glassslides-agent

The canonical GlassSlides agent tools: `open_pptx`, `inspect_pptx`,
`apply_pptx_edits`, `verify_pptx_edits` and `save_pptx`, revision-bound and
replayable, over `glassslides-core`. A host supplies authorization, source
and picture resolution, publication and audit through `SlidesToolHost`; the
crate never touches the filesystem or the network. `McpSession` serves the
same tools over a transport-neutral MCP JSON-RPC lifecycle; the
`glassslides mcp --root` command supplies its stdio transport and a
root-confined host.

It is an internal adapter and is not published. Native PowerPoint rendering
is unverified: `inspect_pptx`'s `render` kind draws GlassSlides' own preview,
and `verify_pptx_edits` replays an edit through the core, never PowerPoint.
GlassWork's agent edits decks with these five tools through its own policy
adapter (`agent/glass_slides_tools.rs`); they replaced `pptx_edit`.

See [docs/api.md](../../docs/api.md#agent-tools-glassslides-agent) for the
contract, and `tests/conformance.rs` for the workflow it guarantees.
`tests/fixtures/slides_tool_traces` holds recorded workflows that this
crate, the CLI, its MCP server and GlassWork all replay; its README says how
to regenerate them.

Apache-2.0. Part of the [GlassSlides](../../README.md) workspace.
