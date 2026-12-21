import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

async function openPlanMode(page: Page) {
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Importer/i }).click();
  const main = page.locator('main');
  await main.getByRole('button', { name: /^Agent mode:/i }).click();
  await page.getByRole('menuitem', { name: /Plan mode/i }).click();
  return main;
}

async function send(page: Page, prompt: string) {
  const main = page.locator('main');
  await main.getByRole('textbox', { name: /Ask anything/i }).fill(prompt);
  await main.getByRole('button', { name: /^Send$/i }).click();
}

test.beforeEach(async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [{ id: 'wp1', name: 'Importer', workingDirectory: '/tmp/importer',
        additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false,
        permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z',
        lastActivityAt: '2026-01-01T00:00:00Z' }],
      agent_start: ({ task, sessionId }) => {
        const prompt = String(task ?? '');
        const content = prompt.includes('Execute the approved plan below')
          ? 'Implementation started.'
          : prompt.includes('Ask me a question')
            ? 'Should GlassMate support global or project memory?'
            : prompt.includes('Reduce the scope')
              ? '<proposed_plan>\n# GlassMate MVP\n\n1. Add explicit memory\n2. Verify isolation\n</proposed_plan>'
              : '<proposed_plan>\n# GlassMate plan\n\n1. Build memory\n   - Add **storage**\n   - Keep `scope` explicit\n2. Add handoff\n\n## Verification\nTest task isolation.\n</proposed_plan>';
        setTimeout(() => (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content }), 10);
        return null;
      },
    },
  });
});

test('keeps drafts and revisions in the conversation with only the latest Implement action', async ({ page }) => {
  const main = await openPlanMode(page);
  await send(page, 'Plan GlassMate');
  await expect(main.getByTestId('conversation-plan')).toHaveCount(1);
  await expect(main.getByTestId('conversation-user-turn').getByText('Plan GlassMate', { exact: true })).toBeVisible();
  await expect(main.locator('[data-testid="conversation-plan"] ol > li > div > ul')).toHaveCount(1);
  await expect(main.getByRole('button', { name: 'Edit plan', exact: true })).toBeVisible();
  await expect(main.getByRole('button', { name: 'Request changes' })).toHaveCount(0);
  await expect(main.getByRole('button', { name: /^Close GlassMate/ })).toHaveCount(0);
  await send(page, 'Reduce the scope to memory only');
  await expect(main.getByTestId('conversation-plan')).toHaveCount(2);
  await expect(main.getByText('Reduce the scope to memory only', { exact: true })).toBeVisible();
  await expect(main.getByRole('button', { name: 'Implement', exact: true })).toHaveCount(1);
  await expect(main.getByRole('button', { name: 'Edit plan', exact: true })).toHaveCount(1);
  await expect(main.getByRole('button', { name: 'Agent mode: Plan mode' })).toBeVisible();
  await page.screenshot({ path: 'test-results/plan-conversation.png' });
});

test('Edit plan loads the request and regenerates only after sending the edit', async ({ page }) => {
  const main = await openPlanMode(page);
  await send(page, 'Plan GlassMate');
  const edit = main.getByRole('button', { name: 'Edit plan', exact: true });
  await expect(edit).toBeVisible();
  await edit.click();
  const composer = main.getByRole('textbox', { name: /Ask anything/i });
  await expect(composer).toHaveValue('Plan GlassMate');
  await expect(main.getByRole('button', { name: 'Implement', exact: true })).toHaveCount(0);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start')).toHaveLength(1);
  await main.getByRole('button', { name: 'Cancel editing', exact: true }).click();
  await expect(composer).toHaveValue('');
  await expect(main.getByTestId('conversation-plan')).toHaveCount(1);
  await edit.click();
  await expect(composer).toHaveValue('Plan GlassMate');
  await composer.fill('Reduce the scope to memory only');
  await main.getByRole('button', { name: /Send|Save.*send/i }).last().click();
  await expect(main.getByTestId('conversation-plan')).toContainText('GlassMate MVP');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start')).toHaveLength(2);
  const messages = (await getTauriCalls(page)).filter((call) => call.cmd === 'conversation_append_user_message');
  expect(messages.at(-1)?.args.request.editOfMessageId).toBeTruthy();
  await expect(main.getByRole('button', { name: 'Edit plan', exact: true })).toHaveCount(1);
});

