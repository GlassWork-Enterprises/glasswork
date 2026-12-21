# GlassPDF

An Apache-2.0 PDF engine for applications and agents. `glasspdf-core` opens
owned bytes or a reader, and exports bytes: it renders pages, extracts text
with stable anchors, searches, reads links, annotations, form fields and
page images (extracting one as a PNG), and applies typed edits (overlay,
form fill including combo and list boxes and radio groups, annotating,
removing or updating annotations, flattening, text watermarks, image stamps,
rotating, deleting, reordering, inserting blank and cropping pages,
redaction, split, merge and assemble) whose receipts report what the saved
output actually contains. A redaction passes only when extraction, raw-byte
and render checks all pass; text a font stores as glyph codes, or a shared
font keeping glyphs only the removed text used, leaves it `incomplete`. Its
rebuild drops document-level entries (outline, `/Info`, XMP, JavaScript,
attachments) but cannot remove a page's own entries, so a page carrying
`/PieceInfo`, `/Thumb`, `/AA` or its own `/Metadata` is refused. It never opens a path, publishes a version or authorizes a write;
the host does: an image stamp names an asset the host resolves through
`PdfHooks::resolve_asset`, which refuses by default. An image of a signature
is not a digital signature; GlassPDF cannot sign.

**Pre-1.0.** There is no semver guarantee below 1.0: any 0.x release may
change the Rust API, the wire contract or the TypeScript types, with a
changelog entry and migration notes. Old wire spellings stay readable, the
agent contract carries a version, and error kinds are the stable signal
([support policy](docs/support.md)). Nothing is published; GlassWork consumes
the crates and packages by path ([publication readiness](docs/publication.md)).

## Documentation

- [API and contracts](docs/api.md): the document type, reads, writes,
  transactions, verification, sessions and events, hooks, errors, limits,
  the agent tools, and the stated limits of the implementation.
- [Fidelity matrix](docs/fidelity.md): what each read and write keeps and
  loses.
- [Compatibility](docs/compatibility.md): what Apple's PDFKit shows of
  GlassPDF's outputs, and the platforms; Preview's window, Acrobat and
  Windows are `not run`.
- [Rendering](docs/rendering.md), [performance](docs/performance.md),
  [security](docs/security.md) and [accessibility](docs/accessibility.md).
- [Viewer packages](docs/viewer.md) and the [editor package](docs/editor.md).
- [Support policy](docs/support.md) and [publication readiness](docs/publication.md).

## Building

This directory is an independently buildable Rust workspace:

```sh
export GLASSPDF_PDFIUM_LIB_DIR=/dir/holding/libpdfium
cargo test --locked --workspace --all-features -- --test-threads=1
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo run --locked --manifest-path examples/consumer/Cargo.toml
python3 scripts/dependency-audit.py
python3 scripts/isolation-check.py
```

The independent W-9 check requires Poppler (`pdftoppm` on `PATH`, or set
`GLASSPDF_POPPLER_BIN` to it). It supplies the core's bundled Inter font as
an explicit fallback, then compares the filled field with the source:

```sh
cargo test -p glasspdf-core real_w9_fill_is_visible_in_poppler_with_a_known_font_fallback -- --ignored
```

## Binding PDFium

The core links no PDFium at build time. It binds the platform library
(`libpdfium.dylib`, `libpdfium.so` or `pdfium.dll`) at first use, in this
order:

1. the paths a host passes to `configure_library_candidates` (a file or a
   directory holding it) before the first PDF call;
