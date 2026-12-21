import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

// The packaged smokes (scripts/windows-package-smoke.ps1,
// scripts/unix-package-smoke.sh) launch the installed app with
// GLASSWORK_SMOKE_IPC=1 and wait for a marker file carrying, a line each,
// the values two real IPC round-trips echoed back out of the engines:
// the spreadsheet chain's, then the slides chain's. This spec pins the
// frontend half of those chains (src/lib/smokeIpc.ts) against the Tauri
// mock: the exact command order, the request shapes, and that each line
// carries exactly the value its read-back returned. The packaged smokes
// are the real-wire verifiers.

const CHAIN_COMMANDS = [
  'smoke_ipc_requested',
  'artifact_mode_create',
  'spreadsheet_apply_operations',
  'spreadsheet_grid_fetch_range',
  'artifact_mode_create',
  'glass_slides_open',
  'glass_slides_apply',
  'glass_slides_open',
  'smoke_ipc_write_marker',
];
const COMMANDS = new Set(CHAIN_COMMANDS);

async function markerLines(page: Page): Promise<string[]> {
  await expect
    .poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'smoke_ipc_write_marker'), { timeout: 15_000 })
    .toBe(true);
  const marker = (await getTauriCalls(page)).find((call) => call.cmd === 'smoke_ipc_write_marker');
  const content = (marker?.args as { content: string }).content;
  // The Windows script requires only that the trimmed marker starts with
  // the spreadsheet sentinel; every slides outcome must keep that true.
  expect(content.trim().startsWith('SMOKE_IPC_OK_')).toBe(true);
  return content.split('\n');
}

test.describe('smoke IPC chain', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
  });

  test('mount drives the spreadsheet chain, then the slides chain, and writes both echoes', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        smoke_ipc_requested: () => true,
      },
    });
    await page.goto('/');
    const lines = await markerLines(page);

    const calls = await getTauriCalls(page);
    const chain = calls.filter((call) => COMMANDS.has(call.cmd));
    // Exactly one pass through both chains, in wire order — the once-guard
    // must also hold under StrictMode's double-fired mount effect.
    expect(chain.map((call) => call.cmd)).toEqual(CHAIN_COMMANDS);

    // The ledger op: one set_cell writing the sentinel to Sheet1!A1.
    const applyRequest = (chain[2].args as { request: Record<string, unknown> }).request;
    expect(applyRequest.actor).toBe('user');
    const operations = applyRequest.operations as Array<Record<string, unknown>>;
    expect(operations).toHaveLength(1);
    expect(operations[0].type).toBe('set_cell');
    expect(operations[0].sheet).toBe('Sheet1');
    expect(operations[0].cell).toBe('A1');
    const sentinel = String(operations[0].value);
    expect(sentinel).toMatch(/^SMOKE_IPC_OK_\d+$/);
    // The scratch model from artifact_mode_create (the mock default's
    // canned id) rides through the whole chain.
    expect(applyRequest.modelId).toBe('e2e-blank-spreadsheet-model');

    // The read-back covers A1 on the first sheet of the same model.
    const fetchRequest = (chain[3].args as { request: Record<string, unknown> }).request;
    expect(fetchRequest).toMatchObject({
      modelId: 'e2e-blank-spreadsheet-model',
      sheetIndex: 0,
      rowStart: 1,
      rowEnd: 1,
      colStart: 1,
      colEnd: 1,
    });

    // The slides chain sets the created deck's title as a new version and
    // reopens THAT version: the mock's apply writes the edit into the path
    // it returns, so the reopened title is the echo.
    expect((chain[4].args as { request: unknown }).request).toMatchObject({ kind: 'slides', projectId: null });
    const created = '/tmp/model-project/Untitled presentation.pptx';
    expect(chain[5].args).toEqual({ request: { path: created } });
    const slidesApply = (chain[6].args as { request: { path: string; save: string; transaction: { base_revision: unknown; edits: Array<Record<string, unknown>> } } }).request;
    expect(slidesApply).toMatchObject({ path: created, save: 'new_version', transaction: { base_revision: { byte_size: 2048, content_hash: 'slides-v1' } } });
    expect(slidesApply.transaction.edits).toHaveLength(1);
    expect(slidesApply.transaction.edits[0]).toMatchObject({ op: 'set_text', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' } });
    const slidesSentinel = String(slidesApply.transaction.edits[0].text);
    expect(slidesSentinel).toMatch(/^SMOKE_SLIDES_OK_\d+$/);
    expect(chain[7].args).toEqual({ request: { path: '/tmp/model-project/Untitled presentation_v02.pptx' } });

    // The marker carries exactly the values the read-backs returned: the
    // mock's apply handlers mutated their state, so the fetched A1 IS the
    // sentinel and the reopened title IS the slides sentinel — any
    // divergence (a line written from the op instead of the echo, or an
    // ERROR: line) fails here.
    expect(lines).toEqual([sentinel, slidesSentinel]);
  });

  test('a failed slides chain reports itself on its own line and keeps the spreadsheet line', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        smoke_ipc_requested: () => true,
        glass_slides_apply: () => {
          throw new Error('Slides transaction is stale\nreload and inspect the current revision');
        },
      },
    });
    await page.goto('/');
    const [spreadsheet, slides, ...rest] = await markerLines(page);
    expect(spreadsheet).toMatch(/^SMOKE_IPC_OK_\d+$/);
    // One line per chain: the error's own line breaks are folded.
    expect(rest).toEqual([]);
    expect(slides).toMatch(/^ERROR: .*Slides transaction is stale \| reload and inspect the current revision/);
  });

  test('a slides command that never answers is cut off, so the marker is still written', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        smoke_ipc_requested: () => true,
        glass_slides_open: () => new Promise(() => {}),
      },
    });
    await page.goto('/');
    const [spreadsheet, slides] = await markerLines(page);
    expect(spreadsheet).toMatch(/^SMOKE_IPC_OK_\d+$/);
    expect(slides).toMatch(/^ERROR: .*The slides chain did not finish within 5000 ms/);
  });

  test('normal operation stops after the requested probe', async ({ page }) => {
    // Default mock: smoke_ipc_requested -> false, like a real launch
    // without the env flag.
    await installTauriMock(page);
    await page.goto('/');

    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some((call) => call.cmd === 'smoke_ipc_requested')
      )
      .toBe(true);

    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'artifact_mode_create')).toBe(false);
    expect(calls.some((call) => call.cmd === 'smoke_ipc_write_marker')).toBe(false);
  });
});