test('does not turn a clarification into a plan', async ({ page }) => {
  const main = await openPlanMode(page);
  await send(page, 'Ask me a question before drafting');
  await expect(main.getByText('Should GlassMate support global or project memory?', { exact: true })).toBeVisible();
  await expect(main.getByTestId('conversation-plan')).toHaveCount(0);
  await expect(main.getByRole('button', { name: 'Implement', exact: true })).toHaveCount(0);
});

test('does not show another task’s plans in a new task', async ({ page }) => {
  const main = await openPlanMode(page);
  await send(page, 'Plan GlassMate');
  await expect(main.getByTestId('conversation-plan')).toHaveCount(1);
  await page.locator('aside').first().getByTitle('New thread').click();
  await expect(main.getByTestId('conversation-plan')).toHaveCount(0);
  await expect(main.getByRole('button', { name: 'Implement', exact: true })).toHaveCount(0);
});

test('hides execution permissions in Plan mode', async ({ page }) => {
  const main = await openPlanMode(page);
  await main.getByRole('button', { name: 'Open work tools and capabilities' }).click();
  await expect(page.getByText('Plan mode is read-only.', { exact: false })).toBeVisible();
  await expect(page.getByRole('switch', { name: 'Auto-apply changes' })).toHaveCount(0);
  await expect(page.getByRole('switch', { name: 'Run on a copy' })).toHaveCount(0);
});

test('implements only the latest plan in its original task', async ({ page }) => {
  const main = await openPlanMode(page);
  await send(page, 'Plan GlassMate');
  await expect(main.getByTestId('conversation-plan')).toHaveCount(1);
  await send(page, 'Reduce the scope to memory only');
  await expect(main.getByTestId('conversation-plan')).toHaveCount(2);
  await main.getByRole('button', { name: 'Implement', exact: true }).click();
  await expect(main.getByText('Implementation started.', { exact: true })).toBeVisible();
  const calls = (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start');
  expect(calls).toHaveLength(3);
  expect(calls[2].args.sessionId).toBe(calls[1].args.sessionId);
  expect(calls[2].args.task).toBe('Execute the approved plan below. Follow it step by step, then tell me what you changed and how you verified each part.\n\nApproved plan:\n# GlassMate MVP\n\n1. Add explicit memory\n2. Verify isolation');
  await expect(main.getByTestId('conversation-user-turn').getByText('Implement approved plan', { exact: true })).toBeVisible();
  await expect(main.getByTestId('conversation-user-turn').getByText('Execute the approved plan below')).toHaveCount(0);
  const sent = (await getTauriCalls(page)).filter((call) => call.cmd === 'conversation_append_user_message').at(-1);
  expect(sent?.args.request.content).toBe(calls[2].args.task);
  expect(sent?.args.request.displayLabel).toBe('Implement approved plan');
  expect(String(calls[2].args.task)).not.toContain('# GlassMate plan');
  await page.locator('aside').first().getByTitle('New thread').click();
  await expect(main.getByText('Implement approved plan', { exact: true })).toHaveCount(0);
  await send(page, 'A separate task');
  await expect(main.getByTestId('conversation-user-turn').getByText('A separate task', { exact: true })).toBeVisible();
  const ordinary = (await getTauriCalls(page)).filter((call) => call.cmd === 'conversation_append_user_message').at(-1);
  expect(ordinary?.args.request.displayLabel).toBeUndefined();
  await page.locator(`[data-sidebar-thread-id="${calls[1].args.sessionId}"]`).click();
  await expect(main.getByTestId('conversation-user-turn').getByText('Implement approved plan', { exact: true })).toBeVisible();
  await expect(main.getByTestId('conversation-user-turn').getByText('Execute the approved plan below')).toHaveCount(0);
});


test('returns a plan drafted from Code to Code when implemented', async ({ page }) => {
  const main = await openPlanMode(page);
  await main.getByRole('button', { name: /^Agent mode:/ }).click();
  await page.getByRole('menuitem', { name: /Code mode/i }).click();
  await main.getByRole('button', { name: /^Agent mode:/ }).click();
  await page.getByRole('menuitem', { name: /Plan mode/i }).click();
  await send(page, 'Plan GlassMate');
  await main.getByRole('button', { name: 'Implement', exact: true }).click();
  await expect(main.getByRole('button', { name: 'Agent mode: Code mode' })).toBeVisible();
  await expect(main.getByText('Implementation started.', { exact: true })).toBeVisible();
});
