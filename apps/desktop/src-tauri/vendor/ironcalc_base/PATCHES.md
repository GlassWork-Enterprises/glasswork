# Local IronCalc patches

This directory is IronCalc Base 0.8.3. Upstream offers it under "MIT OR
Apache-2.0"; GlassWork **elects MIT** and redistributes this fork under MIT
alone. That election is declared in this directory's `Cargo.toml`, marked at
the top of every modified source file, and attributed in the repository
`NOTICE`. Both upstream license texts are retained here unmodified.

Electing MIT is deliberate: Apache-2.0 §4(b) obliges a redistributor to carry
prominent notices on every changed file, which is a standing obligation on a
fork that tracks upstream. MIT asks only that the copyright and permission
notice travel with the code. Keep the election if the fork stays patched.

## Engine patches

GlassWork carries the engine patches below, each marked in its files.
Patches 1, 2 and 5 are tested through the host adapter
(`src/calc/ironcalc_engine.rs`); patches 3 and 4 by tests inside this crate;
patches 7, 13, 14 and later ones by both.

1. **Incremental evaluation API** (`src/model.rs`).
   `Model::evaluate_dirty_cells` invalidates and recursively evaluates a
   caller-supplied complete dirty formula set while retaining unaffected
   cached formula results. IronCalc 0.8.3's public `evaluate` clears the
   whole formula cache, formula support graph, LET/LAMBDA state, and walks
   every occupied cell. Its single-cell recursive evaluator is private, so
   the incremental contract cannot be implemented truthfully in an adapter
   alone. The patch invalidates the supplied cell cache and support entries,
   resets LET/LAMBDA state, evaluates the supplied complete set, and
   refreshes conditional-formatting results while retaining unaffected
   cached formula values. Workbench owns the reverse dependency proof and
   falls back to full evaluation for spill-capable, dynamic, volatile, or
   unresolved formulas.

2. **External workbook references are unavailable, not broken**
   (`src/model.rs`). Upstream evaluates a reference into another workbook
   (`'[2]GAAP-Financials'!E5`, or a range of one) as `#REF!`, the same
   error as a genuinely broken internal reference. No in-process source
   exists for an external link, so the patch evaluates it as the
   engine-private `#N/IMPL!` (`Error::NIMPL`) instead. The host treats that
   marker as a calculation limit and keeps the workbook's imported cached
   result rather than overwriting it with a fabricated `#REF!`. Only the
   evaluated reference is classified: an unused external branch
   (`IF(TRUE, MissingSheet!A1, '[2]X'!A1)`) still reports the broken
   internal reference.

3. **Sheet names quote whenever they are not bare identifiers**
   (`src/expressions/utils/mod.rs`). Upstream decides whether a sheet name
   needs quotes with a partial punctuation deny-list, which omits characters
   such as `&`, `%` and `=`. `'SG&A'!C5` therefore serialized as `SG&A!C5`
   and then evaluated as `#NAME?`. The patch quotes every name that is not a
   valid A1 identifier, reusing the lexer's own rule. An empty name stays
   bare, as upstream: `ADDRESS(1,1,1,TRUE,"")` is `!$A$1`.

4. **Date and time format tokens ignore case** (`src/formatter/lexer.rs`).
   Excel reads `YYYY/MM/DD` and `yyyy/mm/dd` identically; upstream only
   recognized the lowercase `d`, `m`, `y` and `s` tokens, so
   `TEXT(DATE(2022,10,25),"YYYY/MM/DD")` rendered the letters literally.
   Quoted and escaped literals keep their case.

5. **Literal multiple suffixes** (`src/formatter/lexer.rs`).
   Excel accepts the unquoted `x` in `0.0x` and `0.00x` financial multiple
   formats. Upstream rejects it, so `TEXT(12.34,"0.0x")` returns `#VALUE!`
   during recalculation. Treat `x` and `X` as literal tokens, retaining case.

6. **Standard R1C1 omitted zero offsets** (`src/expressions/lexer/ranges.rs`).
   Excel SpreadsheetML uses `RC[-1]`, `R[-2]C`, and `RC` to mean relative zero
   row/column offsets. Upstream's lexer comments advertise these forms but
   require explicit numeric/bracket offsets, rejecting ordinary XML workbook
   formulas. Accept an omitted row before `C` and an omitted column before an
   operator or end of input as relative zero. Existing bounds/identifier rules
   still reject malformed references. Lexer tests and the host SpreadsheetML
   conversion fixture cover mixed absolute/relative references and ranges.

