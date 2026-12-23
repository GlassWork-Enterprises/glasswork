# Frequently Asked Questions

## What is GlassWork?

GlassWork is a desktop AI command center for running model-provider-agnostic work. Workroom is the primary surface for delegated work, project depth, and Grounded Research with citations.

## Is GlassWork free?

Yes. The desktop app is open source and needs no account. Run local Ollama models on your machine for free, or connect your own provider keys and pay the provider for what you use.

## How does model access work?

With connected provider keys, the desktop app calls your selected provider directly and the provider bills you. Local Ollama models run on your machine and send nothing to a provider.

## Which provider should I use?

- Use local Ollama models when you want to work free on-device.
- Use OpenAI or Anthropic for the simplest connected-key setup.
- Use OpenRouter when you want one key for many hosted models.

## Where are API keys stored?

API keys are stored in the OS credential vault where available. If the vault is unavailable, GlassWork uses an encrypted device fallback. Settings shows whether a key is stored, never the key itself.

## Can GlassWork access files I did not allow?

Not without asking, for file tools. A file tool that reads or writes outside your project folders asks first unless Auto-apply is on or the project has full access (outside Code mode). Files you give a run, such as attachments and the file open in Workbench, stay readable. Shell commands and Python scripts run as you. See [Safety](safety.md).

Protected locations stay blocked in every mode: credential folders such as `~/.ssh` and `~/.aws`, and key or secret files such as `.env`, `id_rsa`, `.pem` and `.key`. File tools are checked by path; a shell command or Python script is refused when its text names a protected location or a credential store. That checks the command text and does not isolate the process: a program can still read files its own code opens. See [Configuration](configuration.md#file-access) for the full list and limits.

## What is in Workroom?

- Workroom: delegated work, project context, approvals, diffs, and completion. Code mode adds a terminal, for keeping a program running or answering a sign-in prompt.
- Grounded Research: source ingestion, grounded answers, citations, evidence, and research artifacts inside Workroom.

Settings covers model provider API keys, connectors, and local storage maintenance.

## Which platforms are supported?

macOS 13 or newer, on an Apple Silicon Mac. The universal installer on [GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases) includes Intel, but Intel and Ventura are not yet verified. Windows and Linux installers are planned for later.

## How do I update GlassWork?

By hand during the beta. Download the new `.dmg` from [GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases) and replace the app in Applications. Your projects, history and keys stay where they are.

## How do I report a bug?

Open an issue at:

https://github.com/GlassWork-Enterprises/glasswork/issues

Include your OS, app version, what you expected, what happened, and relevant logs if available. Report a security vulnerability privately instead, as [SECURITY.md](../SECURITY.md) describes.

## Where are crash reports?

When GlassWork crashes or quits unexpectedly, it saves a crash report on your computer and says so the next time it opens. Nothing is uploaded automatically. Do not attach the full report to a public issue. Send feedback > Crash reports lists them, shows each one, and opens their folder.

- macOS: `~/Library/Logs/com.glasswork.app/crash-reports`
- Windows: `%LOCALAPPDATA%\com.glasswork.app\logs\crash-reports`
- Linux: `~/.local/share/com.glasswork.app/logs/crash-reports`

GlassWork removes API keys and other secrets it recognizes and writes your home folder as `~`, but a report can still name your files and quote text from your work. If an excerpt would help, remove identifiers, paths, and work content before posting it. The folder keeps the newest 20 reports of each kind. Its parent folder also holds `glasswork.log`, a log capped at about 4 MB.
