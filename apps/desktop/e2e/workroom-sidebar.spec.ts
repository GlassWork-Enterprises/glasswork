import { test, expect } from '@playwright/test';
import type { AppSettings } from '../src/lib/ipc/settings';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
} from './support/tauri-mock';

function listWebsiteProjects() {
  return [
    {
      id: 'wp1',
      name: 'Website',
      workingDirectory: '/tmp/website',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 0,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
  ];
}

function listSortableProjects() {
  return [
    {
      id: 'wp1',
      name: 'Website',
      workingDirectory: '/tmp/website',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 0,
      collapsed: true,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
    {
      id: 'wp2',
      name: 'Docs',
      workingDirectory: '/tmp/docs',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 1,
      collapsed: true,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
  ];
}

function listExpandedSortableProjects() {
  return [
    {
      id: 'wp1',
      name: 'Website',
      workingDirectory: '/tmp/website',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 0,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
    {
      id: 'wp2',
      name: 'Docs',
      workingDirectory: '/tmp/docs',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 1,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
  ];
}

function listWebsiteThreads() {
  return [
    {
      id: 'thread-1',
      name: 'Initial thread',
      sessionType: 'chat',
      surface: 'workroom',
      workingDirectory: '/tmp/website',
      provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
      status: 'idle',
      starred: false,
      projectId: 'wp1',
      sortOrder: 0,
      pinned: false,
      createdAt: '2026-01-01T00:00:00.000Z',
      lastActivityAt: '2026-01-01T00:00:00.000Z',
    },
  ];
}

function listSortableWebsiteThreads() {
  return [
    {
      id: 'thread-1',
      name: 'First thread',
      sessionType: 'chat',
      surface: 'workroom',
      workingDirectory: '/tmp/website',
      provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
      status: 'idle',
      starred: false,
      projectId: 'wp1',
      sortOrder: 0,
      pinned: false,
      createdAt: '2026-01-01T00:00:00.000Z',
      lastActivityAt: '2026-01-01T00:00:00.000Z',
    },
    {
      id: 'thread-2',
      name: 'Second thread',
      sessionType: 'chat',
      surface: 'workroom',
      workingDirectory: '/tmp/website',
      provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
      status: 'idle',
      starred: false,
      projectId: 'wp1',
      sortOrder: 1,
      pinned: false,
      createdAt: '2026-01-01T00:00:01.000Z',
      lastActivityAt: '2026-01-01T00:00:01.000Z',
    },
  ];
}

function listWebsiteProjectsWithSources() {
  return [
    {
      id: 'wp1',
      name: 'Website',
      workingDirectory: '/tmp/website',
      additionalDirectories: ['/tmp/source-one'],
      pinned: false,
      sortOrder: 0,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
  ];
}

test.describe('Workroom sidebar', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('sidebar shows Sources without legacy sections', async ({ page }) => {
    await page.goto('/');
    const aside = page.locator('aside');
    await expect(aside.getByText('Sources', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await expect(aside.getByText('Workspace', { exact: true })).toHaveCount(0);
    // Search box was removed on purpose: threads nest under projects now.
    await expect(page.getByPlaceholder(/Search projects/i)).toHaveCount(0);
    await expect(aside.getByText('Other', { exact: true })).toHaveCount(0);
  });

  test('Settings hides dormant cloud account and GlassWork Pro actions', async ({ page }) => {
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();

    await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: /Sign in with GlassWork/i })).toHaveCount(0);
    await expect(page.getByRole('button', { name: /GlassWork Pro/i })).toHaveCount(0);
    await expect(page.getByRole('heading', { name: 'About GlassWork' })).toBeVisible();
  });

  test('project rows own source actions', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await expect(aside.getByRole('button', { name: /^Add Sources$/i })).toBeVisible();
    await aside.getByRole('button', { name: /^Add Sources$/i }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog.getByRole('button', { name: /^Local files or folders$/i })).toBeVisible();
    for (const label of ['Websites / YouTube', 'Copied text']) {
      await expect(dialog.getByRole('button', { name: label, exact: true })).toBeVisible();
    }
    for (const label of ['Upload files or folders', 'Drive / cloud files', 'Browser tab', 'Connections', 'Plug-ins']) {
      await expect(dialog.getByRole('button', { name: label, exact: true })).toHaveCount(0);
    }
    await expect(dialog.getByText('Trusted domains', { exact: true })).toBeVisible();
    await expect(dialog.getByText('Trusted domains only')).toBeVisible();
    await expect(dialog.getByRole('button', { name: 'Text', exact: true })).toHaveCount(0);
    await expect(dialog.getByRole('button', { name: 'URL', exact: true })).toHaveCount(0);
    await expect(dialog.getByRole('button', { name: 'File', exact: true })).toHaveCount(0);
  });

  test('project source lists collapse and expand', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjectsWithSources,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    const projectBox = await aside.getByTestId('workroom-project-wp1').boundingBox();
    const addSourcesBox = await aside.getByRole('button', { name: /^Add Sources$/i }).boundingBox();
    const sourcesBox = await aside.getByRole('button', { name: /Sources\s+1/i }).boundingBox();
    if (!projectBox || !addSourcesBox || !sourcesBox) {
      throw new Error('Project source controls were not measurable');
    }
    const projectToAddGap = addSourcesBox.y - (projectBox.y + projectBox.height);
    const addToSourcesGap = sourcesBox.y - (addSourcesBox.y + addSourcesBox.height);
    expect(Math.abs(projectToAddGap - addToSourcesGap)).toBeLessThanOrEqual(1);
    await expect(aside.getByText('source-one', { exact: true })).toHaveCount(0);
    await aside.getByRole('button', { name: /Sources\s+1/i }).click();
    await expect(aside.getByText('source-one', { exact: true })).toBeVisible();
    await aside.getByRole('button', { name: /Sources\s+1/i }).click();
    await expect(aside.getByText('source-one', { exact: true })).toHaveCount(0);
  });

  test('empty project source tree stays visible across Work, Plan, and Grounded Research', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website folder/i }).click();
    await expect(aside.getByRole('button', { name: /^Sources$/i })).toBeVisible();

    const modeButton = page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i });
    await modeButton.click();
    await page.getByRole('menuitem', { name: /^Plan mode$/i }).click();
    await expect(aside.getByRole('button', { name: /^Sources$/i })).toBeVisible();

    await page.locator('main').getByRole('button', { name: /^Agent mode: Plan mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();
    await expect(aside.getByRole('button', { name: /^Sources$/i })).toBeVisible();
  });

  test('active project name shows its path and opens the folder in the file manager', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
      },
    });

    await page.goto('/');
    const projectName = page
      .locator('aside')
      .first()
      .getByRole('button', { name: 'Website folder — /tmp/website' });
    await projectName.click();
    await expect(projectName).toHaveAttribute('data-instant-tooltip-title', '/tmp/website');
    await projectName.click();

    const calls = await getTauriCalls(page);
    expect(calls).toContainEqual({
      cmd: 'artifact_export_reveal',
      args: { request: { path: '/tmp/website' } },
    });
  });

  test('shows a Workbench workbook as a live source and reopens it', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        workbench_list_sessions: () => [{
          id: 'workbench-revenue',
          projectId: 'wp1',
          kind: 'spreadsheet',
          title: 'Revenue workbook',
          sourcePath: '/tmp/website/Revenue.xlsx',
          importModel: {
            format: 'xlsx',
            summary: 'Revenue model',
            textPreview: '',
            spreadsheet: {
              modelId: 'revenue-model',
              snapshotId: null,
              duckdbPath: null,
              sheets: [
                { name: 'Revenue', rows: [['Month', 'Revenue']], formulas: {} },
                { name: 'Costs', rows: [['Month', 'Costs']], formulas: {} },
              ],
            },
          },
          createdAt: '2026-01-01T00:00:00Z',
          updatedAt: '2026-01-02T00:00:00Z',
          currentVersionId: 'workbench-revenue:v1',
          versions: [{
            id: 'workbench-revenue:v1',
            label: 'v1 Current',
            createdAt: '2026-01-01T00:00:00Z',
            author: 'user',
            summary: 'Opened from project file.',
          }],
          patches: [],
          comments: [],
          links: [],
          provenance: [],
          commands: [],
        }],
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await expect(aside.getByRole('button', { name: /Sources\s+1/i })).toBeVisible();
    await aside.getByRole('button', { name: /Sources\s+1/i }).click();
    await expect(aside.getByText('Revenue.xlsx', { exact: true })).toBeVisible();
    await expect(aside.getByText('live · spreadsheet model', { exact: true })).toBeVisible();

    await aside.getByTitle('Open Revenue.xlsx').click();

    await expect(
      page
        .locator('header')
        .getByTestId('workbench-title-tab')
        .filter({ hasText: 'Revenue workbook' })
    ).toBeVisible();
  });

  test('discovers mixed project files without indexing or importing them', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        project_discover_files: () => [
          {
            path: '/tmp/website/Agreement.pdf',
            title: 'Agreement.pdf',
            format: 'pdf',
            sourceType: 'pdf',
            byteSize: 4096,
            modifiedAt: '2026-01-02T00:00:00Z',
          },
          {
            path: '/tmp/website/Forecast.xlsx',
            title: 'Forecast.xlsx',
            format: 'xlsx',
            sourceType: 'sheet',
            byteSize: 2048,
            modifiedAt: '2026-01-02T00:00:00Z',
          },
        ],
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await aside.getByRole('button', { name: /Sources\s+2/i }).click();
    await expect(aside.getByText('Agreement.pdf', { exact: true })).toBeVisible();
    await expect(aside.getByText('available · PDF · 4 KB', { exact: true })).toBeVisible();
    await expect(aside.getByText('Forecast.xlsx', { exact: true })).toBeVisible();
    await expect(aside.getByText('available · XLSX · 2 KB', { exact: true })).toBeVisible();

    let calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(0);
    expect(calls.filter((call) => call.cmd === 'gr_add_source')).toHaveLength(0);

    await aside.getByTitle('Open Agreement.pdf').click();
    await expect
      .poll(async () => {
        const nextCalls = await getTauriCalls(page);
        return nextCalls.filter((call) => call.cmd === 'artifact_export_open').length;
      })
      .toBe(1);

    await aside.getByTitle('Open Forecast.xlsx').click();
    await expect(
      page
        .locator('header')
        .getByTestId('workbench-title-tab')
        .filter({ hasText: 'Forecast.xlsx' })
    ).toBeVisible();
    calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(1);
    expect(calls.filter((call) => call.cmd === 'workbench_upsert_session')).toHaveLength(1);
  });

  test('refreshes project source metadata when the app regains focus', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        project_discover_files: () => [],
      },
    });
    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await expect(aside.getByRole('button', { name: 'Sources', exact: true })).toBeVisible();

    await mockTauriCommand(page, 'project_discover_files', () => [{
      path: '/tmp/website/New contract.pdf',
      title: 'New contract.pdf',
      format: 'pdf',
      sourceType: 'pdf',
      byteSize: 1024,
      modifiedAt: '2026-01-03T00:00:00Z',
    }]);
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));

    await expect(aside.getByRole('button', { name: /Sources\s+1/i })).toBeVisible();
  });

  test('loads collapsed indexed sources in Work mode and opens the stored document', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        gr_get_snapshot: ({ projectId }) => ({
          projectId,
          sources: [{
            id: 'source-doc',
            projectId,
            sourceType: 'docx',
            title: 'Report.docx',
            locator: '/tmp/website/sources/Report.docx',
            content: 'Report text',
            summary: '',
            status: 'indexed',
            metadata: {
              sourceId: 'source-doc',
              projectId,
              contentHash: 'hash',
              locatorCanonical: '/tmp/website/sources/Report.docx',
              materializedPath: '/tmp/website/sources/Report.docx',
              importedAt: '2026-01-01T00:00:00Z',
              extractionBackend: 'docx',
              extractionQuality: {},
              sourcePolicySnapshot: {},
              staticSnapshot: true,
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
          }],
          chunks: [],
          sourcePolicy: {
            projectId,
            webAccess: 'any_domain',
            connectorAccess: 'connected',
            allowLocalFiles: true,
            allowPastedText: true,
            allowWebSearch: false,
            selectedSourceIds: [],
            allowedDomains: [],
            blockedDomains: [],
            includeDefaultTrusted: true,
            updatedAt: '2026-01-01T00:00:00Z',
          },
          citations: [],
          claims: [],
          pages: [],
        }),
        gr_open_source: () => ({ kind: 'file' }),
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await expect(aside.getByTitle('Open Report.docx')).toHaveCount(0);
    await aside.getByRole('button', { name: /Sources\s+1/i }).click();
    await aside.getByTitle('Open Report.docx').click();

    const calls = await getTauriCalls(page);
    expect(calls).toContainEqual(expect.objectContaining({
      cmd: 'gr_open_source',
      args: { projectId: 'wp1', sourceId: 'source-doc' },
    }));
  });

  test('project and thread actions live in menus and rename persists', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        list_sessions: listWebsiteThreads,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();

    await expect(aside.getByText('Start New Thread', { exact: true })).toHaveCount(0);
    await expect(aside.getByTitle('Pin project')).toHaveCount(0);
    await expect(aside.getByTitle('Rename thread')).toHaveCount(0);
    await expect(aside.getByTitle('Delete thread')).toHaveCount(0);

    await aside.getByTitle('Project actions').click();
    await expect(page.getByRole('menuitem', { name: /Pin project/i })).toBeVisible();
    await page.getByRole('menuitem', { name: /Rename project/i }).click();
    const projectDialog = page.getByRole('dialog', { name: /Rename project/i });
    await projectDialog.getByRole('textbox', { name: /New project name/i }).fill('Renamed Website');
    await projectDialog.getByRole('button', { name: /^Rename$/i }).click();

    await aside.getByTitle('Thread actions').click();
    await expect(page.getByRole('menuitem', { name: /Pin thread to top/i })).toBeVisible();
    await page.getByRole('menuitem', { name: /Rename thread/i }).click();
    const threadDialog = page.getByRole('dialog', { name: /Rename thread/i });
    await threadDialog.getByRole('textbox', { name: /New thread name/i }).fill('Renamed thread');
    await threadDialog.getByRole('button', { name: /^Rename$/i }).click();

    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'update_project' && (call.args.project as { name?: string }).name === 'Renamed Website')).toBeTruthy();
    expect(calls.some((call) => call.cmd === 'update_session' && (call.args.session as { name?: string }).name === 'Renamed thread')).toBeTruthy();
  });

  test('deleting a project spells out where threads go and what is unrecoverable', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        list_sessions: listSortableWebsiteThreads,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();

    let message = '';
    page.on('dialog', (dialog) => {
      message = dialog.message();
      void dialog.dismiss();
    });
    await aside.getByTitle('Project actions').click();
    await page.getByRole('menuitem', { name: /Delete project/i }).click();

    await expect.poll(() => message).toContain('Delete "Website"?');
    expect(message).toContain(
      'Its 2 threads will move to "Other threads" at the bottom of this sidebar'
    );
    expect(message).toContain('cannot be moved back into a project');
    expect(message).toContain('sources are removed from GlassWork permanently');
    expect(message).toContain('files inside the project folder stay on disk');

    // The dialog was dismissed: nothing may have been deleted.
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'delete_project')).toBe(false);
  });

  test('Other threads delete permanently: one-by-one and all at once', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        // Serialized via toString(): the factory must live INSIDE the handler.
        list_sessions: () => {
          const orphan = (id: string, name: string, lastActivityAt: string) => ({
            id,
            name,
            sessionType: 'chat',
            surface: 'workroom',
            workingDirectory: '/tmp/deleted-project',
            provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
            status: 'idle',
            starred: false,
            projectId: null,
            sortOrder: 0,
            pinned: false,
            createdAt: '2026-08-01T00:00:00.000Z',
            lastActivityAt,
          });
          return [
            orphan('orphan-a', 'Mortgage cash flow analysis', '2026-08-02T00:00:00.000Z'),
            orphan('orphan-b', 'Soccer transfer scratchpad', '2026-08-01T12:00:00.000Z'),
          ];
        },
      },
    });

    await page.goto('/');
    const section = page.getByTestId('sidebar-unassigned-threads');
    await expect(section).toContainText('Other threads · 2');
    await section.getByRole('button', { name: /Other threads/ }).click();
    const rows = section.getByTestId('sidebar-unassigned-thread');
    await expect(rows).toHaveCount(2);

    // A real purge is a round trip — slow it down so the in-flight
    // spinner is observable.
    await mockTauriCommand(
      page,
      'delete_session',
      () => new Promise((resolve) => window.setTimeout(() => resolve(null), 400))
    );

    const dialogs: string[] = [];
    page.on('dialog', (dialog) => {
      dialogs.push(dialog.message());
      void dialog.accept();
    });

    // Row delete: hover reveals the trash; the confirm names the thread
    // and is honest about permanence. While the purge runs, the trash is
    // a spinner.
    await rows.first().hover();
    await rows.first().getByLabel('Delete thread Mortgage cash flow analysis').click();
    await expect(section.getByTestId('sidebar-unassigned-thread-deleting')).toBeVisible();
    await expect(rows).toHaveCount(1);
    expect(dialogs[0]).toContain('Permanently delete the thread "Mortgage cash flow analysis"?');
    expect(dialogs[0]).toContain('cannot be recovered');

    // Delete all: purges the remainder; the empty section disappears.
    await page.getByTestId('sidebar-unassigned-delete-all').click();
    await expect(page.getByTestId('sidebar-unassigned-threads')).toHaveCount(0);
    expect(dialogs[1]).toContain('Permanently delete all 1 thread under "Other threads"?');

    // Each delete attempted the TRUE ledger purge and removed the session.
    const calls = await getTauriCalls(page);
    const removals = calls.filter((call) => call.cmd === 'delete_session');
    expect(removals.map((call) => call.args)).toEqual([
      { sessionId: 'orphan-a', thread: 'purge' },
      { sessionId: 'orphan-b', thread: 'purge' },
    ]);
  });

  test('threads can be reordered inside a project', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        list_sessions: listSortableWebsiteThreads,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();

    const source = page.getByTestId('workroom-thread-thread-2');
    const target = page.getByTestId('workroom-thread-thread-1');
    const sourceBox = await source.boundingBox();
    const targetBox = await target.boundingBox();
    expect(sourceBox).not.toBeNull();
    expect(targetBox).not.toBeNull();
    await page.mouse.move(sourceBox!.x + sourceBox!.width / 2, sourceBox!.y + sourceBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(targetBox!.x + targetBox!.width / 2, targetBox!.y + 2, { steps: 8 });
    await page.mouse.up();

    const calls = await getTauriCalls(page);
    const updates = calls.filter((call) => call.cmd === 'update_session');
    expect(
      updates.some((call) => {
        const session = call.args.session as { id?: string; sortOrder?: number };
        return session.id === 'thread-2' && session.sortOrder === 1;
      })
    ).toBeTruthy();
    expect(
      updates.some((call) => {
        const session = call.args.session as { id?: string; sortOrder?: number };
        return session.id === 'thread-1' && session.sortOrder === 2;
      })
    ).toBeTruthy();
  });

  test('projects can be reordered with pointer drag', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listSortableProjects,
      },
    });

    await page.goto('/');
    const source = page.getByTestId('workroom-project-wp2');
    const target = page.getByTestId('workroom-project-wp1');
    const sourceBox = await source.boundingBox();
    const targetBox = await target.boundingBox();
    expect(sourceBox).not.toBeNull();
    expect(targetBox).not.toBeNull();
    await page.mouse.move(sourceBox!.x + sourceBox!.width / 2, sourceBox!.y + sourceBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(targetBox!.x + targetBox!.width / 2, targetBox!.y + 2, { steps: 8 });
    await page.mouse.up();

    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'reorder_projects')).toBeTruthy();
  });

  test('Add Source queues selected files directly from the native picker', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await aside.getByRole('button', { name: /^Add Sources$/i }).click();
    const dialog = page.getByRole('dialog');
    // The Playwright harness is not a mac shell, so the button opens the
    // cross-platform Files/Folders menu (macOS gets one native panel).
    await dialog.getByRole('button', { name: /^Local files or folders$/i }).click();
    await expect(page.getByRole('menuitem', { name: /^Choose folder…$/ })).toBeVisible();
    await page.getByRole('menuitem', { name: /^Choose files…$/ }).click();

    await expect(dialog).toHaveCount(0);
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'plugin:dialog|open')).toBeTruthy();
    expect(
      calls.some((call) => {
        const request = call.args.request as { kind?: string; path?: string };
        return call.cmd === 'gr_start_ingestion' && request.kind === 'file' && request.path === '/tmp/mock-source.pdf';
      })
    ).toBeTruthy();
  });

  test('Add Source queues website URLs from the inline URL action', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await aside.getByRole('button', { name: /^Add Sources$/i }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Websites / YouTube', exact: true }).click();
    await dialog.getByPlaceholder('Paste a website or YouTube URL').fill('www.glasswork.app');
    await dialog.getByRole('button', { name: /^Add URL$/i }).click();

    await expect(dialog).toHaveCount(0);
    const calls = await getTauriCalls(page);
    expect(
      calls.some((call) => {
        const request = call.args.request as { kind?: string; url?: string };
        return call.cmd === 'gr_start_ingestion' && request.kind === 'url' && request.url === 'https://www.glasswork.app';
      })
    ).toBeTruthy();
  });

  test('model catalog leads with API keys, offers no GlassWork Pro, and keeps local models below API keys', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        llm_provider_catalog: () =>
          ['anthropic', 'deepseek', 'openai', 'openrouter', 'ollama'].map((id) => ({
            id,
            name:
              id === 'deepseek'
                ? 'DeepSeek'
                : id === 'openai'
                  ? 'OpenAI'
                  : id === 'openrouter'
                    ? 'OpenRouter'
                    : id.charAt(0).toUpperCase() + id.slice(1),
            requiresApiKey: id !== 'ollama',
            defaultModel: '',
            source: 'tauri_mock',
          })),
        has_api_key: ({ provider }) => provider === 'anthropic',
      },
    });

    await page.goto('/');
    await page.getByTitle('Pick model').click();

    // The launch is BYOK and local models only: no Pro upgrade or credits.
    await expect(page.getByText('Your API keys', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: /GlassWork Pro/i })).toHaveCount(0);
    await expect(page.getByText(/GlassWork Pro|GlassRouter|Starter Credits|credits/i)).toHaveCount(0);
    await expect(page.getByText('Anthropic', { exact: true })).toBeVisible();
    await expect(page.getByText('DeepSeek', { exact: true })).toBeVisible();
    await expect(page.getByText('OpenAI', { exact: true })).toBeVisible();
    await expect(page.getByText('OpenRouter', { exact: true })).toBeVisible();
    await expect(page.getByText('Connected', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Connect API Key' }).first()).toBeVisible();
    await expect(page.getByText("Use Anthropic's default model", { exact: true })).toHaveCount(0);
    await expect(page.getByRole('menuitem', { name: 'GPT-4o', exact: true })).toHaveCount(0);
    await expect(page.getByRole('menuitem', { name: 'Claude Opus 4.8' })).toHaveCount(0);
    await page.getByText('Anthropic', { exact: true }).click();
    await expect(page.getByRole('menuitem', { name: 'Claude Opus 4.8' })).toHaveCount(1);
    await expect(page.getByRole('menuitem', { name: 'Claude Sonnet 4.6' })).toHaveCount(1);
    const byokOpus48 = page.getByRole('menuitem', { name: 'Claude Opus 4.8' }).last();
    await expect(byokOpus48).toBeVisible();
    await expect(byokOpus48).toBeEnabled();
    await page.getByText('OpenRouter', { exact: true }).click();
    await expect(page.getByRole('menuitem', { name: /^MiniMax M3(?!\.)/ })).toHaveCount(1);
    await expect(page.getByRole('menuitem', { name: 'MiniMax M2.7' })).toHaveCount(0);
    await page.getByText('DeepSeek', { exact: true }).click();
    const deepSeekChat = page.getByTitle('Connect DeepSeek API key first').first();
    await expect(deepSeekChat).toBeVisible();
    await expect(deepSeekChat).toBeDisabled();

    const keysBox = await page.getByText('Your API keys', { exact: true }).boundingBox();
    const localBox = await page.getByText('Local on this device', { exact: true }).boundingBox();
    expect(keysBox).not.toBeNull();
    expect(localBox).not.toBeNull();
    expect(localBox!.y).toBeGreaterThan(keysBox!.y);
    await page.getByRole('button', { name: /Local on this device/i }).click();
    await expect(page.getByRole('menuitem', { name: /Gemma 4 E4B/i })).toHaveCount(0);
  });

  test('a stored GlassWork Pro default asks the user to choose a model', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        get_settings: () => ({
          defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
          agent: {},
          extensions: { runTree: true },
        }),
      },
    });

    await page.goto('/');
    await expect(page.getByTitle('Pick model')).toHaveText(/Choose model/);
    await page.getByTitle('Pick model').click();
    await expect(page.getByRole('menuitem', { name: /^Auto/ })).toHaveCount(0);
  });

  for (const scope of ['an existing task', 'new tasks'] as const) {
    test(`Grounded Research follows the app model for ${scope}`, async ({ page }) => {
      await installTauriMock(page, {
        defaults: {
          list_projects: listWebsiteProjects,
          list_sessions: listWebsiteThreads,
          get_settings: () => ({
            defaultProvider: { providerType: 'anthropic', model: 'claude-sonnet-4-6' },
            groundedResearch: {
              defaultProvider: { providerType: 'moonshot', model: 'kimi-k2.6' },
              autoImportPromptUrls: false,
            },
            gr: { cloudEmbeddings: true, embeddingModel: 'cloud:text-embedding-3-small' },
            agent: {},
            extensions: { runTree: true },
          }),
        },
      });
      await page.goto('/');
      await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
      if (scope === 'an existing task') await page.getByText('Initial thread', { exact: true }).click();
      await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
      await page.getByRole('menuitem', { name: 'Grounded Research', exact: true }).click();
      const picker = page.locator('main').getByRole('button', { name: /^Model:/ });
      await expect(picker).toContainText(/kimi[- ]k2\.6/i);
      await picker.click();
      const appModel = page.getByRole('menuitemcheckbox', { name: /Use my app model/i });
      await expect(appModel).not.toBeChecked();
      await appModel.click();
      await expect(picker).toContainText(/Claude Sonnet 4.6/i);
      await picker.click();
      await expect(appModel).toBeChecked();

      const calls = await getTauriCalls(page);
      const settingsWrites = calls.filter((call) => call.cmd === 'update_settings');
      if (scope === 'an existing task') {
        expect(settingsWrites).toHaveLength(0);
        expect(calls.filter((call) => call.cmd === 'update_session').map((call) => call.args.session)).toContainEqual(
          expect.objectContaining({
            id: 'thread-1', providerFollowsApp: true, providerPinned: false,
            provider: expect.objectContaining({ type: 'anthropic', model: 'claude-sonnet-4-6' }),
          })
        );
      } else {
        const saved = settingsWrites.at(-1)?.args.settings as AppSettings | undefined;
        expect(saved).toMatchObject({
          defaultProvider: { providerType: 'anthropic', model: 'claude-sonnet-4-6' },
          groundedResearch: { autoImportPromptUrls: false },
          gr: { cloudEmbeddings: true, embeddingModel: 'cloud:text-embedding-3-small' },
        });
        expect(saved?.groundedResearch?.defaultProvider).toBeUndefined();
      }
    });
  }

  test('a sign-in an earlier build saved does not run the managed default', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        get_settings: () => ({
          accountMode: 'cloud',
          defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
          agent: {},
          extensions: { runTree: true },
        }),
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Summarize this project');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect(page.getByText(/No model provider is connected yet/)).toBeVisible();
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'agent_start')).toBe(false);
  });

  test('Grounded Research on the managed default asks for a model before it records anything', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        get_settings: () => ({
          defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
          agent: {},
          extensions: { runTree: true },
        }),
        list_projects: listWebsiteProjects,
        list_sessions: listWebsiteThreads,
        agent_start: () => null,
      },
    });

    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const main = page.locator('main');
    await main.getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();
    const composer = main.getByRole('textbox', { name: /Ask anything/i });
    await composer.fill('What do my sources say about pricing?');
    await main.getByRole('button', { name: /^Send$/i }).click();

    const setup = page.getByRole('dialog', { name: 'Connect a model to use AI' });
    await expect(setup.getByText(/No model provider is connected yet/)).toBeVisible();
    await setup.getByRole('button', { name: 'Not now' }).click();
    await expect(setup).toHaveCount(0);
    await expect(composer).toHaveValue('What do my sources say about pricing?');
    const commands = (await getTauriCalls(page)).map((call) => call.cmd);
    for (const cmd of ['agent_start', 'conversation_append_user_message', 'conversation_start_run', 'gr_sync_project_documents']) {
      expect(commands, cmd).not.toContain(cmd);
    }
  });

  test('Grounded Research keeps project source controls stable', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        list_sessions: listWebsiteThreads,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await expect(aside.getByRole('button', { name: /^Add Sources$/i })).toBeVisible();
    await expect(aside.getByText('Grounded Research Sources')).toHaveCount(0);

    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();

    await expect(aside.getByText('Grounded Research Sources')).toHaveCount(0);
    await expect(aside.getByRole('button', { name: /^Add Sources$/i })).toBeVisible();
  });

  test('project expansion is independent of selection and active projects can collapse', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listExpandedSortableProjects,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    const website = aside.getByTestId('workroom-project-wp1');
    const docs = aside.getByTestId('workroom-project-wp2');
    const websiteToggle = website.locator('button[aria-expanded]').first();
    const docsToggle = docs.locator('button[aria-expanded]').first();

    await website.getByRole('button', { name: /Website folder/i }).click();
    await expect(websiteToggle).toHaveAttribute('aria-expanded', 'true');
    await expect(docsToggle).toHaveAttribute('aria-expanded', 'true');

    await websiteToggle.click();
    await expect(websiteToggle).toHaveAttribute('aria-expanded', 'false');
    await expect(docsToggle).toHaveAttribute('aria-expanded', 'true');

    await docs.getByRole('button', { name: /Docs folder/i }).click();
    await expect(websiteToggle).toHaveAttribute('aria-expanded', 'false');
    await expect(docsToggle).toHaveAttribute('aria-expanded', 'true');
  });

  test('project source folders can be removed from the sidebar', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
            additionalDirectories: ['/tmp/GlassUp'],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'workroom',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
      },
    });

    page.on('dialog', (dialog) => dialog.accept());
    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website/i }).click();
    await aside.getByRole('button', { name: /Sources\s+1/i }).click();
    await expect(aside.getByText('GlassUp', { exact: true })).toBeVisible();
    await aside.getByTitle('Remove source from this project').click();

    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'update_project')).toBeTruthy();
  });

  test('No projects empty-state copy', async ({ page }) => {
    await page.goto('/');
    await expect(page.getByText(/No projects yet\./i)).toBeVisible();
  });

  test('deleting the last Grounded Research project does not recreate it', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'gr1',
            name: 'GlassWork Research',
            workingDirectory: '/tmp/GlassWork Research',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'gr',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
      },
    });
    page.on('dialog', (dialog) => dialog.accept());

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: 'GlassWork Research' }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();

    await aside.getByTitle('Project actions').click();
    await page.getByRole('menuitem', { name: /Delete project/i }).click();

    await expect(aside.getByText(/No projects yet\./i)).toBeVisible();
    await expect(
      page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i })
    ).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'delete_project')).toBeTruthy();
    expect(calls.some((call) => call.cmd === 'create_project')).toBeFalsy();
  });

  test('deleting the selected project clears selection instead of opening another project', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listExpandedSortableProjects,
      },
    });
    page.on('dialog', (dialog) => dialog.accept());

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website folder/i }).click();
    await aside.getByTestId('workroom-project-wp1').getByTitle('Project actions').click();
    await page.getByRole('menuitem', { name: /Delete project/i }).click();

    await expect(aside.getByText('Website', { exact: true })).toHaveCount(0);
    await expect(aside.getByTestId('workroom-project-wp2')).toBeVisible();
    await expect(page.locator('main').getByRole('heading', { name: /What should we work on/i })).toBeVisible();
  });

  test('composer plus menu launches terminal in the bottom drawer', async ({ page }) => {
    await page.goto('/');
    await page.getByRole('button', { name: /Open work tools and capabilities/i }).click();
    await page.getByText('Open terminal', { exact: true }).click();

    const drawer = page.locator('main').getByText('Terminal').last();
    await expect(drawer).toBeVisible();
    await expect(page.getByTitle(/Minimize/i)).toBeVisible();
  });

  test('the terminal joins a character split across messages, acknowledges it and detaches', async ({ page }) => {
    await page.goto('/');
    await page.getByRole('button', { name: /Open work tools and capabilities/i }).click();
    await page.getByText('Open terminal', { exact: true }).click();
    const named = async (cmd: string) => (await getTauriCalls(page)).filter((call) => call.cmd === cmd);

    // StrictMode mounts twice; only one view may attach.
    await expect.poll(async () => (await named('pty_reconnect')).length).toBe(1);
    const { sessionId, viewId } = (await named('pty_reconnect'))[0].args.request as Record<string, string>;
    await page.evaluate(() => {
      const calls = (window as unknown as {
        __TAURI_MOCK_CALLS__: Array<{ cmd: string; args: { output: { onmessage: (message: ArrayBuffer) => void } } }>;
      }).__TAURI_MOCK_CALLS__;
      const { output } = calls.find((call) => call.cmd === 'pty_reconnect')!.args;
      const bytes = new TextEncoder().encode('端末');
      output.onmessage(bytes.slice(0, 4).buffer);
      output.onmessage(bytes.slice(4).buffer);
    });
    await expect.poll(async () => (await named('pty_ack')).map((call) => call.args)).toEqual([
      { sessionId, viewId, bytes: 4 },
      { sessionId, viewId, bytes: 2 },
    ]);
    await page.getByTitle(/Search scrollback/).click();
    await page.getByPlaceholder('Search scrollback').fill('端末');
    await expect(page.getByText('1 / 1', { exact: true })).toBeVisible();

    await page.getByTitle('Close terminal').click();
    await expect.poll(async () => (await named('pty_detach')).map((call) => call.args)).toEqual([
      { sessionId, viewId },
    ]);
  });

  test('composer plus menu does not expose the retired output review rail', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
      },
    });
    await page.goto('/');
    await page.locator('aside').getByRole('button', { name: 'Website' }).click();
    await page.getByRole('button', { name: /Open work tools and capabilities/i }).click();
    await expect(page.getByText('Review changes', { exact: true })).toHaveCount(0);
    await expect(page.locator('main').getByText('Output', { exact: true })).toHaveCount(0);
    await expect(
      page.locator('header').getByRole('button', { name: /^Expand output sidebar$/i })
    ).toBeVisible();
  });

  test('threads without a project surface in the Other threads section', async ({ page }) => {
    // Regression (2026-08-12): unassigned threads — scratch-composer
    // threads and orphans of deleted projects — rendered NOWHERE because
    // the sidebar only groups per-project. They must stay reachable.
    await installTauriMock(page, {
      defaults: {
        list_projects: listWebsiteProjects,
        list_sessions: () => [
          {
            id: 'orphan-thread-1',
            name: 'Mortgage cash flow analysis',
            sessionType: 'chat',
            surface: 'workroom',
            workingDirectory: '/tmp/deleted-project',
            provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
            status: 'idle',
            starred: false,
            projectId: null,
            sortOrder: 0,
            pinned: false,
            createdAt: '2026-08-01T00:00:00.000Z',
            lastActivityAt: '2026-08-02T00:00:00.000Z',
          },
          // Agent-internal sessions must NOT appear in the section.
          {
            id: 'workmate-run:artifact_spreadsheet_x',
            name: 'Active workbook model: sheet_model_x',
            sessionType: 'chat',
            surface: 'workroom',
            workingDirectory: null,
            provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
            status: 'idle',
            starred: false,
            projectId: null,
            sortOrder: 0,
            pinned: false,
            createdAt: '2026-08-01T00:00:00.000Z',
            lastActivityAt: '2026-08-01T00:00:00.000Z',
          },
        ],
      },
    });
    await page.goto('/');

    const section = page.getByTestId('sidebar-unassigned-threads');
    await expect(section).toBeVisible();
    await expect(section).toContainText('Other threads · 1');
    await section.getByRole('button', { name: /Other threads/ }).click();
    const row = section.getByTestId('sidebar-unassigned-thread');
    await expect(row).toHaveCount(1);
    await expect(row).toContainText('Mortgage cash flow analysis');
    await expect(section).not.toContainText('Active workbook model');

    // Clicking opens the thread with no project selected.
    await row.click();
    await expect(row).toHaveClass(/bg-background-hover/);
  });

  test('composing with no project provisions the visible Scratchpad project', async ({
    page,
  }) => {
    // No project selected → the send must NOT fall into the hidden
    // app-data session folder: it provisions ~/Desktop/GlassWork/Scratchpad
    // with a dated workspace and shows up in the sidebar like any project.
    await page.goto('/');
    const composer = page.getByPlaceholder('Ask anything, or describe a task to delegate...');
    await composer.fill('Quick scratch question');
    await page.getByRole('button', { name: /^Send$/i }).click();

    const aside = page.locator('aside').first();
    await expect(aside.getByRole('button', { name: /Scratchpad/ })).toBeVisible();
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some((call) => {
          const request = (
            call.args as { request?: { workingDirectory?: string | null; projectId?: string | null } }
          ).request;
          return (
            call.cmd === 'create_session' &&
            request?.projectId === 'scratchpad' &&
            (request?.workingDirectory ?? '').includes('/tmp/glasswork-scratchpad/')
          );
        })
      )
      .toBe(true);
  });

  test('Settings search jumps between sections and focuses matching provider fields', async ({ page }) => {
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    const dialog = page.getByRole('dialog', { name: 'Settings' });
    await expect(dialog.getByRole('tab')).toHaveText(['General', 'Connectors', 'Feedback', 'Models', 'Privacy', 'Storage']);
    const search = dialog.getByRole('searchbox', { name: 'Search settings' });
    await search.fill('anthropic');
    await search.press('Enter');
    await expect(dialog.getByLabel('Anthropic API key')).toBeFocused();
    const names = await dialog.locator('label').allTextContents();
    expect(names).toEqual([...names].sort((a, b) => a.localeCompare(b, 'en', { sensitivity: 'base' })));
    await search.fill('no match');
    await expect(dialog.getByText('No matching settings')).toBeVisible();
    await search.fill('compact');
    await dialog.getByRole('button', { name: 'Storage' }).click();
    await expect(dialog.getByTestId('storage-settings')).toBeVisible();
    await expect(search).toHaveValue('');
  });

  test('Settings shows database storage and compacts on demand', async ({ page }) => {
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    await page.getByRole('tab', { name: 'Storage' }).click();
    const storage = page.getByTestId('storage-settings');
    await expect(storage).toContainText('Database 278 MB · Reclaimable 154 MB');
    await storage.getByRole('button', { name: 'Compact database' }).click();
    await expect
      .poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'db_compact'))
      .toBe(true);
  });

  test('Settings offers to keep working with the window closed only where it can', async ({
    page,
  }) => {
    await page.goto('/');
    const openSettings = () =>
      page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    await openSettings();
    await expect(page.getByRole('button', { name: 'Third-party licenses' })).toBeVisible();
    await expect(page.getByTestId('window-settings')).toHaveCount(0);
    await page.getByRole('button', { name: 'Close settings' }).click();

    await mockTauriCommand(page, 'keep_working_supported', () => true);
    await openSettings();
    const toggle = page.getByRole('switch', { name: 'Keep working when I close the window' });
    await expect(toggle).toBeChecked();
    await toggle.click();
    await expect(toggle).not.toBeChecked();
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some(
          (call) =>
            call.cmd === 'update_settings' &&
            (call.args as { settings?: { keepWorkingWhenClosed?: boolean } }).settings
              ?.keepWorkingWhenClosed === false
        )
      )
      .toBe(true);
  });

  test('Settings opens the bundled third-party license list', async ({ page }) => {
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    await page.getByRole('button', { name: 'Third-party licenses' }).click();
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some((call) => call.cmd === 'open_third_party_licenses')
      )
      .toBe(true);
  });

  test('repeated send while Scratchpad provisioning is pending starts one session', async ({ page }) => {
    await page.goto('/');
    await mockTauriCommand(page, 'ensure_scratchpad_project', () => new Promise((resolve) => {
      (window as unknown as { finishScratchpad: () => void }).finishScratchpad = () => resolve({
        project: {
          id: 'scratchpad', name: 'Scratchpad', workingDirectory: '/tmp/glasswork-scratchpad',
          additionalDirectories: [], pinned: false, sortOrder: 99, collapsed: false,
          permissionLevel: 'standard', projectType: 'workroom',
          createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
        },
        workspaceDirectory: '/tmp/glasswork-scratchpad/2026-10-02',
      });
    }));
    const composer = page.getByPlaceholder('Ask anything, or describe a task to delegate...');
    await composer.fill('One request while the workspace is being prepared');
    await composer.press('Enter');
    await expect(composer).toBeDisabled();
    await expect(page.getByRole('button', { name: /^Send$/i })).toBeDisabled();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Enter');
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'ensure_scratchpad_project').length).toBe(1);
    await page.evaluate(() => (window as unknown as { finishScratchpad: () => void }).finishScratchpad());
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'agent_start').length).toBe(1);
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'create_session')).toHaveLength(1);
  });

  test('submission stays locked across Scratchpad project and session adoption', async ({ page }) => {
    await installTauriMock(page, { defaults: { list_projects: listWebsiteProjects } });
    await page.goto('/');
    await page.evaluate(() => {
      const state = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
        finishSession: () => void;
        finishMessage: () => void;
      };
      const invoke = state.__TAURI_INTERNALS__.invoke;
      state.__TAURI_INTERNALS__.invoke = async (command, args) => {
        const result = await invoke(command, args);
        if (command === 'create_session') {
          await new Promise<void>((resolve) => { state.finishSession = resolve; });
        } else if (command === 'conversation_append_user_message') {
          await new Promise<void>((resolve) => { state.finishMessage = resolve; });
        }
        return result;
      };
    });
    const composer = page.getByPlaceholder('Ask anything, or describe a task to delegate...');
    await composer.fill('Keep one startup through project and session adoption');
    await composer.press('Enter');
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'create_session').length).toBe(1);
    // Scratchpad is now selected, but its session has not returned yet.
    await expect(composer).toBeDisabled();
    await page.keyboard.press('Enter');
    // A pending startup must not lock a different project's composer.
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /^Website folder/i }).click();
    await expect(composer).toBeEnabled();
    await aside.getByRole('button', { name: /^Scratchpad folder/i }).click();
    await expect(composer).toBeDisabled();
    await page.evaluate(() => (window as unknown as { finishSession: () => void }).finishSession());
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'conversation_append_user_message').length).toBe(1);
    // The new session is selected, but its first message is still saving.
    await expect(composer).toBeDisabled();
    await page.keyboard.press('Enter');
    await page.evaluate(() => (window as unknown as { finishMessage: () => void }).finishMessage());
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'agent_start').length).toBe(1);
    await expect(composer).toBeEnabled();
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'create_session')).toHaveLength(1);
  });
});
