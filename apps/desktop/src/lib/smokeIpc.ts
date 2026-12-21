/**
 * Packaged-app smoke-IPC chains (Tests suite 5, Windows gate).
 *
 * When CI launches the installed build with GLASSWORK_SMOKE_IPC=1
 * (scripts/windows-package-smoke.ps1, scripts/unix-package-smoke.sh), the
 * app on mount drives two real command chains through the live webview
 * bridge and writes one marker file the scripts assert on, a line each:
 *
 * 1. spreadsheet: create a scratch spreadsheet model, apply one set_cell
 *    through the ledger, read the value back via the windowed range fetch.
 *    Every script requires this line to start with SMOKE_IPC_OK_.
 * 2. slides: create a blank deck, open it, set its title through
 *    glass_slides_apply, reopen the saved version and read the title back.
 *    Only `unix-package-smoke.sh --require-slides` requires this line to
 *    start with SMOKE_SLIDES_OK_; release CI does not pass it yet.
 *
 * Pure api calls, no UI coupling; in normal operation smoke_ipc_requested
 * is false and this returns after one cheap invoke.
 */

import { api } from './tauri';

const SENTINEL_PREFIX = 'SMOKE_IPC_OK_';
const SLIDES_SENTINEL_PREFIX = 'SMOKE_SLIDES_OK_';

/** The slides chain's bound: past it the slides line reports an error, so
 *  a stuck slides command never holds back the spreadsheet line the
 *  release smoke requires (Windows waits 15 s for the whole marker). */
const SLIDES_CHAIN_TIMEOUT_MS = 5_000;

/** Characters kept per marker line. Two lines of 500 stay under the
 *  backend's 4096-BYTE cap even at 4 bytes per UTF-8 character. */
const MARKER_LINE_CHARS = 500;

// One chain per app process: StrictMode dev builds double-fire the mount
// effect, and the marker must reflect a single round-trip.
let chainStarted = false;

export async function runSmokeIpcChainIfRequested(): Promise<void> {
  if (chainStarted) return;
  chainStarted = true;
  let requested = false;
  try {
    requested = await api.smokeIpcRequested();
  } catch {
    // The command is unavailable (e.g. a partial test mock) — that can
    // never be smoke mode, and no marker consumer is waiting.
    return;
  }
  if (!requested) return;

  const stamp = Date.now();
  const spreadsheet = await markerLine(spreadsheetChain(`${SENTINEL_PREFIX}${stamp}`));
  const slides = await markerLine(within(slidesChain(`${SLIDES_SENTINEL_PREFIX}${stamp}`), SLIDES_CHAIN_TIMEOUT_MS));
  // Nothing is left to report a failed write through.
  await api.smokeIpcWriteMarker(`${spreadsheet}\n${slides}`).catch(() => {});
}

/** The value one chain echoed, or `ERROR: …`, as one bounded line: the
 *  marker doubles as the failure channel, so a script surfaces the cause
 *  instead of timing out blind. */
function markerLine(chain: Promise<string>): Promise<string> {
  return chain
    .catch((error: unknown) => `ERROR: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`)
    .then((line) => line.replace(/\s*[\r\n]+\s*/g, ' | ').slice(0, MARKER_LINE_CHARS));
}

function within<T>(chain: Promise<T>, milliseconds: number): Promise<T> {
  return Promise.race([chain, new Promise<never>((_, reject) => {
    setTimeout(() => reject(new Error(`The slides chain did not finish within ${milliseconds} ms`)), milliseconds);
  })]);
}

/** Exactly the value the projection echoed — the scripts assert the
 *  SMOKE_IPC_OK_ prefix, so a corrupted round-trip fails loudly. */
async function spreadsheetChain(sentinel: string): Promise<string> {
  const created = await api.artifactModeCreate({
    kind: 'spreadsheet',
    projectId: null,
    title: 'Smoke IPC scratch',
  });
  const modelId = created?.spreadsheet?.modelId;
  if (!modelId) {
    throw new Error('artifact_mode_create returned no spreadsheet modelId');
  }
  const baseline = await api.spreadsheetSqlRun({ modelId, sql: 'SELECT 1' });
  if (!baseline.snapshotId || typeof baseline.ledgerSeq !== 'number') throw new Error('Smoke workbook returned no snapshotId');
  await api.spreadsheetApplyOperations({
    expectedSnapshotId: baseline.snapshotId,
    expectedLedgerSeq: baseline.ledgerSeq,
    modelId,
    actor: 'user',
    operations: [{ type: 'set_cell', sheet: 'Sheet1', cell: 'A1', value: sentinel }],
  });
  const range = await api.spreadsheetGridFetchRange({
    modelId,
    sheetIndex: 0,
    rowStart: 1,
    rowEnd: 1,
    colStart: 1,
    colEnd: 1,
  });
  const echoed = range.cells.find((cell) => cell.r === 1 && cell.c === 1)?.v;
  if (echoed === undefined) {
    throw new Error('spreadsheet_grid_fetch_range returned no A1 cell');
  }
  return String(echoed);
}

/** The title the reopened saved version holds, which must be `sentinel`:
 *  create -> open -> set_text -> reopen the output the host wrote. */
async function slidesChain(sentinel: string): Promise<string> {
  const created = await api.artifactModeCreate({ kind: 'slides', projectId: null, title: 'Smoke slides scratch' });
  if (!created?.path) throw new Error('artifact_mode_create returned no presentation path');
  const deck = await api.glassSlidesOpen({ path: created.path });
  const title = deck.slides[0]?.shapes.find((shape) => ['title', 'ctrTitle'].includes(shape.placeholder?.split(':')[0] ?? ''));
  if (!title) throw new Error('The blank presentation has no title placeholder on its first slide');
  const applied = await api.glassSlidesApply({
    path: created.path,
    transaction: { base_revision: deck.revision, edits: [{ op: 'set_text', anchor: title.anchor, text: sentinel }] },
    save: 'new_version',
  });
  const reopened = await api.glassSlidesOpen({ path: applied.path });
  const echoed = reopened.slides.find((slide) => slide.part === title.anchor.part)?.shapes
    .find((shape) => shape.anchor.shape_id === title.anchor.shape_id)?.paragraphs
    .map((paragraph) => paragraph.runs.map((run) => run.text).join('')).join('\n');
  if (echoed !== sentinel) {
    throw new Error(`${applied.path} reopened with title ${JSON.stringify(echoed)}, not the one set`);
  }
  return echoed;
}
