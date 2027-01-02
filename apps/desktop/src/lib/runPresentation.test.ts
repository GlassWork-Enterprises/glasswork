import { describe, expect, it } from 'vitest';
import type { ConversationRunEvent } from '@/lib/services/conversationService';
import { emptyAgentSession } from '@/stores/agentStore';
import type { WorkroomRunLane } from '@/stores/surfaceSessionStore';
import {
  presentAgentRun,
  presentLedgerRun,
  runCompletionText,
  runHeadline,
  RUN_INTERRUPTED_TEXT,
} from './runPresentation';

const lane: WorkroomRunLane = {
  sessionId: 'general-chat:thread-1',
  threadKey: 'general-chat:thread-1',
  label: 'Chat response',
  startedAt: 1_000,
  runMode: 'work',
};

function event(partial: Partial<ConversationRunEvent>): ConversationRunEvent {
  return {
    id: 'event-1',
    runId: 'run-1',
    threadId: 'thread-1',
    sequence: 1,
    eventType: 'model_request',
    summary: 'Completed model turn 1',
    detail: {},
    startedAt: '2026-07-14T12:00:00.000Z',
    status: 'complete',
    ...partial,
  };
}

describe('shared run presentation', () => {
  it('uses one completion headline on every surface', () => {
    expect(runCompletionText('done', 38_000)).toBe('Worked for 38s');
    expect(runHeadline({ status: 'done', elapsedMs: 38_000, toolUseCount: 2 }))
      .toBe('Worked for 38s');
    expect(runCompletionText('failed', 38_000)).toBe('Run failed after 38s');
  });

  it('summarizes Grounded Research from the run mode and normalized activity', () => {
    expect(runHeadline({
      status: 'done',
      elapsedMs: 17_000,
      toolUseCount: 1,
      runMode: 'grounded_research',
      events: [{
        id: 'search-1',
        label: 'Searched Grounded Research sources',
        category: 'search',
        timestamp: 1_500,
      }],
    })).toBe('Researched sources using Grounded Research mode · 17s');
  });

  it('prefixes the shared headline with the model that performed the run', () => {
    expect(runHeadline({
      status: 'done',
      elapsedMs: 18_000,
      toolUseCount: 1,
      providerType: 'kimi',
      model: 'kimi-k2.6',
      events: [{
        id: 'read-1',
        label: 'Read project files',
        category: 'read',
        timestamp: 1_500,
      }],
    })).toBe('Kimi K2.6: Reviewed project files · 18s');
  });

  it('names the chosen effort level beside the model that took it', () => {
    const run = { status: 'done', elapsedMs: 18_000, toolUseCount: 0 } as const;
    const headline = (effort?: string) =>
      runHeadline({ ...run, providerType: 'anthropic', model: 'claude-opus-5-6', effort });
    expect(headline('xhigh')).toMatch(/^Claude Opus 5\.6 \(Extra high effort\): /);
    expect(headline()).toMatch(/^Claude Opus 5\.6: /);
    // A level the model that answered does not take, and one unknown here.
    expect(headline('minimal')).toMatch(/^Claude Opus 5\.6: /);
    expect(headline('ultra')).toMatch(/^Claude Opus 5\.6: /);
  });

  it('recognizes Grounded Research activity in logs saved before run modes', () => {
    expect(runHeadline({
      status: 'done',
      elapsedMs: 17_000,
      toolUseCount: 1,
      events: [{
        id: 'search-1',
        label: 'Searched Grounded Research sources',
        category: 'search',
        timestamp: 1_500,
      }],
    })).toBe('Researched sources using Grounded Research mode · 17s');
  });

  it('labels a Work run by its own mode even when event text mentions Grounded Research', () => {
    expect(runHeadline({
      status: 'done',
      elapsedMs: 38_000,
      toolUseCount: 8,
      providerType: 'kimi',
      model: 'kimi-k2.6',
      runMode: 'work',
      events: [
        {
          id: 'read-1',
          label: 'Read report.docx',
          category: 'read',
          details: ['Read report.docx'],
          timestamp: 1_100,
        },
        {
          id: 'progress-1',
          label: 'Confirmed this is not a Grounded Research grounded answer',
          category: 'progress',
          timestamp: 1_200,
        },
        {
          id: 'edit-1',
          label: 'Edited report.docx',
          category: 'review',
          details: ['Edited report.docx'],
          timestamp: 1_500,
        },
      ],
    })).toBe('Kimi K2.6: Reviewed project files & implemented changes · 38s');
  });

  it('composes code review and implementation facets without combination rules', () => {
    expect(runHeadline({
      status: 'done',
      elapsedMs: 38_000,
      toolUseCount: 3,
      runMode: 'work',
      events: [
        {
          id: 'web-1',
          label: 'Researched the web',
          category: 'web',
          timestamp: 1_200,
        },
        {
          id: 'read-1',
          label: 'Read app.ts',
          category: 'read',
          details: ['Read app.ts'],
          timestamp: 1_500,
        },
        {
          id: 'edit-1',
          label: 'Edited app.ts',
          category: 'review',
          details: ['Edited app.ts'],
          timestamp: 2_000,
        },
      ],
    })).toBe('Reviewed codebase & implemented changes · 38s');
  });

  it('admits failed steps in the headline of a completed run', () => {
    const run = { status: 'done' as const, elapsedMs: 11_000, toolUseCount: 3 };
    const read = { id: 'read-1', label: 'Reviewed calc.py', category: 'read' as const, timestamp: 1_000, tone: 'success' as const };
    const edit = { id: 'edit-1', label: "Couldn't update calc.py", category: 'review' as const, timestamp: 2_000, tone: 'error' as const };
    const denied = { id: 'shell-1', label: "Couldn't run python3 -m unittest", category: 'command' as const, timestamp: 3_000, tone: 'error' as const };

    expect(runHeadline({ ...run, events: [read, edit, denied] })).toBe('Reviewed codebase · 11s · not every step succeeded');
    expect(runHeadline({ ...run, events: [denied] })).toBe('Worked for 11s · not every step succeeded');
    expect(runHeadline({ ...run, events: [read] })).toBe('Reviewed codebase · 11s');
    // A stopped or failed run already says it did not finish.
    expect(runHeadline({ ...run, status: 'failed', events: [denied] })).not.toContain('not every step');
    expect(runHeadline({ ...run, stopped: true, events: [denied] })).not.toContain('not every step');
  });

  it('explains a direct answer rebuilt from ledger events', () => {
    const presentation = presentLedgerRun({
      events: [
        event({ detail: { iteration: 1, toolCallCount: 0, modelDurationMs: 17_865 } }),
        event({
          id: 'output-1',
          sequence: 2,
          eventType: 'output_created',
          summary: 'Assistant response ready',
        }),
      ],
      lane,
      status: 'done',
      completedAt: 19_000,
      durationMs: 18_000,
    });

    expect(presentation.content).toBe('Worked for 18s');
    expect(presentation.runLog?.toolUseCount).toBe(0);
    expect(presentation.runLog?.events).toEqual([
      expect.objectContaining({
        label: 'Answered directly',
        detail: 'No external tools',
        duration: '18s',
        tone: 'success',
      }),
    ]);
  });

  it('builds the same direct-answer detail from a live agent session', () => {
    const presentation = presentAgentRun({
      session: {
        ...emptyAgentSession(),
        steps: [
          { type: 'turn_start', iteration: 1, timestamp: 1_050 },
          {
            type: 'turn_end',
            iteration: 1,
            toolCallCount: 0,
            durationMs: 17_865,
            timestamp: 18_915,
          },
          { type: 'response', content: 'Keep them cold.', timestamp: 18_920 },
        ],
      },
      lane,
      status: 'done',
      completedAt: 19_000,
    });

    expect(presentation.content).toBe('Worked for 18s');
    expect(presentation.runLog?.events[0]).toEqual(
      expect.objectContaining({ label: 'Answered directly', duration: '18s' })
    );
  });

  it('keeps user stops quiet and does not claim a direct answer', () => {
    const presentation = presentAgentRun({
      session: {
        ...emptyAgentSession(),
        steps: [
          { type: 'turn_end', iteration: 1, toolCallCount: 0, durationMs: 2_000, timestamp: 3_000 },
          { type: 'run_stopped', reason: 'user_stop', timestamp: 3_100 },
        ],
      },
      lane,
      status: 'done',
      completedAt: 3_100,
      stopped: true,
    });

    expect(presentation.content).toBe('Stopped.');
    expect(presentation.runLog?.events.some((entry) => entry.label === 'Answered directly'))
      .toBe(false);
    expect(presentation.runLog?.events).toEqual([
      expect.objectContaining({ label: 'Run stopped', tone: 'warning' }),
    ]);
  });

  it('renders an empty stopped live run as Run stopped, never Completed run', () => {
    // No run_stopped step reached the session and nothing meaningful
    // happened: the fallback row must carry the stop, not claim success.
    const presentation = presentAgentRun({
      session: {
        ...emptyAgentSession(),
        steps: [
          { type: 'turn_end', iteration: 1, toolCallCount: 0, durationMs: 2_000, timestamp: 3_000 },
        ],
      },
      lane,
      status: 'done',
      completedAt: 3_100,
      stopped: true,
    });

    expect(presentation.content).toBe('Stopped.');
    expect(presentation.runLog?.events).toEqual([
      expect.objectContaining({
        label: 'Run stopped',
        category: 'result',
        tone: 'warning',
      }),
    ]);
  });

  it('does not claim a direct answer for an interrupted ledger run', () => {
    // Same zero-tool trace as the direct-answer rebuild above, but the app
    // quit before the run finished: the log under the 'Run interrupted'
    // line must not say 'Answered directly'.
    const presentation = presentLedgerRun({
      events: [event({ detail: { iteration: 1, toolCallCount: 0, modelDurationMs: 17_865 } })],
      lane,
      status: 'done',
      completedAt: 19_000,
      durationMs: 18_000,
      interrupted: true,
    });

    expect(presentation.content).toBe(RUN_INTERRUPTED_TEXT);
    expect(presentation.runLog?.events.some((entry) => entry.label === 'Answered directly'))
      .toBe(false);
  });

  it('does not claim a direct answer for a user-stopped ledger run', () => {
    const presentation = presentLedgerRun({
      events: [event({ detail: { iteration: 1, toolCallCount: 0, modelDurationMs: 2_000 } })],
      lane,
      status: 'done',
      completedAt: 3_100,
      durationMs: 2_100,
      stopped: true,
    });

    expect(presentation.content).toBe('Stopped.');
    expect(presentation.runLog?.events.some((entry) => entry.label === 'Answered directly'))
      .toBe(false);
    // The rebuilt log's fallback row carries the stop instead of the green
    // 'Completed run' claim.
    expect(presentation.runLog?.events).toEqual([
      expect.objectContaining({
        label: 'Run stopped',
        category: 'result',
        tone: 'warning',
      }),
    ]);
  });

  it('rebuilds an app-quit run as a neutral interrupted turn with its partial work', () => {
    const presentation = presentLedgerRun({
      events: [
        event({
          id: 'edit-1',
          eventType: 'file_write',
          summary: 'Edited files',
          detail: { toolName: 'file_write' },
        }),
      ],
      lane,
      status: 'done',
      completedAt: 43_000,
      durationMs: 42_000,
      interrupted: true,
    });

    expect(presentation.content).toBe(RUN_INTERRUPTED_TEXT);
    // The durable partial work stays visible under the interrupted turn.
    expect(presentation.runLog?.events.some((entry) => entry.category === 'review')).toBe(true);
  });

  it('keeps the interrupted headline plain: no activity summary or tool-use suffix', () => {
    expect(runHeadline({
      status: 'done',
      elapsedMs: 42_000,
      toolUseCount: 3,
      interrupted: true,
      events: [{
        id: 'read-1',
        label: 'Read project files',
        category: 'read',
        timestamp: 1_500,
      }],
    })).toBe(RUN_INTERRUPTED_TEXT);
  });
});