7. **Deleting rows or columns shrinks the ranges that span them**
   (`src/expressions/parser/stringify.rs`). Excel and LibreOffice move a
   range as a whole: the deleted rows or columns drop out and the rest
   closes up, so `SUM(A1:A3)` less row 1, 2 or 3 reads `SUM(A1:A2)`, and a
   delete that removes the whole range leaves `#REF!`. Upstream displaced
   each corner alone, so a corner inside the deleted band became `#REF!`:
   `SUM(A1:#REF!)`, which evaluates to `#VALUE!` (upstream's `actions.rs`
   note and its `test_delete_columns` FIXME record the gap). The patch
   shrinks a range along the deleted axis and prints it without further
   displacement. Single references, inserts, row and column moves, and
   ranges spanning every row or column of the deleted axis keep upstream
   behavior. A range shrunk to one cell keeps its range form (`A1:A1`), as
   LibreOffice writes it. Cell formulas and conditional-format formulas
   print through this function, and the host rewrites defined names with
   it. Tests cover rows and columns, first, last, middle, crossing and
   whole deletes, absolute and mixed references, and cross-sheet and
   same-sheet formulas, against LibreOffice 26.8's results for the same
   workbook.

8. **Literal tilde wildcard criteria** (`src/functions/util.rs`).
   Equality and inequality aggregate criteria now route tilde escapes through
   the shared wildcard matcher. The matcher parses once rather than replacing
   fragments of an escaped regex: `~~`, `~*`, and `~?` match literals, while
   trailing tildes and tildes before ordinary characters remain literal.
   In-module regressions cover mixed escapes, regex punctuation, exact and
   search matching, and SUMIF/SUMIFS/COUNTIF/COUNTIFS/AVERAGEIF consumers.

9. **Signs at the displayed precision** (`src/formatter/format.rs`).
   The automatic minus sign is based on the rendered integer/fraction digits,
   rather than a strict magnitude threshold. This preserves negative one-unit
   values and values rounding to them (for example -0.1% and -0.09 formatted
   as 0.0), while values displayed as zero remain unsigned. Explicit negative
   sections retain their own sign/parentheses. Fixed subunit values round
   once at the requested decimal place, avoiding significant-digit then
   decimal double rounding (0.0499 becoming 0.1 under 0.0). Scientific and
   whole-number rounding retain the existing policy. In-module regressions
   cover percentages, decimals, integers, rounded/negative zero, both sides
   of a rounding boundary, and explicit sections.

10. **The array classifier is public**
    (`src/expressions/parser/static_analysis.rs`). `run_static_analysis_on_node`
    decides whether a formula becomes an array formula that spills into
    other cells. It was crate-private. The host has to make the same
    decision to know when an incremental recalculation is unsafe (patch 1),
    and a second copy of the rule would drift from the engine's. Visibility
    only; no behavior changes.

11. **XIRR Newton root admission** (`src/functions/financial/financial_util.rs`).
    Both default-guess and high-rate Newton attempts share finite-rate,
    rate-greater-than-minus-one and scaled-residual convergence checks.
    Reject invalid attempts without clamping so the existing bisection and
    high-rate fallback remain available. Worksheet regressions use real
    dates 2026-11-20 and 2028-11-19, downside/positive controls and explicit
    guesses; helper/error tests cover invalid attempts and fallback.

12. **The release is the crate version, not `git describe`** (`build.rs`).
    `INFO("release")` returns the `GIT_VERSION` that the build script sets.
    Upstream's script takes it from `git describe` and watches `.git/HEAD`
    and `.git/refs` beside the crate, which neither the published crate nor
    this directory has. Git described the repository around the fork, so
    the function returned GlassWork's own tag or commit. Cargo treats a
    missing watched path as changed, so every build reran the script and
    recompiled this crate and the host crate. The patch sets `GIT_VERSION`
    to `v` plus the crate version (`v0.8.3`, upstream's tag for this
    release) and watches `build.rs` alone. A test inside this crate asserts
    the value; it fails on upstream's script.

