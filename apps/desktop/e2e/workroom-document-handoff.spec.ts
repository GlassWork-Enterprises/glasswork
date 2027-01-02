import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

const outputPath = String.raw`C:\Users\Example User\Desktop\Client Document Test\Final_Client_PDFs\U123_Example_Revocable_Trust_final.pdf`;

test.describe('Document task results', () => {
  test.afterEach(async ({ page }, testInfo) => {
    const screenshot = testInfo.outputPath('document-handoff.png');
    await page.screenshot({ path: screenshot, fullPage: true });
    await testInfo.attach('Document task result', { path: screenshot, contentType: 'image/png' });
  });

  test.beforeEach(async ({ page }) => {
    await page.setViewportSize({ width: 1202, height: 900 });
    await bypassOnboarding(page);
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [{
          id: 'documents', name: 'Document Test', workingDirectory: '/tmp/documents',
          additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false,
          permissionLevel: 'standard', projectType: 'workroom',
          createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
        }],
        conversation_load_run_trace: ({ request }: { request: { runId: string } }) => [
          {
            id: 'pdf-start', runId: request.runId, threadId: 'documents', sequence: 1,
            eventType: 'tool_call', groupId: 'pdf-export', status: 'running',
            summary: 'Started pdf_export', startedAt: new Date().toISOString(),
            detail: {
              phase: 'started', toolName: 'pdf_export',
              inputPreview: JSON.stringify({ action: 'create_text_pdf', outputPath: '/tmp/documents/sample.pdf' }),
            },
          },
          {
            id: 'pdf-failed', runId: request.runId, threadId: 'documents', sequence: 2,
            eventType: 'tool_result', groupId: 'pdf-export', status: 'failed',
            summary: 'Finished pdf_export', startedAt: new Date().toISOString(),
            detail: {
              phase: 'finished', toolName: 'pdf_export', isError: true, durationMs: 8,
              resultPreview: JSON.stringify({ error: 'Output path already exists' }),
            },
          },
        ],
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:tool_execution_start', {
              sessionId, toolName: 'pdf_export',
              toolInput: JSON.stringify({ action: 'create_text_pdf', outputPath: '/tmp/documents/sample.pdf' }),
            });
          }, 5);
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:tool_execution_end', {
              sessionId, toolName: 'pdf_export',
              result: JSON.stringify({ error: 'Output path already exists' }),
              isError: true, durationMs: 8,
            });
          }, 15);
          setTimeout(() => {
            // Deliberately synthetic. A later successful generation is outside
            // this mock: it exercises the final answer's existing file handoff.
            const path = String.raw`C:\Users\Example User\Desktop\Client Document Test\Final_Client_PDFs\U123_Example_Revocable_Trust_final.pdf`;
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: `| Client | Output path | Positions | Limitations |\n|---|---|---|---|\n| Example Revocable Trust | \`${path}\` | ASSET_A +7; ASSET_B -3 | Signature and date blank |`,
            });
          }, 40);
          return null;
        },
      },
    });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Document Test/i }).click();
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Prepare client documents.');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByRole('table')).toBeVisible();
  });

  test('keeps failed mutations truthful in the expanded technical evidence', async ({ page }) => {
    const main = page.locator('main');
    await main.getByTitle('Show activity').last().click();
    await main.getByRole('button', { name: /^Details for Couldn.t create/ }).click();
    await main.getByTestId('run-technical-toggle').first().click();
    const detail = main.getByTestId('run-technical-details').first();
    await expect(detail.getByText('File change failed', { exact: true })).toBeVisible();
    await expect(detail.getByText('Write failed', { exact: true })).toBeVisible();
    await expect(detail.getByText('Files changed', { exact: true })).toHaveCount(0);
    await expect(detail.getByText('Changed', { exact: true })).toHaveCount(0);
  });

  test('opens the exact Windows file and keeps the manifest columns readable', async ({ page }) => {
    const main = page.locator('main');
    const link = main.getByRole('button', { name: `Open ${outputPath}`, exact: true });
    await expect(link).toHaveText('U123_Example_Revocable_Trust_final.pdf');
    await link.hover();
    const tooltip = page.getByRole('tooltip');
    await expect(tooltip).toHaveText(`Open ${outputPath}`);
    const tooltipOverflow = await tooltip.evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(tooltipOverflow).toBeLessThanOrEqual(1);

    await link.click();
    await expect(page.getByTestId('output-sidebar').getByRole('img', { name: 'Page 1' })).toBeVisible();
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_open').map((call) => call.args))
      .toContainEqual({ request: { path: outputPath } });

    const table = main.getByRole('table');
    await expect(table.getByRole('cell', { name: 'ASSET_A +7; ASSET_B -3', exact: true })).toBeVisible();
    const measurements = await table.evaluate((element) => {
      const scroller = element.parentElement!;
      scroller.scrollLeft = scroller.scrollWidth;
      return {
        viewportWidth: document.documentElement.clientWidth,
        documentWidth: document.documentElement.scrollWidth,
        cellWidths: Array.from(element.querySelectorAll('td')).map((cell) => cell.getBoundingClientRect().width),
        lastCellRight: element.querySelector('td:last-child')!.getBoundingClientRect().right,
        scrollerRight: scroller.getBoundingClientRect().right,
      };
    });
    expect(measurements.documentWidth).toBeLessThanOrEqual(measurements.viewportWidth + 1);
    expect(Math.min(...measurements.cellWidths)).toBeGreaterThanOrEqual(100);
    expect(measurements.lastCellRight).toBeLessThanOrEqual(measurements.scrollerRight + 1);
    await expect(table.getByRole('cell', { name: 'Signature and date blank', exact: true })).toBeVisible();
  });
});

