import { toast, type ExternalToast } from 'sonner';
import { useNavigationStore } from '@/stores/navigationStore';

const SUPPRESSED_WORKROOM_TOAST = 'suppressed-workroom-toast';

/** Workroom keeps failures, progress, and completion inside the run ledger.
 * Duplicating that lifecycle in transient global notifications is noisy and
 * can obscure the composer. Other surfaces retain their current behavior.
 *
 * The gate's subject is RUN LIFECYCLE. An event the ledger does not carry —
 * and never will, because it is not part of any run — is not what this
 * suppresses; see the `force` option on the helpers below. Workroom is the
 * surface the app opens on, so "suppressed here" means "invisible by
 * default", which is the whole cost of getting that distinction wrong. */
export function toastAllowedForCurrentSurface(): boolean {
  return useNavigationStore.getState().activeTab !== 'workroom';
}

/** Bypass the Workroom surface suppression. Three cases qualify, and nothing
 * else does:
 *
 *  1. A failure of a DIRECT user-initiated UI action (e.g. clicking a
 *     transcript chip) whose only feedback channel is this toast — with the
 *     gate applied, the click would fail silently.
 *  2. An APP-LEVEL event the run ledger does not carry and never will,
 *     which spends the user's resources or changes what the app can do —
 *     today, the one-time chart-renderer download.
 *  3. A launch notice about the PREVIOUS session, which no ledger of this
 *     one holds — today, that it quit unexpectedly (lib/crashReports.ts).
 *
 * Run-lifecycle noise (agent progress, completion, run errors) must never
 * set this: that lifecycle lives in the run ledger, which is exactly where
 * a user goes looking for it. */
export interface ToastForceOption {
  force?: boolean;
}

export interface ToastDurationOption {
  /** Milliseconds on screen. `Infinity` holds the toast until it is closed
   * or taken down with {@link dismissToast}, so pass an `id` with it. */
  duration?: number;
}

export type ErrorCategory =
  | 'network'
  | 'auth'
  | 'rate_limit'
  | 'file'
  | 'permission'
  | 'not_found'
  | 'pdf_backend_unavailable'
  | 'disk_full'
  | 'blocked'
  | 'validation'
  | 'unknown';

export function categorizeError(error: unknown): ErrorCategory {
  const message = error instanceof Error ? error.message.toLowerCase() : String(error).toLowerCase();

  if (message === 'gw-import-pdf-backend-unavailable') return 'pdf_backend_unavailable';

  if (
    message.includes('network') ||
    message.includes('connection') ||
    message.includes('unreachable') ||
    message.includes('timeout') ||
    message.includes('econnrefused') ||
    message.includes('enotfound')
  ) return 'network';

  if (
    message.includes('unauthorized') ||
    message.includes('authentication') ||
    message.includes('authorization failed') ||
    message.includes('invalid api key') ||
    /\bauth\b/.test(message) ||
    /\b(?:401|403)\b/.test(message)
  ) return 'auth';

  if (message.includes('rate limit') || message.includes('too many requests') || message.includes('429'))
    return 'rate_limit';

  // Tauri plugin scope denials ("Scoped command argument at position 0 was
  // found, but failed regex validation ...") are app policy refusing an
  // action, not bad user input — they must never surface as 'Invalid input'.
  // Checked before the not_found/file/validation buckets, whose keywords
  // appear inside these messages.
  if (message.includes('scoped command') || message.includes('shell scope'))
    return 'blocked';

  if (message.includes('permission denied') || message.includes('eacces') || message.includes('eperm'))
    return 'permission';

  // Backend missing-file errors ("Exported file no longer exists: …",
  // "Document file does not exist: …") must surface the honest
  // moved-or-deleted copy, not the generic 'file' bucket — a stale
  // transcript chip's Open click is exactly this failure.
  if (
    message.includes('not found') ||
    message.includes('no longer exists') ||
    isMissingFileMessage(message) ||
    message.includes('enoent') ||
    message.includes('no such file')
  )
    return 'not_found';

  if (message.includes('disk full') || message.includes('no space') || message.includes('enospc'))
    return 'disk_full';

  if (message.includes('file') || message.includes('directory') || message.includes('path'))
    return 'file';

  if (message.includes('invalid') || message.includes('validation'))
    return 'validation';

  return 'unknown';
}