describe('typed recoverable pauses', () => {
  it('shows the same incomplete pause live and after ledger reload', () => {
    const session = emptyAgentSession();
    session.steps = [{ type: 'error', content: 'Work remains unfinished.', errorCode: 'no_progress', timestamp: 2_000 }];
    const live = presentAgentRun({ session, lane, status: 'failed', completedAt: 3_000 });
    const durable = presentLedgerRun({ events: [event({ eventType: 'error', summary: 'Run paused', status: 'failed', detail: { errorCode: 'no_progress', errorPreview: 'Work remains unfinished.' } })], lane, status: 'failed', durationMs: 2_000, completedAt: 3_000, stopReason: 'no_progress' });
    expect(live.content).toContain('Run paused — progress stalled');
    expect(durable.content).toBe(live.content);
    expect(live.runLog?.stopReason).toBe('no_progress');
    expect(durable.runLog?.stopReason).toBe('no_progress');
    expect(runHeadline({ status: 'failed', elapsedMs: 2_000, toolUseCount: 4, stopReason: 'no_progress' })).toContain('Run paused');
    expect(live.runLog?.status).toBe('failed');
    expect(live.content).not.toContain('Worked for');
  });
  it('distinguishes unbounded pricing from an exhausted allowance', () => {
    expect(runCompletionText('failed', 1_000, false, false, 'budget_admission_denied')).toContain('spending admission denied');
    expect(runCompletionText('failed', 1_000, false, false, 'budget_exhausted')).toContain('spending limit reached');
    expect(runCompletionText('failed', 1_000, false, false, 'chatgpt_plan_limit')).toContain('ChatGPT limit reached');
    expect(runCompletionText('failed', 1_000, false, false, 'run_failed')).toContain('Run failed');
    expect(runCompletionText('failed', 1_000, false, false, 'toString')).toContain('Run failed');
  });
});
