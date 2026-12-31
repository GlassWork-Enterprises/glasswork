import { relaunch } from '@tauri-apps/plugin-process';
import { check } from '@tauri-apps/plugin-updater';
import { api, type WorkGoingOn } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { saveUnsent } from '@/lib/unsentAfterUpdate';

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
 * Failures (offline, dev builds without update artifacts, signature
 * mismatch) never interrupt: Settings says the check failed and
 * the next interval retries. Outside the Tauri shell (browser dev) the
 * plugin is never called.
 */

export const UPDATE_CHECK_INTERVAL_MS = 4 * 60 * 60 * 1000;

/** `current` and `failed` are the outcomes of the last check; both may check again. */
export type AppUpdateState = 'idle' | 'checking' | 'current' | 'failed' | 'downloading' | 'ready';

let state: AppUpdateState = 'idle';
let updateVersion: string | null = null;
let lastCheckedAt: string | null = null;
const listeners = new Set<() => void>();

function isTauriShell(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

function setState(next: AppUpdateState) {
  if (state === next) return;
  state = next;
  notify();
}

function notify() {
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
  if (!isTauriShell() || state === 'checking' || state === 'downloading' || state === 'ready') {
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
    // Offline, unsigned dev build, endpoint hiccup: Settings shows it and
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
  if (!isTauriShell()) return () => undefined;
  if (shouldCheckForUpdates(lastCheckedAt, nowMs)) void runAppUpdateCheck();
  const timer = setInterval(() => void runAppUpdateCheck(), UPDATE_CHECK_INTERVAL_MS);
  return () => clearInterval(timer);
}

/** How often a waiting update looks at what still goes on. */
export const WORK_POLL_MS = 2_000;
/**
 * How long GlassWork must have been quiet before a waiting update restarts
 * it: no work, no typing and no clicks. The page saves an answer and a
 * document edit within seconds of the last one.
 */
export const QUIET_BEFORE_RELAUNCH_MS = 10_000;

/** The work the user is being asked about, while the question is open. */
let question: WorkGoingOn | null = null;
/** Ends the wait for the work to finish, while there is one. */
let stopWaiting: (() => void) | null = null;
let relaunching = false;

export function getRelaunchQuestion(): WorkGoingOn | null {
  return question;
}

/** The user chose to update once the work has finished. */
export function isWaitingToRelaunch(): boolean {
  return stopWaiting !== null;
}

/** What updating now would stop, in one or two sentences. */
export function whatUpdatingStops({ runs, programs }: WorkGoingOn): string {
  const agents = runs === 1 ? 'An agent' : `${runs} agents`;
  const others = programs === 1 ? 'a program' : `${programs} programs`;
  if (runs === 0) {
    return programs === 1
      ? 'A program is still running. Updating now stops it.'
      : `${programs} programs are still running. Updating now stops them.`;
  }
  const working = programs > 0 ? `${agents} and ${others} are` : `${agents} ${runs === 1 ? 'is' : 'are'}`;
  const stopped = runs + programs === 1 ? 'it' : 'them';
  const again = programs === 0 ? stopped : runs === 1 ? 'the agent' : 'the agents';
  return `${working} still working. Updating now stops ${stopped}, and you'd need to ask ${again} to continue afterward.`;
}

/** Finish the update: at once when nothing goes on, else as the user says. */
export async function relaunchToApplyUpdate(): Promise<void> {
  if (question || stopWaiting) return;
  // An update must never get stuck behind a question that cannot be asked.
  const work = await api.keepWorkingNow().catch(() => null);
  if (work && work.runs + work.programs > 0) {
    question = work;
    notify();
    return;
  }
  await relaunchNow();
}

export function answerRelaunchQuestion(answer: 'when-finished' | 'now' | 'cancel'): void {
  if (!question) return;
  question = null;
  if (answer === 'when-finished') stopWaiting = waitForQuiet();
  notify();
  if (answer === 'now') void relaunchNow();
}

export function cancelWaitingRelaunch(): void {
  stopWaiting?.();
  stopWaiting = null;
  notify();
}

/** Relaunch once GlassWork has been quiet long enough. Returns the way out. */
function waitForQuiet(): () => void {
  let stopped = false;
  let lastBusy = Date.now();
  const busy = () => {
    lastBusy = Date.now();
  };
  const timer = setInterval(() => {
    void api.keepWorkingNow().then(
      ({ runs, programs }) => {
        if (stopped) return;
        if (runs + programs > 0) return busy();
        if (Date.now() - lastBusy < QUIET_BEFORE_RELAUNCH_MS) return;
        cancelWaitingRelaunch();
        void relaunchNow();
      },
      // Not known to be over: go on waiting.
      busy
    );
  }, WORK_POLL_MS);
  window.addEventListener('keydown', busy, true);
  window.addEventListener('pointerdown', busy, true);
  return () => {
    stopped = true;
    clearInterval(timer);
    window.removeEventListener('keydown', busy, true);
    window.removeEventListener('pointerdown', busy, true);
  };
}

async function relaunchNow(): Promise<void> {
  if (relaunching) return;
  relaunching = true;
  try {
    await saveUnsent();
    await relaunch();
  } catch (error) {
    showError(error, 'GlassWork could not restart to update', { force: true });
  } finally {
    relaunching = false;
  }
}
