# Legacy XLS import fixtures

`legacy-types.xls` and `legacy-1904.xls` are real BIFF8 workbooks generated on
2026-10-03 with the bundled LibreOffice `MS Excel 97` export filter. The source
XLSX was created with Artifact Tool; the second copy changes the workbook date
epoch to 1904 and subtracts 1462 from its two calendar-date cells. Both have a
hidden `Lookup` sheet. LibreOffice is required only to regenerate fixtures,
never to run GlassWork or its tests.

The `Typed cells` sheet contains:

- A2: text `00123`; B2: `TEXT(2,"0.0")`, cached text `2.0`.
- C2: number 1250.5; D2/D3: boolean true/false.
- E2/E3: 2026-10-03, with E3 at 12:30; F2: 36-hour duration;
  F3: 12:00 time.
- G2: literal text `#VALUE!`; H2: text `2023`; I2: one space;
  J2: text `2026-10-02`; K2: text `TRUE`.
- C3: number 5; B3: `'Lookup'!A2+C3`, cached number 12.5;
  D4: `C3>0`, cached boolean true.
- C4: source formula `#N/A` with stale `#DIV/0!` cache (LibreOffice converted
  the authored error constant into a formula); D5: `ISERROR(C4)` true; D6:
  `ISERROR(G2)` false. The source formula must win over its cached error and
  recalculate to `#N/A` when the session warms. A separate focused helper
  regression tests actual error constants becoming equivalent error-literal
  formulas, keeping them distinct from literal error-looking text.
- E4: date-formatted `E2+1`; its numeric cache recalculates to 46299 after
  model hydration. Calamine does not expose BIFF formula number formats,
  so this formula's original date display is deliberately not retained.
- `Lookup!A2`: number 7.5.

The importer must preserve those distinctions through a new XLSX export,
retain the hidden sheet, and refuse to overwrite either original XLS file.
Original BIFF presentation, custom number formats, charts, macros, and scoped
defined names are outside this importer's fidelity contract.

`legacy-comparisons.xls` is a second real BIFF8 fixture generated the same
way: Artifact Tool XLSX followed by the bundled LibreOffice `MS Excel 97`
export filter. Its `Comparisons` sheet has inputs -1, 0, and 1 in A2:A4,
with `>`/`>=` comparisons in B:C. The zero expressions are `0`, `0*1`, and
`SUM(0,0)` so LibreOffice writes distinct, unshared formula records.
The expected boolean pairs are false/false, false/true, and true/true.
It tests both comparison tokens directly and through automatic XLSX conversion,
including the equality boundary that revealed upstream Calamine's reversal.

`legacy-shared-formulas.xls` retains the original repeated `A2>0`/`A2>=0`
patterns and their row-relative copies. LibreOffice groups these as shared
BIFF formulas. The conversion must keep each cell's own formula. The tests
also edit one record in memory to make an array formula and a shared formula
with no definition. Those must be refused with an actionable error, without
publishing a file containing changed formulas or only stale cached constants.
Users can first save such a workbook as XLSX in Excel or LibreOffice.

`legacy-spreadsheetml.xls` is a synthetic Excel 2003 XML workbook, authored in
this repository with a UTF-8 BOM and CRLF lines. It reproduces the format of a
real user import that failed with “Invalid OLE signature”, without including
user content. It covers sparse row/cell indices, leading-zero text, numeric,
boolean, date and error scalars, same-spelling error text, cached formula text,
relative/absolute R1C1 formulas, cross-sheet references and a hidden sheet.
The shared conversion path publishes a new XLSX and leaves original/occupied
files unchanged. Original XML presentation is outside legacy import fidelity;
XML named ranges and array formulas currently fail with an actionable request
to save as XLSX first. No Python or office application is required to import it.
