import { useEffect } from 'react';
import { api, tauriListen } from '@/lib/tauri';
import { showError, showInfo, showSuccess, showWithAction } from '@/lib/toast';

/**
 * Asks before GlassWork fetches the chart renderer, then reports progress.
 *
 * Charts are drawn by the same code that draws them on screen, which means
 * a real browser engine. GlassWork ships none — it downloads one pinned
 * build, once per machine, in the background. That is ~180 MB of somebody's
 * bandwidth and disk, so the first chart or PDF print that needs it asks
 * first (`consentNeeded`, once per launch), and nothing downloads until the
 * user answers Download (PRIV-01, Jonathan's decision 2026-10-25).
 *
 * The download never blocks anything: charts fall back to a placement box
 * until the user agrees and while it runs, and every render still returns.
 *
 * The Rust side is `headless::chromium` (which emits phases through an
 * observer) and `app_runtime::CHROMIUM_DOWNLOAD_EVENT` (which puts them on
 * this channel).
 */
export const CHROMIUM_DOWNLOAD_EVENT = 'chromium:download';

export interface ChromiumDownloadEvent {
  phase: 'consentNeeded' | 'started' | 'ready' | 'failed';
  revision: number;
  approxMb: number;
  detail?: string;
}

/**
 * One stable id across the three download phases, so "downloading" is
 * REPLACED by "ready" rather than leaving two contradictory toasts stacked
 * on screen.
 */
const TOAST_ID = 'chart-renderer-download';

/**
 * The question has its own id: sonner merges an update into the toast it
 * replaces, so sharing one would carry Download and Not now, the held
 * duration and the top position into "Setting up chart rendering".
 */
export const CHART_RENDERER_CONSENT_TOAST_ID = 'chart-renderer-consent';

/**
 * Phase to notification. Pure, so the wording is testable without mounting
 * React or a Tauri runtime.
 */
export function announceChartRendererDownload(event: ChromiumDownloadEvent): void {
  // `force` on every phase. Workroom suppresses toasts because the run ledger
  // already carries run lifecycle — but this is not run lifecycle. It is an
  // app-level, once-per-machine download that nothing records and that
  // spends the user's bandwidth, and Workroom is the surface the app OPENS
  // on. Without the bypass the notice is invisible by default, which is the
  // exact silence this hook exists to end. See ToastForceOption in lib/toast.
  switch (event.phase) {
    case 'consentNeeded':
      // Held until answered: the download waits for this click, and the
      // host asks once per launch. Either button closes it. At the top, so
      // it never covers the Workroom composer.
      showWithAction(
        'Download Chromium?',
        `Charts and PDF export need a one-time ${event.approxMb} MB download from Google. Until then, charts show as placeholders.`,
        'Download',
        () => void allowChartRendererDownload(),
        { label: 'Not now', onClick: () => undefined },
        {
          id: CHART_RENDERER_CONSENT_TOAST_ID,
          force: true,
          duration: Infinity,
          stacked: true,
          position: 'top-center',
        }
      );
      return;
    case 'started':
      showInfo(
        'Setting up chart rendering',
        `Downloading a one-time ${event.approxMb} MB component. Charts appear as placeholders until it finishes — you can keep working.`,
        { id: TOAST_ID, force: true }
      );
      return;
    case 'ready':
      // Same id as the notice above, so "downloading" BECOMES "ready"
      // rather than sitting next to it.
      showSuccess('Chart rendering ready', 'Charts now render in full.', {
        id: TOAST_ID,
        force: true,
      });
      return;
    case 'failed':
      // The user cannot act on "revision 1585606 failed", but they can act
      // on knowing charts are degraded and that it will try again.
      showError(event.detail ?? 'The download did not complete.', 'Chart rendering unavailable', {
        id: TOAST_ID,
        force: true,
      });
  }
}

/** The user's Download: the host starts the download and announces it. */
async function allowChartRendererDownload(): Promise<void> {
  try {
    await api.chromiumAllowDownload();
  } catch (error) {
    showError(error, 'Could not start the download', { id: TOAST_ID, force: true });
  }
}

export function useChartRendererDownload(): void {
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    // The callback is guarded as well as unsubscribed, matching
    // usePtyStatusMonitor. Subscribing is async, so a discarded mount's
    // listener can still be live for a tick after its cleanup ran — under
    // React StrictMode that is every mount, and an unguarded callback
    // toasts twice.
    void tauriListen<ChromiumDownloadEvent>(CHROMIUM_DOWNLOAD_EVENT, (event) => {
      if (cancelled) return;
      announceChartRendererDownload(event);
    }).then((stop) => {
      // The download can finish after this component unmounts; drop the
      // subscription rather than toasting into a torn-down tree.
      if (cancelled) stop();
      else unlisten = stop;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}
