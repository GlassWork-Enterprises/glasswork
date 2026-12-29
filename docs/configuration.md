# Configuration

Open Settings with the Settings button in the title bar.

## Models and provider keys

Add provider API keys, or sign in with your [ChatGPT plan](providers.md#chatgpt-plan), under Settings > Models. Provider keys stay in the OS keychain when available, with encrypted local fallback. Choose the active model from the model picker in the Workroom or Workbench composer; the current Settings UI does not expose temperature or token-limit controls. When the default model cannot run (after Skip for now on the first-run screen, or once its key is gone), Save Changes switches the app default to the default model of a provider with a stored key, preferring a key you just saved, and Settings says so. A default that runs never changes, nor does one whose key that save removed. The trash button beside a stored key removes it from the keychain and the fallback, after you confirm.

GlassWork calls OpenAI, Anthropic, Google, Ollama, Groq, xAI, Meta, DeepSeek, Mistral, NVIDIA, Z.ai, Kimi, Qwen, and OpenRouter directly over HTTP. Settings > Models takes a key for each of them except Ollama, which needs none. It has no field for a custom endpoint URL or model id: the model picker offers the models GlassWork's catalog lists for each hosted provider.

The other Settings tabs are General, which holds local database storage and compaction, and Connectors. Connectors are global: a connected connector works in every project, and Disconnect turns it off until you connect it again.

## Run limits

Interactive runs have no fixed model-turn limit. They finish when the model
answers, you stop them, or an existing budget/policy/error condition stops them.
This does not remove permissions, tool timeouts, or configured spending controls;
without a spending cap, a long-running task can continue incurring charges.

For API callers and evaluations, `maxIterations` remains an explicit numeric
ceiling: positive values retain the warning/final-handoff behavior; zero or an
omitted backend field means no turn-count cap. Existing saved positive limits
are not rewritten. Context-window compaction is separate from turn counting.

## File Access

Project working directories are where the agent reads and writes without asking. A file tool that reads or writes outside them asks first, unless Auto-apply is on or the project has full access (outside Code mode), which runs it without a prompt. The shell tool's working folder counts as a read.

Some files outside stay readable without asking, because you gave them to the run: composer attachments (this message's and earlier messages' in the conversation), the file open in Workbench and the version its conversation saved beside it, folders you added to the project, GlassWork's own app files, and the previews tools write to a `glasswork` folder in the system temp directory. After you approve a call outside the project, the same run can read every path it named again without asking, a folder's contents included (approving a search of a folder, or a command run in it, makes that folder readable for the run); writing there still asks. A shell command or Python script that reads a file outside the project does not ask: only its working folder is checked by path.

The file sandbox blocks protected locations in every permission mode:

- Credential folders in your home directory: `.ssh`, `.gnupg`, `.aws`, `.kube`, `.docker`, `.config/gcloud`, `Library/Keychains`, `.local/share/keyrings`, `.password-store`, and GlassWork's own `.glasswork`.
- Key and secret files anywhere, by exact name or extension: `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`, `.env`, `.env.local`, `.env.production`, `.netrc`, `.npmrc`, `.pypirc`, `.htpasswd`, `credentials`, `authorized_keys`, and `.pem`, `.key`, `.p12`, `.pfx`, `.jks`, `.keystore` files. The sandbox does not guess from other filenames.

File tools are checked by path. A shell command or Python script is refused when its text names a protected location or a credential store, such as `security find-generic-password`, `secret-tool lookup`, `cmdkey`, Python's `keyring` module, or GlassWork's own credential-vault item. The rule is strict: a command naming a project `.env` or a `*.pem` file is refused, as is a folder name from the list anywhere in a path (a project's `.docker` or `.glasswork/skills` folder; use `skill_read` and `text_edit` for skills) or a protected file name used only as a search pattern (`grep -r credentials src`; the agent's `search` tool searches file contents without this check). An existing folder that merely shares a protected file's name, such as `src/credentials/`, is not refused. Run refused commands yourself.

This checks what a command says. It is not process isolation:

- A program can still read files its own code opens: `ssh` reads your key during `git push`, and `aws` reads `~/.aws`.
- Commands inherit your environment variables, except that the shell removes secret-shaped names (such as `OPENAI_API_KEY`) in every run. A script that reads a key from the environment fails in the shell; scripts the `python` tool runs still inherit them.
- A local MCP connector does not inherit your environment. It gets the basics a program needs to start (`PATH`, `HOME`, user, shell, locale and temp folder) and the variables you set on the connector. A server that needs another one, such as `HTTPS_PROXY`, must have it set there.
- An obfuscated command, such as one that builds a path at run time, can evade the check.

[Safety](safety.md) covers what else asks first, the web policy's private-address guard, and the known limits.

Trust policies and audit logs are SQLite-backed so security decisions survive restart. Full-access project permission is available for trusted local work, but it should be chosen deliberately.

## Data Storage

Workroom retains newly created and edited DOCX working copies in private app storage before acknowledging them. After an interruption, **Review recovery draft** opens the retained copy without resuming the model or replaying edits. **Save copy…** asks for a destination (the project folder by default) and preserves the exact DOCX/DOCM package; it never replaces an existing file. A saved copy does not mark the interrupted task complete. An interrupted save remains explicitly unconfirmed at its chosen path. Recovery snapshots are retained; no automatic pruning is applied.


Default data locations:

- macOS: `~/Library/Application Support/com.glasswork.app/`
- Windows: `%APPDATA%\com.glasswork.app\`
- Linux: `~/.local/share/com.glasswork.app/`

Before database migrations run, GlassWork creates a pre-migration SQLite backup in the app data `backups` folder.

## Shortcuts

| Action | macOS | Windows/Linux |
| --- | --- | --- |
| Next Workbench tab | `Cmd+PageDown` | `Ctrl+PageDown` |
| Previous Workbench tab | `Cmd+PageUp` | `Ctrl+PageUp` |

The tab keys work from any surface and wrap around. Inside a spreadsheet the same keys move between sheets, as in Excel.

## Environment Variables

GlassWork reads these from the environment it starts in. On macOS, an app opened from the Finder or the Dock does not see variables set in a shell profile.

| Variable | Description |
| --- | --- |
| `OLLAMA_HOST` | Override the Ollama endpoint; see [Providers](providers.md#local-models). |
| `EXA_API_KEY` | An [Exa](https://exa.ai) API key. When set, web search sends queries to Exa first, on that key's account. |
| `RUST_LOG` | The log filter (default `glasswork=debug,tauri=info`). Terminal output follows it; `glasswork.log` never keeps debug or trace lines. |

## Reset

GlassWork keeps settings, conversations, projects and Grounded Research data together in one database, `glasswork.db`, in the app data directory above, so they reset together. Quit GlassWork and move that directory somewhere else as a backup; the next launch creates an empty one. Project folders, including `GlassWork/Scratchpad` on your Desktop, stay where they are.

API keys live outside that directory, in the OS credential vault (in macOS Keychain Access, search for `com.glasswork.api_keys`) or, where no vault is available, the encrypted fallback file `~/.glasswork/api_keys.enc`. To remove a key, use Remove beside it in Settings > Models; deleting the app data directory leaves keys in place.
