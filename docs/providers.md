# Providers

GlassWork runs model calls through your own provider API keys, your own OpenRouter account, your own ChatGPT plan, or local models with Ollama. It needs no GlassWork account.

## Connected Provider Keys

Connected provider keys are the simplest local path:

1. Open Settings.
2. Go to Models.
3. Choose a provider.
4. Paste an API key from that provider's developer console.
5. Save the settings.
6. Choose the provider and model from the model picker in the Workroom or Workbench composer.

Saving keys requires access to the OS credential vault. With connected keys, the desktop app calls the provider directly and that provider bills you directly.

## ChatGPT plan

With a ChatGPT Plus or Pro plan you can run OpenAI's models with no API key:

1. Choose **Continue with ChatGPT** on the first-launch screen or in
   Settings > Models, or **Connect ChatGPT Plus or Pro** in the model picker.
2. Sign in and allow plan use in your browser, then return to GlassWork.
3. Choose a model under **ChatGPT plan** in the model picker. Signing in
   changes your model only when the one you had cannot run.

What to know:

- Requests go from the desktop app to OpenAI (`api.openai.com`) and count
  against your plan's limits. The picker shows **Using ChatGPT plan**;
  **Manage usage** opens your usage page in ChatGPT.
- At the limit, the run stops and says so. GlassWork never moves a run from
  your plan to an API key or another model, because that could cost money.
- The plan answers chat and agent runs only. OpenAI embeddings for Grounded
  Research still need an OpenAI API key.
- GlassWork keeps one sign-in on each device: a refresh token in the OS
  credential vault, and your email address, plan
  permission and model list in `~/.glasswork/chatgpt.json`.
- **Sign out** in Settings > Models stops runs that use the plan, asks OpenAI
  to cancel the sign-in, and removes it from this device. You can also
  disconnect GlassWork in ChatGPT's own settings; the next request here then
  asks you to reconnect.

OpenAI's support for plan use in other apps is new, and OpenAI decides which
plans, workspaces and models it covers.

## OpenRouter

