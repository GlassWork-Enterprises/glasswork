import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

test('retains an interrupted workbook export receipt after clearing cached tabs and reopening', async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [{ id: 'recovery', name: 'Recovery project', workingDirectory: '/tmp/recovery',
        additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard',
        projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
      list_sessions: () => [{ id: 'stopped-thread', name: 'Stopped workbook', sessionType: 'chat', surface: 'workroom',
        workingDirectory: '/tmp/recovery', provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
        status: 'idle', starred: false, projectId: 'recovery', sortOrder: 0, pinned: false,
        createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
      conversation_list_outputs: ({ request }) => {
        const saved = localStorage.getItem('recovery-fixture-output');
        return [saved ? JSON.parse(saved) : { id: 'owned-workbook', threadId: request.threadId, kind: 'workbook',
          title: 'Retained Budget', status: 'unexported', path: '/tmp/recovery/budget.xlsx',
          content: { modelId: 'retained-model', boundPath: '/tmp/recovery/budget.xlsx', appliedBatches: 1, source: 'run_salvage' },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z' }];
      },
      conversation_export_workbook: ({ request }) => {
        const prior = JSON.parse(localStorage.getItem('recovery-fixture-output') ?? '{}');
        const output = { ...prior, id: request.outputId, threadId: request.threadId, kind: 'workbook',
          title: 'Retained Budget', status: 'ready', path: '/tmp/recovery/budget_v02.xlsx',
          content: { modelId: 'retained-model', boundPath: '/tmp/recovery/budget.xlsx', appliedBatches: 1,
            source: 'manual_workbook_recovery', exportedPath: '/tmp/recovery/budget_v02.xlsx' },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: new Date().toISOString() };
        localStorage.setItem('recovery-fixture-output', JSON.stringify(output));
        return { path: output.path, output, warning: null };
      },
    },
  });
  const open = async () => {
    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Recovery project/ }).click();
    await aside.getByRole('button', { name: /Stopped workbook/ }).click();
    await page.getByRole('button', { name: 'Expand output sidebar', exact: true }).click();
  };
  await open();
  await page.getByRole('button', { name: 'Export workbook', exact: true }).click();
  await expect(page.getByText('Exported to /tmp/recovery/budget_v02.xlsx', { exact: true })).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls).toContainEqual(expect.objectContaining({ cmd: 'conversation_export_workbook',
    args: { request: { threadId: 'stopped-thread', outputId: 'owned-workbook' } } }));
  await page.evaluate(() => localStorage.removeItem('glasswork:output-tabs:v1'));
  await open();
  await expect(page.getByText('Exported to /tmp/recovery/budget_v02.xlsx', { exact: true })).toBeVisible();
  await expect(page.getByText('The workbook was exported; the stopped task remains incomplete.', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Export another copy', exact: true })).toBeVisible();
});

test('a failed workbook save shows the concrete error and never an export receipt', async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [{ id: 'recovery', name: 'Recovery project', workingDirectory: '/tmp/recovery',
        additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard',
        projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
      list_sessions: () => [{ id: 'stopped-thread', name: 'Stopped workbook', sessionType: 'chat', surface: 'workroom',
        workingDirectory: '/tmp/recovery', provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
        status: 'idle', starred: false, projectId: 'recovery', sortOrder: 0, pinned: false,
        createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
      conversation_list_outputs: ({ request }) => [{ id: 'owned-workbook', threadId: request.threadId, kind: 'workbook',
        title: 'Retained Budget', status: 'unexported', path: '/tmp/recovery/budget.xlsx',
        content: { modelId: 'retained-model', boundPath: '/tmp/recovery/budget.xlsx', appliedBatches: 1, source: 'run_salvage' },
        createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z' }],
      conversation_export_workbook: () => {
        throw new Error('Could not write /tmp/recovery/budget_v02.xlsx: Permission denied (os error 13)');
      },
    },
  });
  await page.goto('/');
  const aside = page.locator('aside').first();
  await aside.getByRole('button', { name: /Recovery project/ }).click();
  await aside.getByRole('button', { name: /Stopped workbook/ }).click();
  await page.getByRole('button', { name: 'Expand output sidebar', exact: true }).click();
  await page.getByRole('button', { name: 'Export workbook', exact: true }).click();
  // The failure names the path and the cause; the receipt, not a claim, is
  // what would say "Exported", and there is none.
  await expect(page.getByText('Could not write /tmp/recovery/budget_v02.xlsx: Permission denied (os error 13)')).toBeVisible();
  await expect(page.getByText(/^Exported to /)).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Export workbook', exact: true })).toBeVisible();
});
