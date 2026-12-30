# Taking GlassSheet out of the app: the map

GlassSheet still lives inside the desktop app, unlike GlassPDF, GlassDocx and
GlassSlides. This says what ties it there, in which order to cut the ties, and what
each cut puts at risk. Counts are from December 2026; "about" marks an estimate.
Paths start at `apps/desktop/src-tauri/`.

**In short.** The code that needs the agent and the window now sits in
`src/glass_sheet/`. What remains is mostly storage, where people's edits live. Pull
requests 1 and 2 below are safe before a beta. The others are not, and none of the
first seven changes anything a user sees.

**How an edit is kept.** Every edit is written twice: first to the workbook's
**history** (the app's one SQLite database), then to its **cells** (a DuckDB file per
workbook). If the app dies in between, the next open rebuilds the cells from the
history. That order protects people's work.

## What still ties it to the app

**The database.** The engine folder never opens it. All 29 uses of `with_db` are in
`src/storage/spreadsheet_model.rs`: 11 create, find, name or link workbooks, 12 read
history, 4 write, restore or repair it, and 2 delete workbooks. Two of the 29 also
read the app's own tables (`workbench_sessions`, `projects`), and
`storage/workbench.rs` reads the spreadsheet tables. The app's migrations in
`storage/db.rs` create those tables, so an engine outside the app must create its own.

**Live state shared by the whole program.** If two engines ran in one process:

| State | What goes wrong |
|---|---|
| `SESSIONS`: open workbooks and their undo | A workbook opened by both has one set of cells and one undo list |
| `OWNERS`: one lock per workbook | Nothing: they wait for each other |
| `DUCKDB_CONNECTIONS`: open cell files | They share a limit of 16 and close each other's idle files |
| `IMPORT_REVISIONS`, `MAP_CACHE`: remembered facts | Two copies of one workbook share them; mostly harmless |
| `PROJECTION_RESTORE_LOCK`: one rebuild at a time | One engine's rebuild holds up the other |

The database connection (`DB` in `storage/db.rs`) is a seventh. It is set once, so
today a second engine cannot have a history of its own.

**Circles.** The engine calls storage on 72 lines. Storage calls back twice:
`delete_model` and `delete_models_for_session` use `evict_session` to close the
workbook. Moving the four `storage/spreadsheet_*.rs` files into the engine ends
that. A second circle stays: `export.rs` saves files through
`storage/artifact_versions.rs`, which reads workbooks through the engine.

**Helpers.**

| Module | Where it goes |
|---|---|
| `calc` | Moves. Its only tie back is three uses of cell-address helpers |
| `ooxml` | Splits. The engine takes the 10 zip and XML helpers it uses; Word and slide code stays |
| `utils` | Stays. The engine is handed three helpers: place a finished file, word a read error, find a temporary folder |
| `chart_render` | Stays, because it needs a browser. The engine is handed "draw this chart" |
| `artifact_versions` | Stays. The engine is handed "save this file" and "next free name" |

## The order, one pull request at a time

| | Pull request | Rough size | Before a beta? | What could lose work |
|---|---|---|---|---|
| 1 | Count `calc` as part of the engine | 15 lines | Safe | Nothing |
| 2 | Move the four storage files into the engine | 15,500 lines moved, about 200 changed | Safe: the compiler checks it | Nothing |
| 3 | Hand in charts, zip helpers and small helpers | About 300 lines | No: users gain nothing | Nothing saved; a preview could fail |
| 4 | Hand in file saving | About 200 lines | No | Replacing someone's real file without today's backup |
| 5 | One `SheetStore` for the live state and the history, still shared by the app | About 600 lines | No | Cells written before history: the next open drops the edit |
| 6 | Pass the store to every function; delete the shared one | About 160 functions, 480 calls, and 1,750 calls in tests; three parts or more | No | Two stores on one workbook: each misses the other's edits, and undo puts back old cells |
| 7 | Make it a package | About 95,000 lines moved, 1,000 changed | No | Nothing |
| 8 | The command and its agent tools | About 3,000 to 4,000 new lines | No | Nothing, if it never opens GlassWork's data |

**Least wanted: 6.** It is the largest, touches the path of every edit and collides
with any other spreadsheet work. Only two engines in one process need it. The command
is a process of its own with one store, so it can follow 5 and 7 and skip 6.

**Test hardest: 5.** `ten_crash_boundaries_keep_only_committed_edits` and
`cold_open_repairs_a_sheet_batch_appended_before_projection_commit` must pass
unchanged, and a copy of a real data folder must open in the old release and the new.

## Detail for the agent that does it

- **Locks.** `storage/spreadsheet_access.rs` gives the order: workbook, live session,
  projection, SQLite. It omits `PROJECTION_RESTORE_LOCK` (after the session, before
  DuckDB) and the `DUCKDB_CONNECTIONS` lock (held while a file opens). The two delete
  functions take no workbook lock.
- **One connection.** `SheetStore` shares the app's SQLite connection; it never opens
  a second one. Refuse two stores on one folder.
- **Paths.** Full paths are stored in the workbook's row and its import event, and
  `export_backup_dir` works out its folder from them. Keep the folder layout.
- **Settings.** `GLASSWORK_SPREADSHEET_EAGER_CALC_MAX_CELLS` must be handed in.
- **Tests.** Of 737 in the engine and its storage, at least 15 call app code and stay
  with the app. They are in `date_system`, `export`, `export_fidelity_tests`,
  `file_import`, `import_parity_tests`, `package_budget`, `real_file_tests` and
  `reliability_tests`.
- **Patched copies.** The new workspace must name the app's `vendor/ironcalc_base` and
  `vendor/calamine`, with a lock like pdfium-render's.
- **Source locks.** `tests/glasssheet_boundary_locks.rs` and
  `no_sqlite_upsert_replaces_a_foreign_key_parent` find the storage files by name.
