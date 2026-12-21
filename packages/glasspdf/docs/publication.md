# Publication readiness

Nothing is published. Publishing a crate or an npm package, creating a
repository and opening upstream pull requests are outward acts the GlassWork
maintainers decide on. This page records the offline dry runs of 2026-10-01
and what blocks a real release. Their raw outputs are GlassWork run records
kept outside this repository.

## Dry runs

| Command (offline) | Result |
|---|---|
| `cargo package --list -p glasspdf-core --offline --allow-dirty` | Exit 0; 80 files, 2.2 MB on disk: sources, the corpus fixtures and goldens, the IRS W-9, the one-off files, Inter and its OFL licence, LICENSE, NOTICE, the workspace README, `examples/redaction_census.rs`, `tests/vendor_lock.rs` |
| `cargo package --list -p glasspdf-agent --offline --allow-dirty` | Exit 0; 23 files: sources, the six cassettes, `tool-catalog.json`, tests |
| `cargo package --list -p glasspdf-cli --offline --allow-dirty` | Exit 0; 11 files (`publish = false`) |
| `cargo package -p glasspdf-core --offline --allow-dirty` (with and without `--no-verify`) | Exit 101: `no matching package named glass-tabular found` in the crates.io index |
| `pnpm pack --dry-run` in `packages/glasspdf` | Exit 0; `dist/types.*`, `dist/wire.*`, `src/types.ts`, `src/wire.ts`, `package.json`, `README.md` |
| `pnpm pack --dry-run` in `packages/glasspdf-viewer` | Exit 0; `dist/` and `src/` for `geometry`, `index`, `selection`; `package.json`, `README.md` |
| `pnpm pack --dry-run` in `packages/glasspdf-editor` | Exit 0; `dist/` and `src/` for `index`, `review`, `transactions`; `package.json`, `README.md` |
| `pnpm pack --dry-run` in `packages/paged-surface` | Exit 0; `dist/index.*`, `src/index.ts`, `package.json`, `README.md` |
| `pnpm pack` of `glasspdf-viewer` into a scratch directory | `workspace:*` dependencies become `0.1.0` in the packed `package.json` |

## Blockers

1. **crates.io cannot carry the pdfium-render `[patch]`.** `glasspdf-core`
   relies on twelve changes the fork makes to pdfium-render 0.9.1. A published
   crate resolves crates.io's pdfium-render, which lacks them, and fails to
   compile. Either upstream the changes and wait for a release (drafts in
   `vendor/pdfium-render/upstream/`), or publish the fork under its own
   crate name and depend on that. This is the decision 1.0 waits on.
2. **glass-tabular publishes first.** It lives in the GlassDocx workspace and
   inherits that workspace's package metadata. The verifying package build
   fails on it today (above). Order: glass-tabular, then `glasspdf-core`,
   then `glasspdf-agent`.
3. **The crates' own tests cannot run from the package.**
   `glasspdf-core/tests/vendor_lock.rs` reads `../../vendor/pdfium-render`,
   and `glasspdf-agent`'s tests and cassettes read
   `../glasspdf-core/fixtures/pdf`; neither path ships. Exclude those tests
   from the package, or ship what they read.
4. **Names and scope are unverified.** Whether `glasspdf-core` and
   `glasspdf-agent` are free on crates.io, and who owns the `@glasswork`
   npm scope, needs a network check and an account.
5. **The npm packages carry no licence text.** Each `package.json` says
   `Apache-2.0`, but no package directory holds a LICENSE (or NOTICE) file,
   so none is packed.
6. **npm packs whatever `dist/` exists.** `dist/` is gitignored and no
   package has a `prepack` build, so a pack without a fresh build ships stale
   or missing output.
7. **The `browser` export points at TypeScript source** (`./src/*.ts`).
   GlassWork's Vite build relies on it; a consumer whose bundler does not
   compile TypeScript would fail. Drop it from the published exports or
   build it.
8. **The packed READMEs point outside the package.** `@glasswork/glasspdf`
   packs the Rust workspace's README, which explains cargo, not the
   TypeScript types; `glasspdf-core` packs the same file, and its links into
   `docs/` do not resolve from either package.
9. **PDFium is not shipped.** A consumer supplies the library and its
   licences: PDFium's BSD-3-Clause and the third-party components the
   pdfium-binaries archive bundles. The README's binding guide says how to
   bind it; GlassWork's `scripts/vendor-pdfium.sh` fetches the pinned
   release and requires one licence text per bundled component.
10. **The fixtures ship in the crate.** They are redistributable (original
    Apache-2.0 data, a public-domain W-9, Apache-2.0 one-off files whose RTL
    export embeds OFL Noto subsets) and the whole package is 2.2 MB on disk,
    under crates.io's 10 MB `.crate` limit
    ([Cargo book](https://doc.rust-lang.org/cargo/reference/publishing.html)),
    but every consumer downloads them. Decide whether the published crate
    includes them. Inter (OFL 1.1, 411,640 bytes) must ship either way: the
    core embeds it to draw overlay text.
