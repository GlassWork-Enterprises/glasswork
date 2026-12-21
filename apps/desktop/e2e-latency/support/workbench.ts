import type { Locator, Page } from '@playwright/test';
import { bypassOnboarding, installTauriMock, type CommandHandler } from '../../e2e/support/tauri-mock';

/** What a probe's one Workbench session is: the rest of a session record is
 *  the same for all of them. */
export interface LatencySession {
  kind: 'spreadsheet' | 'word' | 'slides';
  title: string;
  sourcePath: string;
  importModel: Record<string, unknown>;
}

/**
 * Mock a project holding the one `session`, with `handlers` answering for
 * its substrate, and go to Workbench. Returns the session's tile on
 * Workbench Home. Workbench may open a lone session itself; the tile is
 * then absent. `origin` names another served bundle than the config's.
 */
export async function gotoWorkbench(
  page: Page,
  session: LatencySession,
  handlers: Record<string, CommandHandler> = {},
  origin = '',
): Promise<Locator> {
  await bypassOnboarding(page);
  await page.addInitScript((seeded) => {
    (window as unknown as { __LATENCY_SESSION__: unknown }).__LATENCY_SESSION__ = seeded;
  }, session);
  // Handlers are serialized into the page, so each reads what it needs
  // from `window` and closes over nothing.
  await installTauriMock(page, { defaults: {
    ...handlers,
    list_projects: () => [{ id: 'latency-project', name: 'Latency project', workingDirectory: '/tmp/latency-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => {
      const seeded = (window as unknown as { __LATENCY_SESSION__: { sourcePath: string; title: string } }).__LATENCY_SESSION__;
      return [{
        ...seeded,
        id: 'latency-session', projectId: 'latency-project',
        createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z', currentVersionId: 'latency-session:v1',
        versions: [{ id: 'latency-session:v1', label: 'v1 Current', path: seeded.sourcePath, title: seeded.title, createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
        patches: [], comments: [], links: [], provenance: [], commands: [],
      }];
    },
  } });
  await page.goto(`${origin}/`);
  await page.locator('aside').first().getByRole('button', { name: /Latency project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  return page.getByTestId('workbench-home-session').filter({ hasText: session.title });
}

/** The Tauri mock's seeded 60 x 12 spreadsheet model. Its empty imported
 *  rows put the grid on the windowed-fetch path. */
export const SHEET_SESSION: LatencySession = {
  kind: 'spreadsheet',
  title: 'Latency workbook',
  sourcePath: '/tmp/latency-project/model.xlsx',
  importModel: { format: 'xlsx', summary: 'Seeded 60x12 model', textPreview: '', spreadsheet: { modelId: 'e2e-spreadsheet-model', snapshotId: null, duckdbPath: null, sheets: [{ name: 'Sheet1', rows: [], formulas: {} }] } },
};

/** The mock's PDF host answers by markers in the path: `editable` takes edits. */
export const PDF_SESSION: LatencySession = {
  kind: 'word',
  title: 'editable-contract.pdf',
  sourcePath: '/tmp/latency-project/editable-contract.pdf',
  importModel: { format: 'pdf', summary: 'Imported PDF', textPreview: 'Mock selectable PDF text', spreadsheet: null, document: null, slides: null },
};

/** The mock's core-shaped three-slide deck. */
export const SLIDES_SESSION: LatencySession = {
  kind: 'slides',
  title: 'board.pptx',
  sourcePath: '/tmp/latency-project/board.pptx',
  importModel: { format: 'pptx', summary: 'Imported source deck', textPreview: 'Actual quarterly results', spreadsheet: null, document: null, slides: { slides: [{ number: 1, title: 'Actual quarterly results', body: 'Source content' }] } },
};
