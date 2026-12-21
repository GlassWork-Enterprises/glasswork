# pdf-07: GlassPDF writer outputs in Apple's PDF stack

> Excerpt of a GlassWork run record (PDFKit pass 1), kept beside the
> GlassPDF docs that quote it ([compatibility](../compatibility.md) reads
> both passes): the sections that state observations, verbatim apart from
> bracketed notes. The raw JSON, the scripts and the re-run recipe stay with
> the full record, outside the repository.

Run 2026-09-29 on macOS 15.7.7 (24G720) with Preview 11.0 (1069.7.1) and
PDFKit 1332.5.3. [Raw numbers, hashes and commands are in the record's JSON
companion.]

**Status: partial.** The bundle and the PDFKit comparison ran. Preview's own
window could not be observed, because two macOS permissions were missing:

- **Automation, [the app running the script] controls "Preview".** Every AppleScript call to
  Preview timed out (`-1712`) while the consent dialog waited on screen.
- **Screen Recording for [the app running the script].** `screencapture -l <window>` failed
  ("could not create image from window"), and `-R` returned only the
  wallpaper.

[A paragraph on one bundle file left open in Preview is omitted.]

**Review round (same day).** The first write-up drew a wrong conclusion
about appearances (F4) from a measure that could not see them. The compare
script now checks appearances and rotation, the bundle was written again,
and every number below comes from that second run.

## What ran

1. `glass_pdf::native_bundle::native_preview_bundle` (an opt-in `#[ignore]`
   test) wrote 24 files into `GLASSPDF_NATIVE_OUT`:
   - the seven annotation kinds on copies of `linked-annotated.pdf` and
     `scan.pdf`;
   - `fill_form` (text and checkbox) on the AcroForm fixture, with
     NeedAppearances true and false, and on the IRS W-9;
   - an overlay on a flat form;
   - rotate, split and merge;
   - the owner-restricted probe, and a sticky note written into it.

   Each file comes with GlassPDF's own page renders and an `index.json` that
   holds its sha256, its receipt and the receipt's predictions.
2. [The record's PDFKit observer script] reads and renders every file with
   PDFKit, the framework Preview is built on.
3. [The record's compare script] checks PDFKit's renders against the
   receipt's predictions:
   - **Visibility:** pixels changed inside each written target, compared
     with the source. This is GlassPDF's own measure.
   - **Appearance:** pixels that differ inside the target between the output
     and a copy with the annotation's `/AP` deleted. PDFKit draws its own
     synthesis when `/AP` is missing, so a difference shows PDFKit drew the
     `/AP` GlassPDF wrote.
   - **Rotation:** each page's `/Rotate` in PDFKit, output minus source.
   - **Agreement:** mean \|GlassPDF - PDFKit\| (0 to 255) inside each target.
   A control copy with the annotation removed must measure 0.

## Results

- **Predictions against observations: no mismatch.** The compare script
  found 0 mismatches across 25 targets. Every target the receipt predicted
  visible changed in PDFKit's render, from 12 px (the W-9 tick in an 81 px
  box) to 10,800 px. Both links, predicted not applicable, changed 0 px and
  read back with their URL. Rotation grew by 90 on both pages, as the
  receipt says.
- **PDFKit draws GlassPDF's `/AP` for every kind the check can see.**
  Without it PDFKit draws its own synthesis: a note-paper icon for the
  speech bubble, a rounded highlight, a thick underline, and an empty
  crossed box for free text.
  Pixels that differ between the two, text page / scan page: sticky note
  1504 / 1504, highlight 472 / 2476, underline 2 / 1260, strikeout 4 / 720,
  free text 7061 / 4334. Square draws the same pixels both ways (0 / 0), so
  the check exempts it. The text-page underline and strikeout pass by a
  thin margin.
- **The checks can fail.** Removing the annotation reads 0 px in all 14
  cases. Deleting `/AP` from both free-text outputs gives exactly those 2
  mismatches; deleting it from every written annotation gives 10: every
  kind but square, and link, which carries no `/AP`. Flipping every
  prediction to blank gives 22, hiding one highlight gives that one, and a
  wrong rotate prediction gives the rotate target.
- **Agreement with GlassPDF's render, per target:** 0.00 for square, link
  and the markups on the scan page; 1.65 and 3.62 for free text; 10.10 to
  13.35 for the markups on the text page, no higher than the fixture's own
  glyphs in those boxes without the annotation (10.29 to 15.42). The sticky
  note disagrees most, at 64.30 to 75.99: PDFKit draws GlassPDF's icon at
  48 px where GlassPDF draws it at 40 px, the size of its `/Rect`.
- **Free text is not selectable, and overlay text is.** Free text is absent
  from PDFKit's page text. The overlay string is present.
- **Fills show in PDFKit.** PDFKit reads and draws both NeedAppearances
  variants and the W-9 values: `Jane Q. Example`, `123 Main Street`, `123` in
  the comb field, and checkbox state `1`.
- **Owner permissions match.** `encrypted-owner-only.pdf` opens without a
  password. PDFKit reports it encrypted, printing denied and everything else
  allowed, which matches GlassPDF's `P=-8`. GlassPDF's annotated copy keeps
  that reading.

## Findings

- **F1 (data loss).** `merge` drops internal link destinations. The "Jump to
  page two" link survives as an annotation with no `/Dest` and no `/A`,
  although its target page is in the merged file. `MergeReport` does not say
  so.
- **F2.** `split` drops the same `/Dest`. That target page is gone, so a dead
  link is unavoidable, but `SplitReport` does not disclose it.
- **F3.** `split` and `merge` reset page labels: `i`/`7` become `1`, `2`,
  and so on. Neither report discloses it.
- **F4 (corrected).** A viewer render compared with its render of the
  `/AP`-deleted copy shows whether the viewer used GlassPDF's appearance,
  for every kind except square. The first write-up said PDFKit's synthesis
  made the markup kinds uncheckable. That came from the changed-pixel
  measure against the source, which cannot tell one drawn appearance from
  another.
- **F5** (a fixture note's icon in split and merge outputs, not a writer
  defect) is in the JSON [companion].
- **F6.** PDFKit draws the sticky note's `/AP` 20% larger than GlassPDF
  does, past its `/Rect`. The appearance check does not cover drawn size.

## Not run

- Preview UI observations and the Preview Inspector security text: blocked
  on the two permissions above.
- Journey M: needs a packaged build from this branch.
- The Preview-annotated donation: needs manual annotation.
- Acrobat: not installed.
