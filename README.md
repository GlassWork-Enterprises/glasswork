<div align="center">

# GlassWork

### Your transparent, model-agnostic AI workmate

**Open source. Bring your own model keys or run models locally.**

[![Latest Mac beta](https://img.shields.io/github/v/release/GlassWork-Enterprises/glasswork?display_name=tag&label=Mac%20beta&sort=date)](https://github.com/GlassWork-Enterprises/glasswork/releases/latest)

[Getting Started](docs/getting-started.md) | [Docs](docs/) | [Releases](https://github.com/GlassWork-Enterprises/glasswork/releases) | [Contributing](CONTRIBUTING.md)

</div>

> **Research preview.** Expect rough edges and breaking changes; 1.0.0 is reserved for a stable product. Keep backups of files you let it edit, and [report what breaks](https://github.com/GlassWork-Enterprises/glasswork/issues).

## What Is GlassWork?

GlassWork is a Tauri desktop app for running AI work with the model provider you choose. It has two surfaces:

- **Workroom**: for delegating work to your AI agents. Four modes: Work (for office work); Code (a minimalist harness for coding tasks); Grounded Research (source ingestion > local embedding models > source-grounded answers with citations); and Plan mode. 
- **Workbench**: for working hand-in-hand with your AI agents inside spreadsheets, documents, slides and other file types.

GlassWork needs no account. Bring your own model-provider API key, and the app calls that provider and the provider bills you; or run a local model through Ollama for free. Local models are large downloads; see [LLM Providers](docs/providers.md#recommended-models-by-hardware).

Provider keys and connector secrets are saved only in the OS credential vault. Linux requires `secret-tool` and an unlocked Secret Service keyring for credentials. See [Safety](docs/safety.md).

## Installation

Download the public beta for Mac from [GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases/latest). Open the `.dmg` and drag GlassWork to Applications. You need no account. Connect your own provider key, or use local models through [Ollama](https://ollama.com/download). This is beta software, so keep backups of the files you work on.

| Platform | Package | Status |
| --- | --- | --- |
| Apple Silicon Mac | Signed, notarized universal `.dmg` | Public beta. Requires macOS 13+; Apple Silicon recommended. Intel and Ventura are not yet verified. |
| Windows x64 | — | Not in the beta. |
| Linux x64 | — | Not in the beta. |

### Build from source

Prerequisites:

- Node.js 22.11.0 or newer, with Corepack (it supplies the pinned pnpm).
- Rust stable, installed with [rustup](https://rustup.rs/).
- CMake, to compile the bundled whisper.cpp speech-to-text engine.
- Tauri's [platform prerequisites](https://tauri.app/start/prerequisites/): Xcode Command Line Tools on macOS, WebView2 on Windows, WebKitGTK on Linux.
- Linux only: the ALSA and Speech Dispatcher development packages (`libasound2-dev` and `libspeechd-dev` on Debian and Ubuntu).

```bash
git clone https://github.com/GlassWork-Enterprises/glasswork.git
cd glasswork
corepack pnpm install
corepack pnpm tauri dev
```

PDF features use the PDFium library, which the repository does not include. Place it as [resources/pdfium/README.md](resources/pdfium/README.md) describes, or set `GLASSWORK_PDFIUM_LIB_DIR` to its folder; without it, PDF text extraction falls back to `pdftotext`, `pdftoppm` and `tesseract` when they are installed.

For production builds:

```bash
corepack pnpm build
corepack pnpm tauri build
```

## Quick Start

1. Launch GlassWork. Until a model is connected it opens on Connect a model: sign in with your ChatGPT plan, add your own API keys in Settings > Models, pick a local Ollama model, or skip to Workroom.
2. To change models later, connect ChatGPT, add a provider API key or choose a local [Ollama](https://ollama.com/download) model under Settings > Models or from the model picker.
3. Use Workroom for delegated work and project depth.
4. Switch Workroom mode to Plan, Code, or Grounded Research when the task needs a plan, focused work in a code project, or source-grounded answers with citations.

## Development

Use Node.js 22.11.0 or newer.

```bash
corepack pnpm install
corepack pnpm typecheck
corepack pnpm lint
corepack pnpm test
corepack pnpm build
corepack pnpm e2e
```

Rust:

```bash
cd apps/desktop/src-tauri
$HOME/.cargo/bin/cargo fmt --check
$HOME/.cargo/bin/cargo clippy --all-targets -- -D warnings
$HOME/.cargo/bin/cargo test --lib --tests
```

## Documentation

- [Getting Started](docs/getting-started.md)
- [Safety](docs/safety.md)
- [Configuration](docs/configuration.md)
- [LLM Providers](docs/providers.md)
- [Tools](docs/tools.md)
- [FAQ](docs/faq.md)
- [Security policy](SECURITY.md)

## Tech Stack

- Tauri 2 desktop app with a Rust backend
- React 18, TypeScript, Vite, Tailwind CSS, shadcn/ui, Zustand
- SQLite via `rusqlite`
- `xterm.js` plus Rust PTY management

## Release Posture

GlassWork should be launch-honest. Do not describe absent release assets or unbuilt durable Workroom behavior as shipped functionality. Reserved schema and prototype internals may remain in the codebase, but public docs and UI should name only behavior that is wired and tested.

## Legal

- [Privacy Policy](docs/legal/PRIVACY.md)
- [Terms of Service](docs/legal/TERMS.md)
- [Trademarks](TRADEMARKS.md)

## License

All first-party source and documentation in this repository is licensed under Apache 2.0. Vendored third-party components retain their own licenses. See [LICENSE](LICENSE), [licensing summary](LICENSING.md), [NOTICE](NOTICE), [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md), and [CONTRIBUTING.md](CONTRIBUTING.md).

## Support

- [GitHub Issues](https://github.com/GlassWork-Enterprises/glasswork/issues): bug reports and change requests, filed through the issue forms.
- Security vulnerabilities: report privately, as [SECURITY.md](SECURITY.md) describes, never in a public issue.
