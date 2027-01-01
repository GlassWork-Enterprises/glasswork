import { relaunch } from '@tauri-apps/plugin-process';
import { check } from '@tauri-apps/plugin-updater';
import { isDevelopmentBuild } from './buildIdentity';
import { api } from '@/lib/tauri';

/**
 * Background auto-updater.
 *
 * On launch — and every four hours after — the app asks the GitHub
 * releases feed for a newer build. When one exists it downloads and
 * installs in the background with no user action, so a user who quits
 * and reopens the app comes back on the new version. The title bar shows
 * an Update button once the install finishes, and Settings shows the
 * outcome of the last check beside the version, with a manual check.
 *
 * Failures (offline, signature
 * mismatch) never interrupt: Settings says the check failed and
 * the next interval retries. In development and outside the Tauri shell the
 * plugin is never called.
 */

export const UPDATE_CHECK_INTERVAL_MS = 4 * 60 * 60 * 1000;

/** `current` and `failed` are the outcomes of the last check; both may check again. */
export type AppUpdateState = 'idle' | 'checking' | 'current' | 'failed' | 'downloading' | 'ready';

let state: AppUpdateState = 'idle';
let updateVersion: string | null = null;
let lastCheckedAt: string | null = null;
const listeners = new Set<() => void>();

function canUpdate(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window && !isDevelopmentBuild();
}

function setState(next: AppUpdateState) {
  if (state === next) return;
  state = next;
  for (const listener of listeners) listener();
}

export function getAppUpdateState(): AppUpdateState {
  return state;
}

/** The version being downloaded, or installed and waiting for a relaunch. */
export function getAppUpdateVersion(): string | null {
  return updateVersion;
}

/** Subscribe to state changes. Compatible with useSyncExternalStore. */
export function subscribeToAppUpdateState(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function shouldCheckForUpdates(
  lastChecked: string | null,
  nowMs = Date.now(),
  intervalMs = UPDATE_CHECK_INTERVAL_MS
): boolean {
  if (!lastChecked) return true;
  const previous = Date.parse(lastChecked);
  if (Number.isNaN(previous)) return true;
  return nowMs - previous >= intervalMs;
}

/**
 * Check once and, when an update exists, download and install it
 * immediately. Resolves to the state after the attempt.
 */
export async function runAppUpdateCheck(): Promise<AppUpdateState> {
  if (!canUpdate() || state === 'checking' || state === 'downloading' || state === 'ready') {
    return state;
  }
  setState('checking');
  lastCheckedAt = new Date().toISOString();
  try {
    const update = await check({ timeout: 30_000 });
    if (update) {
      updateVersion = update.version;
      setState('downloading');
      await update.downloadAndInstall();
      setState('ready');
    } else {
      setState('current');
    }
  } catch {
    // Offline or endpoint hiccup: Settings shows it and
    // the next interval retries.
    updateVersion = null;
    setState('failed');
  }
  return state;
}

/**
 * Kick off the launch check and the four-hour interval. Returns a stop
 * function for effect cleanup. The launch check is skipped when a check
 * already ran within the interval (e.g. a StrictMode double mount).
 */
export function startAppUpdateChecks(nowMs = Date.now()): () => void {
  if (!canUpdate()) return () => undefined;
  if (shouldCheckForUpdates(lastCheckedAt, nowMs)) void runAppUpdateCheck();
  const timer = setInterval(() => void runAppUpdateCheck(), UPDATE_CHECK_INTERVAL_MS);
  return () => clearInterval(timer);
}

/** Relaunch, once the user agrees when that stops work. */
export async function relaunchToApplyUpdate(): Promise<void> {
  // An update must never get stuck behind a question that cannot be asked.
  if (!(await api.keepWorkingMayRestart().catch(() => true))) return;
  await relaunch();
}
