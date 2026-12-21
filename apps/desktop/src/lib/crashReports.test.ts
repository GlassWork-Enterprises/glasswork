/** Local crash reports: the frontend capture rules and the post-crash notice. */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useNavigationStore } from '@/stores/navigationStore';

const mocks = vi.hoisted(() => ({
  toast: Object.assign(vi.fn(), {
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
    info: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
  }),
  api: {
    crashReportList: vi.fn(),
    crashReportReveal: vi.fn(),
    crashReportRecordFrontend: vi.fn(),
  },
  openInBrowser: vi.fn(),
}));

vi.mock('sonner', () => ({ toast: mocks.toast }));
vi.mock('@/lib/tauri', () => ({ api: mocks.api }));
vi.mock('@/lib/shell', () => ({ openInBrowser: mocks.openInBrowser }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: () => Promise.resolve('1.1.13') }));

import {
  CRASH_NOTICE_TOAST_ID,
  MAX_FRONTEND_REPORTS_PER_LOAD,
  installFrontendErrorCapture,
  recordFrontendError,
  resetCrashReportStateForTests,
  showLastSessionCrashNotice,
} from './crashReports';

const REPORT = '20261016T101500.000Z-panic.txt';

/** The window's sessionStorage, which outlives a page reload. */
function memoryStorage() {
  const values = new Map<string, string>();
  return {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
  };
}

