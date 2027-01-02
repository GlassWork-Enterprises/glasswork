# Database Migrations Runbook

GlassWork uses SQLite for all on-device durable state. The schema is
managed by a versioned migration list in
[`apps/desktop/src-tauri/src/storage/db.rs`](../apps/desktop/src-tauri/src/storage/db.rs).

This document covers:

- How migrations work day-to-day
- What automated safety nets exist
- The human runbook for recovering from a failed migration

---

## How migrations are applied

On every app launch, `storage::init` runs the full migration list in
order. The `migrations` table records which IDs have already been
applied so re-running is idempotent.

Each migration is one of:

- `apply_migration(conn, id, name, sql)` — single SQL statement
- `apply_migration_multi(conn, id, name, &[sql])` — multiple statements
  executed in one transaction

Both check the `migrations` table first and skip recorded migrations.
Each helper commits its SQL and migration ID together, or rolls both back
on failure. The complete upgrade spans these individual transactions;
earlier successful migrations remain applied if a later one fails.

---

## Automated safety nets

### Pre-migration backup

Before an existing database receives pending migrations, SQLite's backup
API writes a consistent snapshot, including committed pages still in its
write-ahead log (WAL). Copying only `glasswork.db` would omit that recent
work after a crash.

Snapshots live at
`{app_data_dir}/backups/glasswork.pre-migration.{version}-to-{migration}.{timestamp}.db`.
After the snapshot closes and its bytes are synced, an atomic write publishes
`pre-migration-{version}-to-{migration}.complete`, containing its path. The
marker includes both app version and target migration ID, so another migration
under the same development version receives its own backup.

On a retry, the marker's snapshot must exist in the backup directory and pass
SQLite `quick_check`; otherwise startup refuses to migrate. A valid marker
preserves the original pre-failure snapshot instead of replacing it with
partially upgraded state. A failed snapshot or marker write also stops startup.
An already-current schema needs no new snapshot.

Retention keeps the newest snapshot for every full app version (including
minor, patch, and prerelease components), plus up to eight additional recent
development snapshots. Both current and legacy filenames are recognized;
unknown or malformed files and directories are left untouched.

### Concurrent-instance lock

The app takes an exclusive OS file lock on `{app_data_dir}/glasswork.lock`
before inspecting backups or applying migrations. It retains the open handle
for the database lifetime. Concurrent contenders cannot both acquire ownership,
and a failed contender does not change the marker.

The file retains a PID for diagnostics and compatibility with older releases,
which refuse to start while a program with that PID runs. This release writes
it and never reads it: a restart can give the number to an unrelated program,
so only the OS lock decides. Process exit or a crash
releases the OS lock automatically; the next process reuses the same file.
Do not delete it to clear a lock: unlinking a file another process has opened
can create separate lock owners. A startup failure releases its local handle.

### Newer-schema refusal

If the database's highest recorded migration exceeds the binary's supported
migration ID, startup refuses access before writing backup files, configuring
the database for normal use, or applying migrations. Open that database with
the newer app version. Installing an older binary is not a database rollback.

### Round-trip integration test

[`apps/desktop/src-tauri/tests/migration_round_trip.rs`](../apps/desktop/src-tauri/tests/migration_round_trip.rs)
runs on every push:

1. Creates a fresh in-memory SQLite.
2. Runs every migration end-to-end.
3. Asserts every expected table and a sampling of indexes exist.
4. Asserts re-running migrations is idempotent.
5. Inserts a synthetic row early, re-runs migrations, and confirms the
   row survives the entire sequence.

These tests cover schema shape, idempotence, and selected preserved data;
they do not replace migration-specific data assertions. Unit regressions also
exercise pending WAL snapshots, newer-schema refusal, missing snapshots,
retention, and simultaneous lock contenders.

---

## Recovery runbook

### A migration failed at startup

