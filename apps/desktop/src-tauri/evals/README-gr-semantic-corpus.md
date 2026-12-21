# Grounded Research semantic pilot corpus

`gr_semantic_retrieval.json` is a frozen, redistributable English retrieval
pilot under Apache-2.0. It contains 300 pooled document chunks and 100
questions. Its two sources have deliberately different roles:

- **90 original synthetic chunks:** 30 scenario triads, each describing
  related but distinct mechanisms. All 90 have at least one labelled query.
  These cover code behavior, operational records, surveys, experiments,
  inventory, maintenance, and archival work. The scenarios are fictional;
  they are not factual operating procedures or professional guidance.
- **210 captured repository chunks:** extracts from 50 first-party Markdown
  files under `docs/` and `packages/*/docs/`, providing heterogeneous product-documentation
  distractors. These are not another 210 independently authored scenarios.
  Each capture records its source path, source SHA-256, zero-based whitespace
  word interval, and content SHA-256. The captured commit is recorded in the
  root provenance object; a recaptured chunk records its own `sourceCommit`
  (see [Recapture](#recapture)). Source files were clean at capture time.

Every chunk contains 196–260 whitespace-delimited words; synthetic chunks
contain 196–216. Categories comprise 21 code, 44 near-miss, 18 operations,
and 17 paraphrase questions. The 90 primary questions target every authored
record once; ten additional questions use different wording for selected
targets. Ninety-eight questions have one relevant document ID; two include
an additional answer-bearing near neighbor identified during review.

Titles and locators contain opaque identifiers, not topic or answer words.
Source provenance is metadata and must not be embedded with document text.
The production prompts used by the evaluation harness remain a separate,
explicit evaluation configuration.

## Authorship, review, and limits

One agent authored the scenarios and separately phrased questions without
seeing model scores. A second agent reviewed the question-to-target
entailment before scoring. This is an author-labelled pilot, not independent
human annotation. Pre-score review corrected four under-specified premises:
permanent message rejection versus exhausted transient retries; broker
acknowledgement versus an atomic database checkpoint; and reserved versus
quarantined physical stock; invitation sampling versus guaranteed survey
responses. Review also added secondary relevance labels for the token-purpose
and library-renewal questions. Those changes repaired relevance definitions,
not a model's ranking.

The captured documentation has no positive labels. Its possible secondary
relevance has not been exhaustively adjudicated. Documentation also reflects
one product domain and some shared terminology. A blind human relevance
review and a separately frozen holdout are needed before relying on this
corpus for a production model recommendation. It contains no multilingual
assessment, natural user-query distribution, or measured platform/runtime
performance.

The 300/100 counts establish pilot scale only. A measured gap between a hash
baseline and a semantic model is still required to establish that the pilot
exercises semantic retrieval. A gap does not by itself establish that the
labels are complete or that the best pilot model generalizes. Freeze the
fixture hash before a comparison. Do not edit examples in response to a
preferred model's scores; corrections require a new corpus version and a
fresh, explicitly labelled comparison.

## Capture and reproduction

The complete authored source is the committed JSON itself. Repository text
was captured deterministically from the commit named in provenance, using
the documented `captureMethod`. Source files are sorted by relative path;
candidate chunks are selected round-robin across files. The first 210
accepted candidates are retained. Capture excludes paths containing
`testing/local/`, `roadmap`, `plan`, `instruction`, `template`, or `generated`
(case-insensitive), so generated local test artifacts and instruction files
are not corpus sources. Only Markdown files with at least 180 words qualify.

The public snapshot includes the frozen JSON but not the private Git history used during earlier captures. The reproduction check below is for checkouts that still have those commits. One additional distractor was recaptured for the public snapshot to remove internal evidence paths; this does not change the questions or their relevance labels.

The following read-only check reproduces every captured substring from the
repository root of any checkout whose history holds the recorded commits. It
reads each source at its own commit, so later documentation edits cannot
break it, and they do not authorize silently updating this frozen fixture.

```python
import hashlib
import json
import re
import subprocess
from pathlib import Path

fixture = json.loads(Path(
    "apps/desktop/src-tauri/evals/gr_semantic_retrieval.json"
).read_text())
captured_at = fixture["provenance"]["capturedSourceCommit"]
for document in fixture["documents"]:
    source = document["provenance"]
    if source["kind"] != "repository-documentation":
        continue
    commit = source.get("sourceCommit", captured_at)
    raw = subprocess.run(
        ["git", "show", f"{commit}:{source['sourcePath']}"],
        check=True, capture_output=True,
    ).stdout
    assert hashlib.sha256(raw).hexdigest() == source["sourceSha256"]
    text = raw.decode("utf-8")
    words = list(re.finditer(r"\S+", text))
    begin, end = source["wordStart"], source["wordEndExclusive"]
    captured = text[words[begin].start():words[end - 1].end()]
    assert captured == document["content"]
    assert hashlib.sha256(captured.encode()).hexdigest() == source["contentSha256"]
```

Pre-score structural checks found no repeated document content, repeated
query text, missing relevance targets, or duplicate IDs. Across all document
pairs, the largest shared five-token-shingle fraction is 0.3866, measured
against the smaller shingle set; no pair exceeds 0.5. This is a textual
overlap diagnostic, not proof of semantic independence. The captured source
paths and both recorded hashes reproduced without mismatches.

## Recapture

On 2026-10-18, 20 captured chunks were replaced; the 90 authored chunks and
all 100 questions and labels are unchanged. Sixteen came from user-facing docs
that had changed since capture (configuration, FAQ, Getting Started,
providers, Privacy Policy, Terms, GDPR deletion, signing setup): their old
text described a turned-off paid offer, an unregistered contact domain and a
wrong legal entity name. Each was recaptured from the commit its `sourceCommit`
names, over the same word start and slicing rule. Four were the first chunks
of run records whose sources had left the tree and whose text named the
team's agent tooling; they took fresh slices of
`docs/safety.md` and `docs/tools.md` instead. Every recaptured chunk has a
new opaque id, so a ranked id from an earlier report never names different
text. Root `provenance.recaptureMethod` records the rule.

This is a new corpus version: its fixture SHA-256 changed. Compare scores
only within one fixture SHA. Captured chunks carry no labels, so the change
alters the distractor pool, not any relevance definition. The largest shared
five-token-shingle fraction is unchanged.

On 2026-12-02, 179 more captured chunks were replaced; the 90 authored chunks
and all 100 questions and labels are again unchanged. Their sources were local
test-evidence records that are no longer tracked, and some described private
runs, so their text must not ship. Each took a fresh slice of tracked Markdown
under `docs/` or `packages/*/docs/`, chosen round-robin across sorted source
files with the same slicing rule, and rejected above 50% five-token-shingle
overlap with any other chunk. Every captured source path is now a tracked
file. Each replacement records its `sourceCommit` and has a new opaque id.
This is another new corpus version: scores from an earlier fixture SHA do not
compare with it.

The original deterministic `gr_retrieval.json` is unchanged. For harness
commands and interpretation of results, see `README-gr-embeddings.md`.
