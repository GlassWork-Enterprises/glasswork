# Getting Started With GlassWork

GlassWork is a desktop app centered on Workroom for delegated work, project depth, and source-grounded research.

## Install

1. Download the `.dmg` of the newest beta from [GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases).
2. Open it and drag GlassWork to Applications.

The signed, notarized universal installer requires macOS 13 or newer. Use an Apple Silicon Mac: Intel and Ventura are not yet verified. Windows and Linux installers are planned for later.

GlassWork is beta software. Keep backups of the files you work on. Updates are manual during the beta: download each new version and replace the app in Applications.

To work on GlassWork itself, see [Build from source](../README.md#build-from-source).

## First Run

1. Until a model is connected, GlassWork opens on Connect a model. Choose **Continue with ChatGPT** to sign in at OpenAI in your browser and use your [ChatGPT plan](providers.md#chatgpt-plan), **Connect OpenRouter** to approve GlassWork in your browser and use your [OpenRouter credits](providers.md#openrouter), **Use my own API keys** to add keys in Settings > Models, or **Use a model on this computer** to pick a local Ollama model at the bottom of Settings > Models. Skip for now opens Workroom, where the model picker also connects ChatGPT and OpenRouter, and a message sent with no model offers the same choices. **Privacy policy** opens Settings > Privacy, a short version of the [full policy](legal/PRIVACY.md). A sign-in you started keeps waiting for your browser whichever you choose. The screen does not return once you answer it. A launch that already finds a ChatGPT sign-in or a stored provider key skips the screen and makes its model the default.
2. To change models later, connect ChatGPT or OpenRouter, add a provider API key or choose a local [Ollama](https://ollama.com/download) model under Settings > Models or from the model picker. GlassWork needs no account.
3. Create or select a Workroom project when you want GlassWork to read or write files in a folder.
4. Use Workroom for delegated work, terminal-backed tasks, approvals, and Plan mode.
5. Use Workroom's Code mode for work inside a code project: it reads, edits, searches, and runs commands there, and asks before deleting files with `rm` or `Remove-Item` and before discarding uncommitted work with git.
6. Use Workroom's Grounded Research mode for grounded answers, citations, source sets, and research artifacts.

## Provider Choices

- Connected provider keys for OpenAI, Anthropic, Google, Groq, xAI, Meta, DeepSeek, Mistral, NVIDIA, Z.ai, Kimi, Qwen, and OpenRouter call those providers directly from the desktop app, and the provider bills you.
- Ollama runs models on your machine and needs no API key. Models download once and take 2.5 to 20 GB each; see [Providers](providers.md#recommended-models-by-hardware).

## Folder Access

GlassWork works in the folders you grant; a read or write outside them asks first unless Auto-apply is on or the project has full access (outside Code mode). Protected locations stay blocked in every mode, including credential folders such as `~/.ssh`, private keys, `.env` files and `.pem`/`.key` files: file tools are checked by path, and a shell command or Python script is refused when its text names one. That is a check on the command text, not process isolation. See [Configuration](configuration.md#file-access).

## Shortcuts

Open Settings with the Settings button in the title bar. [Configuration](configuration.md#shortcuts) lists the keyboard shortcuts.

## Good First Tasks

```text
Summarize the files in this project and identify the risky release blockers.
```

```text
Create a concise memo from these sources with citations for each claim.
```

```text
Review the current git diff, explain what changed, and suggest a commit message.
```

## Troubleshooting

- No provider configured: open Settings > Models and add a provider key, or start a local Ollama model.
- API key invalid: verify it in the provider dashboard, then re-enter and save it under Settings > Models.
- Cannot access a folder: create or select a Workroom project rooted at that folder and review the project permission.
- Ollama not detected: start Ollama and confirm `ollama serve` is running.

More detail: [Configuration](configuration.md), [Providers](providers.md), [FAQ](faq.md).
