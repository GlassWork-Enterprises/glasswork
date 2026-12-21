# Security boundary

GlassPDF is a library, not a sandbox. It accepts bytes or a reader and
returns bytes.

## What the core can reach

`glasspdf-core` names no Tauri and no filesystem in production code
(`tests::core_boundary_names_no_host_layer`) and depends on nothing of
GlassWork's. It opens no path, fetches nothing and runs no document script.
A host resolves every source, authorizes every write and places every
output. Its one process-wide resource is the PDFium binding and the lock
every call takes.

A reader-backed `PdfDocument` holds its reader for its life and reads from it
whenever PDFium asks. The reader must not change under the handle: the core
cannot tell. GlassWork's path adapter re-hashes the file around the calls
that depend on it.

## Passwords

A password comes only from the host, never from tool or model input:

- `PdfPassword::new(String)` is the only way to build one. It has no serde
  impl and no accessor, prints `PdfPassword(***)`, and zeroes its copy on
  drop. A NUL character is refused as `InvalidRequest`, because
  pdfium-render would panic on it.
- GlassPDF zeroes only its own copy. pdfium-render's transient C string and
  PDFium's parser copy, held for the document's life, are not zeroed
  (`crates/glasspdf-core/src/security.rs`).
- No error, report, receipt or `Debug` output prints a password
  (`corpus::corpus_encrypted_user_password_opens_only_with_the_host_password`).
- No `glasspdf-agent` request carries one. `PdfToolHost::password` supplies
  it, and the trace redacts a `password` field a caller sends anyway, at any
  depth (`password_values_are_redacted_at_any_depth`). The CLI reads a
  password only from the environment variable `--password-env` names.

GlassWork's reader prompts for the password, wraps it in `PdfPassword` before
any worker starts, and keeps no copy: the open document holds the only one
(`glass_pdf_open` in `apps/desktop/src-tauri/src/commands/glass_pdf.rs`;
`the_reader_password_never_reaches_debug_tracing_errors_or_responses`).

## Encrypted documents

Writes follow the document's permissions (`/P`):

- `overlay`, `watermark`, `stamp_image`, `crop` and `redact` need
  `modify_contents`; `fill_form` needs `fill_forms`; `annotate`,
  `remove_annotations` and `update_annotations` need `annotate`; `flatten`
  needs both `modify_contents` and `annotate`; `rotate`, `delete_pages`,
  `reorder_pages`, `insert_blank_pages`, `split`, `merge` and `assemble` need
  `assemble`. A denied write fails with `EncryptedRewriteRefused` and writes
  nothing. `extract` and `print` are reported, not enforced.
- A write's output keeps the source's `/Encrypt` and `/P`, measured on the R2
  and R3 probes (`corpus::encrypted_save_behavior_is_measured`). A handle
  opened with the owner password gets every permission, and its outputs still
  carry the source's `/P` for every other reader.
- `split`, `merge`, `assemble` and `redact` refuse any encrypted input: they
  build a new, unencrypted document that would drop `/P`.
- When PDFium cannot read the permissions (AES-256, R5 or R6), every write
  refuses. A one-off measurement on pypdf-made AES copies (2026-09-29) found
  AES-128 R4 annotate and fill keep `/Encrypt` and `/P`; no committed test
  repeats it, because the corpus generator has no AES.
- A write keeps the source's cipher, including legacy RC4 40-bit, and the
  receipt does not name it. GlassPDF cannot strengthen encryption
  ([PDFKit pass 2](evidence/2026-09-28-preview-pdf-pass2.md), F8).

## Signatures

GlassPDF detects signatures; it does not validate them, and it cannot sign.

- A document carrying a signature value refuses every rewrite with
  `SignedRewriteRefused`, because a full rewrite would invalidate it. Every
  operation kind, through its own method and through a transaction, and
  split and merge in either input order, refuse a cryptographically valid
  self-signed CMS probe and write nothing
  (`corpus::a_cryptographically_signed_pdf_refuses_every_rewrite`). That
  probe was signed with the OpenSSL CLI, not signing software; an
  Acrobat-signed file is not run.
- `generated/signature-value.pdf` carries an invalid placeholder: it proves
  presence detection only.
- A usage-rights signature (`/Perms` with `/UR3`, as on the IRS W-9) is not a
  signature field. A fill proceeds and its report warns that the rewrite
  invalidates it, and that `/SigFlags` AppendOnly is not honored.
- An image of a signature stamped with `stamp_image` is not a digital
  signature.

## Redaction

`redact` removes page objects; it does not cover them. Its contract:

- **Three checks, all on the saved output.** Extraction (nothing extracts
  inside an area), raw bytes (no removed text stored as characters in any
  decoded stream; no removed image's stream left drawn or in the file; no page
  entry outside the kept set) and render (99% of each area's inner pixels in
  the fill colour; nothing outside the areas changed). `passed` needs all
  three. A check that cannot run makes the result `incomplete`, never
  `passed`.
