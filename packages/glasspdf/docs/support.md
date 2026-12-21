# Support policy (pre-1.0)

GlassPDF's crates (`glasspdf-core`, `glasspdf-agent`) and TypeScript packages
(`@glasswork/glasspdf`, `@glasswork/glasspdf-viewer`,
`@glasswork/glasspdf-editor`, `@glasswork/paged-surface`) are at 0.1.0 under
Apache-2.0. None is published; GlassWork consumes them by path. The CLI
(`glasspdf-cli`) is internal and set `publish = false`.

## No semver guarantee below 1.0

Until 1.0, any 0.x release may change the public Rust API, the wire contract
or the TypeScript types. Each change that breaks a caller ships with a
changelog entry and migration notes. Three things hold within a 0.x line:

- **Old wire spellings stay readable.** Deserialization still reads the
  camelCase names earlier versions wrote (`baseRevision`, `byteSize`,
  `contentHash`, an anchor's `pageNumber`), so an older manifest keeps its
  revision guard.
- **The agent contract is versioned.** `glasspdf-agent::CONTRACT_VERSION`
  (1 today) and the committed `tool-catalog.json` change together, and the
  keyless cassettes replay against the goldens on every change. Do not replay a
  transcript under a contract version you do not recognize.
- **Error kinds are the stable signal.** Match on `PdfErrorKind` or the
  agent's error code; messages may be reworded.

## Supported targets

| Target | Status |
|---|---|
| macOS arm64 | Built and tested locally on every change, PDFium-backed |
| Linux x64, macOS arm64 (CI) | The SDK workflow's matrix; it runs in CI on push and pull request |
| Windows x64 | Not supported: out of scope, a commented row in the workflow |
| Rust | Stable, 1.88 or newer (`rust-version`) |
| PDFium | Bound at run time, not linked; the release `scripts/vendor-pdfium.sh` pins (see the README's binding guide) |

## Release gates

The SDK workflow (`.github/workflows/glasspdf-sdk.yml`) runs, with PDFium
bound: every workspace test with `--test-threads=1`, failing on any `Skipping`
or `UNVERIFIED` line; Clippy with `-D warnings`; the clean-room consumer; the
isolation check; the dependency license audit; the TypeScript type lock and
package builds; and the viewer's browser and packed-tarball tests. GlassWork's
own CI adds its contract locks and its real-dylib PDF gates.

## What a 1.0 needs

1.0 means a stable API and a support promise, and it needs evidence first:

- the native-viewer matrix with Preview's own window observed, and Acrobat
  and Windows run or declared out of scope for 1.0
  ([compatibility](compatibility.md));
- the donated corpus rows (a flat broker form, a real scan, a long file, an
  annotated file from another writer, a file signed by signing software)
  measured ([fixtures README](../crates/glasspdf-core/fixtures/pdf/README.md));
- the publication blockers resolved ([publication](publication.md)),
  including how `glasspdf-core` ships without the pdfium-render `[patch]`;
- an agreed support contact, and integrations by someone other than
  GlassWork. The clean-room consumer, the CLI and the MCP server are internal
  conformance consumers, not adoption.

## Reporting

File issues on the canonical GlassWork repository,
`GlassWork-Enterprises/glasswork`. Report a suspected vulnerability privately
([security](security.md)). Never attach a document holding personal or
account data; the corpus README says how to donate a file safely.
