import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

/**
 * The two-painter contract lock.
 *
 * `spreadsheet_model_render` (apps/desktop/src-tauri/src/spreadsheet/render/)
 * is a SECOND painter of the same grid, written in Rust so an agent can look
 * at a sheet without a browser. Two painters drift; the question is only
 * whether drift is loud. The Rust side already pins its constants against
 * this repo's TypeScript and ports three frontend modules with their test
 * tables. What none of that catches is a change to how the grid COMPOSES
 * those constants — swap `align-items: center` for `flex-start`, move the
 * padding onto a wrapper, and every constant still matches while the render
 * quietly stops looking like the screen.
 *
 * This spec catches that. One fixture feeds both sides:
 *
 *   src-tauri/fixtures/render/contract.json        the cells, styles, sizes
 *   src-tauri/fixtures/render/contract.facts.json  what the Rust painter decided
 *
 * The Rust test `contract_facts_golden` writes the second file from the
 * renderer's own resolution pass — the same records the SVG is drawn from,
 * not a re-derivation. Here we seed the first file into the Tauri mock,
 * mount the real React grid, and assert `getComputedStyle` agrees.
 *
 * Why an artifact instead of calling the renderer live: this harness runs
 * against the Vite dev server with every Tauri command mocked
 * (playwright.config.ts). There is no Rust process to ask, and a new IPC
 * command would be answered by the mock — comparing the DOM against the mock
 * would prove nothing.
 *
 * When this fails, one of the two painters moved. Fix whichever is wrong,
 * then regenerate with:
 *   GLASSWORK_UPDATE_RENDER_GOLDENS=1 cargo test --lib render::golden
 */

const FIXTURE_DIR = new URL('../src-tauri/fixtures/render/', import.meta.url);

interface FixtureCell {
  r: number;
  c: number;
  v?: string;
  f?: string;
  nf?: string;
  t?: string;
  st?: Record<string, unknown>;
}

interface Fixture {
  rowStart: number;
  rowEnd: number;
  colStart: number;
  colEnd: number;
  colWidths?: Array<[number, number]>;
  rowHeights?: Array<[number, number]>;
  cells: FixtureCell[];
}

/** What the Rust painter decided about one cell. */
interface CellFacts {
  ref: string;
  text: string;
  color: string;
  backgroundColor?: string;
  fontWeight: number;
  fontStyle: string;
  textDecorationLine: string;
  textAlign: string;
  alignItems: string;
  justifyContent: string;
  borderTop: string;
  borderRight: string;
  borderBottom: string;
  borderLeft: string;
  widthPx: number;
  heightPx: number;
}

function readFixture<T>(name: string): T {
  return JSON.parse(readFileSync(fileURLToPath(new URL(name, FIXTURE_DIR)), 'utf8')) as T;
}

const fixture = readFixture<Fixture>('contract.json');
const expectedFacts = readFixture<CellFacts[]>('contract.facts.json');

/** `rgb(216, 220, 227)` / `rgba(255, 242, 204, 1)` -> `#d8dce3`. */
function toHex(value: string): string | null {
  const match = /^rgba?\(([^)]+)\)$/.exec(value.trim());
  if (!match) return value.trim().toLowerCase();
  const parts = match[1].split(',').map((part) => Number(part.trim()));
  const [r, g, b, a = 1] = parts;
  if (a === 0) return null;
  return `#${[r, g, b].map((n) => n.toString(16).padStart(2, '0')).join('')}`;
}

/**
 * `getComputedStyle().borderBottom` -> the same shorthand the Rust facts
 * use. A zero-width or `none`-style edge is nothing, however the browser
 * happens to spell the leftover colour.
 */
function normalizeBorder(value: string): string {
  const [width, style, ...color] = value.trim().split(' ');
  if (!style || style === 'none' || width === '0px') return 'none';
  return `${width} ${style} ${toHex(color.join(' ')) ?? 'none'}`;
}

