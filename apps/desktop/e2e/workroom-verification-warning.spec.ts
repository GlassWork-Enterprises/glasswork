import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

const REASON = '6 citation reference(s) could not be verified against their claims and were removed.';
const ANSWER = 'Saved the model. Revenue was $33,242 million for the nine months ended September 30, 2026.';

/** A keyless scripted run: the mock host records a grounding warning in the
 *  run ledger, finishes the run as complete, then announces the answer. */
async function scriptWarnedRun(page: Page) {
  await page.evaluate(({ answer, reason }) => {
    const host = window as any;
    host.__TAURI_MOCK_OVERRIDE__('agent_start', ({ sessionId, config }: any) => {
      const runId = config.conversationRunId;
      setTimeout(async () => {
        const invoke = host.__TAURI_INTERNALS__.invoke;
        await invoke('conversation_append_run_event', { request: {
          runId, eventType: 'model_request', summary: 'Started model turn 1', status: 'running', detail: { iteration: 1 },
        } });
        await invoke('conversation_append_run_event', { request: {
          runId, eventType: 'grounding_warning', summary: 'Answer failed grounding checks',
          status: 'warning', detail: { reasons: [reason] },
        } });
        const finished = await invoke('conversation_finalize_run', {
          request: { runId, status: 'complete', message: { content: answer } },
        });
        host.__TAURI_MOCK_EMIT__('agent:done', { sessionId, content: answer, assistantMessageId: finished.message.id });
      }, 20);
      return null;
    });
  }, { answer: ANSWER, reason: REASON });
}

const traceMock = { defaults: {
  // Fail trace reads while `__FAIL_TRACE_LOADS__` is set, else serve the ledger.
  conversation_load_run_trace: ({ request }: any) => {
    const host = window as any;
    if (host.__FAIL_TRACE_LOADS__) {
      host.__FAILED_TRACE_LOADS__ = Number(host.__FAILED_TRACE_LOADS__ ?? 0) + 1;
      throw new Error('database is locked');
    }
    const state = host.__TAURI_MOCK_CONVERSATION_STATE__();
    return [...(state.events[request?.runId] ?? [])].sort((left: any, right: any) => left.sequence - right.sequence);
  },
} };

async function sendTask(page: Page) {
  const main = page.locator('main');
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Build the model');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect.poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'agent_start')).toBe(true);
  await expect(main.getByText(ANSWER)).toBeVisible();
}

/** Leave the conversation and open it again from the sidebar. */
async function reopenConversation(page: Page) {
  const main = page.locator('main');
  await main.getByRole('button', { name: 'New thread', exact: true }).click();
  await expect(main.getByText(ANSWER)).toHaveCount(0);
  await main.getByRole('button', { name: /^Build the model/ }).first().click();
  await expect(main.getByText(ANSWER)).toBeVisible();
}

test('"Answer needs verification" and its reason survive collapsing activity and reopening the conversation', async ({ page }, testInfo) => {
  await bypassOnboarding(page);
  await installTauriMock(page, traceMock);
  await page.goto('/');
  await scriptWarnedRun(page);
  await sendTask(page);
  const main = page.locator('main');
  const warning = main.getByTestId('run-verification-warning');
  const activity = main.getByRole('button', { name: /Worked for/ });

  // The run finished; that is not a verified answer. The warning shows with
  // activity collapsed and the run is not marked green.
  await expect(activity).toHaveAttribute('aria-expanded', 'false');
  await expect(warning).toContainText('Answer needs verification');
  await expect(warning).toContainText(REASON);
  await expect(activity.locator('svg.text-status-green')).toHaveCount(0);
  await expect(activity.locator('svg.text-status-yellow')).toHaveCount(1);

  await activity.click();
  await expect(activity).toHaveAttribute('aria-expanded', 'true');
  await expect(warning).toContainText(REASON);
  await activity.click();
  await expect(activity).toHaveAttribute('aria-expanded', 'false');
  await expect(warning).toContainText(REASON);

  await reopenConversation(page);
  await expect(warning).toContainText('Answer needs verification');
  await expect(warning).toContainText(REASON);
  await page.screenshot({ path: testInfo.outputPath('warning-after-reopen.png') });
});

test('a failed trace load is retried on reopen instead of hiding the warning behind a completed run', async ({ page }, testInfo) => {
  await bypassOnboarding(page);
  await installTauriMock(page, traceMock);
  await page.goto('/');
  await scriptWarnedRun(page);
  await page.evaluate(() => { (window as any).__FAIL_TRACE_LOADS__ = true; });
  await sendTask(page);
  const main = page.locator('main');
  const activity = main.getByRole('button', { name: /Worked for|Completed run|GPT-4o Mini/ }).first();

  // Every trace read failed: the run finished, its verification status is
  // unknown, and it must not look like a clean completion.
  await expect.poll(() => page.evaluate(() => (window as any).__FAILED_TRACE_LOADS__ ?? 0)).toBeGreaterThan(0);
  await expect(main.getByTestId('run-trace-unavailable')).toContainText('verification status is unknown');
  await expect(main.getByTestId('run-verification-warning')).toHaveCount(0);
  await expect(activity.locator('svg.text-status-green')).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath('trace-unavailable.png') });

  // The read recovers. Reopening retries it; the empty fallback was not kept.
  await page.evaluate(() => { (window as any).__FAIL_TRACE_LOADS__ = false; });
  await reopenConversation(page);
  const warning = main.getByTestId('run-verification-warning');
  await expect(warning).toContainText('Answer needs verification');
  await expect(warning).toContainText(REASON);
  await expect(main.getByTestId('run-trace-unavailable')).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath('warning-after-retry.png') });
});
