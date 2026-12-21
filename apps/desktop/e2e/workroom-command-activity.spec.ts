import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

for (const mode of ['Work', 'Code']) {
  test(`${mode}: commands disclose directly and retain failure evidence`, async ({ page }, testInfo) => {
    await page.clock.install({ time: new Date('2026-01-01T12:00:00Z') });
    await bypassOnboarding(page);
    await installTauriMock(page, { defaults: {
      agent_start: () => null,
    } });
    await page.goto('/');
    const main = page.locator('main');
    if (mode === 'Code') {
      await main.getByRole('button', { name: /Agent mode:/i }).click();
      await page.getByRole('menuitem', { name: /Code mode/i }).click();
    }
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Measure tool context');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect.poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'agent_start')).toBe(true);
    const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')!;
    expect(start.args.config.maxIterations).toBe(0);
    const sessionId = start.args.sessionId;
    await page.clock.pauseAt(new Date('2026-01-01T12:01:00Z'));
    await page.evaluate((sessionId) => {
      const emit = (window as any).__TAURI_MOCK_EMIT__;
      emit('agent:turn_start', { sessionId, iteration: 1 });
      emit('agent:tool_execution_start', { sessionId, toolName: 'shell',
        toolInput: JSON.stringify({ command: 'cargo test --lib context_measurement', cwd: '/tmp/fixture' }) });
    }, sessionId);
    const running = main.getByRole('button', { name: 'Details for Running cargo test --lib context_measurement' });
    await expect(running).toBeVisible();
    await page.clock.fastForward(16_000);
    await expect(main.getByTestId('run-command-elapsed')).toContainText('16s elapsed');
    await expect(main.getByTestId('run-command-elapsed')).toContainText('Output appears when the command finishes');
    await page.clock.resume();
    await page.screenshot({ path: testInfo.outputPath('command-running.png') });
    await running.click();
    await expect(main.getByTestId('run-technical-evidence')).toContainText('$ cargo test --lib context_measurement');
    await expect(main.getByTestId('run-technical-evidence')).toContainText('Running');
    await expect(main.getByTestId('run-technical-toggle')).toHaveCount(0);
    await page.evaluate((sessionId) => {
      (window as any).__TAURI_MOCK_EMIT__('agent:tool_execution_end', {
        sessionId, toolName: 'shell', isError: true, durationMs: 1200,
        result: 'error: Command exited with code 101.\nerror[E0061]: this function takes 2 arguments but 1 argument was supplied',
      });
    }, sessionId);
    const failed = main.getByRole('button', { name: 'Details for Command failed: cargo test --lib context_measurement' });
    await expect(failed).toBeVisible();
    await expect(main.getByTestId('run-command-elapsed')).toHaveCount(0);
    if (await failed.getAttribute('aria-expanded') !== 'true') await failed.click();
    const evidence = main.getByTestId('run-technical-evidence');
    await expect(evidence).toHaveCount(1);
    await expect(evidence).toContainText('101');
    await expect(evidence).toContainText('error[E0061]');
    await expect(evidence).not.toContainText('Completed');
    await expect(main.getByText('Ran a project command', { exact: true })).toHaveCount(0);
    await expect(main.getByText('Review the command output, fix the reported issue, then rerun the check.')).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath('command-disclosure.png') });
  });
}