test.describe('spreadsheet render contract', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, {
      defaults: {
        // Handlers are serialized via toString(), so every literal below is
        // inline rather than closed over.
        list_projects: () => [
          {
            id: 'cp1',
            name: 'Model project',
            workingDirectory: '/tmp/model-project',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'workroom',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        workbench_list_sessions: () => [
          {
            id: 'workbench-render-contract-e2e',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Model workbook',
            sourcePath: '/tmp/model-project/model.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Render contract fixture',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-render-contract-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [
                  { name: 'Model', rows: [], formulas: {}, frozenRows: 0, frozenColumns: 0 },
                ],
              },
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
            currentVersionId: 'workbench-render-contract-e2e:v1',
            versions: [
              {
                id: 'workbench-render-contract-e2e:v1',
                label: 'v1 Current',
                createdAt: '2026-01-01T00:00:00Z',
                author: 'user',
                summary: 'Opened from project file.',
              },
            ],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
        ],
      },
    });

    // Replace the mock's synthetic 60x12 seed with the contract fixture.
    // This init script is registered AFTER installTauriMock's, so it runs
    // second and the lazy state getter returns what we set here.
    await page.addInitScript((seed: Fixture) => {
      const cells: Record<string, unknown> = {};
      for (const cell of seed.cells) {
        cells[`${cell.r}:${cell.c}`] = {
          v: cell.v ?? '',
          ...(cell.f !== undefined ? { f: cell.f } : {}),
          ...(cell.nf !== undefined ? { nf: cell.nf } : {}),
          ...(cell.t !== undefined ? { t: cell.t } : {}),
          ...(cell.st !== undefined ? { st: cell.st } : {}),
        };
      }
      (window as unknown as Record<string, unknown>).__TAURI_MOCK_SPREADSHEET__ = {
        sequence: 0,
        sheets: [
          {
            name: 'Model',
            cells,
            colWidths: Object.fromEntries(seed.colWidths ?? []),
            rowHeights: Object.fromEntries(seed.rowHeights ?? []),
          },
        ],
        charts: [],
        chartCounter: 0,
        undoStack: [],
        redoStack: [],
        changeBatches: [],
      };
    }, fixture);
  });

  test('every cell the Rust renderer paints matches the live grid', async ({ page }) => {
    await openGrid(page);
    await expect(page.getByTestId('spreadsheet-legacy-xls-notice')).toHaveCount(0);

    // Read the whole region in one pass: a round trip per property would
    // make this spec's runtime scale with the fixture.
    const actual = await page.evaluate((refs: string[]) => {
      return refs.map((ref) => {
        const element = document.querySelector(`[data-spreadsheet-cell="${ref}"]`);
        if (!element) return { ref, missing: true };
        const style = window.getComputedStyle(element);
        const box = element.getBoundingClientRect();
        return {
          ref,
          missing: false,
          text: element.textContent ?? '',
          color: style.color,
          backgroundColor: style.backgroundColor,
          fontWeight: style.fontWeight,
          fontStyle: style.fontStyle,
          textDecorationLine: style.textDecorationLine,
          textAlign: style.textAlign,
          alignItems: style.alignItems,
          justifyContent: style.justifyContent,
          borderTop: style.borderTopWidth + ' ' + style.borderTopStyle + ' ' + style.borderTopColor,
          borderRight:
            style.borderRightWidth + ' ' + style.borderRightStyle + ' ' + style.borderRightColor,
          borderBottom:
            style.borderBottomWidth + ' ' + style.borderBottomStyle + ' ' + style.borderBottomColor,
          borderLeft:
            style.borderLeftWidth + ' ' + style.borderLeftStyle + ' ' + style.borderLeftColor,
          widthPx: box.width,
          heightPx: box.height,
        };
      });
    }, expectedFacts.map((cell) => cell.ref));

    const mismatches: string[] = [];
    for (const [index, expected] of expectedFacts.entries()) {
      const dom = actual[index];
      if (dom.missing) {
        mismatches.push(`${expected.ref}: not rendered in the grid`);
        continue;
      }
      const compare = (what: string, rust: unknown, browser: unknown) => {
        if (rust !== browser) {
          mismatches.push(`${expected.ref} ${what}: renderer ${rust}, grid ${browser}`);
        }
      };
      // An empty grid cell renders `&nbsp;` as a layout spacer
      // (SpreadsheetGrid.tsx: `data?.v || <span>&nbsp;</span>`). It paints
      // nothing, so it is not a disagreement about appearance — but strip
      // ONLY the spacer, never real whitespace inside a value.
      compare('text', expected.text, (dom.text as string).replace(/\u00a0/g, ''));
      compare('color', expected.color.toLowerCase(), toHex(dom.color!));
      compare('backgroundColor', expected.backgroundColor?.toLowerCase() ?? null, toHex(dom.backgroundColor!));
      compare('fontWeight', expected.fontWeight, Number(dom.fontWeight));
      compare('fontStyle', expected.fontStyle, dom.fontStyle);
      compare('textDecorationLine', expected.textDecorationLine, dom.textDecorationLine);
      compare('textAlign', expected.textAlign, dom.textAlign);
      // Chrome 158 reports a declared `flex-start`/`flex-end` as
      // `flow-start`/`flow-end`; the layout is the same. Bundled Chromium
      // 147 and WebKit still report the declared keyword.
      const declaredAlignment = (value: unknown) =>
        value === 'flow-start' ? 'flex-start' : value === 'flow-end' ? 'flex-end' : value;
      compare('alignItems', expected.alignItems, declaredAlignment(dom.alignItems));
      compare('justifyContent', expected.justifyContent, declaredAlignment(dom.justifyContent));
      compare('borderTop', expected.borderTop, normalizeBorder(dom.borderTop!));
      compare('borderRight', expected.borderRight, normalizeBorder(dom.borderRight!));
      compare('borderBottom', expected.borderBottom, normalizeBorder(dom.borderBottom!));
      compare('borderLeft', expected.borderLeft, normalizeBorder(dom.borderLeft!));
      // Sub-pixel: the browser lays out in fractional CSS px, the renderer
      // in whole projection px. A disagreement worth catching is a whole
      // column, not a rounding remainder.
      if (Math.abs(expected.widthPx - (dom.widthPx as number)) > 1) {
        mismatches.push(`${expected.ref} width: renderer ${expected.widthPx}, grid ${dom.widthPx}`);
      }
      if (Math.abs(expected.heightPx - (dom.heightPx as number)) > 1) {
        mismatches.push(
          `${expected.ref} height: renderer ${expected.heightPx}, grid ${dom.heightPx}`
        );
      }
    }

    expect(
      mismatches,
      'The Rust sheet renderer and the React grid disagree about how these cells look. ' +
        'One of the two painters moved. Fix whichever is wrong, then regenerate the facts ' +
        'with GLASSWORK_UPDATE_RENDER_GOLDENS=1 cargo test --lib render::golden.'
    ).toEqual([]);
  });

  test('converted XLSX retains the XLS conversion notice and editable grid', async ({ page }) => {
    await page.addInitScript(() => {
      const host = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> };
      };
      const invoke = host.__TAURI_INTERNALS__.invoke;
      host.__TAURI_INTERNALS__.invoke = async (command, args) => {
        const result = await invoke(command, args);
        if (command === 'workbench_list_sessions') {
          for (const session of result as Array<{ title: string; sourcePath: string; importModel: { format: string; convertedFrom?: string } }>) {
            session.title = 'legacy_v02.xlsx';
            session.sourcePath = '/tmp/model-project/legacy_v02.xlsx';
            session.importModel.format = 'xlsx';
            session.importModel.convertedFrom = '/tmp/model-project/legacy.XLS';
          }
        }
        return result;
      };
    });
    await openGrid(page);
    const notice = page.getByTestId('spreadsheet-legacy-xls-notice');
    await expect(notice).toBeVisible();
    await expect(notice).toContainText('Converted from XLS. Original file unchanged.');
    await expect(notice).toContainText('Original formatting, charts, macros and other workbook features are not retained.');
    await expect(notice).not.toContainText('Save changes as a new');
    await expect(notice).toHaveAttribute('title', 'Original file: /tmp/model-project/legacy.XLS');
    await expect(page.getByTestId('spreadsheet-grid-region')).toBeVisible();
  });
});

async function openGrid(page: Page) {
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const main = page.locator('main');
  // Wait for the grid to hydrate from spreadsheet_grid_fetch_range rather
  // than the (empty) imported-rows snapshot.
  await expect(main.locator('[data-spreadsheet-cell="A1"]').first()).toHaveText('Line');
}
