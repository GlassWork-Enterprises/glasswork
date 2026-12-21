# Compatibility

What another viewer shows of GlassPDF's output, and where GlassPDF runs.
GlassPDF's own checks prove it reads back what it wrote; only another viewer
proves the rest of the world agrees. Every cell is a measurement or says
`not run` and why. The two PDFKit passes' records are kept, as excerpts,
in [`evidence/`](evidence/) beside these docs.

## Native viewers

Two passes ran on macOS 15.7.7 (24G720) with Preview 11.0 (1069.7.1) and
PDFKit 1332.5.3, the framework Preview is built on:
[pass 1](evidence/2026-09-28-preview-pdf-writer-and-lifecycle.md) on
2026-09-29 and [pass 2](evidence/2026-09-28-preview-pdf-pass2.md) on
2026-10-01. A bundle of GlassPDF outputs, each beside its receipt's
predictions, was read and rendered with PDFKit and compared: 0 mismatches
over 49 targets. Each check was shown to fail when its output was broken.

Neither pass observed Preview's own window. Scripting it needs three macOS
grants (Automation, Screen Recording and Accessibility) for the app running
the script, and none was granted. An earlier session on 2026-09-26 opened six
unmodified source probes in Preview through GUI automation; it opened no
GlassPDF output. Adobe Acrobat is not installed. Windows is out of scope
under the 2026-09-26 directive.

| Output | PDFKit 1332.5.3 | Preview 11.0 window | Acrobat | Windows |
|---|---|---|---|---|
| Sticky note, highlight, underline, strikeout, square | All render on a text page and a scan; PDFKit draws GlassPDF's `/AP` for each kind but square, whose synthesis matches its `/AP` | not run: permissions | not run: not installed | not run: out of scope |
| Free text (a Stamp with a text object) | Text visible; absent from PDFKit's page text | not run: permissions | not run: not installed | not run: out of scope |
| Link annotation | Reads back with its URL; draws nothing, as predicted | not run: permissions | not run: not installed | not run: out of scope |
| Text field and checkbox fill (W-9, `NeedAppearances` true and false) | Values render and read back, comb field and `/1` checkbox included | not run: permissions | not run: not installed (the W-9's XFA) | not run: out of scope |
| Combo, list and radio-group fill | `Green`, `Large`, only the third `Plan` widget on; the fill redrew all three radio widgets, so the fixture's squares draw as circles | not run: permissions | not run: not installed | not run: out of scope |
| Flatten | No widget left; page text holds the values; render equals the filled form's (mean difference 0.0) | not run: permissions | not run: not installed | not run: out of scope |
| Overlay text | Text and box render right of the label; the text is in PDFKit's page text | not run: permissions | not run: not installed | not run: out of scope |
| Rotate | Every page, and one page: `/Rotate` grows by 90 as the receipt says | not run: permissions | not run: not installed | not run: out of scope |
| Reorder, delete, insert blank | Page count, text, outline entries and internal links follow `page_map`; a deleted page's outline entry resolves to none | not run: permissions | not run: not installed | not run: out of scope |
| Split and merge | Pages carried; internal link destinations and page labels lost (F1–F3), counted in the report since 2026-11-13 | not run: permissions | not run: not installed | not run: out of scope |
| Crop | Crop box is the receipt's rect; Find no longer finds the hidden line, which PDFium and pypdf still extract (F7) | not run: permissions | not run: not installed | not run: out of scope |
| Watermark | 20% alpha holds: moved pixels average 231.7 and 231.9 (expected 229.6); a background watermark under the scan moves 0 px | not run: permissions | not run: not installed | not run: out of scope |
| Image stamp | Left half dark blue, right half orange, as the PNG | not run: permissions | not run: not installed | not run: out of scope |
| Remove and update an annotation | The removed note's 1,635 px are gone; the updated note reads its new contents and author | not run: permissions | not run: not installed | not run: out of scope |
| Redaction, WinAnsi text | Find returns 0 for the removed strings (1 in the source); selection in the area is empty; area black; receipt `passed` | not run: permissions | not run: not installed | not run: out of scope |
| Redaction, CID text | Find returns 0; selection empty; area black; receipt `incomplete` (F9) | not run: permissions | not run: not installed | not run: out of scope |
| Owner-restricted file (`P=-8`) | Opens without a password, printing denied; a GlassPDF annotation keeps that | not run: permissions | not run: not installed | not run: out of scope |
| User-password file (`encrypted-user.pdf`) | Source and GlassPDF's annotated copy are locked at open, unlock with `glasspdf`, the note draws; RC4 40-bit kept (F8) | GlassPDF's copy: not run (permissions). The source probe prompted and opened with `glasspdf` (2026-09-26) | not run: not installed | not run: out of scope |
| Signed file from signing software | not run: no file (the corpus's signed probe is OpenSSL-signed) | not run: no file | not run: not installed | not run: out of scope |
| External-app round trip (Journey M/A/W) | not applicable | not run: needs a packaged build of this branch and GUI scripting | not run: not installed | not run: out of scope |

Findings the passes recorded, each named in its pass's record:

- **F1, F2:** `merge` and `split` drop internal link destinations (F1's
  exception: a target page copied earlier from the same input keeps its
  link). Since 2026-11-13 `AssembleReport` and `SplitReport` count internal
  links before and after; writing a destination back is still
  [the open decision](api.md#internal-links-the-open-decision).
- **F3:** `split` and `merge` reset page labels; the same reports count the
  custom labels before and after.
- **F6:** PDFKit draws a sticky note's icon at 48 px; GlassPDF's `/Rect` is
  40 px.
- **F7:** a crop hides text from Find in PDFKit while PDFium and pypdf
  extract it. Crop is not removal.
- **F8:** a write keeps the source's legacy RC4 encryption, unnamed in the
  receipt.
- **F9:** the CID redaction reads `incomplete` while no viewer finds the
  text. That is by design: not finding text is not proof the bytes lack it.

## Platforms

| Platform | PDFium | Status |
|---|---|---|
| macOS arm64 | The local dylib (`df568fcd…`, no version string) | Every local gate, test and measurement in these docs |
| Linux x64 | The release `scripts/vendor-pdfium.sh` pins | The SDK workflow's matrix row: CI only, not run for this branch |
| macOS arm64 (CI) | Same pin | The SDK workflow's matrix row: CI only, not run for this branch |
| Windows x64 | The same pin's `win-x64` build, which GlassWork's desktop CI and release vendor | not run for GlassPDF: out of scope (a commented row in the SDK workflow) |

The render goldens were generated on macOS arm64 only (see
[rendering](rendering.md)). The Rust toolchain floor is 1.88
(`rust-version` in `Cargo.toml`).

## HTML print (GlassWork's host)

GlassWork prints HTML to PDF with its pinned Chromium (147.0.7693.0,
mac_arm-1585606); that is host code, not GlassPDF, which reads the result
back. On a two-page report Chromium tagged the PDF with no flag set; setting
its outline and tagging flags added a four-entry outline and 725 bytes
([accessibility](accessibility.md)). WebView2 on Windows is not run
(out of scope).
