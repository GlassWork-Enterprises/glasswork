# Contributing to GlassWork

Thank you for your interest in GlassWork. This document explains how to
report bugs, request changes, and build the app from source.

## Table of Contents

- [How We Take Contributions](#how-we-take-contributions)
- [Writing a Good Issue](#writing-a-good-issue)
- [Code of Conduct](#code-of-conduct)
- [License](#license)
- [Development Setup](#development-setup)
- [Project Structure](#project-structure)
- [Development Tips](#development-tips)
- [For Collaborators](#for-collaborators)

## How We Take Contributions

We welcome:

- **Bug reports and change requests** — plain-English issues, filed through
  the [issue forms](https://github.com/GlassWork-Enterprises/glasswork/issues/new/choose).
- **Questions** — check the [FAQ](docs/faq.md) and the [docs](docs/) first. If
  they don't answer it, open a change request that says what you want to do.
- **Security vulnerabilities** — report them privately, as
  [SECURITY.md](SECURITY.md) describes, never in a public issue.

We do **not** accept code contributions from outside the core team.
Pull-request creation is restricted to collaborators.

Here's why: GlassWork is built by a small core team using agent-assisted
development. A clear, plain-English issue describing what you want and why
is more useful to us than a diff — we regenerate implementations from
well-specified issues, so the specification is the contribution. Reviewing
external code costs us more than writing it from a good description.

## Writing a Good Issue

- Write in plain English, in your own words. LLM-drafted walls of text are
  discouraged — a short, specific description beats ten generated paragraphs.
- One problem per issue.
- Say what you want changed and why. For bugs: what you did, what you
  expected, what happened instead.
- Include your GlassWork version and operating system — the bug report form
  asks for both.

## Code of Conduct

By participating in this project, you agree to maintain a respectful and inclusive environment. Be kind, constructive, and welcoming to all contributors.

## License

GlassWork is licensed under the Apache License 2.0 — see
[LICENSE](LICENSE) and [LICENSE.APACHE](LICENSE.APACHE). Apache 2.0 means
you can build, modify, and run your own copy. The sections below cover
building from source.

Installers bundle [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md), the
license texts of every third-party crate, npm package, native library and
font the app ships. After changing `Cargo.lock`, `pnpm-lock.yaml`, `NOTICE`
or a pin in `scripts/vendor-*.sh`, run `node scripts/third-party-licenses.mjs`;
CI fails while the file is stale.

## Development Setup

### Prerequisites

- **Rust** stable (install via [rustup](https://rustup.rs/))
- **Node.js** 22.11.0 or higher
- **pnpm** through Corepack, which ships with Node.js and uses the version
  `package.json` pins: run `corepack enable` once, or prefix each command
  with `corepack`
- **Git**
- **CMake** (`brew install cmake` on macOS, `apt-get install cmake` on
  Linux) — required to compile the bundled whisper.cpp speech-to-text
  engine. Build-time only; the app ships with it statically linked.
- **Zig** 0.15.x only when building the optional
  `ghostty-vt-spike` feature. Normal development uses the
  `alacritty_terminal` fallback backend and does not require Zig.
- Tauri's [platform prerequisites](https://tauri.app/start/prerequisites/)
  for your OS (e.g. WebKitGTK on Linux, Xcode CLI tools on macOS,
  WebView2 on Windows).

### Building From Source

1. **Clone the repository**
   ```bash
   git clone https://github.com/GlassWork-Enterprises/glasswork.git
   cd glasswork
   ```

2. **Install dependencies**
   ```bash
   pnpm install
   ```

3. **Run the desktop app in dev mode** (compiles Rust + launches Tauri)
   ```bash
   pnpm tauri:dev
   ```

   For UI-only iteration without launching Tauri, you can run the Vite
   dev server alone:
   ```bash
   pnpm dev
   ```
   The frontend will load at `http://localhost:1420` but Tauri commands
   will be unavailable.

4. **Run tests**
   ```bash
   pnpm test                         # Frontend (vitest)
   cd apps/desktop/src-tauri && cargo test        # Backend (cargo)
   pnpm e2e                          # End-to-end (Playwright)
   ```

5. **Type check + lint**
   ```bash
   pnpm check    # typecheck + lint + frontend tests
   ```

### Terminal semantic context

GlassWork terminal context is segmented by OSC 133 shell-integration
marks when available. Snippets live in `resources/shell-integration/`:

```bash
source resources/shell-integration/osc133.zsh   # zsh
source resources/shell-integration/osc133.bash  # bash
source resources/shell-integration/osc133.fish  # fish
```

Without those marks, terminal context intentionally degrades to
whole-screen text instead of prompt-regex guessing. The default backend is
`alacritty_terminal` (Apache-2.0). The optional `ghostty-vt-spike`
feature pins `libghostty-vt`/`libghostty-vt-sys` 0.1.1
(`MIT OR Apache-2.0`) and requires Zig 0.15.x for vendored builds. The
sys crate vendors Ghostty native source at commit
`bebca84668947bfc92b9a30ed58712e1c34eee1d`.

### Building for Production

```bash
# Frontend build only
pnpm build

# Full Tauri desktop bundle for the host platform
pnpm tauri:build
```

The bundle output lands in `apps/desktop/src-tauri/target/release/bundle/`.

## Project Structure

GlassWork is a [Tauri 2](https://tauri.app/) desktop app with a Rust
backend and a React/TypeScript frontend, plus a separate Hono service
for GlassWork accounts. The desktop launch is BYOK and local models only:
it uses no account and sells no credits.

```
glasswork/
├── apps/
│   ├── desktop/
│   │   ├── src/               # React frontend (Vite)
│   │   ├── src-tauri/         # Rust backend and Tauri config
│   │   └── e2e/               # Playwright specs
│   ├── cloud-api/             # Account service (Hono): WorkOS sign-in, GlassRouter gateway
│   └── web/                   # Public web/download site
├── packages/
│   └── design-system/         # Shared desktop/web design tokens
├── resources/                 # Shared bundled/native resources
├── docs/                      # Configuration, providers, tools, FAQ
├── AGENTS.md                  # Durable product, design, and agent guidance
└── LICENSE / LICENSE.APACHE
```

The data layer (SQLite) lives at:

- macOS: `~/Library/Application Support/com.glasswork.app/glasswork.db`
- Windows: `%APPDATA%/com.glasswork.app/glasswork.db`
- Linux: `~/.local/share/com.glasswork.app/glasswork.db`

Path resolution flows through Tauri's `app.path().app_data_dir()`.

## Development Tips

### Debugging

**Rust backend (Tauri):**
- Logs go to stdout via the `tracing` crate; they appear in the terminal
  where `pnpm tauri:dev` is running. The app also writes `glasswork.log`
  (info level and above) in its log folder, beside the crash reports.
- `RUST_LOG` sets the filter (default `glasswork=debug,tauri=info`); for
  example, `RUST_LOG=glasswork=trace` shows trace lines in the terminal.
- Panic traces include the trace JSON for the run that triggered them.

**React frontend:**
- DevTools opens automatically in `tauri:dev`. On macOS, right-click in
  the window → "Inspect Element" if it doesn't.
- Use `console.log()`, React DevTools (browser extension also works
  against the Vite dev server at `localhost:1420`), or the in-app run
  history view.

### Hot Reload

- Frontend (`apps/desktop/src/`) changes hot-reload automatically via Vite.
- Backend (`apps/desktop/src-tauri/`) changes require restarting `pnpm tauri:dev`.

### Database

The schema is managed by the migration list in
`apps/desktop/src-tauri/src/storage/db.rs`. Pre-migration backups are written to
`backups/` in the same directory once per app version.

## For Collaborators

The rest of this document applies to core-team collaborators with write
access.

### DCO Sign-Off

External contributions must be signed off under the
[Developer Certificate of Origin (DCO) v1.1](https://developercertificate.org).

**Pre-launch internal exception:** internal local development and QA commits
may omit a DCO trailer. Use truthful author attribution, including for AI-assisted
work; an AI must never attest or add a human's sign-off on their behalf. This
exception does not waive Apache-2.0 licensing, third-party license/notice
obligations, review requirements, or existing hooks and branch checks. External
and public submissions still require the human DCO below. Remote DCO enforcement
is unchanged; do not bypass it when publishing an internal commit.

For contributions requiring DCO, the sign-off is a one-line attestation that says:

> By making a contribution to this project, I certify that the
> contribution was created in whole or in part by me, or that I have the
> right to submit it under the open-source license indicated, and that
> the contribution is made with my real name and contact information.

Sign off with `git commit -s`. Git appends a line to your commit message:

```
Signed-off-by: Your Name <your.email@example.com>
```

The name and email must match your `git config user.name` and
`git config user.email` and must be your real identity (not a pseudonym).
By contributing, you agree your contribution is licensed under the
Apache License 2.0.

Commits without a sign-off will fail the DCO status check. If you forgot
to sign off, fix the most recent commit with `git commit --amend -s`, or
rebase and re-sign older commits with `git rebase --signoff <base>`.

The check skips merge commits, as the
[DCO GitHub App](https://github.com/dcoapp/app) does: a clean merge adds no
change of its own, and GitHub's "Update branch" button creates one without
a sign-off. If you resolve a conflict by writing new code in a merge, sign
that merge off with `git merge --signoff`, or with `git commit -s` when you
conclude the merge.

For contributions requiring DCO, if you used an AI coding assistant,
**you the human still sign the DCO with your own name**. AI tools have no
legal personhood and cannot sign. By signing off, you certify that you
reviewed the AI's output and confirm the contribution can be submitted
under the project's license. The AI's authorship may be acknowledged
separately via a `Co-Authored-By:` line, which is informational metadata
and not a legal attestation:

```
Signed-off-by: Your Name <your.email@example.com>
Co-Authored-By: Claude Opus 4.6 <noreply@anthropic.com>
```

The DCO requirement applies prospectively — historical commits before
the requirement was added do not need to be retroactively signed.

### Branch Naming

- `feature/description` - New features
- `fix/description` - Bug fixes
- `docs/description` - Documentation changes
- `refactor/description` - Code refactoring

### Commit Messages

Follow conventional commits format:

```
type(scope): description
```

Types: `feat`, `fix`, `docs`, `style`, `refactor`, `test`, `chore`.

Examples:
```
feat(chat): add message streaming support
fix(files): handle permission denied errors
docs(readme): update installation instructions
```

For contributions requiring DCO, commit with `-s` so the human sign-off is appended automatically:

```bash
git commit -s -m "feat(chat): add message streaming support"
```

### Code Style

#### TypeScript

- **Strict mode enabled** - No `any` types, use `unknown` with type guards
- **Explicit return types** - All functions must have explicit return types
- **Interfaces over types** - Use `interface` for object shapes, `type` for unions

```typescript
// Good
export function calculateTotal(items: Item[]): number {
  return items.reduce((sum, item) => sum + item.price, 0);
}

// Avoid
export const calculateTotal = (items: any) => {
  return items.reduce((sum: any, item: any) => sum + item.price, 0);
};
```

#### React

- **Functional components only** - No class components
- **Named exports** - Avoid default exports
- **Props interface** - Define props inline or export them

```typescript
// Good
interface ChatPanelProps {
  messages: Message[];
  onSend: (content: string) => void;
}

export function ChatPanel({ messages, onSend }: ChatPanelProps): JSX.Element {
  return <div>...</div>;
}

// Avoid
const ChatPanel: React.FC<any> = (props) => { ... };
export default ChatPanel;
```

#### File Naming

- **Components**: `PascalCase.tsx` (e.g., `ChatPanel.tsx`)
- **Hooks**: `useCamelCase.ts` (e.g., `useChat.ts`)
- **Utilities**: `camelCase.ts` (e.g., `utils.ts`)
- **Types**: `types.ts` per directory

#### Imports

Order imports as follows:
1. External packages
2. Internal modules (absolute paths)
3. Relative imports
4. Type imports

```typescript
import { useState, useEffect } from 'react';
import { Button } from '@renderer/components/ui/button';
import { useChatStore } from '@renderer/stores/chatStore';
import { MessageList } from './MessageList';
import type { Message } from '@shared/types';
```

### Adding a New Agent Tool

1. Implement the `Tool` trait for your new struct in
   `apps/desktop/src-tauri/src/agent/<your_tool>.rs`.
2. Declare every path the tool touches in its `intent()`, using
   `ToolIntent::touching_arg` and friends. The gate checks exactly that
   list, so a tool that declares nothing gets no file access.
3. Add one `ToolSpec` entry to `all_tools()` in
   `apps/desktop/src-tauri/src/agent/tool_registry.rs`, with its
   `Capability`.
4. If a narrow profile (Workbench, Chat) should see it, add its name to that
   profile's `allowed_tools` ceiling in `policy_for`. The CEILING LOCK test
   fails if a ceiling names a tool that does not exist.

The system prompt, the Workroom tool surface, and every other consumer read
the registry, so nothing else needs editing.

### Adding a New Connector

Connectors are MCP servers, configured rather than compiled in. Add one
through Settings -> Connectors, which writes to `mcp_servers` storage; the
client lives in `apps/desktop/src-tauri/src/mcp/`. The agent reaches them
through the single `connector_call` tool, so no Rust change is needed for a
new server.

### Adding a New LLM Provider

1. Add a new adapter under `apps/desktop/src-tauri/src/llm/` implementing the trait
   used by `LlmManager` (see `openai_compat.rs` or `anthropic.rs` for
   reference shapes).
2. Register the provider in `LlmManager::new()` and in
   `apps/desktop/src-tauri/src/llm/providers.rs` if it speaks the OpenAI-compatible
   API.
3. Add the provider to `PROVIDER_INFO` in `apps/desktop/src/lib/tauri.ts` so the
   frontend can list it; Settings > Models and the first-run screen offer it
   from there.

## Questions?

- [GitHub Issues](https://github.com/GlassWork-Enterprises/glasswork/issues) for bugs and change requests
- [SECURITY.md](SECURITY.md) for reporting a vulnerability privately
