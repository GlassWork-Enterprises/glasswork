import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

// Output chips and inline links preview the saved file in Workroom. Only
// full view opens the Workbench tab and continues the originating thread.

function mockDefaults() {
  return {
    workbench_spreadsheet_preview: ({ request }: { request: { sheetIndex?: number } }) => ({
      sheetNames: ['Returns', 'Revenue'], sheetName: request.sheetIndex ? 'Revenue' : 'Returns',
      startRow: 1, startColumn: 1, truncated: false,
      rows: request.sheetIndex ? [['Q1', '100']] : [['Ticker', 'Return'], ['AAPL', '12.3%']],
    }),
    list_projects: () => [
      {
        id: 'hp1',
        name: 'Handoff project',
        workingDirectory: '/tmp/handoff',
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
    agent_start: ({ sessionId }: { sessionId: string }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content:
            'Built the workbook and saved it to `/tmp/handoff/portfolio-model.xlsx`.',
        });
      }, 20);
      return null;
    },
  };
}

test.describe('Workroom to Workbench spreadsheet handoff', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, { defaults: mockDefaults() });
  });

  for (const format of ['pdf', 'pptx'] as const) {
    test(`${format} output chip opens its existing Workbench workspace`, async ({ page }) => {
      await installTauriMock(page, {
        defaults: {
          ...mockDefaults(),
          artifact_mode_import: ({ request }: { request: { kind: string; path: string } }) => ({
            kind: request.kind, path: request.path, title: request.path.split('/').pop(),
            format: request.path.split('.').pop(), summary: 'Imported flyer.', textPreview: '',
            spreadsheet: null, document: null, slides: null,
          }),
          artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
            (request?.runIds ?? []).flatMap((runId) => ['pdf', 'pptx'].map((extension) => ({
              id: `av-flyer-${extension}`, projectId: 'hp1', taskId: runId,
              surface: 'workroom', artifactType: extension, versionType: 'draft',
              title: `flyer.${extension}`, path: `/tmp/handoff/flyer.${extension}`,
              versionNumber: 1,
              metadataJson: '{"source":"simple_loop_file_watch","changeType":"created"}',
              createdAt: 1767225600,
            }))),
        },
      });
      await page.goto('/');
      await page.locator('aside').first().getByRole('button', { name: /Handoff project/i }).click();
      const main = page.locator('main');
      await main.getByRole('textbox', { name: /Ask anything/i }).fill('Build the flyer');
      await main.getByRole('button', { name: /^Send$/i }).click();
      await main.getByTitle(`Open /tmp/handoff/flyer.${format}`, { exact: true }).click();
      const panel = page.getByTestId('output-sidebar');
      const unit = format === 'pdf' ? 'Page' : 'Slide';
      const first = panel.getByRole('img', { name: unit + ' 1' });
      await expect(first).toBeVisible();
      const previous = panel.getByRole('button', { name: 'Previous ' + unit.toLowerCase() });
      await expect(previous).toBeDisabled();
      await panel.getByRole('button', { name: 'Next ' + unit.toLowerCase() }).click();
      await expect(panel.getByRole('img', { name: unit + ' 2' })).toBeVisible();
      await previous.click();
      await expect(first).toBeVisible();
      expect((await getTauriCalls(page)).some((call) => call.cmd === 'workbench_upsert_session')).toBe(false);
      await panel.getByRole('button', { name: `Open flyer.${format} in Workbench` }).click();
      await expect(page.getByTestId('workbench-title-tab').filter({ hasText: `flyer.${format}` })).toBeVisible();
      await expect.poll(async () => (await getTauriCalls(page))
        .filter((call) => call.cmd === 'artifact_mode_import').map((call) => call.args.request))
        .toContainEqual({ kind: format === 'pdf' ? 'word' : 'slides', path: `/tmp/handoff/flyer.${format}` });
      await expect(main.getByTestId(format === 'pdf' ? 'glass-pdf-reader' : 'glass-slides-reader')).toBeVisible();
    });
  }

  test('image output thumbnails open the Workbench image preview in the sidebar', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
          // Inline: mock handlers are serialized into the page, so they
          // cannot close over test-scope variables.
          (request?.runIds ?? []).flatMap((runId) => ['room-oyster.png', 'room-heaven.png', 'notes.docx'].map((name) => ({
            id: `av-${name}`, projectId: 'hp1', taskId: runId,
            surface: 'workroom', artifactType: name.split('.').pop(), versionType: 'draft',
            title: name, path: `/tmp/handoff/${name}`, versionNumber: 1,
            metadataJson: '{"source":"simple_loop_file_watch","changeType":"created"}',
            createdAt: 1767225600,
          }))),
        workbench_image_read: () => {
          const canvas = document.createElement('canvas');
          canvas.width = 400; canvas.height = 300;
          canvas.getContext('2d')!.fillRect(0, 0, 400, 300);
          return Uint8Array.from(atob(canvas.toDataURL('image/png').split(',')[1]), (char) => char.charCodeAt(0)).buffer;
        },
      },
    });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Handoff project/i }).click();
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Paint the room');
    await main.getByRole('button', { name: /^Send$/i }).click();

    const thumbs = main.getByTestId('artifact-output-image');
    await expect(thumbs).toHaveCount(2);
    await expect(thumbs.first().getByRole('img', { name: 'room-oyster.png' })).toBeVisible();
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'workbench_image_read').map((call) => call.args.request))
      .toContainEqual({ path: '/tmp/handoff/room-heaven.png' });
    // Each picture keeps its chip: Workbench handoff and reveal still work.
    await expect(main.getByTitle('Open /tmp/handoff/room-oyster.png', { exact: true })).toBeVisible();
    await expect(main.getByTestId('file-chip')).toHaveCount(3);

    await main.getByRole('button', { name: 'View room-heaven.png' }).click();
    const viewer = page.getByTestId('output-sidebar').getByTestId('workbench-image-preview');
    await expect(viewer.getByRole('img', { name: 'room-heaven.png' })).toBeVisible();
  });

  test('output thumbnails preview in place and full view follows the selected tab', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        artifact_mode_import: ({ request }: { request: { kind: string; path: string } }) => ({
          kind: request.kind, path: request.path, title: request.path.split('/').pop(),
          format: request.path.split('.').pop(), summary: 'Imported report.', textPreview: '',
          spreadsheet: null, document: null, slides: null,
        }),
        // Inline: mock handlers are serialized into the page.
        artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
          (request?.runIds ?? []).flatMap((runId) => ['report.pdf', 'memo.docx', 'model.xlsx', 'deck.pptx'].map((name) => ({
            id: `av-${name}`, projectId: 'hp1', taskId: runId,
            surface: 'workroom', artifactType: name.split('.').pop(), versionType: 'draft',
            title: name, path: `/tmp/handoff/${name}`, versionNumber: 1,
            previewText: name === 'memo.docx' ? 'Quarterly memo to clients. Returns beat the index.' : null,
            metadataJson: '{"source":"simple_loop_file_watch","changeType":"created"}',
            createdAt: 1767225600,
          }))),
        workbench_spreadsheet_preview: () => ({
          sheetName: 'Returns', sheetNames: ['Returns'], truncated: false, startRow: 1, startColumn: 1,
          rows: [['Ticker', 'Return'], ['AAPL', '12.3%']],
        }),
      },
    });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Handoff project/i }).click();
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Write the report');
    await main.getByRole('button', { name: /^Send$/i }).click();

    const previews = main.getByTestId('artifact-output-preview');
    await expect(previews).toHaveCount(3);
    await expect(main.getByRole('button', { name: 'Open preview of report.pdf' }).getByRole('img', { name: 'report.pdf' })).toBeVisible();
    await expect(main.getByRole('button', { name: 'Open preview of memo.docx' })).toContainText('Quarterly memo to clients.');
    await expect(main.getByRole('button', { name: 'Open preview of model.xlsx' })).toContainText('12.3%');
    // A deck has no preview yet and stays a chip; every output keeps its chip.
    await expect(main.getByTestId('file-chip')).toHaveCount(4);
    // The preview's page handle is released once its picture is drawn.
    await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_close').length)
      .toBeGreaterThan(0);

    await main.getByRole('button', { name: 'Open preview of report.pdf' }).click();
    const panel = main.getByTestId('output-sidebar');
    await expect(panel.getByRole('img', { name: 'Page 1' })).toBeVisible();
    await main.getByRole('button', { name: 'Open preview of memo.docx' }).click();
    const memo = panel.getByTestId('output-docx');
    await expect(memo.locator('.glass-docx-page').first()).toBeVisible();
    await expect.poll(() => memo.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
    await main.getByRole('button', { name: 'Open preview of model.xlsx' }).click();
    await expect(panel.getByTestId('output-sheet')).toContainText('12.3%');
    await panel.getByTitle('report.pdf', { exact: true }).click();
    await panel.getByRole('button', { name: 'Open report.pdf in Workbench' }).click();
    await expect(page.getByTestId('workbench-title-tab').filter({ hasText: 'report.pdf' })).toBeVisible();
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'artifact_mode_import').map((call) => call.args.request))
      .toContainEqual({ kind: 'word', path: '/tmp/handoff/report.pdf' });
  });

  test('xlsx file chip offers Open in Workbench and lands on the imported grid', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Built the workbook.',
            });
          }, 20);
          return null;
        },
        artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
          (request?.runIds ?? []).flatMap((runId) => [
                {
                  id: 'av-portfolio-run',
                  projectId: 'hp1',
                  sessionId: null,
                  taskId: runId,
                  surface: 'workroom',
                  artifactType: 'xlsx',
                  versionType: 'draft',
                  title: 'portfolio-model.xlsx',
                  path: '/tmp/handoff/portfolio-model.xlsx',
                  sourcePath: null,
                  versionNumber: 1,
                  fileSize: null,
                  contentHash: null,
                  previewText: null,
                  thumbnailPath: null,
                  metadataJson:
                    '{"source":"simple_loop_file_watch","changeType":"created","toolName":"spreadsheet_edit","spreadsheetModelId":"model-live"}',
                  createdAt: 1767225600,
                },
              ]),
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await expect(
      main.getByRole('button', { name: /^Agent mode: Work mode$/i })
    ).toBeVisible();

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Build the portfolio workbook');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await main.getByTestId('file-chip').getByTitle('Open /tmp/handoff/portfolio-model.xlsx', { exact: true }).click();
    const panel = page.getByTestId('output-sidebar');
    await expect(panel.getByTestId('output-sheet')).toContainText('12.3%');
    await panel.getByLabel('Preview sheet').selectOption('1');
    await expect(panel.getByTestId('output-sheet')).toContainText('Q1');
    const full = panel.getByRole('button', { name: 'Open portfolio-model.xlsx in Workbench' });
    await full.click();

    // The app switched to Workbench: the title tab owns document identity and
    // the grid shows the imported rows.
    await expect(
      page
        .locator('header')
        .getByTestId('workbench-title-tab')
        .filter({ hasText: 'portfolio-model.xlsx' })
    ).toBeVisible();
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText('Quarter');

    const calls = await getTauriCalls(page);
    const imports = calls.filter((call) => call.cmd === 'artifact_mode_import');
    expect(imports).toHaveLength(1);
    expect((imports[0].args as { request?: unknown }).request).toEqual({
      kind: 'spreadsheet',
      modelId: 'model-live',
      path: '/tmp/handoff/portfolio-model.xlsx',
    });
    const upserts = calls.filter((call) => call.cmd === 'workbench_upsert_session');
    expect(
      (upserts[0].args as { request?: { eventType?: string } }).request?.eventType
    ).toBe('workbench.session_imported');

    await expect(main.getByTestId('workmate-composer')).toBeVisible();
    await expect(main.getByTestId('workmate-chat-transcript')).toHaveCount(0);
    await main.getByRole('button', { name: 'Show conversation history' }).click();
    await expect(main.getByTestId('workmate-chat-transcript')).toContainText('Build the portfolio workbook');
    await page.getByRole('button', { name: 'Workroom', exact: true }).click();
    await full.click();
    await expect(page.getByTestId('workbench-title-tab')).toHaveCount(1);
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText('Quarter');
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(1);
  });

  test('projectless Workroom output still offers the Workbench handoff', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        list_projects: () => [],
        // Composing with no project normally provisions the Scratchpad
        // project; fail it here so the hidden-session FALLBACK path this
        // test was written for stays covered.
        ensure_scratchpad_project: () => {
          throw new Error('scratchpad unavailable: exercising the projectless fallback');
        },
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Built the workbook.',
            });
          }, 20);
          return null;
        },
        artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
          (request?.runIds ?? []).flatMap((runId) => [
                {
                  id: 'av-projectless-run',
                  projectId: null,
                  sessionId: null,
                  taskId: runId,
                  surface: 'workroom',
                  artifactType: 'xlsx',
                  versionType: 'draft',
                  title: 'projectless-model.xlsx',
                  path: '/tmp/projectless-model.xlsx',
                  sourcePath: null,
                  versionNumber: 1,
                  fileSize: null,
                  contentHash: null,
                  previewText: null,
                  thumbnailPath: null,
                  metadataJson:
                    '{"source":"simple_loop_file_watch","changeType":"created","toolName":"spreadsheet_edit","spreadsheetModelId":"model-projectless"}',
                  createdAt: 1767225600,
                },
              ]),
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await expect(page.getByText('No projects yet. Create one to start working.')).toBeVisible();

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Build a workbook without a project');
    await main.getByRole('button', { name: /^Send$/i }).click();

    const workbenchButton = main.getByTitle(
      'Open /tmp/projectless-model.xlsx',
      { exact: true }
    );
    await expect(workbenchButton).toBeVisible();
    await workbenchButton.click();
    await page.getByRole('button', { name: 'Open projectless-model.xlsx in Workbench' }).click();

    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText('Quarter');
    const calls = await getTauriCalls(page);
    const upsert = calls.find((call) => call.cmd === 'workbench_upsert_session');
    expect(
      (upsert?.args as { request?: { session?: { projectId?: string | null } } }).request
        ?.session?.projectId
    ).toBeNull();
  });

  test('Markdown and TXT show the last line by default without storing their bodies in output tabs', async ({ page }) => {
    await installTauriMock(page, { defaults: {
      ...mockDefaults(),
      agent_start: ({ sessionId }: { sessionId: string }) => {
        setTimeout(() => (window as any).__TAURI_MOCK_EMIT__('agent:done', {
          sessionId, content: '[Notes](notes.md) and [Transcript](transcript.txt)',
        }), 10);
        return null;
      },
      workroom_read_text_file: ({ path }: { path: string }) => ({
        path, content: 'Paragraph. '.repeat(60) + '\n\nFinal line of ' + path, truncated: false,
      }),
    } });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Handoff project/i }).click();
    const composer = page.getByRole('textbox', { name: /Ask anything/i });
    await composer.fill('Write up the meeting');
    await composer.press('Enter');
    const panel = page.getByTestId('output-sidebar');
    for (const path of ['notes.md', 'transcript.txt']) {
      await page.getByRole('button', { name: 'Open ' + path, exact: true }).click();
      await expect(panel.getByText('Final line of ' + path)).toBeVisible();
      await panel.getByRole('button', { name: 'Collapse', exact: true }).click();
      await expect(panel.getByText('Final line of ' + path)).toHaveCount(0);
      await panel.getByRole('button', { name: 'Show full body' }).click();
    }
    const stored = await page.evaluate(() => localStorage.getItem('glasswork:output-tabs:v1'));
    expect(stored).toContain('notes.md');
    expect(stored).not.toContain('Final line of');
  });

  test('an HTML link stays in Workroom with a floating composer, history and thread selection', async ({ page }) => {
    await installTauriMock(page, { defaults: {
      ...mockDefaults(),
      agent_start: ({ sessionId }: { sessionId: string }) => {
        setTimeout(() => (window as any).__TAURI_MOCK_EMIT__('agent:done', {
          sessionId, content: 'Read [the report](outputs/report.html).',
        }), 10);
        return null;
      },
    } });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Handoff project/i }).click();
    const main = page.locator('main');
    const composer = main.getByRole('textbox', { name: /Ask anything/i });
    await composer.fill('Write a summary');
    await composer.press('Enter');
    await main.getByRole('button', { name: 'Open outputs/report.html' }).click();
    const panel = page.getByTestId('output-sidebar');
    const report = panel.getByText('Contents of outputs/report.html.');
    await expect(report).toBeVisible();
    await composer.fill('Draft before opening');
    await panel.getByRole('button', { name: 'Enter full screen output sidebar' }).click();
    await expect(composer).toHaveValue('Draft before opening');
    await expect(main.getByTestId('workroom-transcript')).toHaveCount(0);
    const fullSize = await panel.boundingBox();
    const popup = main.getByTestId('workroom-chat-popup');
    await popup.getByRole('button', { name: 'Show conversation history' }).click();
    await expect(popup.getByTestId('workroom-transcript')).toContainText('Write a summary');
    const picker = popup.getByRole('button', { name: /^Conversation:/ });
    await picker.click();
    await page.getByRole('menuitem', { name: 'New chat', exact: true }).click();
    await expect(composer).toHaveValue('');
    await picker.click();
    await page.getByRole('menuitem', { name: /Write a summary/ }).click();
    await expect(composer).toHaveValue('Draft before opening');
    await popup.getByRole('button', { name: 'Minimize conversation' }).click();
    await expect(popup).toBeHidden();
    await expect(report).toBeVisible();
    expect(await panel.boundingBox()).toEqual(fullSize);
    await main.getByRole('button', { name: 'Restore conversation' }).click();
    await expect(composer).toHaveValue('Draft before opening');
    await panel.getByRole('button', { name: 'Exit full screen output sidebar' }).click();
    await expect(popup).toHaveCount(0);
    await expect(composer).toHaveValue('Draft before opening');
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(0);
  });

  test('an inline xlsx path opens the native preview without an import or OS launch', async ({ page }) => {
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Build the portfolio workbook');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await main
      .getByTitle('Open /tmp/handoff/portfolio-model.xlsx', { exact: true })
      .click();

    await expect(page.getByTestId('output-sheet')).toContainText('12.3%');
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_export_open' || call.cmd === 'artifact_mode_import')).toHaveLength(0);
    // No text-preview read is attempted for a binary chip.
    expect(calls.filter((call) => call.cmd === 'workroom_read_text_file')).toHaveLength(0);
  });

  // '~/' paths: neither resolveProjectFilePath (lib/fileOpen) nor the
  // backend expands '~', so the OS-open route must refuse up front with a
  // clear message (forced toast) instead of dying on a nonsense joined
  // path — and it must never reach the OS opener or the reveal fallback.
  test("a '~/' xlsx chip surfaces the unsupported-path toast instead of a dead click", async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Saved the workbook to `~/exports/portfolio-model.xlsx`.',
            });
          }, 20);
          return null;
        },
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Build the portfolio workbook');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // The '~/' path still chips (prefix rule) but hides the Workbench
    // handoff affordance — the OS-open primary action is all there is.
    const chip = main.getByTitle('Open ~/exports/portfolio-model.xlsx', { exact: true });
    await expect(chip).toBeVisible();
    await expect(
      main.getByTitle('Open ~/exports/portfolio-model.xlsx in Workbench', { exact: true })
    ).toHaveCount(0);

    await chip.click();

    await expect(
      page.getByText('Could not open ~/exports/portfolio-model.xlsx', { exact: true })
    ).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_export_open')).toHaveLength(0);
    expect(calls.filter((call) => call.cmd === 'artifact_export_reveal')).toHaveLength(0);
  });

  // csv is TEXT: the chip routes to the in-app text preview (the rule in
  // WorkPanel's OS_OPEN_CHIP_EXTENSIONS — binary/office => OS opener,
  // text => in-app preview), never to the OS opener.
  test('a csv file chip opens a scrollable sheet preview', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Exported the rows to `/tmp/handoff/data.csv`.',
            });
          }, 20);
          return null;
        },
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Export the rows');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await main.getByTitle('Open /tmp/handoff/data.csv', { exact: true }).click();

    await expect(main.getByTestId('output-sheet')).toContainText('12.3%');
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_export_open')).toHaveLength(0);
    expect(calls.filter((call) => call.cmd === 'artifact_export_reveal')).toHaveLength(0);
  });

  // Failure path: OS open falls back to a Finder reveal; when both fail the
  // error toast must be VISIBLE on Workroom (showError force) — the click
  // is user-initiated with no ledger entry, so the toast is the only
  // feedback channel.
  test('a failed OS open falls back to reveal, then surfaces a forced toast', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        workbench_spreadsheet_preview: () => { throw new Error('Invalid sheet'); },
        artifact_export_open: () => {
          throw new Error('Export file does not exist: /tmp/handoff/portfolio-model.xlsx');
        },
        artifact_export_reveal: () => {
          throw new Error('Export file does not exist: /tmp/handoff/portfolio-model.xlsx');
        },
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Build the portfolio workbook');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await main
      .getByTitle('Open /tmp/handoff/portfolio-model.xlsx', { exact: true })
      .click();

    await expect(page.getByRole('alert')).toContainText('Invalid sheet');
    await page.getByRole('button', { name: 'Open externally' }).click();
    await expect(
      page.getByText('Could not open /tmp/handoff/portfolio-model.xlsx', { exact: true })
    ).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_export_reveal')).toHaveLength(1);
  });

  // Artifact checkpoints surface as transcript FileChips (open + reveal
  // affordances) scoped to THIS run's recorded versions: the frontend
  // queries artifact_version_latest_for_runs with the run's ledger id, so
  // stale session/project versions from earlier runs never chip. The
  // 'Unverified draft' badge is gone (deleted product decision), and the
  // old 'Artifact checkpoints' output-sidebar tab stays gone (it minted
  // one tab per run: outputTabId('artifact_versions', turn.id) was unique
  // per completion).
  test('the chip row shows exactly this run\'s written docx, unbadged', async ({
    page,
  }) => {
    const versionPath = '/tmp/handoff/outputs/GlassWork Demo Talking Points_v03.docx';
    const stalePath = '/tmp/handoff/outputs/portfolio-model_v01.xlsx';
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Updated the talking points document.',
            });
          }, 20);
          return null;
        },
        // NOTE: mock handlers are serialized into an init script — no
        // closures over test-scope variables, keep every value inline.
        // Run-scoped requests (taskId present) return this run's docx;
        // an unscoped session-wide query would get the stale xlsx a
        // previous run recorded — which must never chip.
        artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
          (request?.runIds ?? []).flatMap((runId) => [
                {
                  id: 'av-this-run',
                  projectId: 'hp1',
                  sessionId: null,
                  taskId: runId,
                  surface: 'workroom',
                  artifactType: 'docx',
                  versionType: 'draft',
                  title: 'GlassWork Demo Talking Points_v03.docx',
                  path: '/tmp/handoff/outputs/GlassWork Demo Talking Points_v03.docx',
                  sourcePath: null,
                  versionNumber: 3,
                  fileSize: null,
                  contentHash: null,
                  previewText: null,
                  thumbnailPath: null,
                  metadataJson: '{}',
                  createdAt: 1767225600,
                },
              ]),
        // The session-scoped pre-run lookup still sees the stale version.
        artifact_version_list: ({ request }: { request?: { taskId?: string | null } }) =>
          request?.taskId
            ? []
            : [
                {
                  id: 'av-stale',
                  projectId: 'hp1',
                  sessionId: null,
                  taskId: null,
                  surface: 'workroom',
                  artifactType: 'xlsx',
                  versionType: 'draft',
                  title: 'portfolio-model_v01.xlsx',
                  path: '/tmp/handoff/outputs/portfolio-model_v01.xlsx',
                  sourcePath: null,
                  versionNumber: 1,
                  fileSize: null,
                  contentHash: null,
                  previewText: null,
                  thumbnailPath: null,
                  metadataJson: '{}',
                  createdAt: 1767225500,
                },
              ],
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Update the talking points');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // Chip row: type label + name + version, click-to-open,
    // reveal-in-folder — and no verification badge of any kind.
    const chip = main.getByTitle(`Open ${versionPath}`, { exact: true });
    await expect(chip).toBeVisible();
    await expect(chip).toContainText('DOCX');
    await expect(chip).toContainText('GlassWork Demo Talking Points_v03.docx');
    await expect(main.getByText('v03', { exact: true })).toBeVisible();
    await expect(page.getByText('Unverified draft')).toHaveCount(0);
    await expect(page.getByText('Needs verification')).toHaveCount(0);

    // The stale xlsx from a previous run never chips.
    await expect(main.getByTitle(`Open ${stalePath}`, { exact: true })).toHaveCount(0);
    await expect(main.getByText('portfolio-model_v01.xlsx')).toHaveCount(0);

    // The output sidebar no longer grows an 'Artifact checkpoints' tab.
    await expect(page.getByText('Artifact checkpoints')).toHaveCount(0);

    await chip.click();
    await expect(page.getByTestId('output-docx').locator('.glass-docx-page').first()).toBeVisible();

    await main.getByTitle(`Reveal ${versionPath} in folder`, { exact: true }).click();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'artifact_export_reveal').length;
      })
      .toBe(1);

    const calls = await getTauriCalls(page);
    const opens = calls.filter((call) => call.cmd === 'artifact_export_open');
    expect(opens).toHaveLength(0);
    const reveals = calls.filter((call) => call.cmd === 'artifact_export_reveal');
    expect((reveals[0].args as { request?: unknown }).request).toEqual({ path: versionPath });
    // The chip row was populated from a run-scoped lookup. Workroom may also
    // make a session-scoped pre-run listing when preparing spreadsheet
    // context; that stale row must still never render.
    const lookups = calls.filter((call) => call.cmd === 'artifact_version_latest_for_runs');
    expect(
      lookups.some((lookup) =>
        Boolean((lookup.args as { request?: { runIds?: string[] } }).request?.runIds?.length)
      )
    ).toBeTruthy();
  });

  // A failed handoff must be VISIBLE on the Workroom surface: the chip
  // click is user-initiated with no ledger entry, so its error toast
  // bypasses the Workroom toast suppression (showError force). It used to
  // be swallowed — a dead chip.
  test('a failing import surfaces an error toast while Workroom is active', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        ...mockDefaults(),
        agent_start: ({ sessionId }: { sessionId: string }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Built the workbook.',
            });
          }, 20);
          return null;
        },
        artifact_version_latest_for_runs: ({ request }: { request?: { runIds?: string[] } }) =>
          (request?.runIds ?? []).flatMap((runId) => [
                {
                  id: 'av-portfolio-run',
                  projectId: 'hp1',
                  sessionId: null,
                  taskId: runId,
                  surface: 'workroom',
                  artifactType: 'xlsx',
                  versionType: 'draft',
                  title: 'portfolio-model.xlsx',
                  path: '/tmp/handoff/portfolio-model.xlsx',
                  sourcePath: null,
                  versionNumber: 1,
                  fileSize: null,
                  contentHash: null,
                  previewText: null,
                  thumbnailPath: null,
                  metadataJson:
                    '{"source":"simple_loop_file_watch","changeType":"created","toolName":"spreadsheet_edit","spreadsheetModelId":"model-live"}',
                  createdAt: 1767225600,
                },
              ]),
        artifact_mode_import: () => {
          throw new Error('Artifact file does not exist: /tmp/handoff/portfolio-model.xlsx');
        },
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Handoff project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Build the portfolio workbook');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await main.getByTestId('file-chip').getByTitle('Open /tmp/handoff/portfolio-model.xlsx', { exact: true }).click();
    const workbenchButton = main.getByRole('button', { name: 'Open portfolio-model.xlsx in Workbench' });
    await expect(workbenchButton).toBeVisible();
    await workbenchButton.click();

    await expect(
      page.getByText('Could not open /tmp/handoff/portfolio-model.xlsx in Workbench')
    ).toBeVisible();
    // Still on Workroom (no tab switch happened), and the chip recovered
    // from its pending state for a retry.
    await expect(
      main.getByRole('button', { name: /^Agent mode: Work mode$/i })
    ).toBeVisible();
    await expect(workbenchButton).toBeEnabled();
  });
});