You'll see a tracing error in the terminal where `pnpm tauri:dev` is
running, or in `~/Library/Logs/com.glasswork.app/` (macOS) /
`%LOCALAPPDATA%\com.glasswork.app\logs\` (Windows). The DB stays at
the last successful migration's state. Each migration helper commits its SQL
and migration record in the same transaction; a failed migration rolls back.

To recover:

1. **Stop every app instance.** Confirm in the OS process list that none
   remain. Leave `glasswork.lock` in place; the OS releases ownership when
   the process exits.
2. **Preserve the failed state.** Copy `glasswork.db` and any `glasswork.db-wal`
   and `glasswork.db-shm` sidecars to a separate recovery directory before
   changing anything. Retain the trace error and migration ID.
3. **Choose and verify the snapshot.** The matching `.complete` marker names
   the snapshot from immediately before that upgrade. Confirm its schema is
   suitable for the app version you intend to run, and check it with SQLite
   `PRAGMA integrity_check`. If the marker names a missing or damaged file,
   locate another verified snapshot instead of bypassing the refusal.
4. **Restore while all instances remain stopped.** Move the live database and
   its WAL/SHM sidecars out of the app directory together, then copy the verified
   snapshot to `glasswork.db`. Never leave the failed database's WAL next to the
   restored snapshot: those pages belong to a different database state.
5. **Report the failure and reopen with a compatible binary.** Include the
   migration ID and trace error. Reopening the failing version retries the
   upgrade; an older version requires a snapshot whose schema it supports.

### Two GlassWork instances ran simultaneously and the DB looks weird

Current builds serialize ownership with an OS lock. Earlier builds used a
PID check followed by a write, which could race during simultaneous launches.
If corruption is suspected after running those builds:

1. Stop both instances.
2. Compare `glasswork.db` to the most recent backup — if rows are
   missing, restore from backup.
3. Upgrade both launches to the build with OS locking. Follow the full restore
   procedure above so old WAL pages cannot accompany the restored snapshot.

### "I need to roll back a migration"

Migrations do not automatically undo a completed upgrade. To restore an older
schema:

1. Quit the app.
2. Restore `glasswork.db` from the most recent matching pre-migration
   backup (see "A migration failed at startup" above).
3. Pin to the older app version that doesn't include the migration.

There is no automatic `down` migration path. Recovery uses a verified snapshot
and a binary that supports its schema; ad hoc reverse SQL requires a separate,
tested recovery procedure.

---

## Adding a new migration

1. Append a new `apply_migration` or `apply_migration_multi` block at
   the end of `run_migrations` in
   [`apps/desktop/src-tauri/src/storage/db.rs`](../apps/desktop/src-tauri/src/storage/db.rs).
   Use the next sequential ID and update `LATEST_MIGRATION_ID`; the backup
   boundary and downgrade guard use that constant.
2. The migration must be **additive** (`CREATE TABLE`, `CREATE INDEX`,
   `ALTER TABLE ADD COLUMN`) when possible. SQLite supports very few
   destructive `ALTER` operations safely.
3. If you must drop or rename a column, do it in two ship cycles:
   - Cycle N: stop writing to the old column; keep reading both.
   - Cycle N+1: drop the column.
4. If your migration needs to migrate existing rows (not just schema),
   write a separate Rust helper in the appropriate module and call it
   from `storage::init` after `run_migrations`.
5. Update
   [`apps/desktop/src-tauri/tests/migration_round_trip.rs`](../apps/desktop/src-tauri/tests/migration_round_trip.rs)
   if the migration adds a table or index that should be checked.
6. If the migration **reads, rebuilds, or drops a table an earlier
   migration created**, extend every synthetic snapshot fixture in that
   test file that stamps the creating migration as applied. Those
   fixtures build their schema by hand and stamp a range of IDs as
   already applied, so the creating migration never runs against them —
   a fixture that stamps migration 15 but never creates `file_changes`
   leaves migration 73 with nothing to rebuild, and the whole sequence
   fails with `no such table`. Prefer fixing the fixture over making the
   migration defensive: a `CREATE TABLE IF NOT EXISTS` guard in
   production SQL would turn real corruption into silent data loss.
7. Note that a fixture-driven failure reports the `.expect()` label of
   whichever test called `run_migrations`, not the migration that
   actually failed. Read the SQLite error, not the label.
8. Run `cargo test --test migration_round_trip` locally before
   pushing.