With an [OpenRouter](https://openrouter.ai) account you can connect it without
copying a key:

1. Choose **Connect OpenRouter** on the first-launch screen, under OpenRouter
   in Settings > Models, or beside OpenRouter in the model picker.
2. Approve GlassWork on OpenRouter's page, then return to GlassWork. That page
   names GlassWork by its address on your computer, which starts with
   `127.0.0.1`. You can set a credit limit there.
3. Choose a model under **OpenRouter** in the model picker. Connecting changes
   your model only when the one you had cannot run.

What to know:

- OpenRouter creates an API key for your account, labelled GlassWork, and
  sends it to the app. GlassWork saves it in the OS credential vault and never
  shows it. Pasting a key of your own works as before.
- Runs spend your OpenRouter credits. You can change the key's limit later on
  [OpenRouter's keys page](https://openrouter.ai/keys).
- GlassWork asks before it replaces a key that is already saved.
- Removing the key in GlassWork deletes it from this computer only. Delete it
  on OpenRouter's keys page to stop the key itself.
- GlassWork waits five minutes for your approval. Cancel ends the wait.

## Effort

Some models let you choose how long they think before they answer. For those, an **Effort** menu sits beside the model picker in Workroom, Workbench and Chat. It lists only the levels that provider accepts for that model; **Default** leaves the choice to the model's usual level. Higher effort is slower and costs more.

GlassWork remembers the level for each model on this computer and uses it from the next run. A finished run names the level you chose beside the model.

Models without the menu take no level through GlassWork. Ollama models have no menu yet.

## Supported Providers

The desktop app supports:

- OpenAI
- Anthropic
- Google Gemini
- OpenRouter
- Ollama
- Groq
- xAI
- Meta Model API
- DeepSeek
- Mistral
- NVIDIA
- Z.ai
- Kimi
- Qwen

Apart from `OLLAMA_HOST` for Ollama, GlassWork has no setting for another endpoint, such as a self-hosted OpenAI-compatible server, or for a model id its catalog does not list: the model picker offers the catalog's models for each hosted provider. Provider model names, availability, pricing, and rate limits change often; treat the provider dashboard as the source of truth.

## Local Models

Ollama is the local/offline model path. No API key is ever needed for local
models — if a settings screen asks for one on the local path, that is a bug.

1. Install Ollama from https://ollama.com/download and start the service.
2. In GlassWork, open the model picker and choose a local model; GlassWork
   downloads it with progress shown up front. Settings > Models lists the
   models you have, at the bottom, and makes one your default.

`OLLAMA_HOST` overrides the endpoint for everything GlassWork asks Ollama —
chat, runtime status, downloads, and embeddings — so the four can never
disagree about which server they mean. Scheme-less values are accepted in
Ollama's own spelling (`127.0.0.1:11434`, `0.0.0.0`) and default to `http`
and port 11434; a value that names its own scheme is used exactly as
written, so `https://ollama.example.com` keeps port 443. Default:
`http://127.0.0.1:11434`.

What to expect: the first run loads weights into memory and can take
10–60 seconds — the UI shows a loading state rather than a bare spinner.
Model downloads are multi-gigabyte; the picker shows each model's memory
requirement next to it, the download size is in the table below, and
downloads are cancellable.

### Recommended models by hardware

GlassWork classifies your machine (Small / Balanced / High from CPU threads
and RAM) and recommends accordingly. The curated list lives in
`apps/desktop/src/catalog/local-model-catalog.v1.json`.

| Role | Model | Pull size | Context | Tools | Vision | License |
|---|---|---|---|---|---|---|
| instant | Phi-4-mini (`phi4-mini:3.8b`) | ~2.5 GB | 128K | yes | no | MIT |
| instant | Gemma 4 E2B (`gemma4:e2b`) | ~7.2 GB | 128K | yes | yes | Apache-2.0 |
| default | Gemma 4 E4B (`gemma4:e4b`) | ~9.6 GB | 128K | yes | yes | Apache-2.0 |
| default | Qwen3 14B (`qwen3:14b`) | ~9.3 GB | 40K | yes | no | Apache-2.0 |
| default | gpt-oss 20B (`gpt-oss:20b`) | ~14 GB | 128K | yes | no | Apache-2.0 |
| multimodal | Gemma 4 12B (`gemma4:12b`) | ~7.6 GB | 256K | yes | yes | Apache-2.0 |
| coding | Devstral 24B (`devstral:24b`) | ~14 GB | 128K | yes | no | Apache-2.0 |
| depth | Qwen3 32B (`qwen3:32b`) | ~20 GB | 40K | yes | no | Apache-2.0 |
| depth | Gemma 4 26B (`gemma4:26b`) | ~19 GB | 256K | yes | yes | Apache-2.0 |
| depth | Gemma 4 31B (`gemma4:31b`) | ~20 GB | 256K | yes | yes | Apache-2.0 |

- Small machines → Phi-4-mini; Balanced → Qwen3 14B; High → Qwen3 32B. This
  is a change from earlier builds, which recommended Gemma 4 E4B at every
  tier; if you already pulled E4B it stays selectable and the picker will
  offer the new recommendation rather than switch for you.
- Sizes and context windows above are the Ollama library's own figures, last
  checked 2026-09-20. Re-check them before editing the catalog.
- All Gemma 4 tags are natively multimodal (text+image); the adapter already
  passes images through, so vision is advertised, not hidden.
- All families above are Apache-2.0 or MIT, as each model's Ollama library
  license and upstream model card state (checked 2026-10-17). Gemma 4 is the
  first Gemma generation under Apache-2.0
  ([Gemma 4 license](https://ai.google.dev/gemma/docs/gemma_4_license));
  earlier Gemma models, including EmbeddingGemma 300M below, use the
  [Gemma Terms of Use](https://ai.google.dev/gemma/terms).

### Apple Silicon: the MLX backend

Ollama ≥ 0.19 ships a preview MLX inference backend for Apple Silicon that
roughly doubles decode throughput versus the old Metal path. Requirements:
Apple Silicon, 32 GB+ unified memory, Ollama ≥ 0.19. Enable it by restarting
the Ollama server with `OLLAMA_USE_MLX=1` in its environment:

```sh
OLLAMA_USE_MLX=1 ollama serve
```

GlassWork's local-model status reports MLX eligibility honestly: whether
your Mac qualifies, whether your Ollama is new enough, and whether
`OLLAMA_USE_MLX=1` was seen — in GlassWork's own environment, not the
server's. GlassWork cannot see the server's environment, so it never claims
the backend is active; it only tells you it is available and how to turn it
on. Caveat: MLX long-context prefill (40K+ tokens) can be slow — the
headlines oversell it.

### Grounded Research answer model

Grounded Research uses your app model by default. In the Workroom model picker,
**Use my app model** follows future changes to your app model. In an open task,
this choice applies to that task. With no task open, it clears the saved
research default for new tasks. Selecting a named answer model sets an override
at the same scope. The retrieval embedder is a separate choice.

### Local embeddings (Grounded Research)

The semantic index stays on-device unless you choose otherwise: a new install
indexes with the on-device hash embedder. For more semantic retrieval, choose
an embedder in the Grounded Research model picker. A local one keeps source
text on this device; OpenAI text-embedding-3-small sends source text to OpenAI
with your OpenAI API key, only once you pick it. An install that already uses
OpenAI keeps it.

EmbeddingGemma 2 is an optional native embedder for **Apple Silicon Macs with
macOS 13.3 or newer**. Choose **Download · ~310 MB** in the picker, then select
it after installation. This does not require Ollama or a provider key. Builds
without the bundled runtime and other platforms show an unavailable option.
Self-built Mac apps need
`bash scripts/vendor-llama.sh aarch64-apple-darwin resources/llama/aarch64-apple-darwin`
before packaging.

Google publishes EmbeddingGemma 2 under the Apache License 2.0
([model card](https://huggingface.co/google/embeddinggemma-2)); the card adds
that deployments must adhere to the
[Gemma Prohibited Use Policy](https://ai.google.dev/gemma/prohibited_use_policy).
GlassWork downloads ggml-org's Apache-2.0 GGUF conversion
([ggml-org/embeddinggemma-2-GGUF](https://huggingface.co/ggml-org/embeddinggemma-2-GGUF))
from Hugging Face, and the picker links the model card, which states both,
beside the Download button.

The native model uses pinned Q8 weights, 768-dimensional normalized vectors,
and separate document/query prompts. Inputs over its 8192-token limit are
rejected rather than truncated. Downloads support cancellation and must match
the pinned size and SHA-256 before installation; inference checks integrity
again before loading. Weights live under the app data directory at
`embeddings/models/embeddinggemma-2/<revision>/model.gguf`. The private local
runtime unloads after two idle minutes and exits with GlassWork. A local M4
pilot measured about 1 GB peak runtime memory; usage varies with inputs and
hardware. Each indexed chunk stores 768 numbers in JSON, so its database cost
is larger than the 3072-byte packed float representation.

The following alternatives use Ollama's `/api/embed` endpoint:

| Model | Tag | Dims | Input limit | Download | License |
|---|---|---|---|---|---|
| Nomic Embed Text | `nomic-embed-text` | 768 | 2K tokens | ~274 MB | Apache-2.0 |
| EmbeddingGemma 300M | `embeddinggemma:300m` | 768 | 2K tokens | ~622 MB | [Gemma Terms of Use](https://ai.google.dev/gemma/terms) |
| Qwen3 Embedding 0.6B | `qwen3-embedding:0.6b` | 1024 | 32K tokens | ~639 MB | Apache-2.0 |

The Gemma Terms of Use bind anyone who uses or reproduces EmbeddingGemma
300M and incorporate the
[Gemma Prohibited Use Policy](https://ai.google.dev/gemma/prohibited_use_policy);
the picker links them beside its Pull button.

For these Ollama models, the input limit is the server's: a chunk longer than it is
truncated by Ollama before embedding, so prefer the 32K model for long
chunks.

Pull the embedder before selecting it — the retrieval-embedder column of the
model picker shows `Installed` or a `Pull` button per embedder, with the same
progress and cancel behavior as chat models, or use `ollama pull <tag>` in a
terminal. The picker reads install state from `local_model_runtime_status`,
so it reports what is actually on disk rather than what is curated.

The embedder selection applies globally. The picker asks for confirmation:
projects rebuild toward the new model on their next source refresh, and
retrieval uses the best-covered available index during the transition. After a
switch from OpenAI to an on-device embedder, queries stay on-device: retrieval
skips the OpenAI vectors and uses the best-covered on-device index, or answers
from keyword search and rebuilds the index on-device when none exists. Existing
Ollama vectors keep their original identity, prompts, and dimensions. Hash
vectors remain available when superseded semantic indexes are pruned.

If the local embedder is missing or unreachable, indexing falls back to the
deterministic on-device hash vectors and says so: retrieval keeps working,
just less semantically, and you get a "Semantic index fell back to hash
vectors" notice rather than silently worse answers.

## Troubleshooting

- If authentication fails, confirm the key is active in the provider dashboard and save it again under Settings > Models.
- If a model call fails, confirm the model id is available to that account and region.
- If a run says that your ChatGPT connection has ended, reconnect under Settings > Models. If it says that OpenAI no longer lets GlassWork use your plan, the decision was OpenAI's, not GlassWork's: check that your plan is still Plus or Pro, then turn on plan use again under Settings > Models. Until it works, use an API key or a local model.
- If OpenRouter says that an approval has expired, choose **Connect OpenRouter** again and approve it within five minutes.
- If a key was rotated, paste the new key under Settings > Models and save; it replaces the old one.
- If a local Ollama model is missing, run `ollama list` and pull the model before using it in GlassWork.
- If local embeddings fail, check `ollama list` for the embedder tag and that the Ollama service is running; the model picker's retrieval-embedder column reports per-model install status.
- If native EmbeddingGemma 2 reports a corrupt or missing model, download it again from the picker. A missing runtime requires a build that bundles it; installing Ollama does not repair that runtime.
- If you set `OLLAMA_HOST`, confirm GlassWork resolved it the way you meant: the local-model runtime status reports the endpoint it is actually using.