// The canonical GlassPDF flow as a Workroom run shows it: the calls the
// agent makes since pdf_edit retired (the pdf-fill-form cassette, trimmed),
// labelled by what each did, with the retained edit and its publication
// told apart in the technical evidence. Mock handlers are serialized into
// the page, so they read the calls from the window, not this module.
interface CanonicalCall { id: string; toolName: string; input: unknown; result: unknown }
type CanonicalWindow = typeof window & { __pdfCanonicalCalls: CanonicalCall[] };
const formPath = '/tmp/documents/form.pdf';
const savedPath = '/tmp/documents/form-reviewed.pdf';
const revision = { byte_size: 1091, content_hash: 'abc2' };
const written = { byte_size: 221469, content_hash: 'written-revision-1' };
const canonicalCalls: CanonicalCall[] = [
  { id: 'open', toolName: 'open_pdf', input: { source: formPath },
    result: { pdf_id: 'pdf-1', revision, complete: true } },
  { id: 'apply', toolName: 'apply_pdf_edits',
    input: { pdf_id: 'pdf-1', transaction: { base_revision: revision, edits: [
      { op: 'fill_form', fields: { Name: 'Ada Lovelace' } },
      { op: 'overlay', operations: [{ kind: 'text', page: 1, x: 200, y: 340, text: 'Reviewed' }] },
    ] } },
    result: { pdf_id: 'pdf-1', completion_state: 'edited_not_saved', revision: written,
      receipt: { steps: [{ op: 'fill_form' }, { op: 'overlay' }], verification: { passed: true } } } },
  { id: 'save', toolName: 'save_pdf', input: { pdf_id: 'pdf-1', revision: written, destination: savedPath },
    result: { completion: 'verified', completion_state: 'saved', path: savedPath, revision: written } },
];

test.describe('Canonical PDF tools in a Workroom run', () => {
  test.beforeEach(async ({ page }) => {
    await page.setViewportSize({ width: 1202, height: 900 });
    await bypassOnboarding(page);
    await page.addInitScript((calls) => {
      (window as CanonicalWindow).__pdfCanonicalCalls = calls;
    }, canonicalCalls);
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [{
          id: 'documents', name: 'Document Test', workingDirectory: '/tmp/documents',
          additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false,
          permissionLevel: 'standard', projectType: 'workroom',
          createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
        }],
        conversation_load_run_trace: ({ request }: { request: { runId: string } }) =>
          (window as CanonicalWindow).__pdfCanonicalCalls.flatMap((call, index) => [
            {
              id: `${call.id}-start`, runId: request.runId, threadId: 'documents', sequence: index * 2 + 1,
              eventType: 'tool_call', groupId: call.id, status: 'running',
              summary: `Started ${call.toolName}`, startedAt: new Date().toISOString(),
              detail: { phase: 'started', toolName: call.toolName, inputPreview: JSON.stringify(call.input) },
            },
            {
              id: `${call.id}-end`, runId: request.runId, threadId: 'documents', sequence: index * 2 + 2,
              eventType: 'tool_result', groupId: call.id, status: 'complete',
              summary: `Finished ${call.toolName}`, startedAt: new Date().toISOString(),
              detail: {
                phase: 'finished', toolName: call.toolName, isError: false, durationMs: 8,
                resultPreview: JSON.stringify(call.result),
              },
            },
          ]),
        agent_start: ({ sessionId }: { sessionId: string }) => {
          const emit = (event: string, payload: unknown) =>
            (window as { __TAURI_MOCK_EMIT__?: (event: string, payload: unknown) => void })
              .__TAURI_MOCK_EMIT__?.(event, payload);
          (window as CanonicalWindow).__pdfCanonicalCalls.forEach((call, index) => {
            setTimeout(() => emit('agent:tool_execution_start', {
              sessionId, toolName: call.toolName, toolInput: JSON.stringify(call.input),
            }), 5 + index * 10);
            setTimeout(() => emit('agent:tool_execution_end', {
              sessionId, toolName: call.toolName, result: JSON.stringify(call.result),
              isError: false, durationMs: 8,
            }), 10 + index * 10);
          });
          setTimeout(() => emit('agent:done', {
            sessionId, content: 'Filled Name and stamped Reviewed; saved form-reviewed.pdf.',
          }), 60);
          return null;
        },
      },
    });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Document Test/i }).click();
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Fill the form.');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText('saved form-reviewed.pdf.')).toBeVisible();
    await main.getByTitle('Show activity').last().click();
  });

  test('labels the read, the retained edit and the save by what each did', async ({ page }) => {
    const main = page.locator('main');
    for (const label of ['Read the form', 'Updated retained PDF', 'Saved the form reviewed']) {
      await expect(main.getByRole('button', { name: `Details for ${label}`, exact: true })).toBeVisible();
    }
  });

  test('tells a retained edit from its publication in the technical evidence', async ({ page }) => {
    const main = page.locator('main');
    await main.getByRole('button', { name: 'Details for Updated retained PDF', exact: true }).click();
    await main.getByTestId('run-technical-toggle').first().click();
    const detail = main.getByTestId('run-technical-details').first();
    await expect(detail.getByText('Retained PDF edits', { exact: true })).toBeVisible();
    await expect(detail.getByText('Edits retained; save_pdf publishes the file')).toBeVisible();
  });
});
