import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

test.describe('Workroom sidebar collapse', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('source outputs stay out of deliverables while authored Markdown appears', async ({ page }) => {
    await installTauriMock(page, { defaults: {
      agent_start: () => null,
      list_projects: () => [{ id: 'code-output', name: 'Code output trial', workingDirectory: '/tmp/code-output', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    } });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Code output trial/i }).click();
    const header = page.locator('header');
    await header.getByRole('button', { name: /^Expand output sidebar$/ }).click();
    const composer = page.getByPlaceholder('Ask anything, or describe a task to delegate...');
    await composer.fill('Fix import fidelity');
    await composer.press('Control+Enter');
    await expect.poll(async () => (await getTauriCalls(page)).filter((c) => c.cmd === 'agent_start').length).toBe(1);
    const call = (await getTauriCalls(page)).find((c) => c.cmd === 'agent_start')!;
    const sessionId = call.args.sessionId as string;
    await expect.poll(async () => (await getTauriCalls(page)).filter((c) => c.cmd === 'conversation_list_outputs').length).toBeGreaterThan(0);

    for (const output of [
      { name: 'pdf_tools.rs', body: 'fn main() {}' },
      { name: 'release-notes.md', body: '# Release notes' },
    ]) {
      const before = (await getTauriCalls(page)).filter((c) => c.cmd === 'conversation_list_outputs').length;
      await page.evaluate(({ sessionId, output }) => {
        const runtime = window as unknown as {
          __TAURI_MOCK_CONVERSATION_STATE__: () => { outputs: Record<string, unknown> };
          __TAURI_MOCK_EMIT__: (event: string, payload: unknown) => void;
        };
        const path = `/tmp/code-output/${output.name}`;
        const now = new Date().toISOString();
        runtime.__TAURI_MOCK_CONVERSATION_STATE__().outputs[output.name] = {
          id: output.name, threadId: sessionId, runId: null, kind: 'document', title: output.name, path,
          status: 'ready', content: { body: output.body, metadata: { path, source: 'run_files' } },
          createdAt: now, updatedAt: now,
        };
        runtime.__TAURI_MOCK_EMIT__('conversation:ledger_event_appended', { threadId: sessionId, eventType: 'output.created' });
      }, { sessionId, output });
      await expect.poll(async () => (await getTauriCalls(page)).filter((c) => c.cmd === 'conversation_list_outputs').length).toBeGreaterThan(before);
    }

    const sidebar = page.getByTestId('output-sidebar');
    await expect(sidebar.getByRole('button', { name: 'release-notes.md Close' })).toBeVisible();
    await expect(sidebar.getByText('pdf_tools.rs')).toHaveCount(0);
    await expect(sidebar.getByText('RS file')).toHaveCount(0);
  });

  test('collapse button hides the sources pane and expand restores it', async ({ page }) => {
    await page.goto('/');
    const header = page.locator('header');
    const collapseBtn = header.getByRole('button', { name: /collapse sources sidebar/i });
    const workroomBtn = header.getByRole('button', { name: /^Workroom$/ });
    const workbenchBtn = header.getByRole('button', { name: /^Workbench$/ });
    const chatBtn = header.getByTestId('general-chat-launcher');
    const sourcesSidebar = page.getByTestId('sources-sidebar');
    await expect(collapseBtn).toBeVisible();
    await expect(sourcesSidebar).toBeVisible();
    const before = await collapseBtn.boundingBox();
    const sourcesBox = await sourcesSidebar.boundingBox();
    const workroomBefore = await workroomBtn.boundingBox();
    const workbenchBefore = await workbenchBtn.boundingBox();
    const chatBefore = await chatBtn.boundingBox();
    if (!before || !sourcesBox || !workroomBefore || !workbenchBefore || !chatBefore) {
      throw new Error('Title bar anchors were not measurable');
    }
    // Locked layout: the toggle is hard-left (inside the sidebar's span, not
    // pinned to its edge), the cluster reads toggle → Workroom → Workbench,
    // and Chat sits far right of the drag band.
    const sourcesRight = sourcesBox.x + sourcesBox.width;
    expect(before.x + before.width).toBeLessThanOrEqual(sourcesRight);
    expect(workroomBefore.x).toBeGreaterThan(before.x + before.width);
    expect(workbenchBefore.x).toBeGreaterThan(workroomBefore.x + workroomBefore.width);
    expect(chatBefore.x).toBeGreaterThan(workbenchBefore.x + workbenchBefore.width + 100);

    await collapseBtn.click();

    const expandBtn = header.getByRole('button', { name: /expand sources sidebar/i });
    await expect(expandBtn).toBeVisible();
    await expect(page.getByTestId('sources-sidebar')).toHaveCount(0);
    await expect(page.getByPlaceholder(/Search projects/i)).not.toBeVisible();
    const after = await expandBtn.boundingBox();
    const workroomAfter = await workroomBtn.boundingBox();
    const workbenchAfter = await workbenchBtn.boundingBox();
    const chatAfter = await chatBtn.boundingBox();
    if (!after || !workroomAfter || !workbenchAfter || !chatAfter) {
      throw new Error('Collapsed title bar anchors were not measurable');
    }
    for (const [initial, collapsed] of [
      [before, after],
      [workroomBefore, workroomAfter],
      [workbenchBefore, workbenchAfter],
      [chatBefore, chatAfter],
    ]) {
      expect(Math.abs(collapsed.x - initial.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(collapsed.y - initial.y)).toBeLessThanOrEqual(1);
    }

    await expandBtn.click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await expect(page.getByPlaceholder(/Search projects/i)).toHaveCount(0);
  });

  test('output toggle remains fixed beside Settings', async ({ page }) => {
    await page.goto('/');
    const header = page.locator('header');
    const settings = header.getByRole('button', { name: /^Settings$/ });
    const expand = header.getByRole('button', { name: /expand output sidebar/i });
    await expect(expand).toBeVisible();
    const settingsBox = await settings.boundingBox();
    const before = await expand.boundingBox();
    expect(before?.x).toBeGreaterThan(settingsBox?.x ?? 0);

    await expand.click();
    const collapse = header.getByRole('button', { name: /collapse output sidebar/i });
    await expect(page.getByTestId('output-sidebar')).toBeVisible();
    const after = await collapse.boundingBox();
    if (!before || !after) throw new Error('Output title bar control was not measurable');
    expect(Math.abs(after.x - before.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(after.y - before.y)).toBeLessThanOrEqual(1);
    const outputSidebar = page.getByTestId('output-sidebar');
    await expect(outputSidebar.getByRole('button', {
      name: /collapse output sidebar/i,
    })).toHaveCount(0);
    const fullscreen = outputSidebar.getByRole('button', {
      name: /enter full screen output sidebar/i,
    });
    const fullscreenBox = await fullscreen.boundingBox();
    if (!fullscreenBox) throw new Error('Output full-screen control was not measurable');
    expect(Math.abs(fullscreenBox.x - after.x)).toBeLessThanOrEqual(1);
  });
});
