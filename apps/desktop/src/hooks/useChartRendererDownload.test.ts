import { describe, expect, it, vi, beforeEach } from 'vitest';
import {
  announceChartRendererDownload,
  CHART_RENDERER_CONSENT_TOAST_ID,
  CHROMIUM_DOWNLOAD_EVENT,
  type ChromiumDownloadEvent,
} from './useChartRendererDownload';

vi.mock('@/lib/toast', () => ({
  showInfo: vi.fn(),
  showSuccess: vi.fn(),
  showError: vi.fn(),
  showWithAction: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  api: { chromiumAllowDownload: vi.fn(async () => ({ state: 'notInstalled' })) },
  tauriListen: vi.fn(),
}));

const toast = await import('@/lib/toast');
const { api } = await import('@/lib/tauri');

function event(overrides: Partial<ChromiumDownloadEvent> = {}): ChromiumDownloadEvent {
  return { phase: 'started', revision: 1585606, approxMb: 180, ...overrides };
}

describe('announceChartRendererDownload', () => {
  beforeEach(() => {
    vi.mocked(toast.showInfo).mockClear();
    vi.mocked(toast.showSuccess).mockClear();
    vi.mocked(toast.showError).mockClear();
    vi.mocked(toast.showWithAction).mockClear();
    vi.mocked(api.chromiumAllowDownload).mockClear();
  });

  it('asks before the download, with its size, and starts it only on Download', async () => {
    // PRIV-01: nothing downloads until the user says yes.
    announceChartRendererDownload(event({ phase: 'consentNeeded' }));
    expect(toast.showWithAction).toHaveBeenCalledTimes(1);
    const [title, description, actionLabel, onAction, secondary, options] =
      vi.mocked(toast.showWithAction).mock.calls[0];
    expect(title).toMatch(/download/i);
    expect(description).toContain('180 MB');
    expect(description).toMatch(/placeholder/i);
    expect(actionLabel).toBe('Download');
    expect(secondary?.label).toBe('Not now');
    // Held until answered, and past the Workroom toast gate.
    expect(options?.duration).toBe(Infinity);
    expect(options?.force).toBe(true);
    expect(api.chromiumAllowDownload).not.toHaveBeenCalled();

    secondary?.onClick();
    expect(api.chromiumAllowDownload).not.toHaveBeenCalled();

    onAction();
    await Promise.resolve();
    expect(api.chromiumAllowDownload).toHaveBeenCalledTimes(1);
  });

  it('keeps the question apart from the progress toast it would otherwise merge into', () => {
    // sonner merges an update into the toast with the same id: the
    // question's buttons would ride along into "Setting up chart rendering".
    announceChartRendererDownload(event({ phase: 'consentNeeded' }));
    announceChartRendererDownload(event());
    const question = vi.mocked(toast.showWithAction).mock.calls[0][5]?.id;
    const started = vi.mocked(toast.showInfo).mock.calls[0][2]?.id;
    expect(question).toBe(CHART_RENDERER_CONSENT_TOAST_ID);
    expect(started).not.toBe(question);
  });

  it('says so when the download cannot be started', async () => {
    vi.mocked(api.chromiumAllowDownload).mockRejectedValueOnce(new Error('ipc closed'));
    announceChartRendererDownload(event({ phase: 'consentNeeded' }));
    vi.mocked(toast.showWithAction).mock.calls[0][3]();
    await vi.waitFor(() => expect(toast.showError).toHaveBeenCalledTimes(1));
    expect(vi.mocked(toast.showError).mock.calls[0][1]).toMatch(/could not start/i);
  });

  it('tells the user the size before spending their bandwidth', () => {
    // The whole point of the hook: a ~180 MB download used to happen with
    // no channel to the person paying for it.
    announceChartRendererDownload(event());
    expect(toast.showInfo).toHaveBeenCalledTimes(1);
    const [title, description] = vi.mocked(toast.showInfo).mock.calls[0];
    expect(title).toMatch(/chart/i);
    expect(description).toContain('180 MB');
    // "You can keep working" is load-bearing, not padding — the download
    // blocks nothing and the user should not sit and wait for it.
    expect(description).toMatch(/keep working/i);
  });

  it('says charts are placeholders meanwhile, so a degraded chart is not read as a bug', () => {
    announceChartRendererDownload(event());
    const [, description] = vi.mocked(toast.showInfo).mock.calls[0];
    expect(description).toMatch(/placeholder/i);
  });

  it('gives every phase the SAME toast id, so each outcome replaces the notice', () => {
    // Without one shared id, "downloading a 180 MB component" sits on
    // screen next to "ready" until a timer happens to clear it — the user
    // reads two contradictory statements, and the test that checks for it
    // passes or fails on timing.
    announceChartRendererDownload(event());
    announceChartRendererDownload(event({ phase: 'ready' }));
    announceChartRendererDownload(event({ phase: 'failed', detail: 'nope' }));

    const started = vi.mocked(toast.showInfo).mock.calls[0][2]?.id;
    const ready = vi.mocked(toast.showSuccess).mock.calls[0][2]?.id;
    const failed = vi.mocked(toast.showError).mock.calls[0][2]?.id;
    expect(started).toBeTruthy();
    expect(ready).toBe(started);
    expect(failed).toBe(started);
  });

  it('confirms when charts start drawing for real', () => {
    announceChartRendererDownload(event({ phase: 'ready' }));
    expect(toast.showSuccess).toHaveBeenCalledTimes(1);
    expect(toast.showInfo).not.toHaveBeenCalled();
  });

  it('forces every phase past the Workroom toast gate', () => {
    // Workroom is the surface the app OPENS on and it suppresses toasts,
    // so without the bypass this notice is invisible by default — the
    // exact silence the hook exists to end. Caught by the e2e spec, pinned
    // here.
    announceChartRendererDownload(event());
    announceChartRendererDownload(event({ phase: 'ready' }));
    announceChartRendererDownload(event({ phase: 'failed' }));
    expect(vi.mocked(toast.showInfo).mock.calls[0][2]?.force).toBe(true);
    expect(vi.mocked(toast.showSuccess).mock.calls[0][2]?.force).toBe(true);
    expect(vi.mocked(toast.showError).mock.calls[0][2]?.force).toBe(true);
  });

  it('surfaces a failure with its reason', () => {
    announceChartRendererDownload(
      event({ phase: 'failed', detail: 'connection reset by peer' })
    );
    expect(toast.showError).toHaveBeenCalledTimes(1);
    const [reason, title] = vi.mocked(toast.showError).mock.calls[0];
    expect(reason).toBe('connection reset by peer');
    expect(title).toMatch(/unavailable/i);
  });

  it('still explains a failure that arrives with no reason attached', () => {
    announceChartRendererDownload(event({ phase: 'failed' }));
    const [reason] = vi.mocked(toast.showError).mock.calls[0];
    expect(reason).toBeTruthy();
  });

  it('names the same channel the Rust side emits on', () => {
    // app_runtime::CHROMIUM_DOWNLOAD_EVENT. A rename on one side only
    // returns the user to silence, which is the bug this closes.
    expect(CHROMIUM_DOWNLOAD_EVENT).toBe('chromium:download');
  });
});
