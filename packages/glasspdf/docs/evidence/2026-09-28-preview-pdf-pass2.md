# pdf-31: GlassPDF's later writers, the encrypted open and the donated rows in Apple's PDF stack

> Excerpt of a GlassWork run record (PDFKit pass 2), kept beside the
> GlassPDF docs that quote it ([compatibility](../compatibility.md) reads
> both passes): the sections that state observations, verbatim apart from
> bracketed notes. The raw JSON, the scripts and the re-run recipe stay with
> the full record, outside the repository.

Run 2026-10-01 on macOS 15.7.7 (24G720) with Preview 11.0 (1069.7.1) and
PDFKit 1332.5.3. [Raw numbers, hashes and commands are in the record's JSON
companion.] The method is pass 1's
([pdf-07](2026-09-28-preview-pdf-writer-and-lifecycle.md)):
the bundle, the PDFKit observer and the compare script, all three extended.

**Status: partial.** Every new op has a PDFKit observation, the redaction
rows record Find and selection for WinAnsi and CID text, and the GlassWork
reader opened the encrypted probe with the real core behind it. Nothing was
observed in Preview's own window, Journey M did not run, and rows 6, 8 and 9
had no files.

## Why Preview's window is still unobserved

The user approved scripting Preview. Three grants are still missing for the
app this run's shell belongs to [the automation host]:

- **Automation.** Every AppleScript call to Preview timed out (`-1712`).
  tccd showed the consent prompt three times, the last for the full 1,200 s
  of a pending call (08:57:00 to 09:17:00); nobody answered it.
- **Screen Recording.** `CGPreflightScreenCaptureAccess()` is false.
- **Accessibility.** `AXIsProcessTrusted()` is false. Preview's AppleScript
  dictionary has no Find, so Find and drag-select need GUI scripting.

No file was opened with `open -a Preview`: nothing could have observed or
closed the window.

## What ran

1. `native_bundle::native_preview_bundle` wrote 42 outputs. New in this
   slice:
   - a sticky note written into `encrypted-user.pdf` with its password;
   - the fixture's note removed, and the same note re-worded;
   - combo, list and radio fills on `choice-form.pdf`, then that output
     flattened;
   - a redaction of a Helvetica/WinAnsi line;
   - a redaction of a line overlaid in Inter (CID, Identity-H).

   pdf-19 and pdf-20 had already added the page ops, crop, watermarks and
   stamp; their first PDFKit checks run here. Every edit is now bound to its
   source's revision and recorded beside its receipt.
2. The observer read all 51 files (the outputs and their sources). It now
   also records:
   - the outline;
   - PDFKit's `findString`, case-insensitive like Preview's Find;
   - `selection(for:)` inside each redaction area;
   - whether a locked file opens with the host's password.
3. The compare script checks each pass-2 op against its receipt or recorded
   edit.
4. [The record's pypdf script] reads, with pypdf, the cipher of each
   encrypted file, the redacted outputs' text and the cropped page's text.

## Results

**0 mismatches over 49 targets**, 24 of them pass 2's.

| Op | What PDFKit shows |
|---|---|
| reorder, delete, insert blank | Page count, page text, outline entries and internal links follow `page_map`. The deleted page's outline entry resolves to no page. |
| rotate one page | Only page 2 turns, by 90. |
| crop | The crop box is the receipt's rect. Find no longer finds the hidden line. pypdf and PDFium still extract it. |
| watermark | The 20% alpha holds. Moved pixels over white average 231.7 and 231.9 against an expected 229.6 (GlassPDF draws 230.1 and 230.3). An opaque draw would read 128. The background watermark under the scan moves 0 px. |
| stamp_image | The left half reads dark blue and the right half orange, as the PNG is. |
| remove_annotations | No note is listed at the removed rect, and its icon's 1,635 px are gone. |
| update_annotations | The note reads `Native updated note` by `Native Bundle`. |
| fill_form (choice, radio) | The fields read `Green` and `Large`, and only the third `Plan` widget is on. The Color, Size and picked Plan widgets' pixels change. The two unpicked Plan widgets move 456 px each too: the fill rewrote all three appearances, so the fixture's square boxes draw as circles. |
| flatten | No widget is left. The page text holds `Green` and `Large`. The render equals the render of the filled form (mean difference 0.0; the check fails above 1.0). |
| redact, WinAnsi | Find returns 0 for `431-78-2290` and `SSN`, and 1 for each in the source. The kept line is still found. The selection over the area is empty, where the source's reads `SSN 431-78-2290`. The area is black. Receipt: `passed`. |
| redact, CID | Find returns 0 for `Confidential` and `7731`, and 1 for each in the source. The selection is empty. The area is black. Receipt: `incomplete`, because the raw-byte check cannot read glyph codes. |
| encrypted write | The source and GlassPDF's annotated copy are both locked at open. `glasspdf` unlocks both, and the note draws. pypdf reads RC4 40-bit (`/V 1 /R 2 /P -4`) on both. |

**The GlassWork reader, encrypted open.** A new real-core e2e test,
`pdf-reader-real-core.spec.ts` (the password test), passes the reader's
password to the `glasspdf` CLI through the e2e bridge. The test runs these
steps:

1. The reader shows its prompt.
2. A wrong password gets `Incorrect password.`
3. `glasspdf` opens the page with the core's text spans and an Encrypted
   badge that lists every permission.

The source's bytes stay unchanged.

**The checks can fail.** Each of these mutations makes the checks fail:

- Replacing any one of the 15 pass-2 outputs with its source makes that
  output mismatch.
- Recording the watermark as opaque fails both alpha rows.
- A flatten that drops the filled form's widgets without baking them
  (render difference 6.95, 6.15, 5.19) fails as `not baked`, and `Green`
  and `Large` are missing from its text.
- No selection read for a redaction area, an output PDFKit cannot open,
  and a prediction no check reads each report a mismatch. Before the review
  fixes, the first and third passed silently and the second crashed the
  script.
- Each of three bridge mutations turns the reader test red:
  - dropping the password;
  - turning `password_incorrect` into a plain error;
  - rendering without the password.

## Findings

- **F7.** PDFKit's Find does not find the text a crop hides, while PDFium
  and pypdf extract it. In Preview the page looks and searches clean. The
  crop receipt's note already says crop is not removal.
- **F8.** A write keeps the source's legacy RC4 40-bit encryption. The
  receipt does not name the cipher, and GlassPDF cannot strengthen it.
- **F9.** The CID redaction's verdict, `incomplete`, is more cautious than
  any viewer reading. That is by design: not finding the text is not proof
  that the bytes lack it.

## Not run

- Preview's own window, Find and Copy: the three grants above.
- Journey M: it needs a packaged build of this branch and GUI driving of
  GlassWork and Preview. The reader has changed since pass 1, so the journey
  is still owed.
- Rows 6, 8 and 9: no file in `fixtures/pdf/private/`. The donated-corpus
  test printed `DONATED CORPUS ABSENT`. Row 6's Preview AES export also
  needs GUI scripting and a typed password.
- Acrobat: not installed.
