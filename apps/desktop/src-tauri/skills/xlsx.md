# xlsx
> Excel workbooks (.xlsx/.xlsm) and CSVs: edit as live models, export versioned copies, preserve macros and styles.

## Model workflow

Edit workbooks with the spreadsheet engine, never file/Python tools. Pass a path as `target`; opening and live-model routing are automatic. Default `inspect` summarizes.

1. Read with an `inspect` query. Templates: `cell_range` with `{"sheet":"Sheet1","range":"A1:C20"}`, `formula_audit`, `source_coverage`, `hardcode_audit`, `dependency_trace`, `assumption_book`, `diagnostics`, `scenario_outputs`. Check truncation (`maxRows` default 200); partial results cannot prove an audit clean. If opening fails, report it; never bypass the engine.
2. Edit with `spreadsheet_edit` operations. Batch related edits (values, formulas, formats, styles, provenance, charts); recalculation is automatic. Cells use A1 references; indices are 1-based. `number_format` takes an Excel code, `{"code":"$#,##0.00"}`, or `"general"` to reset. For repeated formulas, write one template row and `fill_down` to the last data row: relative references shift, $ anchors hold, values and formats copy.
3. Save when requested: `operations` and `export` may share one call. If export fails after edits land, retry export alone. `export:{}` saves a versioned workbook beside the source. Only a requested overwrite uses the source path, after a backup. For selected-sheet PDFs use `export:{format:"pdf",selections:[{sheet:"Summary",range:"A1:H40"}]}`. LibreOffice prints a private copy in workbook order; omit range to keep print settings. The receipt states layout and cache-freshness limits.
4. Verify the written file with `{"target":<file>,"request":{"type":"verify","expectedText":[...]}}` through `inspect`. Include key labels and computed values; add `baselinePath` for imported workbooks. Lost formulas/caches/parts, new errors and results converted to text fail. Reconcile other changes (`changedScalars`, `addedScalars`, `changedFormulaCaches`) with requested edits and dependencies. Scalar checks cover type changes and removals; untouched identifiers stay text. Inspect ranges if samples truncate. Fix or report failed checks; never weaken them for `ok:true`.

Audits (`formula_audit`, `hardcode_audit`, `source_coverage`, `diagnostics`) take `params.sheet` (omit for all sheets) and reject unsupported parameters. `hardcode_audit` counts text constants from column B (`minColumn:1` adds A); a constant is not proof a formula belongs there. Raw queries: one read-only DuckDB statement per call. Blank `display_value` is '' not NULL: parse with `TRY_STRPTIME(NULLIF(display_value,''),'<format>')` or `TRY_CAST`; review failures before excluding rows.

In edit batches, style and autofit operations sit beside `set_cells` in `operations`, never inside `cells`. A validation refusal applies nothing: fix the named spot and resend. After an execution failure, read the receipt before retrying.

In a live Workbench grid, applied edits finish the task; export and verify only for a requested file.

## Calculations and provenance

- Keep calculations live: `=SUM(B2:B9)`, not a frozen total. Reference labeled assumptions: `=B5*(1+$B$6)` with B6 labeled "Growth rate".
- Attach provenance to researched inputs and material assumptions with `attach_source` (title + uri), `set_researched_cells`, or `add_assumption`. Routine transcription needs no comments unless requested.
- `set_researched_cells` takes `cell_ref`, `value`, optional `number_format` and the captured `evidence_number` (`[n]`), attaching value and evidence together.

## Formatting

Use banker colors only if requested or already present, and only on edited financial inputs/formulas: hardcodes blue `#0000FF`, same-sheet formulas black `#000000`, cross-sheet formulas green `#008000`, external references purple `#7030A0`. Preserve styles on routine edits. Batch `set_cell_styles` by range; `autofit_columns` only where new formats need width.

## Delivery

- Export reports inherited errors but refuses errors not proven inherited from the source unless `export:{allowFormulaErrors:true}` (only when the user asks to keep them). Separate inherited errors and retained unsupported calculations from new failures. Keep formulas and disclose limits; never replace them to clear diagnostics.
- Check key totals with model SQL or a calculator.
- Report the exported path and any backup.

Use Python/pandas only to clean raw delimited data BEFORE import, never on workbooks; separate writers drop retained features.
