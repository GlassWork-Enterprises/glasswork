# GlassPDF native certification protocol

Some things cannot be proven by generated fixtures, no matter how careful the
generator is. This document is the protocol for those items: real files, real
machines, real viewers. **Nothing here may be faked.** A row is done when
evidence is recorded — pass or fail — not when it passes. Failed rows are kept
and stay visible; deleting a failed row is falsifying the record.

Rules inherited from `packages/glasspdf/crates/glasspdf-core/fixtures/pdf/README.md`:

- CI never sees donated files. Any automated test over these files skips with
  a printed reason when they are absent; it never fails.
- Never sanitize a donated file by round-tripping it through another writer.
  Redact in place or do not include it.
- A green local run is stronger evidence than a green CI run for everything in
  this document. Record what a run measured.

## Status (2026-10-01)

| Item | Status | Evidence |
|---|---|---|
| (a) Real government form | Done in part. The IRS W-9 is committed byte for byte (`real/fw9.pdf`); `form_fields` reads its 23 widgets and `fill_form` fills text, comb and checkbox fields visibly in PDFium and in PDFKit. Preview's window: not run (macOS grants). Acrobat: not run (not installed) | fixtures README, Real forms; `packages/glasspdf/docs/evidence/2026-09-28-preview-pdf-writer-and-lifecycle.md` |
| (a) Overlay on the flat brokerage-form example | not run: no file (download not approved, none donated) | fixtures README, row 2 |
| (b) Native scan | not run: no file | fixtures README, row 3 |
| (b) Annotated in Preview or Acrobat | not run: Preview needs GUI scripting, whose grants were not given; Acrobat not installed | fixtures README, row 4 |
| (b) Digitally signed | Refusal automated on an OpenSSL-signed probe; an Acrobat-signed file not run | section (b) below |
| PDFKit (Preview's framework) reading GlassPDF's outputs | Done for every writer: 0 mismatches over 49 targets in two passes | `packages/glasspdf/docs/evidence/2026-09-28-preview-pdf-pass2.md` |
| (c) Journey M (Preview) | not run: needs a packaged build of the branch and GUI scripting of GlassWork and Preview | same |
| (c) Journey A (Acrobat Reader) | not run: Acrobat not installed | — |
| (c) Journey W (Windows) | not run: Windows is out of scope (2026-09-26 directive) | — |

The package's [compatibility matrix](../packages/glasspdf/docs/compatibility.md)
holds the per-output results.

## (a) Redistributable real multi-field government/broker form

**Why a generator can't do this.** The appearance-flag trap: without
`NeedAppearances`, a field's value reads back correctly while the page renders
blank. Only a form built by real software carries the flag combinations that
occur in practice.

**Where to source one.** IRS fillable forms at irs.gov (Forms & Instructions).
U.S. federal government works are public domain (17 U.S.C. § 105), so a blank
W-9 or 1040 is safe to keep, share, and eventually publish. Concrete pick:
**Form W-9 (Request for Taxpayer Identification Number and Certification)** —
multi-field, real AcroForm, widely recognized. Download the fillable PDF
directly from irs.gov; do not re-save it through anything.

**What to record** (in the fixtures README donated-corpus table, row 1):

- Exact form name and revision date printed on the form (e.g. "Form W-9 (Rev.
  October 2018)").
- Download URL, date downloaded, SHA-256, byte size.
- Whether the file carries `NeedAppearances`, and the field count from
  `form_fields`.

**Acceptance criteria.**

1. `form_fields` enumerates the form's real fields with correct names.
2. `fill_form` writes values to several fields; the output PDF opened in
   **both** Preview and Acrobat renders the values (this is the
   NeedAppearances trap — reading the values back is not enough).
3. An overlay on the flat brokerage-form example (the
   origin case: zero AcroForm fields, so the answer is overlay, not fill)
   lands where the reader's geometry said it would, confirmed visually in a
   third-party viewer.

## (b) Native scanner and annotation files

**Scanned document, no text layer (donated row 3).**

- **How to produce it.** macOS: Image Capture or Preview → Import from
  scanner/iPhone. Windows: the Windows Scan app. Scan a real page at 300 DPI,
  color, to PDF. Do not OCR it.
- **What to record.** Scanner/app name and version, OS version, DPI, color
  mode, SHA-256, byte size. Note the image filter (`DCTDecode` vs
  `FlateDecode`) — the reader's no-text-layer path and the memory gate care.
- **Acceptance criteria.** `text_census` reports zero non-whitespace
  characters; search yields nothing; `table_candidates` is empty; open and
  single-page render of a 50 MB-class scan stay under the measured ceilings
  (reference point from the codebase's own measurements,
  `packages/glasspdf/docs/evidence/2026-09-28-glasspdf-open-followups.json`: the
  shipped hash of a 47.8 MiB scan took 17.4–54.6 ms on aarch64 across the
  in-tree release runs, 0.17–0.22x of portable sha2 (the 54.6 ms, 0.17x run
  was under heavy concurrent builds); opening it grows peak RSS 0.96–1.14x the
  file size, not ~2x).

**Annotated in Acrobat or Preview (donated row 4).**

- **How to produce them.** Take any donated or generated PDF, add a sticky
  note, a highlight, and a text box in Preview (Markup toolbar); add a sticky
  note and a highlight in Acrobat. Save. Keep both files.
- **What to record.** App name and exact version, OS, SHA-256 of each file.
- **Acceptance criteria.** GlassPDF's annotation listing reads their
  `/Contents`, `/NM`, rects and authors; our own appearance streams for the
  same annotation kinds render indistinguishably beside theirs in a
  third-party viewer (viewer parity — the one thing only another writer's
  bytes can prove).

**Digitally signed PDF (donated row 5).**

- **How to produce it.** Sign any PDF in Acrobat with a self-signed
  certificate (Acrobat → Fill & Sign → self-signed digital ID is enough; no
  real identity needed).
- **What to record.** Acrobat version, signature filter/subfilter, SHA-256.
- **Acceptance criteria.** Every write path (`overlay`, `fill_form`,
  `annotate`, `rotate`, `split`, `merge`, `apply`) **refuses or warns** rather
  than silently invalidating the signature; refused writes publish no partial
  file.
- **Status (2026-09-29).** Not run with Acrobat, which is not installed.
  The acceptance criteria are automated on a stand-in that is not signing
  software: `fixtures/pdf/one-off/self-signed-cms-probe.pdf`, a hand-built PDF
  signed with the OpenSSL CLI (a detached CMS signature OpenSSL verified).
  Every write path refuses it and publishes nothing, in the core
  (`corpus::a_cryptographically_signed_pdf_refuses_every_rewrite`) and in
  GlassWork's path adapters. An Acrobat-signed file is still wanted.

## (c) macOS + Windows external-app lifecycle evidence

**The journeys.** Each journey is: open the donated form (row 1) in the
GlassWork reader → use the reader's external-app path to open it in the
native viewer → edit it there → save → return to GlassWork → confirm the
reader detects the revision change and offers reload, with no data loss.

- **Journey M (macOS):** external app is Preview; edit = fill two fields.
- **Journey A (macOS):** external app is Acrobat Reader; edit = add a sticky
  note.
- **Journey W (Windows):** external app is Acrobat on Windows; edit = fill
  two fields.

**What evidence to capture per journey.**

- Date, OS version, viewer name and exact version, GlassWork build under test.
- SHA-256 of the file before and after the external edit.
- The `file_status` result after the external save: must read `Changed` with
  the new revision (byte size, mtime, content hash).
- A timestamped note (or screen recording) of each step: what was clicked,
  what the reader showed, whether the reload prompt appeared, and the
  document state after reload.
- If anything fails — no prompt, stale content, lost edits — record exactly
  what happened. That is the evidence; a failure is a finding, not a reason
  to re-run until it passes.

**Acceptance criteria.** All three journeys show detection (`Changed`), a
reload offer, and post-reload content matching the externally saved bytes.
Until then, the hand-test checklist rows stay `not yet run`.

## (d) Who does what, and what "done" looks like

| Actor | Does | Does not do |
|---|---|---|
| **User** | Operates the real Mac and Windows machines; downloads the IRS form; runs the scanner; performs the external-app journeys or supervises them; records evidence. | — |
| **Automation** (a GUI-driving agent on the user's Mac/Windows machines) | Drives the GUI journeys on instruction: opening viewers, filling fields, saving, capturing app versions and hashes. | Invent results; run journeys the user didn't ask for. |
| **Maintainer** (the protocol's author) | Prepares fixtures and gates, writes the protocol, records results the user reports, keeps the README tables honest. | Touch real machines, handle real account data, or fabricate any measurement. |

**What "done" looks like.** Every section above has its evidence recorded in
the fixtures README (donated-corpus table, hand-test checklist): date, OS,
viewer/app + version, file SHA-256, measured result. Blank rows are untested
classes — that is the honest reading, and it stays visible until someone does
the run. The protocol is complete when there are no blank rows left, including
the rows that failed.