13. **A printed formula keeps the parentheses that carry meaning**
    (`src/expressions/parser/stringify.rs`). Upstream (0.9.1 included) decides
    parentheses per operator and misses cases: `(A1+2)%` printed as `A1+2%`,
    `"x"&(1<>2)` as `"x"&1<>2`, `(1<2)=(3<4)` as `1<2=3<4`. The model stores
    the printed text, re-parses it on every sheet change, and gives cells
    whose text matches one shared tree, so a lost pair changed values as well
    as the text the host saves. The patch compares one precedence table with
    the level at which the parser reads each operand. Right-hand sums keep
    their pair too (`A1+(B1+C1)`), because regrouping changes floating-point
    results. `^` keeps upstream's list, which only errs toward extra pairs.
    A test nests every operator in every other and requires the printed text
    to parse back to the same tree. `move_formula.rs`, a second printer that
    only cut-and-paste uses and the host never calls, is unpatched.

14. **Arithmetic without a finite result is an error** (`src/arithmetic.rs`,
    `src/model.rs`, `src/functions/math_and_trigonometry/mathematical.rs`).
    Upstream returned infinity and NaN as numbers: they show as `#NUM!`, but
    IFERROR and ISERROR do not see an error, and `1/(0^-1)` was 0. Operators
    now return `#NUM!`, and `^` and POWER share one function: 0 to a negative
    power is `#DIV/0!`; 0^0 and overflow are `#NUM!`. Upstream 0.9.1 also
    types `^`, but reports overflow as `#DIV/0!`.

15. **Text given directly to a function is not ignored** (`src/cast.rs`,
    `src/functions/math_and_trigonometry/mathematical.rs`,
    `src/functions/logical/and_or_xor_not.rs`). Upstream skipped it as if it
    came from a cell, so `MAX(1,"a")` was 1 and `OR("x",TRUE)` was TRUE.
    MAX and MIN now convert direct booleans and numeric text and reject other
    text with `#VALUE!`; AND, OR and XOR reject text other than "TRUE" and
    "FALSE". Text and booleans read from a reference or an array are still
    ignored, also through a defined name, `@`, INDEX, OFFSET, INDIRECT,
    CHOOSE, XLOOKUP, IF, IFS or SWITCH (`Model::comes_from_reference`). A LET
    or LAMBDA variable counts as a reference, as its origin is not recorded.
    MAX and MIN share one body, adapted from IronCalc 0.9.1.

16. **A function result that is not finite is an error**
    (`src/functions/mod.rs`, `src/calc_result.rs`,
    `src/functions/math_and_trigonometry/mathematical.rs`). Patch 14 covers
    operators; functions still returned infinity and NaN as numbers, so
    `IFERROR(EXP(1000),"e")` showed `#NUM!` and `MAX(5,EXP(1000))` was 0.
    `Model::evaluate_function`, which every function call goes through, now
    turns such a result into `#NUM!`, also element by element in an array.
    MAX and MIN return 0 only when there were no numbers.

17. **Numbers become text at 15 significant digits** (`src/number_format.rs`,
    `src/cast.rs`, `src/functions/text/`, `src/functions/database.rs`,
    `src/functions/lookup_and_reference/xmatch.rs`,
    `src/functions/engineering/complex.rs`). Upstream printed every digit, so
    `1/3&""` had 16 decimals, `0.1+0.2&""` was `0.30000000000000004` and
    `1E21&""` was written out. `number_to_text` replaces each copy of that
    conversion: `&`, CONCAT, CONCATENATE, TEXTJOIN, LEN, TRIM, UNICODE,
    TEXTSPLIT, ARRAYTOTEXT, XMATCH's regex mode, number headers in the database
    functions, and every function that asks for text. The existing
    `to_precision_str` was not enough: it writes `1e21` and `1e-5`. The points
    where scientific notation starts are those Apache POI records from Excel.
    Stored numbers and formula text do not change; complex-number functions
    read a number argument directly, so it keeps its digits. As in Excel, a
    criterion built with `&`, such as `">="&A1`, now carries 15 digits.

18. **TEXTJOIN, ROUND and XLOOKUP** (`src/functions/text/common.rs`,
    `src/functions/math_and_trigonometry/mathematical.rs`,
    `src/functions/xlookup.rs`, `src/functions/spill_functions.rs`).
    TEXTJOIN with ignore-empty on now also skips empty text, whether typed or
    from a cell or array, and accepts array arguments, which were `#N/IMPL!`.
    ROUND, ROUNDUP and ROUNDDOWN take the scaled value at 15 significant
    digits, so `ROUND(1.005,2)` is 1.01 and `ROUNDDOWN(2.03,2)` stays 2.03;
    adapted from IronCalc 0.9.1, but negative digits multiply by an exact
    power of ten, and a position past the 15th digit leaves the number alone.
    TRUNC is unpatched. XLOOKUP accepted only ranges and returned `#N/A` for
    anything else, ignoring if-not-found; its lookup and return arguments may
    now each be a range or an array. Its search code is unchanged.

