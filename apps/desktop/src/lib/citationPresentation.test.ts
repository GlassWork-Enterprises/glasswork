import { describe, expect, it } from 'vitest';
import {
  citationOutputTabForCitation,
  citationOutputTabFromInspection,
} from '@/lib/citationPresentation';
import type { ConversationCitationInspection } from '@/lib/services/conversationService';

describe('citation presentation', () => {
  it('prefers the immutable inspected passage over mutable source metadata', () => {
    const inspection: ConversationCitationInspection = {
      citation: {
        id: 'citation-1',
        runId: 'run-1',
        assistantMessageId: 'message-1',
        sourceRefId: 'source-1',
        displayNumber: 1,
        quote: 'The captured figure is 42.',
        sourceOffsetStart: 43,
        sourceOffsetEnd: 68,
        metadata: {
          passageText: 'A later citation metadata value.',
          claimText: 'The figure is 42.',
        },
      },
      source: {
        id: 'source-1',
        projectId: null,
        threadId: 'thread-1',
        sourceType: 'connector',
        title: 'Quarterly metrics',
        uri: 'connector://analytics/get_metrics/call-1',
        trustedState: 'trusted',
        metadata: { passageText: 'The connector object changed later.' },
      },
      passageText: 'The immutable retrieval snapshot says the captured figure is 42.',
      excerpt: 'The captured figure is 42.',
      claimText: 'The figure is 42.',
      anchorKind: 'chunk',
      anchorLabel: 'Result 3',
      capturedAt: '2026-07-10T12:00:00Z',
      snapshotHash: 'abcdef1234567890',
    };

    const tab = citationOutputTabFromInspection(inspection);

    expect(tab.kind).toBe('source');
    if (tab.kind !== 'source') throw new Error('expected a source tab');
    expect(tab.passageText).toBe(
      'The immutable retrieval snapshot says the captured figure is 42.',
    );
    expect(tab.claimText).toBe('The figure is 42.');
    expect(tab.sourceOffsetStart).toBe(43);
    expect(tab.sourceOffsetEnd).toBe(68);
    expect(tab.anchorLabel).toBe('Result 3');
    expect(tab).not.toHaveProperty('sourceMeta');
  });

  it('keeps a repeated legacy citation number bound to its persisted anchor', () => {
    const inspection: ConversationCitationInspection = {
      citation: {
        id: 'citation-2',
        runId: 'run-1',
        assistantMessageId: 'message-1',
        sourceRefId: 'source-2',
        displayNumber: 2,
        quote: 'Shock is an immediate reaction to loss.',
        locationLabel: 'https://example.com/grief',
        sourceOffsetStart: 0,
        sourceOffsetEnd: 39,
        metadata: { claimText: 'Shock is an immediate reaction to loss.' },
      },
      source: {
        id: 'source-2',
        projectId: null,
        threadId: 'thread-1',
        sourceType: 'web',
        title: 'Stages of grief',
        uri: 'https://example.com/grief',
        trustedState: 'captured',
        metadata: {},
      },
      passageText: 'Shock is an immediate reaction to loss. Bargaining dwells on what-if scenarios to regain a sense of control.',
      excerpt: 'Shock is an immediate reaction to loss.',
      claimText: 'Shock is an immediate reaction to loss.',
      anchorLabel: 'https://example.com/grief',
    };

    const tab = citationOutputTabFromInspection(
      inspection,
      null,
      null,
      'Bargaining dwells on what-if scenarios to regain a sense of control.'
    );

    expect(tab.kind).toBe('source');
    if (tab.kind !== 'source') throw new Error('expected a source tab');
    expect(tab.claimText).toContain('Shock');
    expect(tab.sourceOffsetStart).toBe(0);
    expect(tab.sourceOffsetEnd).toBe(39);
    expect(tab.anchorLabel).toBeNull();
  });

  it('preserves an exact live spreadsheet target for Workbench handoff', () => {
    const inspection: ConversationCitationInspection = {
      citation: {
        id: 'citation-sheet',
        runId: 'run-1',
        assistantMessageId: 'message-1',
        sourceRefId: 'source-sheet',
        displayNumber: 1,
        quote: 'display_value: 1',
        metadata: { sheetName: '2026 Projections', cellRef: 'B2' },
      },
      source: {
        id: 'source-sheet',
        projectId: 'project-1',
        threadId: 'thread-1',
        sourceType: 'spreadsheet',
        title: 'Revenue.xlsx',
        uri: '/tmp/Revenue.xlsx',
        trustedState: 'trusted',
        metadata: { modelId: 'model-1' },
      },
      passageText: '2026 Projections!B2 | display_value: 1',
      excerpt: 'display_value: 1',
      anchorKind: 'spreadsheet_cell',
      anchorLabel: '2026 Projections!B2',
    };

    const tab = citationOutputTabFromInspection(inspection);

    expect(tab).toMatchObject({
      kind: 'source',
      modelId: 'model-1',
      sheetName: '2026 Projections',
      cellRef: 'B2',
    });
  });

  it('opens the canonical page when persisted citation inspection falls back', async () => {
    const tab = await citationOutputTabForCitation({
      citation: {
        id: 'missing-citation',
        sourceId: 'source-1',
        sourceTitle: 'Jannik Sinner',
        location: 'https://en.wikipedia.org/wiki/Jannik_Sinner chunk 7',
        anchorKind: 'chunk',
        anchorLabel: 'Chunk 7',
        excerpt: 'Jannik Sinner was born on 16 August 2001.',
      },
    });

    expect(tab).toMatchObject({
      kind: 'source',
      sourceUri: 'https://en.wikipedia.org/wiki/Jannik_Sinner',
      anchorLabel: 'Chunk 7',
    });
  });
});