beforeEach(() => {
  resetCrashReportStateForTests();
  vi.stubGlobal('sessionStorage', memoryStorage());
  mocks.api.crashReportRecordFrontend.mockResolvedValue('20261017T000000.000Z-frontend.txt');
  mocks.api.crashReportReveal.mockResolvedValue(undefined);
  useNavigationStore.setState({ activeTab: 'workroom' });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('recordFrontendError', () => {
  it('sends the source, message, stack and component stack', async () => {
    const error = new TypeError('Cannot read properties of undefined');
    await expect(recordFrontendError('render', error, '\n    at Grid')).resolves.toBe(
      '20261017T000000.000Z-frontend.txt'
    );
    expect(mocks.api.crashReportRecordFrontend).toHaveBeenCalledWith({
      source: 'render',
      message: 'TypeError: Cannot read properties of undefined',
      stack: error.stack,
      componentStack: '\n    at Grid',
    });
  });

  it('writes one report per distinct error and stops at the per-load cap', async () => {
    const same = new Error('same');
    await recordFrontendError('error', same);
    await recordFrontendError('error', same);
    expect(mocks.api.crashReportRecordFrontend).toHaveBeenCalledTimes(1);

    for (let index = 0; index < MAX_FRONTEND_REPORTS_PER_LOAD + 3; index += 1) {
      await recordFrontendError('unhandledRejection', `rejection ${index}`);
    }
    expect(mocks.api.crashReportRecordFrontend).toHaveBeenCalledTimes(
      MAX_FRONTEND_REPORTS_PER_LOAD
    );
  });

  it('ignores browser noise and never rejects when the write fails', async () => {
    await expect(
      recordFrontendError('error', 'ResizeObserver loop completed with undelivered notifications.')
    ).resolves.toBeNull();
    expect(mocks.api.crashReportRecordFrontend).not.toHaveBeenCalled();

    mocks.api.crashReportRecordFrontend.mockRejectedValue(new Error('disk full'));
    await expect(recordFrontendError('error', new Error('boom'))).resolves.toBeNull();
  });

  it('describes non-Error rejections', async () => {
    await recordFrontendError('unhandledRejection', { code: 42 });
    expect(mocks.api.crashReportRecordFrontend).toHaveBeenCalledWith(
      expect.objectContaining({ message: '{"code":42}', stack: null })
    );
  });
});

describe('installFrontendErrorCapture', () => {
  it('records uncaught errors and unhandled rejections until cleaned up', async () => {
    const target = new EventTarget();
    const cleanup = installFrontendErrorCapture(target);

    target.dispatchEvent(Object.assign(new Event('error'), { error: new Error('uncaught') }));
    target.dispatchEvent(
      Object.assign(new Event('unhandledrejection'), { reason: new Error('rejected') })
    );
    await vi.waitFor(() => expect(mocks.api.crashReportRecordFrontend).toHaveBeenCalledTimes(2));
    expect(mocks.api.crashReportRecordFrontend.mock.calls.map(([request]) => request.source)).toEqual(
      ['error', 'unhandledRejection']
    );

    cleanup();
    target.dispatchEvent(Object.assign(new Event('error'), { error: new Error('after cleanup') }));
    await Promise.resolve();
    expect(mocks.api.crashReportRecordFrontend).toHaveBeenCalledTimes(2);
  });
});

describe('showLastSessionCrashNotice', () => {
  it('says nothing after a clean exit', async () => {
    mocks.api.crashReportList.mockResolvedValue({
      reports: [],
      lastSessionReport: null,
      directory: '~',
    });
    await expect(showLastSessionCrashNotice()).resolves.toBe(false);
    expect(mocks.toast).not.toHaveBeenCalled();
  });

  it('says nothing when the listing fails', async () => {
    mocks.api.crashReportList.mockRejectedValue(new Error('Crash reports are off'));
    await expect(showLastSessionCrashNotice()).resolves.toBe(false);
    expect(mocks.toast).not.toHaveBeenCalled();
  });

  it('shows a held notice, on Workroom too, whose buttons open the form and the report', async () => {
    mocks.api.crashReportList.mockResolvedValue({
      reports: [{ name: REPORT, kind: 'panic', modifiedAtMs: 1, bytes: 10 }],
      lastSessionReport: REPORT,
      directory: '~',
    });
    await expect(showLastSessionCrashNotice()).resolves.toBe(true);
    // Once per load: StrictMode's second effect run asks nothing.
    await expect(showLastSessionCrashNotice()).resolves.toBe(false);
    expect(mocks.api.crashReportList).toHaveBeenCalledTimes(1);

    expect(mocks.toast).toHaveBeenCalledTimes(1);
    const [title, options] = mocks.toast.mock.calls[0];
    expect(title).toBe('GlassWork quit unexpectedly last time');
    expect(options).toMatchObject({
      description: 'A crash report is saved on this computer. Nothing was sent.',
      id: CRASH_NOTICE_TOAST_ID,
      duration: Infinity,
      action: { label: 'Report on GitHub' },
      cancel: { label: 'Show report' },
    });

    const click = { preventDefault: vi.fn() };
    options.action.onClick(click);
    expect(click.preventDefault).toHaveBeenCalled();
    await vi.waitFor(() => expect(mocks.openInBrowser).toHaveBeenCalledTimes(1));
    const url = new URL(mocks.openInBrowser.mock.calls[0][0]);
    expect(url.searchParams.get('template')).toBe('bug-report.yml');
    expect([...url.searchParams.keys()].sort()).toEqual(['os', 'template', 'version']);
    expect(url.href).not.toContain(REPORT);

    options.cancel.onClick();
    expect(mocks.api.crashReportReveal).toHaveBeenCalledWith({ name: REPORT });
    // At the top: a held notice at the bottom right covers the composer.
    expect(options.position).toBe('top-center');
  });

  it('stays down after a reload, and comes back for a newer crash', async () => {
    const listing = (name: string) => ({
      reports: [{ name, kind: 'panic', modifiedAtMs: 1, bytes: 10 }],
      lastSessionReport: name,
      directory: '~',
    });
    mocks.api.crashReportList.mockResolvedValue(listing(REPORT));
    await expect(showLastSessionCrashNotice()).resolves.toBe(true);

    // Reload App: the module loads afresh, the window's session does not
    // end, and the backend still names the same report.
    const reloaded = async () => {
      vi.resetModules();
      return (await import('./crashReports')).showLastSessionCrashNotice();
    };
    await expect(reloaded()).resolves.toBe(false);

    mocks.api.crashReportList.mockResolvedValue(listing('20261017T090000.000Z-unclean-exit.txt'));
    await expect(reloaded()).resolves.toBe(true);
    expect(mocks.toast).toHaveBeenCalledTimes(2);
  });
});
