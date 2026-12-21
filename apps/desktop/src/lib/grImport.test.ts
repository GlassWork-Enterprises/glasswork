import type { GrIngestEvent, GrSource } from '@/lib/ipc/research';
import { describe, expect, it } from 'vitest';
import {
  importJobProgressPercent,
  isLargePastedText,
  mergeGrImportEvent,
  parseGrImportJobs,
  parsedFilePaths,
  retryRequestForFailedSource,
  summarizeGrImportJobs,
} from './grImport';

const baseEvent: GrIngestEvent = {
  jobId: 'kjob_1',
  projectId: 'project_1',
  status: 'running',
  progress: 0.25,
  message: 'Indexing file.',
  retryRequest: { projectId: 'project_1', kind: 'file', path: '/tmp/report.pdf' },
};

describe('GR import helpers', () => {
  it('marks active persisted jobs as interrupted and retryable on hydrate', () => {
    const jobs = parseGrImportJobs(JSON.stringify({ kjob_1: baseEvent }), '2026-05-01T12:00:00.000Z');

    expect(jobs.kjob_1.status).toBe('failed');
    expect(jobs.kjob_1.errorCode).toBe('interrupted');
    expect(jobs.kjob_1.canRetry).toBe(true);
    expect(jobs.kjob_1.message).toContain('interrupted');
  });

  it('preserves retry metadata while merging live events', () => {
    const merged = mergeGrImportEvent(baseEvent, {
      ...baseEvent,
      status: 'failed',
      progress: 1,
      message: 'Could not extract PDF.',
      retryRequest: null,
      canRetry: false,
    });

    expect(merged.retryRequest).toEqual(baseEvent.retryRequest);
    expect(merged.canRetry).toBe(false);
    expect(merged.status).toBe('failed');
  });

  it('uses item progress when folder imports report per-file counts', () => {
    expect(
      importJobProgressPercent({
        ...baseEvent,
        totalItems: 10,
        processedItems: 6,
        progress: 0.1,
      })
    ).toBe(60);
  });

  it('summarizes active, failed, and retryable imports', () => {
    const summary = summarizeGrImportJobs([
      baseEvent,
      { ...baseEvent, jobId: 'kjob_2', status: 'failed', canRetry: true },
      { ...baseEvent, jobId: 'kjob_3', status: 'completed' },
    ]);

    expect(summary.active).toBe(1);
    expect(summary.failed).toBe(1);
    expect(summary.completed).toBe(1);
    expect(summary.retryable).toBe(1);
  });

  it('builds retry requests for failed local and URL sources', () => {
    const localSource = {
      id: 'source_1',
      projectId: 'project_1',
      sourceType: 'pdf',
      title: 'Report',
      locator: '/tmp/report.pdf',
      content: '',
      summary: 'Could not extract PDF.',
      status: 'failed',
      createdAt: '2026-05-01T12:00:00.000Z',
      updatedAt: '2026-05-01T12:00:00.000Z',
    } satisfies GrSource;

    expect(retryRequestForFailedSource('project_1', localSource)).toEqual({
      projectId: 'project_1',
      kind: 'file',
      path: '/tmp/report.pdf',
    });

    expect(
      retryRequestForFailedSource('project_1', {
        ...localSource,
        locator: 'https://example.com/source',
      })
    ).toMatchObject({ kind: 'url', url: 'https://example.com/source' });
  });

  it('parses multi-file paths and flags large pasted text', () => {
    expect(parsedFilePaths('/tmp/a.pdf\n\n/tmp/b.docx')).toEqual(['/tmp/a.pdf', '/tmp/b.docx']);
    expect(isLargePastedText('x'.repeat(120_000))).toBe(true);
  });
});