19. **COLUMN of several columns in SUMPRODUCT** (`src/model.rs`,
    `src/new_empty.rs`, `src/functions/math_and_trigonometry/sumproduct.rs`,
    `src/functions/lookup_and_reference/mod.rs`). COLUMN gave only the first
    column of a wide reference, so `SUMPRODUCT(COLUMN(A1:C1))` was 1, not 6.
    Inside a SUMPRODUCT argument it is now a row with each column number; `@`
    and referenced cells still give one value. IronCalc 0.9.1 returns the array
    everywhere, but 0.8.3 rejects arrays as single-value arguments, as in
    `INDEX(A1:C1,1,COLUMN(B1:C1))`, so elsewhere COLUMN still gives the first
    column. ROW has the same limit and is unpatched. A function that takes no
    array, such as MOD, is `#N/IMPL!` over such a COLUMN in SUMPRODUCT.

20. **Unary minus and results of IFS and SWITCH** (`src/model.rs`,
    `src/expressions/parser/mod.rs`, `src/expressions/parser/stringify.rs`,
    `src/expressions/parser/static_analysis.rs`). The parser dropped every pair
    of minus signs, from the formula text too, so `SUMPRODUCT(--(A1:C1=2),A1:C1)`
    was 0. Each minus is now kept, as in IronCalc 0.9.1, and unary minus and `%`
    work on each element of an array, which was `#N/IMPL!`. IFS and SWITCH were
    declared to return one value, so `IFS(TRUE,A1:C1)` was `#VALUE!`, or a panic
    in debug builds; they now spill like IF. Moving a formula
    (`move_formula.rs`, which the host does not use) still loses some
    parentheses, as upstream does.

21. **COUNTIF with a list of criteria** (`src/functions/statistical/if_ifs.rs`,
    `src/expressions/parser/static_analysis.rs`). Upstream turned a range or
    array criterion into one that matches nothing, so
    `SUMPRODUCT(COUNTIF(A1:D1,A1:D1))` and `SUM(COUNTIF(A1:D1,{"a","b"}))` were
    0, with no error. COUNTIF now gives one count for each value in the list, in
    the list's shape, and spills when it stands alone in a cell, as upstream's
    SUMIF does; both read the list through `Model::criteria_grid`. A list of one
    value gives one number, and a single criterion is counted as before.

22. **COUNTIFS, SUMIFS, AVERAGEIF, AVERAGEIFS, MINIFS and MAXIFS with lists of
    criteria** (`src/functions/statistical/if_ifs.rs`,
    `src/functions/math_and_trigonometry/mathematical.rs`,
    `src/expressions/parser/static_analysis.rs`). As COUNTIF before patch 21, a
    list matched nothing: the result was 0, or `#DIV/0!` for the averages. Each
    now gives one result for each value, with its own empty result or error,
    and spills. Several lists combine as arrays do in Excel: lists of the same
    shape in pairs, a row with a column as a grid, and `#N/A` where a shorter
    list has no value. Excel's result for lists of different lengths is inferred
    from its general rule for arrays; LibreOffice gives `#VALUE!` there. A grid
    larger than a whole column and than every list is `#SPILL!`, so a whole
    column with a whole row cannot exhaust memory. COUNTIF now runs through
    COUNTIFS, with the same results; SUMIF keeps upstream's own code.

23. **Dates written with the month's name** (`src/formatter/format.rs`,
    `src/functions/date_and_time.rs`). `DATEVALUE("11 July 2026")` and
    `DATEVALUE("Nov 23, 2026")` were `#VALUE!`: the text was cut at its first
    space, and at any capital T, so `8-OCT-2026` failed too. Both forms are now
    read, with or without a time after them, and the same text typed in a cell
    becomes a date, as in Excel. Only English month names, whole or cut to
    three letters, and only four-digit years: `May 5 10` stays text.

Prefer upstreaming each patch and removing it from this fork when a
compatible release contains the behavior.

