# workmate-spreadsheet
> Recipe for working inside Workbench's open spreadsheet model.

Use this when Workbench is already connected to an open spreadsheet: the run context names the bound workbook, already imported into the live spreadsheet model. In a PDF, Word or Slides session, a workbook you only read for data is imported on first touch and is not the open document. Your job is to move through the model, not around it.

Loop:

1. Orient with `inspect` (a `query` request on the open workbook). Start with workbook/sheet shape, used ranges, formulas, headers, totals, and any cells the user named. Ask SQL-style questions against the model before guessing.
2. Edit with `spreadsheet_edit` operations. Batch related changes in one request. Prefer formulas over frozen numbers. Use named operations for cells, formatting, rows, columns, sheets, and charts so the ledger, undo, recalc, and grid events all stay aligned. Row/column indices are 1-based. Build repetitive ranges (schedules, projection rows) as one template row plus one `fill_down` — never hundreds of hand-written `set_cells` rows.
3. Verify before declaring done. "Done" means all four checks pass: engine truth (a `query` request re-reads what you changed), structural hygiene (no new formula errors), declared invariants (an empty `assertions` array in the edit result — non-empty means your batch broke an invariant: fix or explain it, never retry blindly), and visual confirmation (a `summary` request; `render` only if layout is in doubt).
4. When you build or restructure a model, declare invariants with `add_assertion` (balance sheet balances, cash ties, sources = uses). They are durable: re-checked after EVERY later batch by ANY actor, queryable via the `diagnostics` template. Declare PER-GROUP ties (each category's SUMIFS vs its source rows), never one grand total — a grand-total match has zero power against misallocation.
5. Handoff briefly: say what changed, where it changed, and any assumption or unresolved choice.
6. Export only when requested: `spreadsheet_edit` with `export:{}` creates a versioned workbook. For selected tabs use `export:{format:"pdf",selections:[{sheet:"Summary",range:"A1:H40"}]}`; LibreOffice prints a private model copy. Omit `range` to keep sheet print settings, and review the receipt's layout/cache limits.

Rules:

- Do not re-import the open workbook.
- Do not edit workbook bytes with file tools, raw Python workbook libraries, or ad hoc ZIP/XML changes.
- Keep source data recoverable. New outputs belong in new ranges/sheets unless the user asks to replace existing content.
- For charts: inspect once, then `add_chart`/`update_chart`; done means inspect shows the chart's series bound to the intended cells with numeric points.
- After any styling, number-format, width, or chart change, run a `summary` request over the touched range; an empty `problems` list is the pass condition. A #### overflow is a defect — autofit or shorten the format.
- Before handoff on a model you edited structurally, run a `check` request; fix or report every error-severity finding. If `complete` is false, page with the cursor until it is true or the cursor stops advancing; `truncatedRuleIds` are unaudited, not clean.
- Inspect summaries first; use `render` when layout needs visual review. Read `truncatedCells`, `overflowCells`, `charts`, and `notes`, then inspect the PNG. Use `highlight` to mark edited cells.
- A chart's `rasterized:false` means only a placement box was drawn; follow `notRasterizedReason`. Verify series values through inspect even when the chart is rasterized.
- Report inspect findings in your own words. Never paste inspect display text into an answer as a literal; workbook values reach the user as `[[val:Sheet!Ref]]` anchors.
- Style by `range`, not per cell; finish formatting with `autofit_columns` instead of guessing widths. Set widths in Excel character units, row heights in points.
- Tool validation errors name the offending fields and show a worked example — use it to correct the call.
