import { describe, expect, it } from 'vitest';
import type { ToolCallRecord } from '@/lib/ipc/agent';
import type { ConversationRunEvent } from '@/lib/services/conversationService';
import type {
  WorkroomRunActivityEvent,
  WorkroomRunLane,
} from '@/stores/surfaceSessionStore';
import { agentSessionToRunLog, ITERATION_BUDGET_NOTICE_PHASE, runEventsToRunLog } from './runEventPresentation';
import { emptyAgentSession } from '@/stores/agentStore';
import type { ServiceUsage } from '@/stores/agent/types';
import {
  presentRunActivity,
  technicalDetailsForRow,
  technicalPresentationForRow,
} from './runActivityPresentation';

const lane: WorkroomRunLane = {
  sessionId: 'workroom:thread-1',
  threadKey: 'workroom:thread-1',
  label: 'Workroom run',
  runMode: 'work',
  startedAt: 1_000,
};

function event(partial: Partial<ConversationRunEvent>): ConversationRunEvent {
  return {
    id: 'event-1',
    runId: 'run-1',
    threadId: 'thread-1',
    sequence: 1,
    eventType: 'tool_call',
    summary: 'Started tool',
    detail: {},
    startedAt: '2026-08-01T12:00:00.000Z',
    status: 'running',
    ...partial,
  };
}

