/**
 * Frontend side of the local crash reports (`src-tauri/src/crash_report.rs`).
 *
 * Reports stay on this computer: nothing here sends one anywhere. Frontend
 * errors are written through IPC, and a launch after an unexpected quit
 * offers to open a GitHub bug report the user attaches the file to.
 */
import { api } from '@/lib/tauri';
import type { FrontendErrorSource } from '@/lib/ipc/crashReports';
import { openFeedbackIssue } from '@/lib/feedback';
import { showError, showWithAction } from '@/lib/toast';

/** Reports one page load writes at most: a render loop or a noisy rejection
 *  must not fill the folder (the backend also keeps only the newest 20 of
 *  each kind). */
export const MAX_FRONTEND_REPORTS_PER_LOAD = 5;

/** Browser noise that says nothing about GlassWork. */
const IGNORED_MESSAGES = [/ResizeObserver loop/i];

export const CRASH_NOTICE_TOAST_ID = 'crash-notice';

/** The report the notice last named, kept for this window's session: the
 *  backend names the same report until the app quits, so the error
 *  boundary's Reload App must not bring the notice back. */
const NOTICE_SHOWN_KEY = 'glasswork.crashNotice.shownFor';

function noticeShownFor(name: string): boolean {
  try {
    return sessionStorage.getItem(NOTICE_SHOWN_KEY) === name;
  } catch {
    return false;
  }
}

function markNoticeShown(name: string): void {
  try {
    sessionStorage.setItem(NOTICE_SHOWN_KEY, name);
  } catch {
    // Storage off: a reload may show the notice again, nothing worse.
  }
}

const recordedSignatures = new Set<string>();
let reportsThisLoad = 0;
let noticeChecked = false;

function describeError(value: unknown): { message: string; stack: string | null } {
  if (value instanceof Error) {
    return { message: `${value.name}: ${value.message}`, stack: value.stack ?? null };
  }
  if (typeof value === 'string') return { message: value, stack: null };
  try {
    return { message: JSON.stringify(value) ?? String(value), stack: null };
  } catch {
    return { message: String(value), stack: null };
  }
}

/**
 * Write a crash report for one frontend error: once per distinct error, at
 * most {@link MAX_FRONTEND_REPORTS_PER_LOAD} per page load. Resolves to the
 * report's file name, or null when skipped or the write failed. Never
 * rejects: capturing an error must not raise another.
 */
export async function recordFrontendError(
  source: FrontendErrorSource,
  error: unknown,
  componentStack: string | null = null
): Promise<string | null> {
  const { message, stack } = describeError(error);
  if (IGNORED_MESSAGES.some((pattern) => pattern.test(message))) return null;
  // The message and the first stack frame: the same throw from the same
  // place is one report.
  const signature = `${source}\n${message}\n${stack?.split('\n')[1] ?? ''}`;
  if (recordedSignatures.has(signature) || reportsThisLoad >= MAX_FRONTEND_REPORTS_PER_LOAD) {
    return null;
  }
  recordedSignatures.add(signature);
  reportsThisLoad += 1;
  try {
    return await api.crashReportRecordFrontend({ source, message, stack, componentStack });
  } catch {
    return null;
  }
}

/** Write reports for uncaught errors and unhandled rejections on `target`.
 *  Returns the cleanup. */
export function installFrontendErrorCapture(target: EventTarget = window): () => void {
  const onError = (event: Event) => {
    const { error, message } = event as ErrorEvent;
    void recordFrontendError('error', error ?? message);
  };
  const onRejection = (event: Event) => {
    void recordFrontendError('unhandledRejection', (event as PromiseRejectionEvent).reason);
  };
  target.addEventListener('error', onError);
  target.addEventListener('unhandledrejection', onRejection);
  return () => {
    target.removeEventListener('error', onError);
    target.removeEventListener('unhandledrejection', onRejection);
  };
}

/** Show a report in Finder or Explorer (`null`: the reports folder). */
export async function revealCrashReport(name: string | null): Promise<void> {
  try {
    await api.crashReportReveal({ name });
  } catch (error) {
    showError(error, 'Could not show the crash report', { force: true });
  }
}

/**
 * Once per app session: when the previous session quit unexpectedly, say so,
 * with Report on GitHub (opens the bug-report form; the URL carries the app
 * version and OS, never the report) and Show report. Resolves true when the
 * notice was shown.
 */
export async function showLastSessionCrashNotice(): Promise<boolean> {
  if (noticeChecked) return false;
  noticeChecked = true;
  const name = await api
    .crashReportList()
    .then((listing) => listing.lastSessionReport)
    .catch(() => null);
  if (!name || noticeShownFor(name)) return false;
  markNoticeShown(name);
  showWithAction(
    'GlassWork quit unexpectedly last time',
    'A crash report is saved on this computer. Nothing was sent.',
    'Report on GitHub',
    () => void openFeedbackIssue('bug'),
    { label: 'Show report', onClick: () => void revealCrashReport(name) },
    // Held open after Report on GitHub, so Show report can still find the
    // file to attach; at the top, so a held notice never covers the
    // Workroom composer's buttons.
    {
      force: true,
      id: CRASH_NOTICE_TOAST_ID,
      duration: Infinity,
      keepOpenOnAction: true,
      stacked: true,
      position: 'top-center',
    }
  );
  return true;
}

/** Reset the per-load state, for tests only. */
export function resetCrashReportStateForTests(): void {
  recordedSignatures.clear();
  reportsThisLoad = 0;
  noticeChecked = false;
}
