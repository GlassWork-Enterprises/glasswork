import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  check: vi.fn(),
  relaunch: vi.fn(),
  keepWorkingMayRestart: vi.fn(),
}));

vi.mock('@tauri-apps/plugin-updater', () => ({ check: mocks.check }));
vi.mock('@tauri-apps/plugin-process', () => ({ relaunch: mocks.relaunch }));
vi.mock('@/lib/tauri', () => ({ api: { keepWorkingMayRestart: mocks.keepWorkingMayRestart } }));

type AppUpdates = typeof import('./appUpdates');

// The module holds updater state (current state, last-checked time), so
// every test gets a fresh copy via resetModules + dynamic import.
async function freshModule(): Promise<AppUpdates> {
  vi.resetModules();
  return import('./appUpdates');
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** A minimal stand-in for the plugin's Update object. */
function mockUpdate(downloadAndInstall: () => Promise<void>) {
  return { version: '9.9.9', downloadAndInstall };
}

beforeEach(() => {
  mocks.check.mockReset();
  mocks.relaunch.mockReset();
  mocks.keepWorkingMayRestart.mockReset().mockResolvedValue(true);
  // Vitest runs in a node environment; the updater only talks to the
  // plugin when the Tauri shell marker is present on window.
  vi.stubGlobal('window', { __TAURI_INTERNALS__: {} });
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('shouldCheckForUpdates', () => {
  it('checks when no previous check is recorded', async () => {
    const { shouldCheckForUpdates } = await freshModule();
    expect(shouldCheckForUpdates(null)).toBe(true);
  });

  it('checks when the recorded timestamp is unparseable', async () => {
    const { shouldCheckForUpdates } = await freshModule();
    expect(shouldCheckForUpdates('not-a-date')).toBe(true);
  });

  it('skips inside the interval and checks at or past it', async () => {
    const { shouldCheckForUpdates, UPDATE_CHECK_INTERVAL_MS } = await freshModule();
    const last = '2026-07-08T00:00:00.000Z';
    const lastMs = Date.parse(last);
    expect(shouldCheckForUpdates(last, lastMs + UPDATE_CHECK_INTERVAL_MS - 1)).toBe(false);
    expect(shouldCheckForUpdates(last, lastMs + UPDATE_CHECK_INTERVAL_MS)).toBe(true);
    expect(shouldCheckForUpdates(last, lastMs + UPDATE_CHECK_INTERVAL_MS + 1)).toBe(true);
  });

  it('defaults to the four-hour interval', async () => {
    const { UPDATE_CHECK_INTERVAL_MS } = await freshModule();
    expect(UPDATE_CHECK_INTERVAL_MS).toBe(4 * 60 * 60 * 1000);
  });
});

describe('runAppUpdateCheck state transitions', () => {
  it('reports current when no update is available', async () => {
    const { runAppUpdateCheck, getAppUpdateState } = await freshModule();
    mocks.check.mockResolvedValue(null);

    await expect(runAppUpdateCheck()).resolves.toBe('current');
    expect(getAppUpdateState()).toBe('current');
    expect(mocks.check).toHaveBeenCalledTimes(1);
  });

  it('downloads immediately and moves idle -> checking -> downloading -> ready', async () => {
    const { runAppUpdateCheck, getAppUpdateState, getAppUpdateVersion, subscribeToAppUpdateState } =
      await freshModule();
    const install = deferred<void>();
    const downloadAndInstall = vi.fn(() => install.promise);
    mocks.check.mockResolvedValue(mockUpdate(downloadAndInstall));

    const observed: string[] = [];
    subscribeToAppUpdateState(() => observed.push(getAppUpdateState()));

    const run = runAppUpdateCheck();
    await vi.waitFor(() => expect(downloadAndInstall).toHaveBeenCalled());
    expect(getAppUpdateState()).toBe('downloading');
    expect(getAppUpdateVersion()).toBe('9.9.9');

    install.resolve();
    await expect(run).resolves.toBe('ready');
    expect(getAppUpdateState()).toBe('ready');
    expect(observed).toEqual(['checking', 'downloading', 'ready']);
  });

  it('reports a failed check and retries later', async () => {
    const { runAppUpdateCheck, getAppUpdateState } = await freshModule();
    mocks.check.mockRejectedValueOnce(new Error('offline'));

    await expect(runAppUpdateCheck()).resolves.toBe('failed');
    expect(getAppUpdateState()).toBe('failed');

    mocks.check.mockResolvedValue(mockUpdate(vi.fn(async () => undefined)));
    await expect(runAppUpdateCheck()).resolves.toBe('ready');
  });

  it('reports a failed download and forgets its version, keeping retry possible', async () => {
    const { runAppUpdateCheck, getAppUpdateState, getAppUpdateVersion } = await freshModule();
    mocks.check.mockResolvedValue(
      mockUpdate(vi.fn(() => Promise.reject(new Error('bad signature'))))
    );

    await expect(runAppUpdateCheck()).resolves.toBe('failed');
    expect(getAppUpdateState()).toBe('failed');
    expect(getAppUpdateVersion()).toBeNull();
  });

  it('never calls the plugin outside the Tauri shell', async () => {
    vi.stubGlobal('window', {});
    const { runAppUpdateCheck, getAppUpdateState } = await freshModule();

    await expect(runAppUpdateCheck()).resolves.toBe('idle');
    expect(getAppUpdateState()).toBe('idle');
    expect(mocks.check).not.toHaveBeenCalled();
  });

  it('does not check again once an update is ready', async () => {
    const { runAppUpdateCheck } = await freshModule();
    mocks.check.mockResolvedValue(mockUpdate(vi.fn(async () => undefined)));

    await expect(runAppUpdateCheck()).resolves.toBe('ready');
    await expect(runAppUpdateCheck()).resolves.toBe('ready');
    expect(mocks.check).toHaveBeenCalledTimes(1);
  });

  it('ignores overlapping calls while a check is in flight', async () => {
    const { runAppUpdateCheck } = await freshModule();
    const pending = deferred<null>();
    mocks.check.mockReturnValue(pending.promise);

    const first = runAppUpdateCheck();
    const second = runAppUpdateCheck();
    pending.resolve(null);
    await expect(first).resolves.toBe('current');
    await expect(second).resolves.toBe('checking');
    expect(mocks.check).toHaveBeenCalledTimes(1);
  });
});

describe('startAppUpdateChecks', () => {
  it('checks on launch and again every four hours until stopped', async () => {
    vi.useFakeTimers();
    const { startAppUpdateChecks, UPDATE_CHECK_INTERVAL_MS } = await freshModule();
    mocks.check.mockResolvedValue(null);

    const stop = startAppUpdateChecks();
    expect(mocks.check).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(UPDATE_CHECK_INTERVAL_MS - 1);
    expect(mocks.check).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(1);
    expect(mocks.check).toHaveBeenCalledTimes(2);

    await vi.advanceTimersByTimeAsync(UPDATE_CHECK_INTERVAL_MS);
    expect(mocks.check).toHaveBeenCalledTimes(3);

    stop();
    await vi.advanceTimersByTimeAsync(UPDATE_CHECK_INTERVAL_MS * 3);
    expect(mocks.check).toHaveBeenCalledTimes(3);
  });

  it('skips the duplicate launch check on quick remounts', async () => {
    vi.useFakeTimers();
    const { startAppUpdateChecks } = await freshModule();
    mocks.check.mockResolvedValue(null);

    // Mount, unmount, remount within the interval — e.g. a StrictMode
    // double effect. Only one launch check runs.
    const stopFirst = startAppUpdateChecks();
    stopFirst();
    const stopSecond = startAppUpdateChecks();
    expect(mocks.check).toHaveBeenCalledTimes(1);
    stopSecond();
  });

  it('does nothing outside the Tauri shell', async () => {
    vi.useFakeTimers();
    vi.stubGlobal('window', {});
    const { startAppUpdateChecks, UPDATE_CHECK_INTERVAL_MS } = await freshModule();

    const stop = startAppUpdateChecks();
    await vi.advanceTimersByTimeAsync(UPDATE_CHECK_INTERVAL_MS * 2);
    expect(mocks.check).not.toHaveBeenCalled();
    stop();
  });
});

describe('relaunchToApplyUpdate', () => {
  it('relaunches via the process plugin', async () => {
    const { relaunchToApplyUpdate } = await freshModule();
    mocks.relaunch.mockResolvedValue(undefined);

    await relaunchToApplyUpdate();
    expect(mocks.relaunch).toHaveBeenCalledTimes(1);
  });

  it('stays open when the user keeps the work going', async () => {
    const { relaunchToApplyUpdate } = await freshModule();
    mocks.keepWorkingMayRestart.mockResolvedValue(false);

    await relaunchToApplyUpdate();
    expect(mocks.relaunch).not.toHaveBeenCalled();
  });

  it('relaunches when the question cannot be asked', async () => {
    const { relaunchToApplyUpdate } = await freshModule();
    mocks.keepWorkingMayRestart.mockRejectedValue(new Error('no such command'));

    await relaunchToApplyUpdate();
    expect(mocks.relaunch).toHaveBeenCalledTimes(1);
  });
});

it('never schedules, downloads or installs public updates in GlassWork Dev', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', { __TAURI_INTERNALS__: {}, __GLASSWORK_DEV__: true });
  const updates = await freshModule();
  const stop = updates.startAppUpdateChecks();
  await updates.runAppUpdateCheck();
  expect(mocks.check).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
  stop();
});

it('keeps release updates enabled when the development marker is explicitly false', async () => {
  vi.stubGlobal('window', { __TAURI_INTERNALS__: {}, __GLASSWORK_DEV__: false });
  const { runAppUpdateCheck } = await freshModule();
  mocks.check.mockResolvedValue(null);
  await expect(runAppUpdateCheck()).resolves.toBe('current');
  expect(mocks.check).toHaveBeenCalledTimes(1);
});
