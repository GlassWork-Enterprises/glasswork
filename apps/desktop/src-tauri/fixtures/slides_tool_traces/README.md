# GlassSlides tool traces

Recorded canonical tool workflows, one per operation family, that every
adapter replays: `glassslides-agent`'s conformance test, GlassWork's live
host adapter (`agent/glass_slides_tools.rs`), the `glassslides` CLI's
`create`, `apply` and `verify` commands, and its `mcp` server. GlassWork also
runs every typed edit (transaction) the retired `pptx_edit` can express
through it, kept only under test as an oracle, and requires the same output
bytes. `pptx_edit`'s exact `replacements` mode, a run-preserving find and
replace, has no canonical operation, so nothing compares it.

Each `<family>.json` holds:

- `session_id`: the handle namespace. A replay builds its server with this id,
  so `pptx_id`s and inspection cursors repeat exactly.
- `sources`: the fixture decks a trace opens, referenced by file name. They
  come from `glassslides-core/fixtures/slides/` or its locked host copy.
- `assets`: picture bytes a trace references by name.
- `traces`: each call's `contract_version`, `tool`, `request` and `result`, in
  order. A refusal's result is `{"error": {...}}`. Every save names a relative
  `destination`, so each host publishes the same name.

Every adapter replays the requests in order on a fresh server and must
return each recorded result; a host that reports absolute output paths
compares them under its root. Every saved package must have the recorded
revision (size and SHA-256).

## Regenerating

Never edit a trace by hand. From `packages/glassslides`:

```sh
cargo run --locked -p glassslides-agent --example record_tool_traces -- \
    crates/glassslides-agent/tests/fixtures/slides_tool_traces \
    ../../apps/desktop/src-tauri/fixtures/slides_tool_traces
```

writes both copies. `slides_contract_locks.rs` requires the GlassWork copy in
`apps/desktop/src-tauri/fixtures/slides_tool_traces/` to match this directory
byte for byte, this README included. A core change that alters a result fails
every replay until the traces are regenerated.
