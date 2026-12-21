# Optional native embedding runtime

GlassWork builds a small, dedicated `llama-server` from llama.cpp **b11475**,
commit `7e8324f5feba1d8be3f966e1791e84107e40cdd7`, for **Apple Silicon on
macOS 13.3 or later**. It runs out of process so its ggml symbols cannot
collide with the application's voice runtime. Model weights are downloaded
separately when the user requests a download in the embedder picker; they never enter
this directory or the installer.

This runtime does not support Intel Macs, Windows, or Linux. The main app
retains its existing universal macOS target and minimum OS. Its runtime
capability check determines whether the optional embedder is available.

## Build and verify

From the repository root on an Apple Silicon Mac with Xcode command-line
tools, CMake, Python 3, and curl:

```sh
bash scripts/vendor-llama.sh aarch64-apple-darwin resources/llama/aarch64-apple-darwin
bash scripts/vendor-llama.sh --verify resources/llama/aarch64-apple-darwin
bash scripts/vendor-llama.sh --check-contract
```

The script owns the release, source commit, source archive size and SHA-256.
It fetches the commit-addressed source archive from the official
`ggml-org/llama.cpp` repository, verifies its 37,921,915 bytes and digest
`9fd78ccbe794b3f5e5a98975cb580abe2e104b982a4573ff74aa272198283bc8`, and builds
only the server target. A third argument supplies a previously downloaded
source archive with the same mandatory size/hash checks. `LLAMA_BUILD_JOBS`
controls parallel compilation (default two). Unsupported target triples
return successfully before invoking Python or accessing the network.

The important explicit build settings are:

- arm64 architecture, macOS deployment target 13.3, `GGML_NATIVE=OFF` so
  the build does not specialize CPU instructions for the build machine.
- Release optimization, shared libraries, Metal with its library embedded,
  and Apple's Accelerate BLAS backend.
- Both `LLAMA_BUILD_UI` and `LLAMA_USE_PREBUILT_UI` disabled. The generated
  header must leave `LLAMA_UI_HAS_ASSETS` undefined; no npm build or external
  UI download occurs.
- OpenSSL, RPC, OpenMP, subprocess tools, tests, example programs, and the
  unified CLI app disabled. The embedding host owns model downloads and
  starts the server on its authenticated local endpoint.

The official prebuilt release embeds an unused web UI with additional
attribution requirements. It is useful as an evaluation reference, but it
is **not** the binary this script stages or release CI distributes.

## Runtime closure and notices

The directory contains `llama-server`, `libllama-server-impl.dylib`, the
versioned `libllama-common`, `libllama`, `libmtmd`, `libggml`, `libggml-base`,
`libggml-cpu`, `libggml-blas`, and `libggml-metal` libraries, and their normal
major-version/unversioned symlink aliases. No unrelated CLI executable is
copied. `otool -L` checks the complete transitive dependency set; only the
allowlisted bundled libraries and Apple system libraries/frameworks are
permitted. `lipo` verifies each Mach-O is arm64.

`LICENSE` preserves the source's ggml MIT license. `licenses/` preserves
the pinned standalone notices for nlohmann JSON, cpp-httplib, rotate-bits,
SHA-256 and xxHash, plus verbatim license-bearing comment blocks from the
compiled stb_image, miniaudio, SHA-1, base64 and llamafile sources. YaRN's
source copyright notice is retained beside its declared MIT terms. The
subprocess header's notice is retained conservatively although subprocess
support is disabled. Notice outputs have explicit hash checks. See the root
`NOTICE` for the corresponding attribution.

Build-tree library search paths are replaced with `@loader_path` in every
Mach-O before staging. The files receive fresh ad-hoc signatures so they can
run from a relocated directory during development. The verifier checks
these paths and every binary's actual minimum OS, not just the CMake flags.

`BUILD-INFO.json` records the source digest, complete CMake flags, compiler
identity, post-link operations, and pre-release-signing SHA-256 for every
executable/library in the closure. The verifier checks those hashes before
Developer ID signing. That signing step changes Mach-O bytes, so use
`codesign --verify` afterward; the manifest retains the build input hashes.

The release workflow stages and verifies this directory on the macOS job,
then signs actual dylib files and the server with the application's Developer
ID identity before Tauri bundles them. `tauri.macos.conf.json` uses the
`bundle.macOS.files` directory copier, preserving symlink aliases at
`Contents/Resources/resources/llama/`. The ordinary Tauri resource glob would
dereference each alias and duplicate the library bytes. This follows the
[Tauri 2.10 macOS directory-copy implementation](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-bundler/src/bundle/macos/app.rs)
and its [symlink-preserving filesystem helper](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-bundler/src/utils/fs_utils.rs).
The main app's existing deep-signature
check and notarization gates remain required. This script's local success
does not demonstrate a signed/notarized installer or compatibility on every
supported macOS version.

All generated directories, binaries, aliases, notices, and build manifests
are ignored by Git. This README remains committed so the directory exists
for ordinary macOS development without downloading or building an embedding
runtime. Other platforms do not bundle this macOS-only directory.
Cargo/build.rs never invokes this script.

One local arm64 build produced 20,916,848 bytes of actual executable/library
content. A tar+gzip of the complete staged directory preserving aliases was
6,146,102 bytes; dereferencing the aliases increased it to 16,203,251 bytes.
These are closure measurements, not an installer-size delta. The signed
universal application and DMG must still be measured in release CI.
