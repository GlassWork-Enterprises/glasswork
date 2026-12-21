# Grounded Research embedding evaluation

`gr_retrieval.json` remains the deterministic product regression suite. The
separate `gr_semantic_retrieval.json` measures dense retrieval over one pooled
corpus. Neither benchmark changes a user's model selection or stored index.
See [corpus provenance and review limits](README-gr-semantic-corpus.md) for the
frozen examples and their capture procedure.

Run from `apps/desktop/src-tauri` after the repository's normal build setup:

```sh
# Network-free regression and benchmark unit tests; live tests stay ignored.
$HOME/.cargo/bin/cargo test --lib storage::gr_eval

# Pooled hash baseline. Explicit empty prefixes preserve its shipped behavior.
env -u GR_EVAL_DIMENSIONS \
  GR_EVAL_EMBEDDING_MODEL=hash \
  GR_EVAL_QUERY_PREFIX='' GR_EVAL_DOCUMENT_PREFIX='' \
  GR_EVAL_REPORT_PATH=/tmp/gr-hash.json \
  $HOME/.cargo/bin/cargo test --lib pooled_semantic_benchmark -- --ignored --nocapture

# Any installed Ollama embedding tag, through the production local client.
env -u GR_EVAL_DIMENSIONS \
  GR_EVAL_EMBEDDING_MODEL=ollama:nomic-embed-text \
  GR_EVAL_QUERY_PREFIX='' GR_EVAL_DOCUMENT_PREFIX='' \
  GR_EVAL_REPORT_PATH=/tmp/gr-nomic-raw.json \
  $HOME/.cargo/bin/cargo test --lib pooled_semantic_benchmark -- --ignored --nocapture
```

The test prints JSON. `GR_EVAL_REPORT_PATH` additionally writes that JSON to
the given file; its parent directory must exist. Reports contain ids and
measurements, never vectors or document/query text.

## Configuration

| Variable | Meaning |
| --- | --- |
| `GR_EVAL_EMBEDDING_MODEL` | Required: `hash`, `ollama:<tag>`, `native:<label>`, or `openai:<model>` |
| `GR_EVAL_QUERY_PREFIX` | Exact prefix prepended to queries; absent means empty |
| `GR_EVAL_DOCUMENT_PREFIX` | Exact prefix prepended to document inputs; absent means empty |
| `GR_EVAL_DIMENSIONS` | Optional positive width: truncate then renormalize for scoring; cannot expand vectors |
| `GR_EVAL_MODEL_REVISION` | Optional supplied model digest or weights SHA256; recorded without claiming verification |
| `GR_EVAL_RUNTIME_VERSION` | Optional supplied runtime version/commit; recorded without claiming verification |
| `GR_EVAL_NATIVE_URL` | Required for `native:`: HTTP origin on literal `127.0.0.1` or `[::1]` |
| `GR_EVAL_REPORT_PATH` | Optional report output file |

The legacy bare OpenAI ids `text-embedding-3-small`, `text-embedding-3-large`,
and `text-embedding-ada-002` also work. Only explicit OpenAI choices read
`OPENAI_API_KEY` or the OpenAI key saved in Settings. Ollama uses the same
`OLLAMA_HOST` resolution as production. Other `local:` choices fail before cloud credentials or requests are touched.
An eval `native:` choice requires the explicit loopback URL; production still
fails unsupported `native:` ids closed.

The eval-only `native:` route calls an already-running llama-server's
`/v1/embeddings` endpoint. It disables proxies and redirects and rejects
non-loopback hosts, URL credentials, paths, queries, and fragments. It does
not install, start, sign, or bundle a runtime. The label describes the
experiment; the operator must verify which weights the server loaded.

Example for a separately verified EmbeddingGemma 2 GGUF server:

```sh
GR_EVAL_EMBEDDING_MODEL=native:embeddinggemma-2-q8_0 \
GR_EVAL_NATIVE_URL=http://127.0.0.1:11436 \
GR_EVAL_QUERY_PREFIX='task: search result | query: ' \
GR_EVAL_DOCUMENT_PREFIX='title: none | text: ' \
GR_EVAL_DIMENSIONS=768 \
GR_EVAL_MODEL_REVISION='<verified weights SHA256>' \
GR_EVAL_RUNTIME_VERSION='<verified llama.cpp commit>' \
GR_EVAL_REPORT_PATH=/tmp/gr-eg2-q8-768.json \
$HOME/.cargo/bin/cargo test --lib pooled_semantic_benchmark -- --ignored --nocapture
```

For the existing semantic product regression, use the same environment with
the test filter `semantic_only_suite_passes_with_live_embeddings`. That suite
scores hybrid retrieval, citations, and answer support on its small original
fixture; it is distinct from the pooled dense benchmark.

## Corpus and measurements

Schema version 1 has root `provenance`, `documents`, and `questions` fields.
Each document has globally unique `id`, `title`, `locator`, `content`, and
optional `provenance`. Each question has globally unique `id`, `category`,
`query`, and a nonempty `relevantDocumentIds` list. All relevance ids must
exist and must be unique within the question. Content is captured in the
fixture, so later repository edits do not silently change a run.

Every query ranks against every document using cosine similarity. Document
inputs use production's `Title`/`Location` envelope before applying the
explicit prefix. Equal scores break ties by document id. Counts, zero vectors,
nonfinite values, inconsistent widths, invalid indexes, and invalid truncation
fail the run instead of quietly reducing retrieval quality.

Reports include the exact fixture SHA256, corpus provenance, configuration,
input format, source and scored widths, counts and length range, per-category
metrics, and each question's top ten document ids:

- **Top-1:** fraction of questions whose first result is relevant.
- **MRR@10:** mean reciprocal rank of the first relevant result in the top
  ten; no relevant result there contributes zero.
- **Recall@5:** mean fraction of each question's relevant documents present
  in the top five. A question with several labels is not reduced to one hit.

Documents embed in batches of 32. Queries embed individually after indexing.
Document throughput includes the first batch, which may include a cold load;
that batch's time is also reported separately. Query median and p95 use
nearest-rank percentiles. These timings describe this run and machine, not
cross-platform performance or installer size.

Compare models on the same fixture SHA and questions. Record exact runtime
and model hashes, prefixes, and widths; a mutable model tag is insufficient
provenance. Compare raw and prompted variants separately, inspect paired
per-question changes, and retain every attempted result. Freeze labels before
scoring and do not tune the corpus to favor a model.

This corpus is a development benchmark. Synthetic questions sharing one
scenario are correlated; repository-document distractors do not substitute
for independent near-miss cases. Scores have no confidence intervals, and
there is no held-out or multilingual claim. Dense gains alone do not establish
end-to-end answer gains. A recommendation requires independent label review,
repeatable paired results, and the separate runtime/platform shipping gates.
