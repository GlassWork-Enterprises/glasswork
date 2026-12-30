import { relaunch } from '@tauri-apps/plugin-process';
import { check } from '@tauri-apps/plugin-updater';
import { api } from '@/lib/tauri';

/**
 * Background auto-updater.
 *
 * On launch — and every four hours after — the app asks the GitHub
 * releases feed for a newer build. When one exists it downloads and
 * installs in the background with no user action, so a user who quits
 * and reopens the app comes back on the new version. The only UI is a
 * relaunch affordance the title bar shows once the install finishes.
 *
 * Failures (offline, dev builds without update artifacts, signature
 * mismatch) are silent no-ops: state returns to idle and the next
 * interval retries. Outside the Tauri shell (browser dev, Playwright)
 * the plugin is never called.
 */

export const UPDATE_CHECK_INTERVAL_MS = 4 * 60 * 60 * 1000;

export type AppUpdateState = 'idle' | 'downloading' | 'ready';

let state: AppUpdateState = 'idle';
let lastCheckedAt: string | null = null;
let checkInFlight = false;
const listeners = new Set<() => void>();

function isTauriShell(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

function setState(next: AppUpdateState) {
  if (state === next) return;
  state = next;
  for (const listener of listeners) listener();
}

export function getAppUpdateState(): AppUpdateState {
  return state;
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
  if (!isTauriShell() || checkInFlight || state !== 'idle') return state;
  checkInFlight = true;
  lastCheckedAt = new Date().toISOString();
  try {
    const update = await check({ timeout: 30_000 });
    if (update) {
      setState('downloading');
      await update.downloadAndInstall();
      setState('ready');
    }
  } catch {
    // Offline, unsigned dev build, endpoint hiccup: stay quiet and let
    // the next interval retry.
    setState('idle');
  } finally {
    checkInFlight = false;
  }
  return state;
}

/**
 * Kick off the launch check and the four-hour interval. Returns a stop
 * function for effect cleanup. The launch check is skipped when a check
 * already ran within the interval (e.g. a StrictMode double mount).
 */
export function startAppUpdateChecks(nowMs = Date.now()): () => void {
  if (!isTauriShell()) return () => undefined;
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
