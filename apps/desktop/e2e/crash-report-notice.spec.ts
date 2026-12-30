import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

/**
 * Crash reports stay on the computer; the user attaches one to a GitHub
 * issue. The unit tests beside `src/lib/crashReports.ts` cover the wording
 * and the dedupe rules. This drives the mounted chain: App asks
 * `crash_report_list` once the main layout is up, shows the notice, and its
 * buttons reach the bug-report form and the report's file; Settings > Feedback >
 * Crash reports reads, reveals and deletes one; main.tsx's listeners write a
 * report for an uncaught error.
 */

const REPORT = '20261016T101500.000Z-panic.txt';

/** A folder holding one panic report that explains the last session's end.
 *  Stateful, so a delete is visible to the next list. */
async function installCrashedLastSession(page: Page): Promise<void> {
  await installTauriMock(page, {
    defaults: {
      crash_report_list: () => {
        const state = window as unknown as {
          __CRASH_REPORTS__?: Array<{ name: string; kind: string; modifiedAtMs: number; bytes: number }>;
        };
        state.__CRASH_REPORTS__ ??= [
          { name: '20261016T101500.000Z-panic.txt', kind: 'panic', modifiedAtMs: 1760609700000, bytes: 4200 },
        ];
        const reports = state.__CRASH_REPORTS__;
        return {
          reports,
          lastSessionReport: reports.some((r) => r.name === '20261016T101500.000Z-panic.txt')
            ? '20261016T101500.000Z-panic.txt'
            : null,
          directory: '~/Library/Logs/com.glasswork.app/crash-reports',
        };
      },
      crash_report_read: () =>
        'GlassWork crash report\nKind: panic\nVersion: 1.1.13\n\nMessage:\nindex out of bounds',
      crash_report_delete: (args) => {
        const state = window as unknown as { __CRASH_REPORTS__?: Array<{ name: string }> };
        const name = (args.request as { name: string }).name;
        state.__CRASH_REPORTS__ = (state.__CRASH_REPORTS__ ?? []).filter((r) => r.name !== name);
        return null;
      },
    },
  });
  await bypassOnboarding(page);
}

async function callsTo(page: Page, cmd: string) {
  return (await getTauriCalls(page)).filter((call) => call.cmd === cmd);
}

test.describe('crash reports', () => {
  test('a launch after a crash says so, opens the bug form and shows the report', async ({
    page,
  }) => {
    await installCrashedLastSession(page);
    await page.goto('/');

    const notice = page.locator('[data-sonner-toast]', {
      hasText: 'GlassWork quit unexpectedly last time',
    });
    await expect(notice).toBeVisible();
    await expect(notice).toContainText('Nothing was sent.');
    // Dark like the app, and held clear of the Workroom composer's buttons.
    await expect(notice).toHaveCSS('background-color', 'rgb(8, 13, 26)');
    const send = page.locator('main').getByRole('button', { name: /^Send$/i });
    await expect(send).toBeVisible();
    const [noticeBox, sendBox] = [await notice.boundingBox(), await send.boundingBox()];
    expect(noticeBox!.y + noticeBox!.height).toBeLessThan(sendBox!.y);

    await notice.getByRole('button', { name: 'Report on GitHub' }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).length).toBe(1);
    const [open] = await callsTo(page, 'plugin:shell|open');
    const url = new URL(String(open.args.path));
    expect(`${url.origin}${url.pathname}`).toBe(
      'https://github.com/GlassWork-Enterprises/glasswork/issues/new'
    );
    expect(url.searchParams.get('template')).toBe('bug-report.yml');
    // Version and OS only: never the report, its name or its contents.
    expect([...url.searchParams.keys()].sort()).toEqual(['os', 'template', 'version']);
    expect(url.href).not.toContain('panic');

    // The notice stays up, so the report can still be found to attach.
    await notice.getByRole('button', { name: 'Show report' }).click();
    await expect
      .poll(async () => (await callsTo(page, 'crash_report_reveal')).map((c) => c.args.request))
      .toEqual([{ name: REPORT }]);
    await expect(notice).toHaveCount(0);
  });

  test('a clean last session shows no notice', async ({ page }) => {
    await installTauriMock(page);
    await bypassOnboarding(page);
    await page.goto('/');
    await expect(page.locator('header').getByRole('button', { name: 'Settings' })).toBeVisible();
    await expect.poll(async () => (await callsTo(page, 'crash_report_list')).length).toBe(1);
    await expect(page.getByText('GlassWork quit unexpectedly last time')).toHaveCount(0);
  });

  test('Settings > Feedback > Crash reports reads, reveals and deletes a report', async ({ page }) => {
    await installCrashedLastSession(page);
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: 'Settings' }).click();
    await page.getByRole('tab', { name: 'Feedback' }).click();
    await page.getByRole('button', { name: 'Report a bug' }).click();
    await page.getByRole('button', { name: 'Request a change' }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).map(
      (call) => new URL(String(call.args.path)).searchParams.get('template')
    )).toEqual(['bug-report.yml', 'change-request.yml']);
    await page.getByRole('button', { name: 'Crash reports' }).click();

    const dialog = page.getByTestId('crash-reports-dialog');
    await expect(dialog).toBeVisible();
    // The dialog supersedes the launch notice, which would cover its buttons.
    await expect(page.getByText('GlassWork quit unexpectedly last time')).toHaveCount(0);
    await expect(dialog).toContainText('never sent');
    await expect(dialog).toContainText('~/Library/Logs/com.glasswork.app/crash-reports');
    await expect(dialog.getByRole('button', { name: /App crash/ })).toBeVisible();
    await expect(dialog.getByTestId('crash-report-text')).toContainText('index out of bounds');
    expect((await callsTo(page, 'crash_report_read')).map((c) => c.args.request)).toEqual([
      { name: REPORT },
    ]);

    await dialog.getByRole('button', { name: /^Show in/ }).click();
    await expect
      .poll(async () => (await callsTo(page, 'crash_report_reveal')).map((c) => c.args.request))
      .toEqual([{ name: REPORT }]);

    await dialog.getByRole('button', { name: 'Delete' }).click();
    await expect(dialog.getByTestId('crash-reports-empty')).toBeVisible();
    expect((await callsTo(page, 'crash_report_delete')).map((c) => c.args.request)).toEqual([
      { name: REPORT },
    ]);
  });

  test('an uncaught error and an unhandled rejection each leave one report', async ({ page }) => {
    await installTauriMock(page);
    await bypassOnboarding(page);
    await page.goto('/');
    await expect(page.locator('header').getByRole('button', { name: 'Settings' })).toBeVisible();

    await page.evaluate(() => {
      setTimeout(() => {
        throw new Error('probe uncaught error');
      });
      // The same rejection from the same place twice is one report.
      for (let i = 0; i < 2; i += 1) void Promise.reject(new Error('probe rejection'));
    });

    await expect
      .poll(async () =>
        (await callsTo(page, 'crash_report_record_frontend'))
          .map((c) => c.args.request as { source: string; message: string })
          .filter((request) => request.message.includes('probe'))
          .map((request) => `${request.source}: ${request.message}`)
          .sort()
      )
      .toEqual(['error: Error: probe uncaught error', 'unhandledRejection: Error: probe rejection']);
  });
});
