# glassslides-cli

An internal, unpublished command-line adapter over `glassslides-core` for
scripts, CI and conformance runs. It owns path policy and publication; the
engine stays bytes-in, bytes-out. Native PowerPoint rendering is unverified:
`render` draws GlassSlides' own preview, and `verify` replays an edit through
the core, never PowerPoint.

```sh
glassslides inspect FILE
glassslides create SPEC.json OUTPUT.pptx
glassslides apply SOURCE TRANSACTION.json OUTPUT
glassslides verify SOURCE TRANSACTION.json OUTPUT
glassslides render FILE SLIDE_INDEX [--png WIDTH OUTPUT.png]
glassslides search FILE QUERY [--limit N]
glassslides tools
glassslides mcp --root DIRECTORY
```

Each command prints JSON on success, and a message on stderr with exit
status 1 on refusal.

- `inspect` prints `{revision, descriptor}`. Pass the `revision` as a
  transaction's `base_revision`.
- `create` reads a JSON array of `{title, bullets, notes}` slides and writes a
  new `.pptx`.
- `apply` applies a `SlidesTransaction` (the operations in
  [docs/api.md](../../docs/api.md)) and prints `{output, receipt}`. It refuses
  a stale `base_revision`, a transaction that changes nothing, an output that
  already exists, a source that changed before publication, and an output
  whose extension is not the format the package declares in
  `[Content_Types].xml` (a `.pptm` stays `.pptm`, and a misnamed source does
  not decide). Before writing, it replays the transaction and checks the
  replay reproduces the output bytes.
- `verify` replays a transaction against its source and checks it reproduces
  the output's bytes, and refuses an output whose extension is not the format
  its package declares, as `apply` does. It prints `{semantic_verified: true,
  rendered_verified: false, receipt}`: nothing renders the deck in
  PowerPoint.
- `render` prints a slide's `SlideRender` (SVG, text fit, faces), or with
  `--png` writes a raster from 320 to 1920 pixels wide. `SLIDE_INDEX` is
  zero-based.
- `search` prints `{hits}`, at most `--limit` (1 to 200, default 200).
- `tools` prints the `glassslides-agent` tool catalog: each tool's name,
  description and input schema.
- `mcp --root DIRECTORY` serves those five tools to an MCP client on stdin
  and stdout, one JSON-RPC message per line of at most 2 MiB; a longer line
  ends the session. Every source, picture and destination is a reference
  joined to the root and resolved through its symbolic links, at
  authorization and again just before publication, so `..`, an absolute
  path or a link that leads outside the root is refused. `save_pptx`
  without a destination publishes the source's next free `_vNN` sibling
  (the source counts as v1, so the first save of `deck.pptx` is
  `deck_v02.pptx`); a newly created deck needs a destination. Output
  references are relative to the root, so a client can open them again. A
  save refuses an existing name and a source that changed since it was
  opened. Each tool call appends one trace line to
  `.glassslides-audit.jsonl` in the root, which must not be a link.

Sources must be `.pptx`, `.pptm` or `.potx` files of at most 128 MiB; JSON
input is read up to 2 MiB, so a picture inside an `insert_image` operation
travels as a JSON byte array within that bound. Outputs are written to a
staging file beside the target and hard-linked into place, so an existing
file is never replaced. The confinement check and the publication are two
steps: a process that can rename directories inside the root between them
can still redirect a save, so the root is the trust boundary.

Apache-2.0. Part of the [GlassSlides](../../README.md) workspace.
