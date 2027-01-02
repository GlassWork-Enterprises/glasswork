<div align="center">

# GlassWork

### A model-agnostic desktop workstation for non-engineering AI work

**Open source. Bring your own model keys or run models locally.**

[Getting Started](docs/getting-started.md) | [Docs](docs/) | [Releases](https://github.com/GlassWork-Enterprises/glasswork/releases) | [Contributing](CONTRIBUTING.md)

</div>

> **Research preview.** GlassWork is version 0.0.1. Expect rough edges and breaking changes; 1.0.0 is reserved for a stable product. Keep backups of files you let it edit, and [report what breaks](https://github.com/GlassWork-Enterprises/glasswork/issues).

## What Is GlassWork?

GlassWork is a Tauri desktop app for running AI work with the model provider you choose. It has two surfaces:

- **Workroom**: the primary workspace for delegated work, project context, terminal depth, git review, file changes, approvals, grounded research, and task completion.
- **Workbench**: an interactive artifact workspace for spreadsheets, documents, and slides.

Coding depth and Grounded Research are part of Workroom. Settings covers model provider API keys, connectors, and local storage maintenance.

GlassWork needs no account. Bring your own model-provider API key, and the app calls that provider and the provider bills you; or run a local model through Ollama for free. Local models are large downloads: GlassWork recommends Phi-4-mini (about 2.5 GB), Qwen3 14B (about 9.3 GB) or Qwen3 32B (about 20 GB) to match your hardware; see [LLM Providers](docs/providers.md#recommended-models-by-hardware).

GlassWork protects you with approvals, traces and audit logs, not a sandbox; see [Safety](docs/safety.md).

## Current Capabilities

- Multi-provider LLM setup for OpenAI, Anthropic, Google, Ollama, Groq, xAI, Meta, DeepSeek, Mistral, NVIDIA, Z.ai, Kimi, Qwen, and OpenRouter.
- Workroom project/thread hierarchy with working directories, PTY terminals, agent runs, approvals, file change tracking, git review, and model-provider selection.
- Workroom agent modes: Work, Plan, Code, and Grounded Research. Code narrows the run to reading, editing, searching, and running commands in the project. In every mode, each shell command and Python script waits for your approval before it runs.
- Grounded Research source ingestion, grounded answers, citations, source policies, evidence artifacts, and research-focused UI inside Workroom.
- Workbench documents: spreadsheets (import, edit, formulas, charts, XLSX and CSV export), Word documents, PDFs and slide decks, each editable by you and by the agent.
- Provider keys and connector secrets are saved only in the OS credential vault. Linux requires `secret-tool` and an unlocked Secret Service keyring for credentials.
- SQLite-backed history, settings, trust policies, audit logs, project state, and Grounded Research data.

## Installation

Download the public beta for Mac from [GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases): open the `.dmg` and drag GlassWork to Applications. You need no account. Connect your own provider key, or use local models through [Ollama](https://ollama.com/download). This is beta software, so keep backups of the files you work on.

| Platform | Package | Status |
| --- | --- | --- |
| Apple Silicon Mac | Signed, notarized universal `.dmg` | Public beta. Requires macOS 13+; Apple Silicon recommended. Intel and Ventura are not yet verified. |
| Windows x64 | — | Not in the beta. |
| Linux x64 | — | Not in the beta. |

Updates are manual during the beta: the app does not install new beta versions. Download each one from GitHub Releases and replace the app in Applications.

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
2. To change models later, add a provider API key under Settings > Models, or install [Ollama](https://ollama.com/download) and choose a local model from the model picker.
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