23. **AND and OR propagate later errors** (`src/functions/logical/and_or_xor_not.rs`).
    Stopping at the first decisive boolean hid later errors in direct
    arguments, arrays and ranges. Both functions now evaluate the remaining
    values. For example, `OR(TRUE,"x")` returns `#VALUE!` just as
    `OR("x",TRUE)` does. Text in references continues to be ignored.

## Files that differ from 0.8.3

`UPSTREAM-SHA256SUMS` records the published crate's bytes.
`tests/vendor_locks.rs` in the host crate fails when a file differs from it
without being listed here, when a modified Rust source lacks the GlassWork
notice at its top, or when a listed file no longer differs.

- `src/formatter/format.rs` — patches 9 and 23 and their unit regressions.
- `src/functions/date_and_time.rs` — patch 23.
- `src/model.rs` — patches 1, 2, 14, 19 and 20.
- `src/new_empty.rs` — patch 19.
- `src/functions/math_and_trigonometry/sumproduct.rs` — patch 19.
- `src/functions/lookup_and_reference/mod.rs` — patch 19.
- `src/functions/statistical/if_ifs.rs` — patches 21 and 22.
- `src/functions/util.rs` — patch 8 and its unit regressions.
- `src/functions/financial/financial_util.rs` — patch 11 and its unit regressions; retains the earlier IRR invalid-root guard.
- `src/expressions/utils/mod.rs` — patch 3, plus unit assertions.
- `src/formatter/lexer.rs` — patches 4 and 5.
- `src/expressions/lexer/ranges.rs` — patch 6.
- `src/expressions/lexer/test/test_ranges.rs` — tests for patch 6.
- `src/expressions/parser/stringify.rs` — patches 7, 13 and 20.
- `src/expressions/parser/mod.rs` — patch 20.
- `src/expressions/parser/tests/test_print_round_trip.rs` — added: tests for
  patch 13.
- `src/expressions/parser/tests/test_stringify.rs` — patch 13; upstream's
  `1 + (3+5)` case now keeps its parentheses.
- `src/expressions/parser/tests/mod.rs` — registers patch 13's tests.
- `src/arithmetic.rs` — patch 14.
- `src/functions/math_and_trigonometry/mathematical.rs` — patches 14 to 16,
  18 and 22.
- `src/functions/mod.rs` — patch 16.
- `src/calc_result.rs` — patch 16.
- `src/cast.rs` — patches 15 and 17.
- `src/number_format.rs` — patch 17 and its unit regression.
- `src/functions/text/common.rs` — patches 17 and 18.
- `src/functions/xlookup.rs` — patch 18.
- `src/functions/spill_functions.rs` — patch 18.
- `src/functions/text/textsplit.rs` — patch 17.
- `src/functions/text/arraytotext.rs` — patch 17.
- `src/functions/lookup_and_reference/xmatch.rs` — patch 17.
- `src/functions/database.rs` — patch 17.
- `src/functions/engineering/complex.rs` — patch 17.
- `src/functions/logical/and_or_xor_not.rs` — patches 15 and 23.
- `src/test/test_fn_or_xor.rs` — patches 15 and 23; upstream's `OR("",TRUE)`,
  `OR("",FALSE)` and the XOR pair now expect `#VALUE!`.
- `src/test/test_formula_semantics.rs` — added: tests from patch 15 on.
- `src/test/test_operator_semantics.rs` — added: tests for patches 13 and 14.
- `src/test/mod.rs` — registers them.
- `src/expressions/parser/static_analysis.rs` — patches 10 and 20 to 22.
- `src/test/test_actions.rs` — tests for patch 7; upstream's
  `test_delete_columns` FIXME now asserts Excel's `SUM(D4:K4)`.
- `src/test/test_sheets.rs` — test for patch 3.
- `src/formatter/test/test_dates.rs` — test for patch 4.
- `src/test/test_today.rs` — test for patch 4 through `TEXT`.
- `build.rs` — patch 12.
- `src/test/test_cell_info_n_sheets.rs` — test for patch 12.
- `Cargo.toml` — `license = "MIT"`, the license election.
- `README.md` — trailing blank lines removed; no content change.
- `.gitignore` — also ignores the `Cargo.lock` a local `cargo test` creates.
- `PATCHES.md` — added: this file.
- `UPSTREAM-SHA256SUMS` — added: the upstream manifest.
- `LICENSE-MIT` — added: upstream's MIT license text, unmodified.
- `LICENSE-Apache-2.0` — added: upstream's Apache-2.0 text, unmodified.