/** True when a 'does not exist' message describes a filesystem path rather
 * than an entity ("thread <id> does not exist", "model does not exist" —
 * those must keep their real message via the unknown bucket). Backend
 * missing-file errors are file-shaped: "Document file does not exist: <path>"
 * (artifact_modes), "Document path does not exist: <path>"
 * (artifact_versions), "… working directory does not exist: <path>". Expects
 * an already-lowercased message. */
function isMissingFileMessage(message: string): boolean {
  if (!message.includes('does not exist')) return false;
  return /(?:file|path|directory) does not exist/.test(message) || /[/\\]/.test(message);
}

function getFriendlyMessage(category: ErrorCategory, originalMessage?: string): string {
  const messages: Record<ErrorCategory, string> = {
    network: 'Unable to connect. Please check your internet connection and try again.',
    auth: 'Authentication failed. Please check your API key in Settings.',
    rate_limit: 'Too many requests. Please wait a moment and try again.',
    permission: 'Permission denied. You may not have access to this file or folder.',
    not_found: 'The file or folder was not found. It may have been moved or deleted.',
    pdf_backend_unavailable: 'GlassWork could not start its PDF reader. Restart GlassWork and try again. If the problem persists, check your GlassWork installation.',
    disk_full: 'Not enough disk space. Please free up some space and try again.',
    blocked: 'The app blocked this action.',
    file: 'A file operation failed. Please try again.',
    validation: 'Invalid input. Please check your data and try again.',
    unknown: originalMessage || 'An unexpected error occurred. Please try again.',
  };
  return messages[category];
}

/** Only stable backend-owned codes select this copy; never echo suffixes. */
function dateSystemGuidance(error: unknown): string | undefined {
  const message = error instanceof Error ? error.message : String(error);
  if (message.startsWith('GW-DATE-SYSTEM-1904:')) return "This workbook uses Excel's 1904 date system, which GlassWork cannot yet calculate or export safely. The original was not changed. Use another spreadsheet application or a separately verified compatible copy; do not just toggle the date-system setting.";
  if (message.startsWith('GW-DATE-SYSTEM-UNVERIFIED:')) return 'The workbook date system could not be verified. Editing, calculation and export are paused to protect its dates. Restore the retained original or use another spreadsheet application.';
  return undefined;
}

/** Surface a refused workbook warm-up without changing other warm failures. */
export function showWorkbookDateSystemRefusal(error: unknown): boolean {
  if (!dateSystemGuidance(error)) return false;
  showError(error, 'Workbook paused');
  return true;
}

/** Fixed category guidance; unknown errors use caller-owned copy, never backend text. */
export function describeErrorSafely(error: unknown, unknownMessage: string): string {
  return dateSystemGuidance(error) ?? getFriendlyMessage(categorizeError(error), unknownMessage);
}

export function showSuccess(
  title: string,
  description?: string,
  options?: ToastForceOption & {
    /** Stable toast id, as on {@link showInfo}. Passing the id of an
     * earlier toast REPLACES it — which is how a "working on it" notice
     * becomes its own outcome instead of sitting beside a contradiction. */
    id?: string | number;
  } & ToastDurationOption
): void {
  if (!options?.force && !toastAllowedForCurrentSurface()) return;
  toast.success(title, {
    description,
    ...(options?.id !== undefined ? { id: options.id } : {}),
    ...(options?.duration !== undefined ? { duration: options.duration } : {}),
  });
}