2. `GLASSPDF_PDFIUM_LIB_DIR`;
3. `PDFIUM_DYNAMIC_LIB_PATH` (pdfium-render's own variable);
4. the system library search.

A failed bind is not cached. `GLASSPDF_DISABLE_PDFIUM=1` refuses every call
as `PdfErrorKind::BackendUnavailable`, bound or not. The crate owns the
process's one binding and the one lock every call takes: PDFium is
single-threaded, and no production caller ever holds or sees that lock. The
one exception is test code: the `test-support` feature (below) hands it to a
host's tests.

The tests need the library too: without it, each PDFium-backed test prints
`Skipping` or `UNVERIFIED` and passes (the skip names
`GLASSPDF_PDFIUM_LIB_DIR`), and the SDK workflow fails on any such line.
GlassWork's CI fetches the pinned pdfium-binaries release with its
`scripts/vendor-pdfium.sh`, which also requires the licence text of every
component the archive bundles. An application that ships PDFium ships those
licences with it: PDFium's BSD-3-Clause and its third-party components'.
Every local measurement in `docs/` used one macOS arm64 library, identified
by its SHA-256 (`df568fcd…`) because it carries no version string.

## Fixed decisions

- **Bytes at the engine boundary.** Hosts resolve paths, uploads and object
  references and authorize writes. The core opens bytes (or a reader) and
  exports bytes.
- **Retained fidelity.** The source bytes stay immutable. A change produces a
  new revision and verified output; an unsupported edit fails explicitly.
  Arbitrary PDF text reflow is never implied.
- **GlassPDF does not author documents.** It fills, overlays, annotates,
  organizes and assembles; it never lays out prose.
- **snake_case on the wire.** Every serialized type spells its fields in
  snake_case. Deserialization refuses unknown fields on transactions and
  edits, and still reads the camelCase spellings earlier versions wrote
  (`baseRevision`, `byteSize`, `contentHash`, an anchor's `pageNumber`), so
  an older manifest or caller keeps its revision guard.

## Layout

- `crates/glasspdf-core`: the engine. Its `fixtures/pdf/` holds the
  conformance corpus, its generator and the render goldens.
- `crates/glasspdf-agent`: the five canonical agent tools (`open_pdf`,
  `inspect_pdf`, `apply_pdf_edits`, `verify_pdf_edits`, `save_pdf`) behind
  `PdfToolServer`, with `tool_catalog()` generating their input schemas
  from the request types. Everything outside the core is a `PdfToolHost`
  capability: source resolution, authorization (the one policy point),
  passwords, image assets, OCR (`advertises_ocr`), publication and the
  audit trace. No request carries a password, and the trace redacts one a
  caller sends. Every edit is re-derived from its kept base before
  `save_pdf` publishes it: a failed replay publishes nothing, an incomplete
  one publishes as `incomplete`. `tool_catalog()` also gives each tool an
  output schema, and `tool-catalog.json` is its committed golden. The
  off-by-default `conformance` feature carries the keyless cassettes
  (`cassettes/*.json`: scripted calls over the corpus and their golden
  results) and the runner any adapter drives them through with its own
  `call`: the host serves the named corpus files and stamps the
  cassette's clock and ids (`CassetteHooks`), so only the identity of a
  revision PDFium wrote (its random trailer `/ID`, its build's byte size)
  is normalized. Re-record goldens with `GLASSPDF_UPDATE_GOLDENS=1` and
  read the diff. `McpSession` serves the same tools over MCP
  (request/response, transport-neutral: the host passes each JSON-RPC
  message to `handle`): `structuredContent` is the tool's result, a render's
  PNG travels once as an `image` content block beside the result's text
  without the base64, and a refusal is `isError` with `{"error": {"code",
  "message"}}` as text and no `structuredContent` (MCP clients validate that
  against the output schema even on an error). Every cassette replays
  through it to the same goldens. GlassWork's agent uses the five tools
  through its own policy adapter (`apps/desktop/src-tauri/src/agent/glass_pdf_tools.rs`),
  which replays the same cassettes; `pdf_edit` is retired there.
- `crates/glasspdf-cli`: the `glasspdf` binary (internal, unpublished), a
  filesystem adapter with no document semantics of its own. `inspect`,
  `render`, `content`, `apply` and `verify` run on the core: `apply` needs
  the exact `base_revision` `inspect` prints, re-derives the edit before
  writing and writes only a new file. Both exit 0 only when the output
  verifies and 3 when a check could not run (`apply` has then written the
  output, reported `incomplete`); `verify` exits 2 when it fails. Both
  refuse (exit 1, `unsupported`) a transaction the core cannot re-derive,
  a non-overlay edit whose checks address pages before an edit that moves pages,
  where `save_pdf` over MCP publishes it `incomplete`: apply such edits as
  separate transactions. Overlay checks follow their pages through later
  reorders, insertions and deletions. `tools` prints `tool-catalog.json`. `mcp --root
  DIR` serves the five tools as newline-delimited JSON-RPC on stdio (a
  line of at most 8 MiB) through `McpSession`, over a host that resolves
  only relative references inside DIR (absolute ones refused, symlinks
  followed, then checked), publishes only new `.pdf` files
  (`<stem>_vNN.pdf` beside the source, or a new name the call gives) and
  writes each trace as a JSON line on stderr, a render's PNG replaced by
  its byte size and SHA-256. A password comes only from the environment
  variable `--password-env NAME` names, never from argv.
  A direct `apply` resolves no `stamp_image` asset; over MCP the host
  resolves PNG and JPEG files inside DIR. Every cassette replays through
  this host to its golden.
- `src/`, `package.json`: `@glasswork/glasspdf`, the TypeScript types
  (`./types`, camelCase) and the wire shapes with explicit mappers (`./wire`).
  `tests/types.test.mjs` (`pnpm --dir packages/glasspdf test`) locks both to
  the core: every serialized core type is typed or named as untyped with a
  reason, and every field, variant, op, union tag and payload type name must
  match. It compares names, not field types. Its Rust parse fails closed: a
  shape or serde rule it cannot read (a rename, skip or flatten, a
  two-payload variant) fails the lock instead of passing unread.
- `vendor/pdfium-render`: pdfium-render 0.9.1 with nine narrow GlassWork
  additions and three fixes, under MIT (`vendor/pdfium-render/PATCHES.md`).
  `vendor/pdfium-render/upstream/` drafts each change as a patch against the
  published crate, with pull-request text; none has been sent.
  This workspace patches crates.io's pdfium-render to it, so does GlassWork,
  and each workspace that links `glasspdf-core` must do the same until the
  patches land upstream: crates.io cannot carry a `[patch]`.
- `glass-tabular` (the table-capture contract) comes from the sibling
  `packages/glassdocx` workspace by path, and inherits that workspace's
  package metadata, so a copy of this tree needs that workspace root too,
  and glass-tabular must publish before glasspdf-core can.
- `examples/consumer`: a clean-room consumer, its own Cargo project, that
  opens, inspects, renders, edits, verifies and exports the fixtures through
  the public API only, then drives the five agent tools through
  `PdfToolServer` with a host of its own and again through `McpSession`,
  and prints one JSON summary. It exits 2 with
  `UNVERIFIED` when PDFium is not bound. Extend it with each new public
  capability.
- `scripts/isolation-check.py` copies this workspace, glass-tabular and the
  GlassDocx workspace root (nothing else) to a temporary directory, checks
  that the consumer depends on (in cargo's resolved graph) and names no crate
  but glasspdf-core, glasspdf-agent and serde_json, and runs the tests and the consumer
  there. `scripts/dependency-audit.py` checks the license of every crate
  `Cargo.lock` resolves and that the consumer's lock stays within it, and
  prints the audited crates as JSON.

The `test-support` feature compiles `glasspdf_core::testing`, helpers a host
shares with the core's tests, the PDFium lock among them. It is not API, and
a host enables it for its tests only (GlassWork's contract lock
`glasspdf_test_support_is_enabled_for_tests_only`).

The `schema` feature derives `schemars::JsonSchema` (0.8) for every wire type
and adds `pdf_operation_schema`, the JSON Schema of one edit generated from
the types `apply` deserializes. The lock `every_public_wire_type_derives_schema`
keeps each new wire type in it.