describe('typed run activity presentation', () => {
  it.each(['prepared', 'running', 'interrupted', 'cancelled', 'unknown'])('does not invent durable results for a %s tool record', (status) => {
    const row = presentRunActivity([{
      id: 'attempt', label: 'Interrupted shell — effects unconfirmed', category: 'command',
      tone: 'warning', timestamp: 1, sourceEventIds: ['attempt'],
    }], { running: false }).rows[0];
    const technical = technicalPresentationForRow(row, [{
      id: 'call', runId: 'run', eventId: 'attempt', toolName: 'shell', status,
      inputSummary: 'proposed command', inputJson: { command: 'printf synthetic > result.txt' },
      outputSummary: null, outputJson: null,
      startedAt: '2026-08-01T12:00:00.000Z', finishedAt: null,
    }]);
    expect(technical.evidence).toEqual([]);
    expect(technical.rawDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ label: 'Arguments', value: expect.stringContaining('printf synthetic') }),
    ]));
  });

  it.each([
    ['review', 'text_edit', {}, 'edit'],
    ['review', 'apply_docx_edits', {}, 'edit'],
    ['review', 'verify_docx_edits', {}, undefined],
    ['command', 'shell', { command: 'cat image.png' }, 'command'],
    ['read', 'inspect', { target: '/tmp/chart.png' }, 'image'],
    ['read', 'inspect_pdf', { request: { type: 'render' } }, 'image'],
    ['read', 'file_read', { path: '/tmp/README.md' }, 'read'],
    ['read', 'inspect', { target: '/tmp/report.docx' }, 'read'],
  ] as const)('selects an activity icon from %s/%s metadata', (category, tool, input, icon) => {
    const result = presentRunActivity([{
      id: 'operation', label: 'Operation', category, tone: 'success', timestamp: 1,
      technicalDetails: [
        { kind: 'tool', label: 'Tool', value: tool },
        { kind: 'arguments', label: 'Arguments', value: JSON.stringify(input) },
      ],
    }], { running: false });
    expect(result.rows[0].icon).toBe(icon);
  });

  it('keeps read icons when historical arguments are truncated', () => {
    const result = presentRunActivity([{
      id: 'read', label: 'Read file', category: 'read', tone: 'success', timestamp: 1,
      technicalDetails: [{ kind: 'arguments', label: 'Arguments', value: '{"target":' }],
    }], { running: false });
    expect(result.rows[0].icon).toBe('read');
  });

  it('retains live Python completions and their evidence exactly as replay does', () => {
    const steps = [1, 2, 3].flatMap((index) => [
      { type: 'tool_execution_start' as const, toolName: 'python',
        toolInput: JSON.stringify({ code: `print(${index})` }), timestamp: 1_000 + index * 100 },
      { type: 'tool_execution_end' as const, toolName: 'python',
        toolInput: JSON.stringify({ code: `print(${index})` }), toolResult: `result ${index}`,
        durationMs: 20 + index, timestamp: 1_050 + index * 100 },
    ]);
    const durable = steps.map((step, index) => event({
      id: `python-${index}`, sequence: index + 1, groupId: `call-${Math.floor(index / 2)}`,
      eventType: step.type === 'tool_execution_start' ? 'tool_call' : 'tool_result',
      startedAt: new Date(step.timestamp).toISOString(),
      status: step.type === 'tool_execution_start' ? 'running' : 'complete',
      detail: { toolName: 'python', inputPreview: step.toolInput,
        phase: step.type === 'tool_execution_start' ? 'started' : 'finished',
        resultPreview: step.toolResult, durationMs: step.durationMs },
    }));
    for (const log of [
      agentSessionToRunLog({ ...emptyAgentSession(), steps }, lane, 'running'),
      runEventsToRunLog(durable, lane, 'running'),
    ]) {
      const rows = presentRunActivity(log!.events, { running: true, currentStatus: 'Thinking...' }).rows;
      expect(rows).toHaveLength(1);
      expect(rows[0]).toMatchObject({ kind: 'milestone', label: 'Ran Python', state: 'success' });
      expect(rows[0].technicalDetails.filter((detail) => detail.kind === 'result').map((detail) => detail.value))
        .toEqual(['result 1', 'result 2', 'result 3']);
      expect(rows[0].technicalDetails.filter((detail) => detail.kind === 'duration').map((detail) => detail.value))
        .toEqual(['21ms', '22ms', '23ms']);
    }
  });

  it('shows an unsaved history warning without presenting it as a model retry', () => {
    const label = "GlassWork could not save part of this run's activity.";
    const log = agentSessionToRunLog({
      ...emptyAgentSession(), steps: [{
        type: 'progress', phase: 'ledger_write_failed', content: label, timestamp: 1_100,
      }],
    }, lane, 'running');
    const row = presentRunActivity(log?.events ?? [], { running: true }).rows[0];
    expect(row).toMatchObject({ label, state: 'warning' });
    expect(row.technicalDetails.some(detail => detail.kind === 'retry')).toBe(false);
  });

  it('shows budget notices as visible cautions in live and replayed activity without retry framing', () => {
    // Presentation depends on the typed phase, not the wording or numbers.
    const notice = 'The configured turn limit is approaching.\nPreserve the requested scope and finish the remaining work.';
    const session = { ...emptyAgentSession(), steps: [{
      type: 'progress' as const, phase: ITERATION_BUDGET_NOTICE_PHASE,
      content: notice, timestamp: 1_100,
    }] };
    const durable = [event({
      id: 'budget-notice', eventType: 'progress', status: 'complete',
      summary: 'The configured turn limit is approaching.',
      detail: { phase: ITERATION_BUDGET_NOTICE_PHASE, contentPreview: notice },
    })];
    for (const log of [agentSessionToRunLog(session, lane, 'running'), runEventsToRunLog(durable, lane, 'running')]) {
      for (const running of [true, false]) {
        const rows = presentRunActivity([
          { id: 'before', category: 'thinking', label: 'Thinking', fullText: 'Earlier reasoning', timestamp: 1_000 },
          ...log!.events,
          { id: 'after', category: 'thinking', label: 'Thinking', fullText: 'Later reasoning', timestamp: 1_200 },
        ], { running }).rows;
        expect(rows.map((row) => row.kind)).toEqual(['reasoning', 'milestone', 'reasoning']);
        expect(rows[1]).toMatchObject({
          label: 'Run nearing its turn limit', state: 'warning',
          details: [{ kind: 'outcome', text: notice }],
        });
        expect(rows[1].thinkingText).toBeUndefined();
        expect(rows[1].nextStep).toBeUndefined();
        expect(rows[1].technicalDetails.some((detail) => detail.kind === 'retry' || detail.label === 'Retry')).toBe(false);
      }
    }
    const retry = presentRunActivity([{
      id: 'retry', category: 'progress', progressPhase: 'provider_retry',
      label: 'Provider overloaded — retried', tone: 'warning', timestamp: 1_300,
    }], { running: true }).rows[0];
    expect(retry.label).toBe('Recovered from a temporary model issue');
    expect(retry.technicalDetails).toContainEqual(expect.objectContaining({ kind: 'retry', label: 'Retry' }));
  });

  it('shows service receipts and partial subtotal as milestones through live and durable reducers', () => {
    const receipts: ServiceUsage[] = [
      { provider: 'kimi', service: 'search_pro', usageStatus: 'estimated', estimatedCostUsd: 0.003 },
      { provider: 'zai', service: 'search-prime', usageStatus: 'unknown', estimatedCostUsd: null },
    ];
    const session = { ...emptyAgentSession(), steps: receipts.map((serviceUsage, index) => ({
      type: 'service_usage' as const, serviceUsage, timestamp: 1_100 + index,
    })) };
    const durable = receipts.map((usage, index) => event({
      id: `usage-${index}`, eventType: 'service_usage', detail: { toolName: 'search', usage },
      status: usage.usageStatus === 'unknown' ? 'warning' : 'complete',
      startedAt: new Date(1_100 + index).toISOString(),
    }));
    for (const log of [agentSessionToRunLog(session, lane, 'done'), runEventsToRunLog(durable, lane, 'done')]) {
      const rows = presentRunActivity(log!.events, { running: false }).rows;
      expect(rows).toHaveLength(3);
      expect(rows.map((row) => [row.kind, row.state, row.label])).toEqual([
        ['milestone', 'success', 'kimi search_pro: $0.003 estimated'],
        ['milestone', 'warning', 'zai search-prime: cost unknown'],
        ['milestone', 'warning', 'Service subtotal: cost unknown; partial estimate $0.003'],
      ]);
      expect(rows[1].details.map((detail) => detail.text)).toContain('The service may have charged. This amount is not included as zero.');
      expect(rows.flatMap((row) => row.technicalDetails).some((detail) => detail.kind === 'retry')).toBe(false);
      expect(rows.every((row) => row.thinkingText === undefined)).toBe(true);
    }
  });

  it('aggregates repeated calls that served the same spreadsheet review', () => {
    const events: ConversationRunEvent[] = [1, 2].flatMap((sequence) => [
      event({
        id: `inspect-start-${sequence}`,
        sequence: sequence * 2 - 1,
        groupId: `inspect-${sequence}`,
        detail: {
          phase: 'started',
          toolName: 'inspect',
          inputPreview: JSON.stringify({
            target: 'model.xlsx!depreciation schedule!A1:H40',
            request: { type: 'summary' },
          }),
        },
      }),
      event({
        id: `inspect-end-${sequence}`,
        sequence: sequence * 2,
        eventType: 'tool_result',
        summary: 'Finished inspect',
        groupId: `inspect-${sequence}`,
        detail: {
          phase: 'finished',
          toolName: 'inspect',
          resultPreview: `review ${sequence} complete`,
          durationMs: 40 + sequence,
        },
        status: 'complete',
      }),
    ]);

    const log = runEventsToRunLog(events, lane, 'done', 2_000);
    const presentation = presentRunActivity(log?.events ?? [], { running: false });

    expect(presentation.rows).toHaveLength(1);
    expect(presentation.rows[0]).toMatchObject({
      label: 'Reviewed the depreciation schedule',
      state: 'success',
    });
    expect(presentation.rows[0].sourceEventIds).toEqual([
      'inspect-start-1',
      'inspect-end-1',
      'inspect-start-2',
      'inspect-end-2',
    ]);
    expect(presentation.rows[0].technicalDetails.filter((detail) => detail.kind === 'result'))
      .toHaveLength(2);
  });

  it.each(['error', 'warning'] as const)(
    'preserves a preceding %s when the same action succeeds on retry',
    (tone) => {
      const firstAttemptLabel = tone === 'error'
        ? 'Couldn’t review the history'
        : 'Reviewed only part of the history';
      const presentation = presentRunActivity([
        {
          id: 'history-first-attempt',
          category: 'read',
          tone,
          label: firstAttemptLabel,
          timestamp: 1_100,
          aggregationKey: 'inspect:query:history',
          nextStep: 'Correct the query, then try again.',
          sourceEventIds: ['history-first-start', 'history-first-end'],
          technicalDetails: [{
            kind: 'error',
            label: 'Query issue',
            value: 'Table with name history does not exist.',
            sourceEventId: 'history-first-end',
          }],
        },
        {
          id: 'history-retry',
          category: 'read',
          tone: 'success',
          label: 'Reviewed the history',
          timestamp: 1_200,
          aggregationKey: 'inspect:query:history',
          narrativeDetails: ['Returned 122 matching row(s).'],
          sourceEventIds: ['history-retry-start', 'history-retry-end'],
          technicalDetails: [{
            kind: 'result',
            label: 'Query result',
            value: '122 rows',
            sourceEventId: 'history-retry-end',
          }],
        },
      ], { running: false });

      expect(presentation.rows).toHaveLength(2);
      const [firstAttempt, retry] = presentation.rows;
      expect(firstAttempt).toMatchObject({
        label: firstAttemptLabel,
        state: tone,
        sourceEventIds: ['history-first-start', 'history-first-end'],
      });
      expect(firstAttempt.technicalDetails).toContainEqual(expect.objectContaining({
        kind: 'error',
        sourceEventId: 'history-first-end',
      }));
      expect(firstAttempt.nextStep).toBe(tone === 'error'
        ? 'Correct the query, then try again.'
        : undefined);
      expect(retry).toMatchObject({
        label: 'Reviewed the history',
        state: 'success',
        details: [{ kind: 'outcome', text: 'Returned 122 matching row(s).' }],
        sourceEventIds: ['history-retry-start', 'history-retry-end'],
      });
      expect(retry.nextStep).toBeUndefined();
      expect(retry.technicalDetails).toContainEqual(expect.objectContaining({
        kind: 'result',
        sourceEventId: 'history-retry-end',
      }));
      expect(retry.technicalDetails.some((detail) => detail.kind === 'error')).toBe(false);
    },
  );

  it('presents a failed user action with a next step and keeps the detailed error technical', () => {
    const log = runEventsToRunLog([
      event({
        id: 'edit-start',
        groupId: 'edit-1',
        detail: {
          phase: 'started',
          toolName: 'spreadsheet_edit',
          inputPreview: JSON.stringify({
            target: 'forecast.xlsx',
            operations: [{ type: 'set_cells', sheet_name: 'SG&A breakdown', cells: [] }],
          }),
        },
      }),
      event({
        id: 'edit-end',
        sequence: 2,
        eventType: 'tool_result',
        groupId: 'edit-1',
        summary: 'Finished spreadsheet_edit',
        detail: {
          phase: 'finished',
          toolName: 'spreadsheet_edit',
          resultPreview: 'Formula reference is invalid in G42',
          isError: true,
          durationMs: 95,
        },
        status: 'failed',
      }),
    ], lane, 'failed', 2_000);
    const [row] = presentRunActivity(log?.events ?? [], { running: false }).rows;

    expect(row.label).toBe('Couldn’t update the SG&A breakdown');
    expect(row.nextStep).toBe('Correct the target or input, then try the action again.');
    expect(row.technicalDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'tool', value: 'spreadsheet_edit' }),
      expect.objectContaining({ kind: 'arguments', value: expect.stringContaining('SG&A breakdown') }),
      expect.objectContaining({ kind: 'duration', value: '95ms' }),
      expect.objectContaining({ kind: 'error', value: 'Formula reference is invalid in G42' }),
    ]));
  });

  it('keeps contiguous provider reasoning together while deduplicating waiting/model rows', () => {
    const firstReasoning = 'I should inspect the intermediate assumptions.';
    const secondReasoning = 'Next I will reconcile the totals before writing the answer.';
    const presentation = presentRunActivity([
      {
        id: 'thinking-1',
        label: 'Thinking',
        category: 'thinking',
        fullText: firstReasoning,
        detail: firstReasoning,
        timestamp: 1_100,
      },
      {
        id: 'model-1',
        label: 'Asked model for next step',
        category: 'model',
        timestamp: 1_110,
      },
      {
        id: 'approval-1',
        label: 'Waiting for approval: spreadsheet edit',
        category: 'review',
        tone: 'warning',
        timestamp: 1_120,
      },
      {
        id: 'thinking-2',
        label: 'Thinking',
        category: 'thinking',
        fullText: secondReasoning,
        detail: secondReasoning,
        timestamp: 1_130,
      },
    ], {
      running: true,
      currentStatus: 'Waiting for approval: spreadsheet_edit',
    });

    expect(presentation.rows).toEqual([
      expect.objectContaining({
        kind: 'reasoning',
        label: 'Thinking',
        thinkingText: `${firstReasoning}\n\n${secondReasoning}`,
      }),
    ]);
    expect(presentation.current?.label).toBe('Waiting for your approval');
    expect(presentRunActivity([], {
      running: true,
      currentStatus: 'OpenAI accepted the request; waiting for the first model output...',
    }).current?.label).toBe('Waiting for the model…');
  });

  it('lets visible reasoning own the Thinking status instead of duplicating it', () => {
    const presentation = presentRunActivity([{
      id: 'thinking-1',
      label: 'Thinking',
      category: 'thinking',
      fullText: 'I will inspect the workbook first.',
      detail: 'I will inspect the workbook first.',
      timestamp: 1_100,
    }], {
      running: true,
      currentStatus: 'Thinking...',
    });

    expect(presentation.rows).toHaveLength(1);
    expect(presentation.rows[0].kind).toBe('reasoning');
    expect(presentation.current).toBeUndefined();
  });

  it('combines contiguous reasoning from durable model turns without shortening it', () => {
    const first = 'I will inspect every worksheet before changing the model.';
    const second = 'I found the mismatch and will verify the repaired formulas and balances.';
    const log = runEventsToRunLog([
      event({
        id: 'reasoning-1',
        eventType: 'thinking',
        summary: 'Model reasoning',
        detail: { reasoning: first },
        status: 'complete',
      }),
      event({
        id: 'reasoning-2',
        sequence: 2,
        eventType: 'thinking',
        summary: 'Model reasoning',
        detail: { reasoning: second },
        status: 'complete',
      }),
    ], lane, 'done', 2_000);

    const reasoningRows = presentRunActivity(log?.events ?? [], { running: false })
      .rows.filter((row) => row.kind === 'reasoning');
    expect(reasoningRows).toHaveLength(1);
    expect(reasoningRows[0].thinkingText).toBe(`${first}\n\n${second}`);
  });

  it('places separate Thinking runs around user actions in ledger order', () => {
    const presentation = presentRunActivity([
      {
        id: 'thinking-before',
        label: 'Thinking',
        category: 'thinking',
        fullText: 'I will inspect the balance sheet first.',
        timestamp: 1_100,
      },
      {
        id: 'inspect',
        label: 'Reviewed the BS YTD 2026 Aug',
        category: 'read',
        tone: 'success',
        aggregationKey: 'inspect:summary:bs ytd 2026 aug',
        timestamp: 1_200,
      },
      {
        id: 'thinking-after',
        label: 'Thinking',
        category: 'thinking',
        fullText: 'The hardcoded zero explains the mismatch.',
        timestamp: 1_300,
      },
    ], { running: true, currentStatus: 'Thinking...' });

    expect(presentation.rows.map((row) => [row.kind, row.label])).toEqual([
      ['reasoning', 'Thinking'],
      ['milestone', 'Reviewed the BS YTD 2026 Aug'],
      ['reasoning', 'Thinking'],
    ]);
    expect(presentation.rows[0]).toMatchObject({
      state: 'success',
      thinkingText: 'I will inspect the balance sheet first.',
    });
    expect(presentation.rows[2]).toMatchObject({
      state: 'active',
      thinkingText: 'The hardcoded zero explains the mismatch.',
    });
    expect(presentation.current).toBeUndefined();
  });

  it('does not aggregate matching actions across an intervening Thinking run', () => {
    const action = (id: string, timestamp: number): WorkroomRunActivityEvent => ({
      id,
      label: 'Reviewed the BS YTD 2026 Aug',
      category: 'read',
      tone: 'success',
      aggregationKey: 'inspect:summary:bs ytd 2026 aug',
      sourceEventIds: [id],
      timestamp,
    });
    const presentation = presentRunActivity([
      action('inspect-1', 1_100),
      {
        id: 'thinking-between',
        label: 'Thinking',
        category: 'thinking',
        fullText: 'I need to inspect a narrower range.',
        timestamp: 1_200,
      },
      action('inspect-2', 1_300),
    ], { running: false });

    expect(presentation.rows.map((row) => row.kind)).toEqual([
      'milestone',
      'reasoning',
      'milestone',
    ]);
    expect(presentation.rows[0].sourceEventIds).toEqual(['inspect-1']);
    expect(presentation.rows[2].sourceEventIds).toEqual(['inspect-2']);
  });

  it('folds model progress into Thinking while omitting infrastructure waits', () => {
    const presentation = presentRunActivity([
      {
        id: 'waiting',
        label: 'OpenAI accepted the request; waiting for the first model output...',
        category: 'progress',
        progressPhase: 'model_waiting',
        timestamp: 1_100,
      },
      {
        id: 'progress-1',
        label: 'The workbook is accessible and the YTD sheets are populated.',
        category: 'progress',
        progressPhase: 'diagnosing',
        timestamp: 1_200,
      },
      {
        id: 'progress-2',
        label: 'The cause is confirmed: the balance sheet uses a hardcoded zero.',
        category: 'progress',
        progressPhase: 'diagnosing',
        timestamp: 1_300,
      },
    ], { running: true, currentStatus: 'Thinking...' });

    expect(presentation.rows).toHaveLength(1);
    expect(presentation.rows[0]).toMatchObject({
      kind: 'reasoning',
      thinkingText: [
        'The workbook is accessible and the YTD sheets are populated.',
        'The cause is confirmed: the balance sheet uses a hardcoded zero.',
      ].join('\n\n'),
    });
    expect(presentation.rows[0].thinkingText).not.toContain('OpenAI accepted');
    expect(presentation.current).toBeUndefined();
  });

  it('keeps user-facing action detail separate from immutable technical evidence', () => {
    const [row] = presentRunActivity([{
      id: 'inspect-1',
      label: 'Reviewed the BS YTD 2026 Aug',
      category: 'read',
      tone: 'success',
      timestamp: 1_100,
      detail: 'Found the hardcoded zero that caused the balance mismatch.',
      narrativeDetails: ['Compared the balance-sheet formulas with the source schedule.'],
      sourceEventIds: ['inspect-1'],
      technicalDetails: [{ kind: 'tool', label: 'Tool', value: 'inspect' }],
    }], { running: false }).rows;

    expect(row.details.map((detail) => detail.text)).toEqual([
      'Found the hardcoded zero that caused the balance mismatch.',
      'Compared the balance-sheet formulas with the source schedule.',
    ]);
    expect(row.technicalDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'tool', value: 'inspect' }),
      expect.objectContaining({ label: 'Ledger event', value: 'inspect-1' }),
    ]));
    expect(row.technicalDetails.map((detail) => detail.value))
      .not.toContain('Found the hardcoded zero that caused the balance mismatch.');
  });

  it('uses tool-owned workbook names and keeps opaque ids only in Technical details', () => {
    const resourceId = '4ac89f71fd78467c89f42cd053ca55e9';
    const log = runEventsToRunLog([
      event({
        id: 'inspect-start',
        groupId: 'inspect-1',
        detail: {
          phase: 'started',
          toolName: 'inspect',
          inputPreview: JSON.stringify({
            target: resourceId,
            request: { type: 'summary', sheet: 'BS YTD 2026 Aug' },
          }),
        },
      }),
      event({
        id: 'inspect-end',
        sequence: 2,
        eventType: 'tool_result',
        groupId: 'inspect-1',
        status: 'complete',
        detail: {
          phase: 'finished',
          toolName: 'inspect',
          resultPreview: JSON.stringify({ resourceId, sheet: 'BS YTD 2026 Aug' }),
          activity: {
            kind: 'user_action',
            subject: 'BS YTD 2026 Aug',
            summary: 'Reviewed values, formulas, formatting, and workbook structure.',
            details: ['Reviewed BS YTD 2026 Aug!A1:H40.'],
            failed: false,
          },
        },
      }),
    ], lane, 'done', 2_000);

    const [row] = presentRunActivity(log?.events ?? [], { running: false }).rows;
    expect(row.label).toBe('Reviewed the BS YTD 2026 Aug');
    expect(row.details.map((detail) => detail.text)).toEqual([
      'Reviewed values, formulas, formatting, and workbook structure.',
      'Reviewed BS YTD 2026 Aug!A1:H40.',
    ]);
    expect(row.label).not.toContain(resourceId);
    expect(row.technicalDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'arguments', value: expect.stringContaining(resourceId) }),
      expect.objectContaining({ kind: 'result', value: expect.stringContaining(resourceId) }),
    ]));
  });

  it('presents a failed verification result as a failed user action', () => {
    const log = runEventsToRunLog([event({
      id: 'verify-end',
      eventType: 'tool_result',
      status: 'complete',
      detail: {
        phase: 'finished',
        toolName: 'artifact_verify',
        inputPreview: JSON.stringify({ path: '/tmp/August bank statement.pdf' }),
        resultPreview: JSON.stringify({ ok: false, missing: ['Ending balance'] }),
        activity: {
          kind: 'user_action',
          subject: 'August bank statement',
          summary: 'Verification found a required check that did not pass.',
          details: ['Matched 0 of 1 required text checks.'],
          failed: true,
        },
      },
    })], lane, 'done', 2_000);

    const [row] = presentRunActivity(log?.events ?? [], { running: false }).rows;
    expect(row).toMatchObject({
      label: 'Couldn’t verify the August bank statement',
      state: 'error',
      nextStep: 'Fix the failed checks or report the mismatch, then verify the artifact again.',
      details: [],
    });
    expect(row.technicalDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'error', value: expect.stringContaining('"ok":false') }),
    ]));
  });

  it('preserves durable tool arguments, result, duration, and ledger identity in Technical details', () => {
    const [row] = presentRunActivity([{
      id: 'read-1',
      label: 'Read the August bank statement',
      category: 'read',
      tone: 'success',
      timestamp: 1_100,
      sourceEventIds: ['read-1'],
    }], { running: false }).rows;
    const toolCalls: ToolCallRecord[] = [{
      id: 'call-1',
      runId: 'run-1',
      eventId: 'read-1',
      toolName: 'inspect',
      status: 'complete',
      inputSummary: '{"target":"August bank statement.pdf"}',
      inputJson: { target: 'August bank statement.pdf' },
      outputSummary: '12 pages read',
      outputJson: { preview: '12 pages read; ending balance $4,210' },
      startedAt: '2026-08-01T12:00:00.000Z',
      finishedAt: '2026-08-01T12:00:01.250Z',
    }];

    expect(technicalDetailsForRow(row, toolCalls)).toEqual(expect.arrayContaining([
      expect.objectContaining({ label: 'Tool', value: 'inspect' }),
      expect.objectContaining({ label: 'Arguments', value: expect.stringContaining('August bank statement.pdf') }),
      expect.objectContaining({ label: 'Duration', value: '1.3s' }),
      expect.objectContaining({ label: 'Result', value: '12 pages read; ending balance $4,210' }),
      expect.objectContaining({ label: 'Ledger event', value: 'read-1' }),
    ]));

    const technical = technicalPresentationForRow(row, [{
      ...toolCalls[0],
      outputJson: {
        preview: JSON.stringify({
          path: 'August bank statement.pdf',
          pageCount: 12,
          extractedCharCount: 4_210,
          encrypted: true,
          formFieldCount: 3,
        }),
      },
    }]);
    expect(technical.evidence).toEqual([
      expect.objectContaining({
        kind: 'document_inspection',
        document: 'August bank statement.pdf',
        pageCount: 12,
        extractedCharacterCount: 4_210,
        encrypted: true,
        hasForm: true,
      }),
    ]);
    expect(technical.rawDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ label: 'Tool', value: 'inspect' }),
      expect.objectContaining({ label: 'Arguments', value: expect.stringContaining('August bank statement.pdf') }),
      expect.objectContaining({ label: 'Result', value: expect.stringContaining('pageCount') }),
      expect.objectContaining({ label: 'Ledger event', value: 'read-1' }),
    ]));
  });

  it('translates PDF reading and artifact verification into user-facing milestones', () => {
    const log = runEventsToRunLog([
      event({
        id: 'pdf-read',
        groupId: 'pdf-read',
        detail: {
          phase: 'started',
          toolName: 'inspect',
          inputPreview: JSON.stringify({ target: 'August bank statement.pdf' }),
        },
      }),
      event({
        id: 'pdf-read-end',
        sequence: 2,
        eventType: 'tool_result',
        groupId: 'pdf-read',
        summary: 'Finished inspect',
        detail: { phase: 'finished', toolName: 'inspect', resultPreview: 'ok' },
        status: 'complete',
      }),
      event({
        id: 'verify',
        sequence: 3,
        groupId: 'verify',
        detail: {
          phase: 'started',
          toolName: 'artifact_verify',
          inputPreview: JSON.stringify({ path: 'forecast.xlsx' }),
        },
      }),
      event({
        id: 'verify-end',
        sequence: 4,
        eventType: 'tool_result',
        groupId: 'verify',
        summary: 'Finished artifact_verify',
        detail: { phase: 'finished', toolName: 'artifact_verify', resultPreview: 'ok' },
        status: 'complete',
      }),
    ], lane, 'running');

    expect(presentRunActivity(log?.events ?? [], { running: false }).rows.map((row) => row.label))
      .toEqual(['Read the August bank statement', 'Verified formulas and balances']);
  });
});