export function showError(
  error: unknown,
  title?: string,
  options?: ToastForceOption & {
    /** Stable toast id, as on {@link showInfo}. */
    id?: string | number;
    /** Fixed operation-specific copy for otherwise unknown errors. */
    unknownMessage?: string;
  }
): void {
  if (!options?.force && !toastAllowedForCurrentSurface()) return;
  const category = categorizeError(error);
  const message = error instanceof Error ? error.message : String(error);
  const friendlyMessage = dateSystemGuidance(error) ?? getFriendlyMessage(category, options?.unknownMessage ?? message);
  toast.error(title || 'Error', {
    description: friendlyMessage,
    duration: 6000,
    ...(options?.id !== undefined ? { id: options.id } : {}),
  });
}

export function showWarning(
  title: string,
  description?: string,
  options?: {
    /** Stable toast id, as on {@link showInfo}. */
    id?: string | number;
  } & ToastDurationOption
): void {
  if (!toastAllowedForCurrentSurface()) return;
  toast.warning(title, {
    description,
    duration: options?.duration ?? 5000,
    ...(options?.id !== undefined ? { id: options.id } : {}),
  });
}

/** Take down a toast shown with an id, such as one held by `duration: Infinity`. */
export function dismissToast(id: string | number): void {
  toast.dismiss(id);
}

export function showInfo(
  title: string,
  description?: string,
  options?: ToastForceOption & {
    /** Stable toast id: repeats (e.g. a held key auto-repeating a chord)
     * replace the existing toast instead of stacking new ones. */
    id?: string | number;
  }
): void {
  if (!options?.force && !toastAllowedForCurrentSurface()) return;
  toast.info(title, { description, ...(options?.id !== undefined ? { id: options.id } : {}) });
}

export function showLoading(title: string, description?: string): string | number {
  if (!toastAllowedForCurrentSurface()) return SUPPRESSED_WORKROOM_TOAST;
  return toast.loading(title, { description });
}

export function dismissLoading(toastId: string | number, title: string, description?: string): void {
  if (toastId === SUPPRESSED_WORKROOM_TOAST) return;
  if (!toastAllowedForCurrentSurface()) {
    toast.dismiss(toastId);
    return;
  }
  toast.success(title, { id: toastId, description });
}

export function loadingError(toastId: string | number, error: unknown, title?: string): void {
  if (toastId === SUPPRESSED_WORKROOM_TOAST) return;
  if (!toastAllowedForCurrentSurface()) {
    toast.dismiss(toastId);
    return;
  }
  const category = categorizeError(error);
  const message = error instanceof Error ? error.message : String(error);
  const friendlyMessage = dateSystemGuidance(error) ?? getFriendlyMessage(category, message);
  toast.error(title || 'Error', { id: toastId, description: friendlyMessage, duration: 6000 });
}

export function showWithAction(
  title: string,
  description: string | undefined,
  actionLabel: string,
  onAction: () => void,
  /** Optional second button (sonner's cancel slot, styled as secondary). It
   *  always closes the toast. */
  secondary?: { label: string; onClick: () => void },
  options?: ToastForceOption &
    ToastDurationOption & {
      /** Stable toast id, as on {@link showInfo}. */
      id?: string | number;
      /** Keep the toast up after the main button, so the second one stays
       *  reachable. */
      keepOpenOnAction?: boolean;
      /** Buttons on a row of their own, for text longer than a line. */
      stacked?: boolean;
      /** Where this toast sits instead of the Toaster's bottom-right, for
       *  a held toast that must not cover the Workroom composer. */
      position?: ExternalToast['position'];
    }
): void {
  if (!options?.force && !toastAllowedForCurrentSurface()) return;
  toast(title, {
    description,
    action: {
      label: actionLabel,
      onClick: (event) => {
        if (options?.keepOpenOnAction) event.preventDefault();
        onAction();
      },
    },
    ...(secondary ? { cancel: { label: secondary.label, onClick: secondary.onClick } } : {}),
    ...(options?.id !== undefined ? { id: options.id } : {}),
    ...(options?.duration !== undefined ? { duration: options.duration } : {}),
    ...(options?.position ? { position: options.position } : {}),
    ...(options?.stacked ? { classNames: { toast: 'flex-wrap', content: 'basis-full' } } : {}),
  });
}