- **`incomplete` is not redacted-and-verified.** Text a font stores as glyph
  codes (CID/Identity-H or a custom encoding) cannot be searched for in the
  bytes. Every Word, LibreOffice and Chromium export measured stores text that
  way, so a redaction of those files is at best `incomplete`. A font still
  drawing kept text keeps the glyphs of characters only removed text drew,
  because PDFium cannot re-subset a font; the report names those characters.
  Removed texts under 3 characters and images under 8 stored bytes are not
  searched.
- **Whole objects only.** An object crossing an area's edge is refused by
  default, naming it. `remove_whole_object` removes it whole and reports the
  text lost outside the area. Glyphs are not split.
- **A sanitizing rebuild.** The pages are copied into a new document, which
  drops the outline, `/Info`, XMP, JavaScript, attachments and other catalog
  entries; the report lists what it measured. A page carrying its own entries
  (`/PieceInfo`, `/Thumb`, `/AA`, its own `/Metadata`) is refused, because
  PDFium cannot remove them. A document with form fields is refused: flatten
  first. A redaction must be a transaction's last edit.

Measured on one letter exported by three producers, with
`examples/redaction_census.rs`
([pdf-23 record](evidence/2026-09-28-pdf-23-ops-verified-redaction.json)):

| Producer | Single-word redactions accepted by the default policy | `remove_whole_object` outcome |
|---|---|---|
| Microsoft Word for Mac (Quartz) | 2 of 124 | 124 failed: all failed the render check, 1 also failed extraction |
| LibreOffice 26.8 | 2 of 123 | 118 failed the render check (1 also failed extraction); 5 incomplete |
| Chromium 147 (GlassWork's HTML print) | 110 of 123 | 123 incomplete: extraction and render passed, raw bytes could not be searched |

Word and LibreOffice text objects span whole lines, so the default refuses
most single words. Removing them whole fails the render check because
PDFium's content writer drops `Tc` character spacing (Word) and merges
same-named font subsets (LibreOffice). Nothing false is reported, but those
documents cannot be redacted to `passed` today. In Apple's PDFKit, the
WinAnsi and CID redactions of the native bundle find the removed strings
0 times and select nothing inside the areas
([PDFKit pass 2](evidence/2026-09-28-preview-pdf-pass2.md)).

## Hostile input

`hostile_input::hostile_inputs_never_crash_or_hang` builds 240 deterministic
mutants of six corpus probes (byte flips, truncation, `startxref` digits, a
`/Length` value, a deleted `obj` or `endobj`, splices). Child processes run
every read and one apply-and-save on each mutant, each killed after 20 s
without progress. A crash, a hang, or a broken promise fails the test. On
2026-09-28 it ran 240 of 240 cases with 0 findings: 147 opened, 93 were
refused at open, 145 writes verified, 1 saved with failed checks and 1 was
refused. Seeds 1 to 20 ran 4,800 more cases with 0 findings
([pdf-05 record](evidence/2026-09-28-pdf-05-hostile-input.json)).
GlassWork's release build aborts on a panic, which is why the write path is
in the corpus.

A truncated file opens in a child process with the same deadline
(`corpus::corpus_truncated_file_never_hangs`).

## Resource limits

The core refuses a render past 20,480,000 pixels, an image asset past 8 MiB or
25,000,000 pixels, and a transaction past 128 edits ([api](api.md#limits)).
The agent server adds per-server budgets: 16 documents, 512 MiB retained,
2 MiB per request. The CLI's MCP server reads a line of at most 8 MiB.

## Hosts

`PdfToolHost::authorize` is the agent server's one policy point: every tool
call names a typed intent before it runs. `save_pdf` re-derives the edit
from its kept base before `write_output` sees any byte.

The CLI's `mcp --root DIR` host resolves only relative references inside
`DIR` (absolute ones refused, symlinks followed, then checked), publishes
only new `.pdf` files, and never replaces one. It is a local capability
boundary, not an OS sandbox.

GlassWork's host (`apps/desktop/src-tauri/src/agent/glass_pdf_tools.rs`)
checks every source, image asset and destination against the run's sandbox,
refuses a destination that would replace its source, refuses a save when the
source file changed since it was opened, publishes each output as a new
version, and writes each call's trace to its audit log.

## Reporting

Report suspected vulnerabilities privately, as GlassWork's
[security policy](https://github.com/GlassWork-Enterprises/glasswork/blob/main/SECURITY.md) describes: through GitHub private vulnerability
reporting or to security@glasswork.app. Do not put sensitive documents in
fixtures or public issues. The corpus's fixture passwords are committed constants,
not secrets.
