import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

// A program the Code agent left running, as the thread shows it: one line,
// Open on the user's click only, Stop, and "stopped" with the reason.

const preview = {
  id: 'ab12',
  label: 'Preview',
  running: true,
  reason: null as string | null,
  address: 'http://localhost:5173/' as string | null,
  leftOver: false,
};

/** What the backend would now list for the thread, and the event that says so. */
async function setPrograms(page: Page, threadId: string, programs: Array<typeof preview>) {
  await page.evaluate(
    ({ threadId, programs }) => {
      const host = window as any;
      const list = programs.map((program) => ({ ...program, threadId }));
      host.__TAURI_MOCK_OVERRIDE__('programs_list', (args: { threadId: string }) =>
        args.threadId === threadId ? list : []
      );
      host.__TAURI_MOCK_EMIT__('programs:changed', { threadId });
    },
    { threadId, programs }
  );
}

async function startCodeRun(page: Page, finish = true): Promise<string> {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      agent_start: () => null,
      program_output: () => 'VITE ready in 312 ms\n  Local:   http://localhost:5173/\n',
      program_stop: () => null,
      program_dismiss: () => null,
    },
  });
  await page.goto('/');
  const main = page.locator('main');
  await main.getByRole('button', { name: /Agent mode:/i }).click();
  await page.getByRole('menuitem', { name: /Code mode/i }).click();
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Show me the site');
  await main.getByRole('button', { name: /^Send$/i }).click();
  const started = async () =>
    (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')?.args;
  await expect.poll(started).toBeTruthy();
  const { sessionId } = (await started()) as { sessionId: string };
  if (!finish) return sessionId;
  await page.evaluate((sessionId) => {
    (window as any).__TAURI_MOCK_EMIT__('agent:done', {
      sessionId,
      content: 'The site is running. Open it to have a look.',
    });
  }, sessionId);
  return sessionId;
}

const opened = async (page: Page) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === 'plugin:shell|open');

test('a running preview opens and stops from its line', async ({ page }, testInfo) => {
  const thread = await startCodeRun(page);
  await setPrograms(page, thread, [preview]);
  const line = page.getByTestId('running-programs');
  await expect(line.getByRole('status')).toHaveText('Preview is running');
  await expect(line.locator('pre')).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath('running-program.png') });
  expect(await opened(page)).toHaveLength(0);

  await line.getByRole('button', { name: 'Open Preview' }).click();
  await expect.poll(async () => (await opened(page)).length).toBe(1);
  expect((await opened(page))[0].args).toMatchObject({ path: 'http://localhost:5173/' });

  await line.getByRole('button', { name: 'Show details for Preview' }).click();
  await expect(line.getByLabel('Output of Preview')).toContainText('VITE ready in 312 ms');
  await line.getByRole('button', { name: 'Hide details for Preview' }).click();

  await line.getByRole('button', { name: 'Stop Preview' }).click();
  await expect
    .poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'program_stop'))
    .toMatchObject([{ args: { request: { threadId: thread, id: 'ab12' } } }]);
  await setPrograms(page, thread, [{ ...preview, running: false, reason: 'You stopped it.' }]);
  await expect(line.getByRole('status')).toHaveText('Preview stopped: You stopped it.');
  await expect(line.getByRole('button', { name: /^(Open|Stop) Preview$/ })).toHaveCount(0);
});

test('a program that ends on its own says why, and one without a local address has no Open', async ({
  page,
}) => {
  const thread = await startCodeRun(page);
  await setPrograms(page, thread, [{ ...preview, address: null }]);
  const line = page.getByTestId('running-programs');
  await expect(line.getByRole('button', { name: 'Stop Preview' })).toBeVisible();
  await expect(line.getByRole('button', { name: 'Open Preview' })).toHaveCount(0);

  const reason = 'It ended with an error (exit code 1).';
  await setPrograms(page, thread, [{ ...preview, running: false, reason }]);
  await expect(line.getByRole('status')).toHaveText(`Preview stopped: ${reason}`);
});

test('starting one asks, and the card says it keeps running', async ({ page }, testInfo) => {
  const thread = await startCodeRun(page, false);
  await page.evaluate((sessionId) => {
    (window as any).__TAURI_MOCK_EMIT__('agent:approval_needed', {
      sessionId,
      requestId: 'r1',
      toolName: 'shell',
      toolInput: JSON.stringify({ action: 'start', command: 'pnpm dev', label: 'Preview' }),
      reason: 'Every shell command asks first.',
    });
  }, thread);
  await expect(page.getByText('This keeps running until you stop it.')).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath('start-approval.png') });
});
