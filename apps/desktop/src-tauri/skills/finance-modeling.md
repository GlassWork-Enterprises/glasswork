# finance-modeling
> Conventions for financial deliverables: sourced inputs, referenced assumptions, independently verified totals, honest fit.

## Every assumption is a cell

- One assumption, one labeled cell, referenced everywhere it is used: `=B5*(1+$B$6)`, never `=B5*1.05`. A constant buried in a formula is an untestable opinion.
- Group assumptions in a dedicated block or sheet with label, value, unit, and source. In a bound spreadsheet model, register them via a `spreadsheet_edit` `add_assumption` operation so the `assumption_book` query template lists them.

## Every hardcode has a source

- Cite each hardcoded input to something a reader can check: source workbook file/sheet/cell, filing name plus page, or URL plus retrieval date. "Management guidance" is not a source; "FY25 10-K, p. 47" is.
- Attach citations with a `spreadsheet_edit` `attach_source` operation (title + uri) or `add_comment`; in python, `glasswork.cite(...)`.
- Before delivering, run the `hardcode_audit` and `source_coverage` templates via an `inspect` query with a raised `maxRows` (default 200 truncates). Every uncited hardcode is a finding to fix, not a footnote.

## Verify totals from raw data

- Re-compute every displayed total independently from the raw rows (python/pandas, or model SQL) and assert it equals the model's cell. Never trust a total because the cell contains a SUM.
- Balance checks are assertions, not eyeballing: assets − liabilities − equity = 0; beginning cash + change = ending cash; segment detail sums to the consolidated line. `glasswork.assert_balanced(...)` exists for exactly this.
- In a bound spreadsheet model, make the invariant durable with `add_assertion` — it re-checks after every later batch by any actor, so a future edit that breaks the tie fails loudly instead of silently. The standard three:
  - Balance sheet balances: `{"type":"add_assertion","label":"Balance sheet balances","formula":"=ABS(BS!B40-BS!B75)","tolerance":0.01,"sheet_name":"BS"}`
  - Sources equal uses: `{"type":"add_assertion","label":"Sources = uses","formula":"=ABS(SUM(Deal!B5:B9)-SUM(Deal!D5:D9))","tolerance":0.01,"sheet_name":"Deal"}`
  - Cash ties: `{"type":"add_assertion","label":"CF ending cash ties to BS","formula":"=ABS(CF!B30-BS!B5)","tolerance":0.01,"sheet_name":"CF"}`
- Declare assertions as PER-GROUP ties (each category's SUMIFS against its source rows plus a row-count check), never one grand total — a grand-total match passes misallocation by construction, and misallocation is the most common pivot/aggregation error.
- Cross-foot: the sum of row totals must equal the sum of column totals. Check both directions.

## Invert before delivering

- List the two or three inputs that would most change the conclusion — usually growth, margin, and the discount or exit multiple. Sanity-check each: is it inside the historical range? What does the conclusion look like at the bear-case value?
- `dependency_trace` on a suspect cell shows everything it touches.
- State explicitly what would have to be true for the conclusion to be wrong.

## Presentation

- Negatives in parentheses: (1,234), never -1234.
- Zeros display as "-".
- Percents to one decimal: 12.3%.
- Every table carries units and period labels; no unlabeled magic numbers.

## Delivery bar

- Zero formula errors: `#REF!`, `#DIV/0!`, `#VALUE!`, `#N/A`, `#NAME?` anywhere means not done. Follow the xlsx skill for recalculation and verification steps.
- In a bound spreadsheet model, run an `inspect` `check` request before delivering: it flags error values, circular references, hardcoded constants inside formula bands, band-inconsistent formulas, and plug constants (=B12*1.15). Fix or report every error-severity finding; if `complete` is false, page with the cursor, and report `truncatedRuleIds` as unaudited.
- When you fit a model (regression, forecast), state goodness-of-fit honestly: R², sample size, out-of-sample behavior, and the caveat when the honest answer is that the data does not support a confident estimate.