it('explains a refused spreadsheet revision in live and restored activity without implying completion', () => {
  const output = 'error: SPREADSHEET_REVISION_CONFLICT: newer snapshot. No operation was applied.';
  const session = { ...emptyAgentSession(), steps: [{ type: 'tool_execution_end' as const,
    toolName: 'spreadsheet_edit', toolInput: '{}', toolResult: output, isError: true, timestamp: 1_100 }] };
  const durable = [event({ eventType: 'tool_result', status: 'failed',
    detail: { toolName: 'spreadsheet_edit', resultPreview: output, isError: true, phase: 'result' } })];
  for (const log of [agentSessionToRunLog(session, lane, 'done'), runEventsToRunLog(durable, lane, 'done')]) {
    if (!log) throw new Error('Expected a recorded run log');
    const rows = presentRunActivity(log.events, { running: false }).rows;
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ state: 'error', label: 'Workbook changed — edit not applied' });
    expect(rows[0].nextStep).toContain('Newer workbook edits were kept');
    expect(rows[0].nextStep).toContain('Re-read');
  }
});

it('upgrades cached generic failure rows from their durable receipt', () => {
  const record: ToolCallRecord = { id: 'call', runId: 'run', eventId: 'stale', toolName: 'spreadsheet_edit', status: 'failed', inputSummary: '{}', inputJson: {}, outputSummary: 'SPREADSHEET_REVISION_CONFLICT: No operation was applied.', outputJson: null, startedAt: '2026-11-01T12:00:00Z', finishedAt: '2026-11-01T12:00:01Z' };
  const result = presentRunActivity([{ id: 'old-row', sourceEventIds: ['stale'], label: 'Couldn’t update the spreadsheet', category: 'review', tone: 'error', timestamp: 1 }], { running: false, toolCalls: [record] });
  expect(result.rows[0].label).toBe('Workbook changed — edit not applied');
  expect(result.rows[0].nextStep).toContain('Newer workbook edits were kept');
});
