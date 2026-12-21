import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';
import { byTooltip } from './support/titled';

// Workroom -> Workbench handoff: a Work-mode run that records a produced
// .xlsx artifact version renders a transcript file chip with an "Open in
// Workbench" affordance. One click imports the file as a Workbench spreadsheet
// document session (artifact_mode_import + workbench_upsert_session at the
// mock level) and switches the app to the Workbench surface, which renders
// the imported grid.

function mockDefaults() {
  return {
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
      await main.getByTitle(`Open /tmp/handoff/flyer.${format} in Workbench`, { exact: true }).click();
      await expect(page.getByTestId('workbench-title-tab').filter({ hasText: `flyer.${format}` })).toBeVisible();
      await expect.poll(async () => (await getTauriCalls(page))
        .filter((call) => call.cmd === 'artifact_mode_import').map((call) => call.args.request))
        .toContainEqual({ kind: format === 'pdf' ? 'word' : 'slides', path: `/tmp/handoff/flyer.${format}` });
      await expect(main.getByTestId(format === 'pdf' ? 'glass-pdf-reader' : 'glass-slides-reader')).toBeVisible();
    });
  }

  test('png outputs show as thumbnails that open full size; other files stay chips', async ({ page }) => {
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
    await expect(main.getByTitle('Open /tmp/handoff/room-oyster.png in Workbench', { exact: true })).toBeVisible();
    await expect(main.getByTestId('file-chip')).toHaveCount(3);

    await main.getByRole('button', { name: 'View room-heaven.png' }).click();
    const viewer = page.getByTestId('attachment-image-viewer');
    await expect(viewer.getByRole('img', { name: 'room-heaven.png' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(viewer).toHaveCount(0);
  });

  test('pdf, docx and xlsx outputs show previews; a click opens Workbench', async ({ page }) => {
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
          sheetName: 'Returns', startRow: 1, startColumn: 1,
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

    // The saved artifact chip's primary action owns the Workbench handoff;
    // it does not route the versioned workbook to the OS opener.
    const workbenchButton = main.getByTitle(
      'Open /tmp/handoff/portfolio-model.xlsx in Workbench',
      { exact: true }
    );
    await expect(workbenchButton).toBeVisible();
    await expect(
      main.getByTitle('Open /tmp/handoff/portfolio-model.xlsx', { exact: true })
    ).toHaveCount(0);

    await workbenchButton.click();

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
      'Open /tmp/projectless-model.xlsx in Workbench',
      { exact: true }
    );
    await expect(workbenchButton).toBeVisible();
    await workbenchButton.click();

    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText('Quarter');
    const calls = await getTauriCalls(page);
    const upsert = calls.find((call) => call.cmd === 'workbench_upsert_session');
    expect(
      (upsert?.args as { request?: { session?: { projectId?: string | null } } }).request
        ?.session?.projectId
    ).toBeNull();
  });

  // The PRIMARY xlsx chip routes to the OS opener: the in-app text preview
  // reads UTF-8 only, so an office/binary chip could never render there —
  // it used to fail silently (workroom_read_text_file rejecting the file
  // with the toast suppressed).
  test('clicking the xlsx file chip opens the file via the OS opener', async ({ page }) => {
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

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'artifact_export_open').length;
      })
      .toBe(1);
    const calls = await getTauriCalls(page);
    const opens = calls.filter((call) => call.cmd === 'artifact_export_open');
    expect((opens[0].args as { request?: unknown }).request).toEqual({
      path: '/tmp/handoff/portfolio-model.xlsx',
    });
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
  test('a csv file chip opens the in-app text preview, not the OS opener', async ({ page }) => {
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

    // The mock's workroom_read_text_file serves the preview body.
    await expect(main.getByText('Contents of /tmp/handoff/data.csv.')).toBeVisible();
    const calls = await getTauriCalls(page);
    const reads = calls.filter((call) => call.cmd === 'workroom_read_text_file');
    expect(reads.length).toBeGreaterThan(0);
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
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'artifact_export_open').length;
      })
      .toBe(1);

    await main.getByTitle(`Reveal ${versionPath} in folder`, { exact: true }).click();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'artifact_export_reveal').length;
      })
      .toBe(1);

    const calls = await getTauriCalls(page);
    const opens = calls.filter((call) => call.cmd === 'artifact_export_open');
    expect((opens[0].args as { request?: unknown }).request).toEqual({ path: versionPath });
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

    // Not `getByTitle`: clicking this chip leaves the pointer over it, and the
    // app's tooltip moves `title` into `data-instant-tooltip-title` while
    // hovered, so the re-check at the end of this test found nothing for a
    // full five seconds. See e2e/support/titled.ts.
    const workbenchButton = byTooltip(
      main,
      'Open /tmp/handoff/portfolio-model.xlsx in Workbench'
    );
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
