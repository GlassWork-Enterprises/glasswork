# Alpha compatibility and support policy

The current package line is 0.1.0, Apache-2.0. A minor pre-1.0 release may change the
public Rust API or wire contract only with a changelog and migration notes. Patch
releases preserve the documented wire contract. The agent transcript contract has
an explicit version; replay fixtures gate changes. Do not replay a transcript under
an unrecognized contract version or silently reinterpret an old operation.

Supported development targets are the Rust stable toolchain on macOS, Windows and
Linux. CI compiles and tests these targets. It also compiles, without running
tests, the workspace on the `rust-version` its `Cargo.toml` declares.
The TypeScript packages build and test on Node 22.11.0 (the workspace floor) and
Node 24. The browser tests run in Playwright's Chromium on Linux and its WebKit on
macOS. That WebKit is Playwright's own build, the same engine family as WKWebView
but a different revision from the system WebKit that GlassWork's webview runs, so
a WebKit pass is not a GlassWork webview result. Native Microsoft Word is a separate
manual interoperability oracle, not a CI dependency. No browser engine, Word runtime
or proprietary font is linked into the core.

Release gates include all Rust tests, Clippy, formatting, package isolation, CLI/MCP
conformance, dependency license audit, browser keyboard/selection/layout tests, real
file rendering evidence, and the current Word interoperability matrix. Performance
budgets in the real corpus and deep-revision tests remain executable gates.

Pack the three npm packages with pnpm, never npm. In the workspace, their `browser`
condition points at TypeScript source so the desktop runs without a build step.
`pnpm pack` replaces `workspace:` ranges with versions and swaps in
`publishConfig.exports`, which never point at TypeScript source. `npm pack` and
`npm publish` from a package directory do neither, so they would ship `workspace:*`
dependencies and exports to missing TypeScript files. Nothing stops an `npm publish`
from a package directory: the packed-package gate
(`pnpm --dir packages/glassdocx-viewer test:package`) packs with pnpm and checks only
what pnpm produces. The release workflow therefore publishes the tarballs that gate
packed and checked, never a package directory.

A 1.0 support claim additionally requires the declared fidelity/accessibility matrix,
measured performance evidence, an agreed support contact, and actual external
integrations. Internal sample consumers must not be counted as third-party adoption.
Public package/repository publication and external adoption are tracked separately
from implementation and local conformance.

## Releasing

The five crates and three npm packages share one version. The workspace
`Cargo.toml`, the three `package.json` files, and every dependency on a workspace
crate must name that exact version: the crates themselves, `examples/consumer`,
GlassWork's `apps/desktop/src-tauri/Cargo.toml`, and the GlassSlides workspace and
`glassslides-core` manifests, which take glass-opc. `CHANGELOG.md` must have a
section for it.

`python3 scripts/release-gates.py` fails when those versions disagree or the
changelog has no section. It also runs two launch gates, which warn until
`--publish` makes them failures: the version's changelog heading must carry the
release date (`## [0.1.0] - YYYY-MM-DD`), and `security.md` must name a disclosure
email address or https URL under `## Reporting a vulnerability` and no longer say
the contacts must be verified. The gate sees only that an address or URL is there,
not that anyone answers it. The SDK CI runs these gates on every GlassDocx pull
request.

`bash scripts/release-dry-run.sh`, run from this directory, rehearses a release
and publishes nothing. It runs the gates, lists each crate's files, and runs
`cargo publish --workspace --locked --dry-run`. That command builds every crate
from its `.crate` file in dependency order: glass-opc, glass-tabular,
glassdocx-core, glassdocx-agent, glassdocx-cli. The script then refuses a `.crate`
over crates.io's 10 MB limit, runs the packed-package gate, and runs
`npm publish --dry-run` on each tarball that gate checked. `--offline` packages and
builds the crates without asking crates.io whether the versions already exist, and
says so. `--publish-gates` makes the launch gates fail.

The GlassDocx release workflow (`.github/workflows/glassdocx-release.yml`) runs
only when someone dispatches it by hand. Every dispatch runs the whole GlassDocx
SDK workflow (Rust tests, Clippy, formatting, package isolation, the dependency
audit, and the TypeScript and browser tests) and the dry run, with
`--publish-gates` when `publish` is set. With `publish` set to true on main, a third
job publishes after both pass and a required reviewer of the `glassdocx-release`
environment approves. That job holds the tokens, so it installs and builds
nothing: it publishes the npm tarballs the dry run checked, skipping versions npm
already has, and then runs `cargo publish --workspace --locked --no-verify`. The
owner creates that environment, its reviewers, and its `CARGO_REGISTRY_TOKEN` and
`NPM_TOKEN` secrets. The workflow does not check the manual release gates: the
real-file rendering evidence and the Word interoperability matrix.

No dry run can prove that the publisher owns the five crate names, that the
crates.io token may publish new crates, or that the npm account may publish under
`@glasswork`; the publish job checks only that `npm whoami` succeeds. Check all
three before the first publish. If a registry refuses anyway and no crate went
out, rerun the job: it skips published npm versions. If some crates went out,
`cargo publish --workspace` would stop at the first one that exists, so publish
the rest by hand, in the order above, with `cargo publish -p <crate> --locked`.
Once glass-opc is on crates.io, GlassSlides releases depend on the
published crate as well.

## Repository layout decision

Undecided. No split scripts exist, and none should be written before the owner
decides, because `git filter-repo` output is not deterministic: a split is a
one-time, reviewed operation. Three questions remain.

1. **Where GlassDocx lives.**
   - *Stay in `GlassWork-Enterprises/glasswork` under `packages/`.* Nothing
     moves; the manifests and the release workflow already assume this. SDK
     issues and history share the application repository.
   - *Move to its own repository (name to choose).* Before the first publish,
     `repository` in the workspace `Cargo.toml` and each `package.json` must
     change, because every published version keeps the URL it shipped with. The
     release workflow moves, and the release gates' GlassWork and GlassSlides
     manifest checks and the packed-package gate's sibling paths change with it.
     `packages/glassdocx/.github/workflows/ci.yml` becomes the root CI. GlassWork
     then depends on published versions instead of paths, and its byte-for-byte
     corpus lock (`contract_locks.rs`) needs a copy it can still read.
2. **Where glass-opc lives.** glassslides-core depends on it by path.
   - *With GlassDocx:* a glass-opc change ships in a GlassDocx release before
     GlassSlides can use it.
   - *In its own repository:* both engines take published versions, which adds
     a third release train.
   - *In the GlassWork repository:* GlassWork keeps path dependencies, and a
     split GlassDocx takes the published crate.
3. **Where the viewer and editor npm packages live:** with the Rust workspace,
   or in GlassWork.

npm provenance, which the release workflow requests, needs the publishing
repository to be public and to match each `package.json` `repository.url`.
