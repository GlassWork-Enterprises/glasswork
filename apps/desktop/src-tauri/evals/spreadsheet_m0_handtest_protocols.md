# GlassSheet M0 hand-test protocols: P-50MB and packaged Windows

These two protocols are **machine-dependent and permission-gated**. Until a
named human or GUI-automation run completes them on the required machine and file,
M0 stays **uncertified** for the performance and packaged-Windows gates —
"uncertified", not passing. An unavailable machine is not a pass.

## P-50MB: large-workbook import protocol

### Fixture generation (deterministic, do not commit the binary)

Generate the fixture on the test machine with Python (openpyxl). The
generator is deterministic (fixed seed) so runs are comparable across
machines. Aim for a ~50 MB `.xlsx` — roughly 12 sheets × 40k rows × 12
columns of mixed strings/numbers/dates, plus one sheet with a native
column chart and one hidden sheet (so the fidelity warnings path is
exercised too).

```python
import random
from openpyxl import Workbook
from openpyxl.chart import BarChart, Reference

random.seed(20260920)
wb = Workbook()
for s in range(12):
    ws = wb.create_sheet(f"Data{s+1:02d}") if s else wb.active
    if s == 0:
        ws.title = "Data01"
    ws.sheet_state = "hidden" if s == 11 else "visible"
    for r in range(1, 40001):
        ws.append([
            f"row-{r}-{random.randint(0, 99999)}",
            random.random() * 1000,
            random.randint(0, 10**9),
            f"2026-{random.randint(1,12):02d}-{random.randint(1,28):02d}",
        ] + [random.random() for _ in range(8)])
chart_ws = wb.create_sheet("Chart")
c = BarChart()
c.add_data(Reference(wb["Data01"], min_col=2, min_row=1, max_row=40000))
chart_ws.add_chart(c, "A1")
wb.save("P-50mb.xlsx")
```

Record the SHA-256 of the generated file in the run log.

### Run steps (permissioned machine only)

1. Cold-start the app. Import `P-50mb.xlsx` via the Workbench file picker.
2. During import, attempt **cancellation** at ~30% progress (the progress
   reporter shows the phase). The import must stop promptly and must not
   leave a half-registered model: re-opening the model list shows no
   phantom entry, and the temp dir contains no orphaned `.duckdb`.
3. Re-import without cancelling. Record wall-clock import time and peak
   RSS (Activity Monitor / Task Manager).
4. Apply one `SetCellValues` batch (100 cells) on `Data01`; record
   apply latency and confirm the projection watermark advances
   (`min(ledger, projection)` — a stale projection must report its
   served sequence, never the ledger head).
5. Export to a new path **without** confirmRebuild: expect the needs-
   confirmation refusal naming what a rebuild would drop. Re-run with
   `confirmRebuild: true`; confirm the hidden sheet is still hidden on
   reopen and the chart sheet survived via surgery (or, on the rebuild
   path, that the typed `WorkbookExportFallback` reason appears in the
   result message).
6. Check the import warnings surface: the model must carry zero warnings
   for this fixture (all charts readable); if any appear, they must be
   typed (`unreadableNativeCharts` / `unsupportedNativeChart` / `simplifiedNativeChart`), never
   only a console line.

### Pass criteria

- Import completes; cancellation is honored within a few seconds with no
  orphaned state.
- Apply latency on the 480k-row model stays interactive (record the
  number; no fixed bar is set until a baseline exists).
- Visibility and chart fidelity hold across the export round-trip.
- The run log (machine, OS, file SHA-256, timings, app version) is
  attached to the M0 certification note.

## Packaged Windows: responsiveness / cancellation hand-test

### Setup

- Windows 10/11 machine with the **packaged** (installer/MSI) GlassWork
  build, not a dev serve. Record the exact version string from Settings.
- Test files: the repo's parity corpus workbooks (small), plus the
  generated `P-50mb.xlsx` copied from the machine that generated it
  (verify SHA-256 matches).

### Run steps (a person or GUI automation drives the UI)

1. Import a small corpus workbook; confirm the sheet renders and the
   provenance/sources sheets stay hidden.
2. Import `P-50mb.xlsx`. While the progress bar is moving, click Cancel.
   The UI must return to idle promptly; no spinner-of-death, no frozen
   window. Confirm via the model list that no partial model was kept.
3. Re-import `P-50mb.xlsx` to completion. Scroll the grid rapidly —
   virtualization must keep up (no white flashing longer than a beat).
4. Apply a 100-cell batch; the grid must reflect it without a full
   re-render freeze.
5. Export the model over its own path: the rebuild-consent dialog must
   appear, name what would be dropped, and offer a safe alternative path.
   Confirming proceeds; cancelling leaves the original byte-identical
   (compare SHA-256 before/after a cancelled export).
6. Collect: screen recording of steps 2–4, the run log, and the
   `GlassWork Sources` / import-warnings state for the P-50mb model.

### Pass criteria

- Cancellation is honored in the packaged build (this is the gate most
  likely to differ from dev: the packaged runtime's threading and the
  dev server's are not the same).
- No frozen UI longer than ~2s during import/scroll/apply on the 50 MB file.
- Export consent copy is accurate about what a rebuild drops.

## Certification ledger

| Gate | Machine | File (SHA-256) | Result | Date | Run by |
|---|---|---|---|---|---|
| P-50MB import/cancel | — | — | UNCERTIFIED | — | — |
| Packaged Windows responsiveness | — | — | UNCERTIFIED | — | — |

Fill one row per completed run. Until then, M0 is uncertified on these
two gates regardless of what the Linux/dev-machine results say.
