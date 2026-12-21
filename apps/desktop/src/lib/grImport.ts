import type { GrIngestEvent, GrIngestRequest, GrSource } from '@/lib/ipc/research';
export type GrIngestionJobRecord = GrIngestEvent & {
  createdAt?: string;
  updatedAt?: string;
  dismissed?: boolean;
};

const MAX_PERSISTED_IMPORT_JOBS = 75;
const LARGE_TEXT_CHARS = 120_000;
const LARGE_FOLDER_ITEMS = 25;

const terminalStatuses = new Set<GrIngestEvent['status']>(['completed', 'failed', 'cancelled']);

function nowIso() {
  return new Date().toISOString();
}

function basename(value: string | null | undefined) {
  const text = value?.trim();
  if (!text) return '';
  const clean = text.replace(/[/\\]+$/, '');
  return clean.split(/[/\\]/).pop() || clean;
}

export function parseGrImportJobs(raw: string | null, now = nowIso()): Record<string, GrIngestionJobRecord> {
  if (!raw) return {};
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== 'object') return {};
    return Object.fromEntries(
      Object.entries(parsed as Record<string, GrIngestionJobRecord>)
        .filter(([, job]) => job?.jobId && job?.projectId && job?.status)
        .map(([jobId, job]) => {
          if (job.status === 'queued' || job.status === 'running') {
            return [
              jobId,
              {
                ...job,
                status: 'failed',
                stage: 'interrupted',
                errorCode: 'interrupted',
                message: 'Import was interrupted before completion. Retry to continue.',
                canRetry: Boolean(job.retryRequest),
                updatedAt: now,
              },
            ];
          }
          return [jobId, job];
        })
    );
  } catch {
    return {};
  }
}

export function serializeGrImportJobs(jobs: Record<string, GrIngestionJobRecord>) {
  const entries = Object.entries(jobs)
    .filter(([, job]) => !job.dismissed)
    .sort(([, a], [, b]) => (b.updatedAt ?? b.createdAt ?? '').localeCompare(a.updatedAt ?? a.createdAt ?? ''))
    .slice(0, MAX_PERSISTED_IMPORT_JOBS);
  return JSON.stringify(Object.fromEntries(entries));
}

export function mergeGrImportEvent(
  previous: GrIngestionJobRecord | undefined,
  event: GrIngestEvent,
  now = nowIso()
): GrIngestionJobRecord {
  return {
    ...previous,
    ...event,
    retryRequest: event.retryRequest ?? previous?.retryRequest ?? null,
    canRetry: event.canRetry ?? previous?.canRetry ?? false,
    createdAt: previous?.createdAt ?? now,
    updatedAt: now,
    dismissed: false,
  };
}

export function isActiveImportJob(job: GrIngestionJobRecord) {
  return job.status === 'queued' || job.status === 'running';
}

export function isFinishedImportJob(job: GrIngestionJobRecord) {
  return terminalStatuses.has(job.status);
}

export function importJobProgressPercent(job: GrIngestionJobRecord) {
  const eventProgress = Number.isFinite(job.progress) ? job.progress : 0;
  const itemProgress =
    typeof job.totalItems === 'number' && job.totalItems > 0 && typeof job.processedItems === 'number'
      ? job.processedItems / job.totalItems
      : eventProgress;
  return Math.max(0, Math.min(100, Math.round(Math.max(eventProgress, itemProgress) * 100)));
}

export function importJobTitle(job: GrIngestionJobRecord) {
  return (
    job.sourceTitle ||
    job.source?.title ||
    job.retryRequest?.title ||
    basename(job.retryRequest?.path) ||
    basename(job.retryRequest?.folderPath) ||
    job.retryRequest?.url ||
    'Grounded Research import'
  );
}

export function importJobKindLabel(job: GrIngestionJobRecord) {
  switch (job.retryRequest?.kind) {
    case 'text':
      return 'Pasted text';
    case 'url':
      return 'URL';
    case 'file':
      return 'File';
    case 'folder':
      return 'Folder';
    default:
      return job.source?.sourceType || 'Source';
  }
}

export function importJobStageLabel(job: GrIngestionJobRecord) {
  if (job.status === 'queued') return 'Queued';
  if (job.status === 'completed') return 'Complete';
  if (job.status === 'cancelled') return 'Cancelled';
  if (job.status === 'failed') {
    if (job.errorCode === 'interrupted') return 'Interrupted';
    return job.errorCode ? `Failed: ${job.errorCode}` : 'Failed';
  }
  if (job.stage) return job.stage.replace(/_/g, ' ');
  return 'Running';
}

export function importJobDetail(job: GrIngestionJobRecord) {
  const parts: string[] = [];
  if (job.totalItems && job.processedItems !== undefined) {
    parts.push(`${job.processedItems}/${job.totalItems} files`);
  }
  if (job.retryRequest?.path) parts.push(job.retryRequest.path);
  if (job.retryRequest?.folderPath) parts.push(job.retryRequest.folderPath);
  if (job.retryRequest?.url) parts.push(job.retryRequest.url);
  return parts.join(' · ');
}

export function isLargeImportJob(job: GrIngestionJobRecord) {
  return Boolean(
    job.retryRequest?.kind === 'folder' ||
      (job.totalItems ?? 0) >= LARGE_FOLDER_ITEMS ||
      (job.retryRequest?.text?.length ?? 0) >= LARGE_TEXT_CHARS ||
      (job.source?.content?.length ?? 0) >= LARGE_TEXT_CHARS
  );
}

export function summarizeGrImportJobs(jobs: GrIngestionJobRecord[]) {
  const visible = jobs.filter((job) => !job.dismissed);
  const active = visible.filter(isActiveImportJob);
  const failed = visible.filter((job) => job.status === 'failed');
  const completed = visible.filter((job) => job.status === 'completed');
  const cancelled = visible.filter((job) => job.status === 'cancelled');
  const retryable = failed.filter((job) => job.canRetry && job.retryRequest);
  const progress = active.length
    ? Math.round(active.reduce((sum, job) => sum + importJobProgressPercent(job), 0) / active.length)
    : completed.length && !failed.length
      ? 100
      : 0;

  return {
    total: visible.length,
    active: active.length,
    failed: failed.length,
    completed: completed.length,
    cancelled: cancelled.length,
    retryable: retryable.length,
    progress,
  };
}

export function retryRequestForFailedSource(
  projectId: string,
  source: GrSource
): GrIngestRequest | null {
  if (!['failed', 'cancelled'].includes(source.status)) return null;
  const locator = source.locator.trim();
  if (!locator) return null;
  if (/^https?:\/\//i.test(locator)) {
    return { projectId, kind: 'url', url: locator, title: source.title };
  }
  if (locator.startsWith('cloud:') || locator.startsWith('manual:')) {
    return null;
  }
  // Pasted notes materialize as .md files, so their locator is a real path
  // — but retrying them as a file source would change their type. Re-run
  // them as text from the stored content instead.
  if (source.sourceType === 'note') {
    const text = source.content?.trim();
    return text ? { projectId, kind: 'text', text, title: source.title } : null;
  }
  return { projectId, kind: 'file', path: locator };
}

export function parsedFilePaths(input: string) {
  return input
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

export function isLargePastedText(text: string) {
  return text.length >= LARGE_TEXT_CHARS;
}

export function formatImportSize(charCount: number) {
  if (charCount >= 1_000_000) return `${(charCount / 1_000_000).toFixed(1)}M chars`;
  if (charCount >= 1_000) return `${Math.round(charCount / 1_000)}k chars`;
  return `${charCount} chars`;
}
