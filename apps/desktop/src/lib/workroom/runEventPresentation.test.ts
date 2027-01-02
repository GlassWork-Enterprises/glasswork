import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import type { ConversationRunEvent } from '@/lib/services/conversationService';
import { emptyAgentSession, type AgentSession } from '@/stores/agentStore';
import type { WorkroomRunLane } from '@/stores/surfaceSessionStore';
import { presentAgentRun } from '@/lib/runPresentation';
import {
  AGENT_RUN_PRESENTATION_KEYS,
  agentRunPresentationUnchanged,
  agentSessionToRunLog,
  ITERATION_BUDGET_NOTICE_PHASE,
  cleanToolResultPreview,
  formatRunDuration,
  friendlyRunError,
  runEventsToActivity,
  runEventsToRunLog,
  runActivityDetailsForDisplay,
  workroomRunStatus,
} from './runEventPresentation';

const lane: WorkroomRunLane = {
  sessionId: 'thread-1',
  threadKey: 'session:thread-1',
  label: 'Research NotebookLM',
  startedAt: 1_000,
  runMode: 'work',
};

function sessionWithSteps(steps: AgentSession['steps']): AgentSession {
  return {
    ...emptyAgentSession(),
    steps,
  };
}

function runEvent(partial: Partial<ConversationRunEvent>): ConversationRunEvent {
  return {
    id: 'event-1',
    runId: 'run-1',
    threadId: 'thread-1',
    sequence: 1,
    eventType: 'thinking',
    summary: '',
    detail: {},
    startedAt: '2026-06-24T12:00:00.000Z',
    status: 'complete',
    ...partial,
  };
}

describe('run event presentation', () => {
  it('keeps approval and interrupted attempts distinct from executed commands', () => {
    const command = 'printf synthetic > result.txt';
    const events = runEventsToActivity([
      runEvent({ id: 'prepared', eventType: 'tool_call', groupId: 'shell-1', status: 'running', detail: { toolName: 'shell', phase: 'prepared', inputPreview: JSON.stringify({ command }) } }),
      runEvent({ id: 'approval', eventType: 'approval_requested', summary: 'Requested approval for shell', status: 'running', detail: { toolName: 'shell' } }),
      runEvent({ id: 'decision', eventType: 'approval_resolved', summary: 'Denied approval for shell', status: 'complete', detail: { toolName: 'shell' } }),
      runEvent({ id: 'interrupted', eventType: 'terminal', groupId: 'shell-1', summary: 'Interrupted shell — effects unconfirmed', status: 'interrupted', detail: { toolName: 'shell', phase: 'interrupted', effectsConfirmed: false } }),
    ]);
    expect(events.map((event) => event.label)).toEqual([
      'Requested approval for shell', 'Denied approval for shell', 'Interrupted shell — effects unconfirmed',
    ]);
    expect(events.flatMap((event) => event.technicalEvidence ?? [])).toEqual([]);
    expect(events.at(-1)).toMatchObject({ tone: 'warning', detail: expect.stringContaining('unconfirmed') });
    expect(events.at(-1)?.details?.join(' ')).toContain(command);
  });

  it('explains an exact-text edit conflict without suggesting a blind retry', () => {
    const input = JSON.stringify({ path: '/project/notes.md', replace: { old_text: 'Status: Pending', new_text: 'Status: Reviewed' } });
    const result = 'error: Could not find old_text in /project/notes.md; it must match the file exactly, including whitespace and line endings.';
    const live = agentSessionToRunLog(sessionWithSteps([
      { type: 'tool_execution_start', toolName: 'text_edit', toolInput: input, timestamp: 1100 },
      { type: 'tool_execution_end', toolName: 'text_edit', toolResult: result, isError: true, timestamp: 1200 },
    ]), lane, 'done', 1300);
    const durable = runEventsToActivity([
      runEvent({ id: 'start', eventType: 'tool_call', groupId: 'edit', status: 'running', detail: { toolName: 'text_edit', phase: 'started', inputPreview: input } }),
      runEvent({ id: 'end', eventType: 'tool_result', groupId: 'edit', status: 'failed', detail: { toolName: 'text_edit', phase: 'finished', resultPreview: result } }),
    ]);
    for (const event of [live?.events[0], durable[0]]) {
      expect(event?.tone).toBe('error');
      expect(event?.nextStep).toContain('Re-read the file');
      expect(event?.nextStep).toContain('current content');
    }
  });

  it('names what a shell call did to a program that keeps running', () => {
    const steps: AgentSession['steps'] = [];
    for (const [input, isError] of [
      [{ action: 'start', command: 'pnpm dev', label: 'Preview' }, false],
      [{ action: 'check', id: 'ab12' }, false],
      [{ action: 'stop', id: 'ab12' }, true],
    ] as const) {
      steps.push(
        { type: 'tool_execution_start', toolName: 'shell', toolInput: JSON.stringify(input), timestamp: steps.length + 1000 },
        { type: 'tool_execution_end', toolName: 'shell', toolResult: 'said so', isError, timestamp: steps.length + 1001 },
      );
    }
    const log = agentSessionToRunLog(sessionWithSteps(steps), { ...lane, runMode: 'code' }, 'running');
    expect(log?.events.map((event) => event.label)).toEqual([
      'Started Preview', 'Checked a running program', 'Couldn’t stop a running program',
    ]);
  });

  it.each(['work', 'code', 'grounded_research', 'workmate'] as const)('keeps command identity and separate invocations in %s', (runMode) => {
    const steps: AgentSession['steps'] = [];
    for (const command of ['rg -n schema src', 'cargo test --lib', 'cargo test --lib']) {
      steps.push(
        { type: 'tool_execution_start', toolName: 'shell', toolInput: JSON.stringify({ command }), timestamp: steps.length + 1000 },
        { type: 'tool_execution_end', toolName: 'shell', toolResult: 'ok', timestamp: steps.length + 1001 },
      );
    }
    const log = agentSessionToRunLog(sessionWithSteps(steps), { ...lane, runMode }, 'running');
    expect(log?.events.map((event) => event.label)).toEqual([
      'Ran rg -n schema src', 'Ran cargo test --lib', 'Ran cargo test --lib',
    ]);
  });

  it('keeps multiline commands in evidence but bounds their single-line preview', () => {
    const command = `python3 - <<'PY'\nprint('measurement')\nPY`;
    const log = agentSessionToRunLog(sessionWithSteps([
      { type: 'tool_execution_start', toolName: 'shell', toolInput: JSON.stringify({ command }), timestamp: 1000 },
      { type: 'tool_execution_end', toolName: 'shell', toolResult: 'measurement', timestamp: 1001 },
    ]), lane, 'running');
    expect(log?.events[0].label).toBe("Ran python3 - <<'PY' …");
    expect(log?.events[0].technicalEvidence?.[0]).toMatchObject({ command });
  });

  it('rehydrates command identity and error-tail evidence from a persisted start/end pair', () => {
    const commandText = `cargo test --lib ${'long_argument '.repeat(24)}`.trim();
    const resultPreview = `error: Command exited with code 101.\n${'Compiling dependency\n'.repeat(300)}missing dist; create_model requires a root argument`;
    const log = runEventsToActivity([
      runEvent({ id: 'start', eventType: 'tool_call', groupId: 'shell-1', status: 'running', detail: { toolName: 'shell', phase: 'started', inputPreview: JSON.stringify({ command: commandText, cwd: '/repo/src-tauri' }) } }),
      runEvent({ id: 'end', eventType: 'tool_result', groupId: 'shell-1', status: 'failed', detail: { toolName: 'shell', phase: 'finished', resultPreview, isError: true } }),
    ]);
    const command = log.flatMap((e) => e.technicalEvidence ?? []).find((e) => e.kind === 'command_result');
    expect(command).toMatchObject({ kind: 'command_result', command: commandText, cwd: '/repo/src-tauri', exitCode: 101, stdout: expect.stringContaining('missing dist; create_model requires a root argument') });
    expect(log.flatMap((e) => e.technicalDetails ?? []).some((e) => e.value.includes(resultPreview))).toBe(true);
  });
  it('locks the visible iteration budget notice phase to the native emitter', () => {
    const loop = readFileSync(new URL('../../../src-tauri/src/agent/simple_loop.rs', import.meta.url), 'utf8');
    expect(loop).toContain(`const ITERATION_BUDGET_NOTICE_PHASE: &str = "${ITERATION_BUDGET_NOTICE_PHASE}";`);
    expect(loop).toContain('phase: ITERATION_BUDGET_NOTICE_PHASE.to_string()');
  });

  it('keeps live and replayed iteration budget notices distinct with their full supplied detail', () => {
    const notice = 'Runtime budget checkpoint for this run: before model turn 81 of 100, 80 turns have completed and at most 20 remain, including that upcoming turn. A model turn may request multiple tool calls.\nKeep scope, quality checks and permissions unchanged.';
    const live = agentSessionToRunLog(sessionWithSteps([{
      type: 'progress', phase: ITERATION_BUDGET_NOTICE_PHASE,
      content: notice, iteration: 81, timestamp: 1_100,
    }]), lane, 'running');
    const durable = runEventsToRunLog([runEvent({
      id: 'budget-notice', eventType: 'progress', status: 'complete',
      summary: notice.slice(0, 180),
      detail: { phase: ITERATION_BUDGET_NOTICE_PHASE, iteration: 81, contentPreview: notice },
    })], lane, 'running');
    for (const log of [live, durable]) {
      expect(log?.events).toHaveLength(1);
      expect(log?.events[0]).toMatchObject({
        label: 'Run nearing its turn limit', category: 'progress', tone: 'warning',
        progressPhase: ITERATION_BUDGET_NOTICE_PHASE, detail: notice,
      });
      expect(log?.status).toBe('running');
    }
  });

  it('locks search default and scope normalization to the native facade contract', () => {
    const facade = readFileSync(new URL('../../../src-tauri/src/agent/facades.rs', import.meta.url), 'utf8');
    const resolver = facade.slice(facade.indexOf('    fn scope_of(&self, input: &Value)'), facade.indexOf('impl Tool for SearchTool'));
    expect(resolver).toContain('.and_then(Value::as_str)');
    expect(resolver).toContain('scope.trim().to_ascii_lowercase()');
    expect(resolver).toContain('.filter(|scope| !scope.is_empty())');
    expect(resolver).toContain('.unwrap_or_else(|| "web".to_string())');
    // The scope enum is each profile's own (SearchMask::scopes); the default stays web.
    expect(facade).toContain('"scope": { "type": "string", "enum": mask.scopes(), "default": "web" }');
  });

  it.each([
    { usageStatus: 'estimated' as const, estimatedCostUsd: 0.003, label: '$0.003 estimated', tone: 'default' },
    { usageStatus: 'knownNoCharge' as const, estimatedCostUsd: 0, label: '$0.00 (no charge)', tone: 'default' },
    { usageStatus: 'unknown' as const, estimatedCostUsd: null, label: 'cost unknown', tone: 'warning' },
    { usageStatus: 'unknown' as const, estimatedCostUsd: 0.01, label: 'cost unknown; partial estimate $0.01', tone: 'warning' },
    { usageStatus: 'estimated' as const, estimatedCostUsd: null, label: 'cost unknown', tone: 'warning' },
  ])('presents service spend with live/replay parity: $usageStatus/$estimatedCostUsd', (test) => {
    const usage = { provider: 'kimi', service: 'search_pro', model: 'auxiliary-model',
      requestId: 'request-1', inputTokens: 42, searchCalls: 1,
      usageStatus: test.usageStatus, estimatedCostUsd: test.estimatedCostUsd };
    const primaryLane = { ...lane, model: 'primary-model', providerType: 'openai' };
    const live = agentSessionToRunLog(sessionWithSteps([
      { type: 'service_usage', serviceUsage: usage, timestamp: 1_100 },
    ]), primaryLane, 'running');
    const durableEvents = [runEvent({ eventType: 'service_usage', detail: { toolName: 'search', usage },
      status: test.tone === 'warning' ? 'warning' : 'complete', startedAt: new Date(1_100).toISOString() })];
    const replay = runEventsToRunLog(durableEvents, primaryLane, 'running');
    const a = live!.events.find((event) => event.progressPhase === 'service_usage')!;
    const b = runEventsToActivity(durableEvents)[0];
    expect(a.label).toBe(`kimi search_pro: ${test.label}`);
    expect(a.label).toBe(b.label);
    expect(a.tone).toBe(test.tone);
    expect(a.tone).toBe(b.tone);
    expect(a.details).toEqual(b.details);
    expect(a.details).toContain('Input tokens: 42');
    expect(live?.model).toBe('primary-model');
    expect(replay?.model).toBe('primary-model');
    expect(live?.toolUseCount).toBe(0);
  });

  it.each([false, true])('aggregates raw service receipts once with live/replay parity (unknown: %s)', (unknown) => {
    const usage = { provider: 'kimi', service: 'search_pro', usageStatus: 'estimated' as const, estimatedCostUsd: 0.003 };
    const receipts = [usage, usage, ...(unknown ? [{ ...usage, usageStatus: 'unknown' as const, estimatedCostUsd: null }] : [])];
    const steps: AgentSession['steps'] = receipts.map((serviceUsage, index) => ({
      type: 'service_usage', serviceUsage, timestamp: 1_100 + index,
    }));
    // A prior run's receipt is neither displayed nor added to this run.
    steps.unshift({ type: 'service_usage', serviceUsage: usage, timestamp: 900 });
    const durable = receipts.map((receipt, index) => runEvent({ id: `receipt-${index}`,
      eventType: 'service_usage', detail: { usage: receipt }, startedAt: new Date(1_100 + index).toISOString(),
    }));
    const live = agentSessionToRunLog(sessionWithSteps(steps), lane, 'done', 2_000)!;
    const replay = runEventsToRunLog(durable, lane, 'done', 2_000)!;
    for (const log of [live, replay, runEventsToRunLog(durable, lane, 'done', 2_000)!]) {
      expect(log.events.filter((event) => event.progressPhase === 'service_usage')).toHaveLength(receipts.length);
      const totals = log.events.filter((event) => event.progressPhase === 'service_usage_subtotal');
      expect(totals).toHaveLength(1);
      expect(totals[0].label).toBe(unknown
        ? 'Service subtotal: cost unknown; partial estimate $0.006'
        : 'Service subtotal: $0.006 estimated');
      expect(totals[0].tone).toBe(unknown ? 'warning' : 'default');
      expect(totals[0].detail).toContain(`${receipts.length} service receipts; excludes primary model spend`);
      expect(log.toolUseCount).toBe(0);
    }
    expect(live.events.at(-1)?.label).toBe(replay.events.at(-1)?.label);
  });

  it.each([
    { scope: 'web', location: 'web' },
    { scope: 'files', location: 'project' },
    { scope: ' WEB ', location: 'web' },
    { scope: undefined, location: 'web' },
    { scope: '', location: 'web' },
    { scope: '   ', location: 'web' },
    { scope: 42, location: 'web' },
    { scope: null, location: 'web' },
  ])('labels search from the canonical $scope scope, independent of query words', ({ scope, location }) => {
    const input = { query: 'website financial report', scope };
    const live = agentSessionToRunLog(sessionWithSteps([
      { type: 'tool_execution_start', toolName: 'search', toolInput: JSON.stringify(input), timestamp: 1_100 },
      { type: 'tool_execution_end', toolName: 'search', toolResult: '{}', isError: false, timestamp: 1_200 },
    ]), lane, 'done');
    const replay = runEventsToRunLog([
      runEvent({ id: 'start', groupId: 'search-1', eventType: 'tool_call', status: 'running',
        detail: { phase: 'started', toolName: 'search', inputPreview: JSON.stringify(input) } }),
      runEvent({ id: 'end', groupId: 'search-1', eventType: 'tool_result',
        detail: { phase: 'finished', toolName: 'search', resultPreview: '{}' } }),
    ], lane, 'done');
    for (const log of [live, replay]) {
      expect(log!.events[0].label).toBe(`Searched the ${location} for website financial report`);
      expect(log!.events[0].category).toBe(location === 'web' ? 'web' : 'search');
    }
  });

  it('does not infer a search location from legacy records with missing arguments', () => {
    const activity = runEventsToActivity([runEvent({ eventType: 'tool_result',
      detail: { phase: 'finished', toolName: 'search', resultPreview: '{}' },
    })]);
    expect(activity[0].label).toBe('Searched');
  });

  it('shows each rejected or executed failed call once without correlating same-name calls', () => {
    const activity = runEventsToActivity([
      runEvent({
        id: 'executed-finish', eventType: 'tool_result', status: 'failed', groupId: 'legacy-inspect',
        detail: { phase: 'finished', toolName: 'inspect', isError: true, resultPreview: 'Query failed' },
      }),
      runEvent({
        id: 'executed-result', eventType: 'tool_result', status: 'failed', groupId: 'legacy-inspect',
        detail: { phase: 'result', toolName: 'inspect', isError: true, executed: true, resultPreview: 'Query failed' },
      }),
      runEvent({
        id: 'rejected-result', eventType: 'tool_result', status: 'failed', groupId: 'legacy-inspect',
        detail: { phase: 'result', toolName: 'inspect', isError: true, executed: false, resultPreview: 'Invalid parameters' },
      }),
    ]);
    expect(activity).toHaveLength(2);
    expect(activity.map((event) => event.sourceEventIds)).toEqual([
      ['executed-finish'], ['rejected-result'],
    ]);
    expect(activity.every((event) => event.tone === 'error')).toBe(true);
  });

  it('shows live result-only rejections without duplicating executed or guessing legacy outcomes', () => {
    const log = agentSessionToRunLog(sessionWithSteps([
      { type: 'tool_execution_start', toolName: 'inspect', timestamp: 1_050 },
      { type: 'tool_execution_end', toolName: 'inspect', isError: true, toolResult: 'Query failed', timestamp: 1_100 },
      { type: 'tool_result', toolName: 'inspect', isError: true, executed: true, toolResult: 'Query failed', timestamp: 1_110 },
      { type: 'tool_result', toolName: 'inspect', isError: true, executed: false, toolResult: 'Invalid parameters', timestamp: 1_200 },
      { type: 'tool_result', toolName: 'todo_write', isError: true, executed: false, toolResult: 'Permission denied', timestamp: 1_300 },
      { type: 'tool_result', toolName: 'inspect', toolResult: 'Legacy result', timestamp: 1_400 },
    ]), lane, 'done', 1_500);
    expect(log?.events.filter((event) => event.tone === 'error')).toHaveLength(3);
    expect(log?.toolUseCount).toBe(1);
  });

  it('keeps successful quoted error text successful when the tool supplied an outcome', () => {
    const log = agentSessionToRunLog(sessionWithSteps([
      { type: 'tool_execution_end', toolName: 'inspect', isError: false,
        toolResult: 'error: this is the document text', timestamp: 1_100 },
    ]), lane, 'done', 1_200);
    expect(log?.events.some((event) => event.tone === 'error')).toBe(false);
  });

  it('labels the canonical PDF tools by what they did to the PDF', () => {
    const label = (toolName: string, input: Record<string, unknown>) => runEventsToActivity([runEvent({
      eventType: 'tool_result',
      detail: { phase: 'finished', toolName, inputPreview: JSON.stringify(input), resultPreview: '{}' },
    })])[0].label;
    expect(label('open_pdf', { source: '/tmp/form.pdf' })).toContain('Read');
    expect(label('apply_pdf_edits', { pdf_id: 'pdf-1' })).toBe('Updated retained PDF');
    expect(label('verify_pdf_edits', { pdf_id: 'pdf-1' })).toBe('Verified retained PDF edits');
    expect(label('save_pdf', { destination: '/tmp/form-reviewed.pdf' })).toContain('Saved');
  });

  it('labels pdf_export by the action it ran, never as an update', () => {
    const label = (input: Record<string, unknown>) => runEventsToActivity([runEvent({
      eventType: 'tool_result',
      detail: { phase: 'finished', toolName: 'pdf_export', inputPreview: JSON.stringify(input), resultPreview: '{}' },
    })])[0].label;
    expect(label({ action: 'merge', outputPath: '/tmp/combined.pdf' })).toBe('Created the combined');
    expect(label({ action: 'createTextPdf', outputPath: '/tmp/memo.pdf' })).toBe('Created the memo');
    expect(label({ action: 'extract_image', path: '/tmp/brochure.pdf', page: 1, index: 0, outputPath: '/tmp/logo.png' }))
      .toBe('Created logo.png');
    expect(label({ action: 'split', path: '/tmp/report.pdf', outputDir: '/tmp/pages' })).toBe('Split the report into pages');
    expect(label({ action: 'ocr', path: '/tmp/scan.pdf', outputPath: '/tmp/scan.txt' })).toBe('Read the scan with OCR');
    expect(label({ action: 'runtime_info' })).toBe('Checked PDF renderer readiness');
    expect(label({ action: 'runtimeInfo' })).toBe('Checked PDF renderer readiness');
    // The aliases the tool folds: the label reads the raw call.
    expect(label({ op: 'split', path: '/tmp/report.pdf', outputDir: '/tmp/pages' })).toBe('Split the report into pages');
    expect(label({ operation: 'runtime_info' })).toBe('Checked PDF renderer readiness');
    expect(label({ op: 'createTextPdf', output: '/tmp/memo.pdf' })).toBe('Created the memo');
    expect(label({ action: 'create_text_pdf' })).toBe('Created a PDF file');
    expect(label({ action: 'publish_manifest', manifestPath: '/tmp/final/manifest.json', batch: [] }))
      .toBe('Published manifest.json');
    const failed = (input: Record<string, unknown>) => runEventsToActivity([runEvent({
      eventType: 'tool_result', status: 'failed',
      detail: { phase: 'finished', toolName: 'pdf_export', inputPreview: JSON.stringify(input), resultPreview: '{"error":"x"}' },
    })])[0].label;
    expect(failed({ action: 'create_text_pdf', outputPath: '/tmp/memo.pdf' })).toBe('Couldn’t create the memo');
    expect(failed({ action: 'split', path: '/tmp/report.pdf', outputDir: '/tmp/pages' }))
      .toBe('Couldn’t split the report into pages');
    expect(failed({ action: 'runtime_info' })).toBe('Couldn’t check PDF renderer readiness');
    expect(failed({ action: 'publish_manifest', manifestPath: '/tmp/manifest.json', batch: [] }))
      .toBe('Couldn’t publish manifest.json');
  });

  it('shows an audit warning after a committed DOCX save even with the host verification reminder', () => {
    const activity = runEventsToActivity([runEvent({
      eventType: 'tool_result',
      detail: { phase: 'finished', toolName: 'save_docx', resultPreview:
        `${JSON.stringify({ path: '/tmp/memo_v02.docx', completion_state: 'audit_failed', audit_error: 'Disk full' })}\n\n<system_reminder>Verify rendered output.</system_reminder>`,
      },
    })]);
    expect(activity[0].label).toContain('audit needs attention');
    expect(activity[0].technicalEvidence).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'file_activity', files: ['/tmp/memo_v02.docx'] }),
      expect.objectContaining({ kind: 'verification_report', title: 'Document audit needs attention', passed: false }),
    ]));
  });

  it('labels the canonical slides tools and still reads historical pptx_edit rows', () => {
    const labels = ['open_pptx', 'apply_pptx_edits', 'verify_pptx_edits', 'save_pptx', 'pptx_edit'].map((toolName) => {
      const [activity] = runEventsToActivity([runEvent({
        eventType: 'tool_result',
        detail: { phase: 'finished', toolName, inputPreview: JSON.stringify({ source: '/tmp/deck.pptx' }), resultPreview: '{}' },
      })]);
      return [activity.label, activity.category];
    });
    expect(labels).toEqual([
      ['Read the deck', 'read'],
      ['Updated retained deck', 'review'],
      ['Verified retained deck edits', 'review'],
      ['Saved the deck', 'review'],
      ['Updated the deck', 'review'],
    ]);
  });

  it('records running tool arguments without claiming a completed file mutation', () => {
    const inputPreview = JSON.stringify({ path: '/tmp/source.pdf', outputPath: '/tmp/client.pdf' });
    const activity = runEventsToActivity([runEvent({
      eventType: 'tool_call', status: 'running', groupId: 'edit-1',
      detail: { phase: 'started', toolName: 'pdf_edit', inputPreview },
    })]);

    expect(activity[0].technicalEvidence).toEqual([]);
    expect(activity[0].technicalDetails).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'arguments', value: inputPreview }),
    ]));
  });

  it('rebuilds one failed outcome with its matching lifecycle destination', () => {
    const activity = runEventsToActivity([
      runEvent({
        id: 'start', eventType: 'tool_call', status: 'running', groupId: 'edit-1',
        detail: {
          phase: 'started', toolName: 'pdf_edit',
          inputPreview: JSON.stringify({ path: '/tmp/source.pdf', outputPath: '/tmp/client.pdf' }),
        },
      }),
      runEvent({
        id: 'failed', eventType: 'tool_result', status: 'failed', groupId: 'edit-1',
        detail: { phase: 'finished', toolName: 'pdf_edit', resultPreview: '{"error":"Invalid rectangle"}' },
      }),
    ]);

    expect(activity).toHaveLength(1);
    expect(activity[0].technicalEvidence).toEqual([
      expect.objectContaining({
        kind: 'file_activity', title: 'File change failed', action: 'write', failed: true,
        files: ['/tmp/client.pdf'], sourceEventId: 'failed',
      }),
    ]);
  });

  it('does not reuse completed or unrelated tool inputs in saved traces', () => {
    const activity = runEventsToActivity([
      runEvent({
        id: 'start', eventType: 'tool_call', status: 'running', groupId: 'edit-1',
        detail: {
          phase: 'started', toolName: 'pdf_edit',
          inputPreview: JSON.stringify({ path: '/tmp/source.pdf', outputPath: '/tmp/client.pdf' }),
        },
      }),
      runEvent({
        id: 'success', eventType: 'tool_result', groupId: 'edit-1',
        detail: { phase: 'finished', toolName: 'pdf_edit', resultPreview: '{"output":"/tmp/client_v2.pdf"}' },
      }),
      runEvent({
        id: 'unrelated', eventType: 'tool_result', status: 'failed', groupId: 'edit-2',
        detail: { phase: 'finished', toolName: 'pdf_edit', resultPreview: '{"error":"Rejected"}' },
      }),
      runEvent({
        id: 'reused-group', eventType: 'tool_result', status: 'failed', groupId: 'edit-1',
        detail: { phase: 'finished', toolName: 'pdf_edit', resultPreview: '{"error":"Rejected"}' },
      }),
    ]);
    const evidence = activity.flatMap((event) => event.technicalEvidence ?? []);

    expect(evidence).toHaveLength(3);
    expect(evidence).toEqual(expect.arrayContaining([
      expect.objectContaining({ failed: false, files: ['/tmp/client_v2.pdf'], sourceEventId: 'success' }),
      expect.objectContaining({ failed: true, files: [], sourceEventId: 'unrelated' }),
      expect.objectContaining({ failed: true, files: [], sourceEventId: 'reused-group' }),
    ]));
  });

  it('keeps live failed completion evidence free of premature success cards', () => {
    const log = agentSessionToRunLog(sessionWithSteps([
      {
        type: 'tool_execution_start', toolName: 'pdf_edit',
        toolInput: JSON.stringify({ path: '/tmp/source.pdf' }), timestamp: 1_100,
      },
      {
        type: 'tool_execution_end', toolName: 'pdf_edit',
        toolResult: '{"error":"Invalid rectangle"}', isError: true, timestamp: 1_200,
      },
    ]), lane, 'done', 1_300);

    expect(log?.events.flatMap((event) => event.technicalEvidence ?? [])).toEqual([
      expect.objectContaining({ kind: 'file_activity', title: 'File change failed', failed: true }),
    ]);
  });

  it('uses a tool-owned action verb for an unfamiliar tool', () => {
    const log = runEventsToRunLog(
      [runEvent({
        eventType: 'tool_result',
        status: 'complete',
        detail: {
          phase: 'finished',
          toolName: 'future_connector',
          inputPreview: '{}',
          resultPreview: '{}',
          activity: {
            kind: 'user_action',
            action: 'read',
            subject: 'Q3 board materials',
            summary: 'Read the supplied board materials.',
            details: ['Reviewed all supplied pages.'],
            failed: false,
          },
        },
      })],
      lane,
      'done',
      2_000,
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Read the Q3 board materials',
        detail: 'Read the supplied board materials.',
        aggregationKey: 'read::q3 board materials',
      }),
    ]);
  });

  it('keeps a budget-rejected attempt visible without counting it as a tool use', () => {
    const log = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_call',
          toolName: 'calculator',
          toolInput: JSON.stringify({ mode: 'expression', expression: '2 + 2' }),
          timestamp: 1_100,
        },
        {
          type: 'tool_execution_end',
          toolName: 'calculator',
          toolResult: "error: this run's tool-call budget of 4 is exhausted.",
          isError: true,
          durationMs: 0,
          timestamp: 1_101,
        },
      ]),
      lane,
      'done',
      1_200,
    );

    expect(log?.toolUseCount).toBe(0);
    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Couldn’t calculate the result',
        tone: 'error',
        technicalDetails: expect.arrayContaining([
          expect.objectContaining({ kind: 'error', value: expect.stringContaining('tool-call budget') }),
        ]),
      }),
    ]);
  });

  it('preserves the Grounded Research source-search label', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          eventType: 'search',
          summary: 'Searched Grounded Research sources',
          detail: { citationCount: 5, sourceCount: 1 },
        }),
      ],
      lane,
      'done',
      2_000
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        category: 'search',
        label: 'Searched Grounded Research sources',
      }),
    ]);
  });

  it('groups live file reads into one concise activity', () => {
    const log = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_call',
          toolName: 'file_read',
          toolInput: JSON.stringify({ paths: ['/tmp/alpha.ts', '/tmp/beta.ts'] }),
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Reviewed 2 project files',
        details: ['Read alpha.ts', 'Read beta.ts'],
      }),
    ]);
  });

  it('surfaces live progress notes as readable activity', () => {
    const log = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'progress',
          content: 'I found the failing Vercel project root and I am checking the deploy settings next.',
          phase: 'diagnosing',
          iteration: 2,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        category: 'progress',
        label: 'I found the failing Vercel project root and I am checking the deploy settings next.',
        details: ['phase: diagnosing'],
      }),
    ]);
  });

  it('rebuilds persisted reasoning summaries as visible thinking steps', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          eventType: 'thinking',
          summary: 'Thinking',
          detail: {
            iteration: 1,
            summary: "Next I'll inspect the matching customer rows.",
          },
        }),
      ],
      lane,
      'done',
      2_000
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        category: 'thinking',
        label: 'Thinking',
        details: ["Next I'll inspect the matching customer rows."],
      }),
    ]);
  });

  it('compacts empty ledger noise into a completed run summary', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'thinking-1',
          eventType: 'thinking',
          summary: '0',
          detail: { iteration: 0 },
        }),
        runEvent({
          id: 'response-1',
          eventType: 'output_created',
          summary: 'Response ready',
        }),
      ],
      lane,
      'done',
      2_000
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Completed run',
        tone: 'success',
      }),
    ]);
  });

  it('compacts an empty stopped ledger run into a Run stopped warning', () => {
    // A user stop records status 'done'; the quiet-closure flag must keep
    // the empty-log fallback from claiming the run completed.
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'thinking-1',
          eventType: 'thinking',
          summary: '0',
          detail: { iteration: 0 },
        }),
      ],
      lane,
      'done',
      2_000,
      true
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Run stopped',
        category: 'result',
        tone: 'warning',
      }),
    ]);
  });

  it('keeps persisted tool lifecycle rows concise by grouping stable tool events', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'prepared-1',
          eventType: 'file_read',
          summary: 'Prepared file_read',
          detail: { phase: 'prepared', toolName: 'file_read', inputPreview: '{"path":"src/main.ts"}' },
          groupId: 'run-1:tool:file_read',
          status: 'running',
        }),
        runEvent({
          id: 'started-1',
          eventType: 'file_read',
          summary: 'Started file_read',
          detail: { phase: 'started', toolName: 'file_read', inputPreview: '{"path":"src/main.ts"}' },
          groupId: 'run-1:tool:file_read',
          status: 'running',
        }),
        runEvent({
          id: 'result-1',
          eventType: 'tool_result',
          summary: 'Finished file_read',
          detail: { phase: 'finished', toolName: 'file_read', resultPreview: 'ok', durationMs: 42 },
          groupId: 'run-1:tool:file_read',
          status: 'complete',
        }),
      ],
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Reviewed main.ts',
        category: 'read',
        duration: '42ms',
        details: expect.arrayContaining(['output: ok']),
      }),
    ]);
  });

  it('adds command and output detail to durable terminal activity', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'terminal-started',
          eventType: 'terminal',
          summary: 'Started shell',
          detail: {
            phase: 'started',
            toolName: 'shell',
            inputPreview: JSON.stringify({ command: 'corepack pnpm typecheck', cwd: '/repo' }),
          },
          status: 'running',
        }),
        runEvent({
          id: 'terminal-finished',
          eventType: 'tool_result',
          summary: 'Finished shell',
          detail: {
            phase: 'finished',
            toolName: 'shell',
            resultPreview: 'Typecheck passed',
            durationMs: 1_250,
          },
          status: 'complete',
        }),
      ],
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Ran corepack pnpm typecheck',
        category: 'command',
        duration: '1.3s',
        details: expect.arrayContaining([
          'command: corepack pnpm typecheck',
          'cwd: /repo',
          'output: Typecheck passed',
        ]),
      }),
    ]);
  });

  it('surfaces failed command exit codes in durable terminal activity', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'terminal-started',
          eventType: 'terminal',
          summary: 'Started shell',
          detail: {
            phase: 'started',
            toolName: 'shell',
            inputPreview: JSON.stringify({ command: 'corepack pnpm test', cwd: '/repo' }),
          },
          status: 'running',
        }),
        runEvent({
          id: 'terminal-finished',
          eventType: 'tool_result',
          summary: 'Finished shell',
          detail: {
            phase: 'finished',
            toolName: 'shell',
            resultPreview: 'error: Command exited with code 2.\nMissing script: test',
            durationMs: 560,
          },
          status: 'failed',
        }),
      ],
      lane,
      'running'
    );

    // The command ran; a non-zero exit is its result, not a failure to run.
    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Command failed: corepack pnpm test',
        category: 'command',
        tone: 'error',
        duration: '560ms',
        nextStep: 'Review the command output, fix the reported issue, then rerun the check.',
        details: expect.arrayContaining([
          'command: corepack pnpm test',
          'cwd: /repo',
          'exit code: 2',
        ]),
        technicalDetails: expect.arrayContaining([
          expect.objectContaining({ kind: 'error', value: expect.stringContaining('Missing script: test') }),
        ]),
      }),
    ]);
  });

  it('surfaces failed command exit codes in live activity', () => {
    const log = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_execution_end',
          toolName: 'shell',
          toolResult: 'error: Command exited with code 1.\nBuild failed',
          isError: true,
          durationMs: 1_000,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Command failed',
        category: 'command',
        tone: 'error',
        duration: '1.0s',
        technicalDetails: expect.arrayContaining([
          expect.objectContaining({ kind: 'error', value: expect.stringContaining('Build failed') }),
        ]),
      }),
    ]);
  });

  it('says a command a signal ended ran, in the new wording and the old', () => {
    const label = (toolResult: string) =>
      agentSessionToRunLog(
        sessionWithSteps([
          {
            type: 'tool_execution_end',
            toolName: 'shell',
            toolResult,
            isError: true,
            durationMs: 1_000,
            timestamp: 1_100,
          },
        ]),
        lane,
        'running'
      )?.events[0]?.label;

    expect(label('error: Command was killed by signal 9.')).toBe('Command terminated');
    // Rows recorded before the signal was named.
    expect(label('error: Command exited with code unknown.\nSegmentation fault')).toBe(
      'Command ended unexpectedly'
    );
    expect(label('error: Command ended without an exit code.')).toBe('Command ended unexpectedly');
  });

  it('says a live command exited non-zero after its start row, and that one which never ran could not run', () => {
    const ran = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_execution_start',
          toolName: 'shell',
          toolInput: JSON.stringify({ command: 'cargo test --lib', cwd: '/repo' }),
          timestamp: 1_050,
        },
        {
          type: 'tool_execution_end',
          toolName: 'shell',
          toolResult: 'error: Command exited with code 101.\ntest result: FAILED. 1 passed; 1 failed',
          isError: true,
          durationMs: 2_000,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );
    expect(ran?.events).toEqual([
      expect.objectContaining({ label: 'Command failed: cargo test --lib', category: 'command', tone: 'error' }),
    ]);
    expect(ran?.events[0].technicalEvidence).toEqual([
      expect.objectContaining({ kind: 'command_result', command: 'cargo test --lib', cwd: '/repo', exitCode: 101, failed: true }),
    ]);

    const neverRan = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_execution_start',
          toolName: 'shell',
          toolInput: JSON.stringify({ command: 'cargo test --lib', cwd: '/repo' }),
          timestamp: 1_050,
        },
        {
          type: 'tool_execution_end',
          toolName: 'shell',
          toolResult: 'error: Failed to execute command: No such file or directory',
          isError: true,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );
    expect(neverRan?.events).toEqual([
      expect.objectContaining({ label: 'Couldn’t run cargo test --lib', tone: 'error' }),
    ]);
  });

  it('labels invalid web research input instead of saying research ran', () => {
    const durable = runEventsToRunLog(
      [
        runEvent({
          id: 'web-failed',
          eventType: 'tool_result',
          summary: 'Finished web_research',
          detail: {
            phase: 'finished',
            toolName: 'web_research',
            resultPreview: "error: Missing non-empty 'query' parameter",
          },
          status: 'failed',
        }),
      ],
      lane,
      'running'
    );
    expect(durable?.events).toEqual([
      expect.objectContaining({
        label: 'Couldn’t research the web',
        category: 'web',
        tone: 'error',
      }),
    ]);

    const live = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_execution_end',
          toolName: 'web_research',
          toolResult: "error: Missing non-empty 'query' parameter",
          isError: true,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );
    expect(live?.events).toEqual([
      expect.objectContaining({
        label: 'Couldn’t research the web',
        category: 'web',
        tone: 'error',
      }),
    ]);
  });

  it('summarizes partial web fetches without dumping raw tool JSON', () => {
    const log = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_call',
          toolName: 'web_research',
          toolInput: JSON.stringify({ query: '2026 World Cup semifinalists' }),
          timestamp: 1_100,
        },
        {
          type: 'tool_execution_end',
          toolName: 'web_research',
          toolResult: 'opaque raw result',
          activity: {
            kind: 'web_research',
            query: '2026 World Cup semifinalists',
            resultCount: 2,
            fetchedCount: 1,
            snippetCount: 1,
            failedCount: 0,
            sources: [
              {
                title: 'FIFA semifinal schedule',
                url: '',
                outcome: 'fetched',
              },
              {
                title: 'Olympics qualification report',
                url: '',
                outcome: 'snippet',
                reason: 'page timed out',
              },
            ],
          },
          durationMs: 8_100,
          timestamp: 1_200,
        },
      ]),
      lane,
      'running',
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Researched 2026 World Cup semifinalists',
        detail: '1 page fetched · 1 snippet retained',
        narrativeDetails: expect.arrayContaining([
          'Source: FIFA semifinal schedule — page fetched',
          'Source: Olympics qualification report — search snippet retained; page timed out',
        ]),
      }),
    ]);
    expect(log?.events[0].narrativeDetails?.join('\n')).not.toContain('"results"');
  });

  it('counts executions rather than compressed rows and keeps repeated tools separate', () => {
    const events = [
      runEvent({
        id: 'draft-1',
        sequence: 1,
        eventType: 'progress',
        summary: 'Drafting web_research...',
        detail: { phase: 'drafting_tool_call' },
      }),
      runEvent({
        id: 'web-start-1',
        sequence: 2,
        eventType: 'web_research',
        summary: 'Started web_research',
        status: 'running',
        groupId: 'run-1:tool:web_research',
        detail: {
          phase: 'started',
          toolName: 'web_research',
          inputPreview: JSON.stringify({ query: 'first query' }),
        },
      }),
      runEvent({
        id: 'web-end-1',
        sequence: 3,
        eventType: 'tool_result',
        summary: 'Finished web_research',
        groupId: 'run-1:tool:web_research',
        detail: { phase: 'finished', toolName: 'web_research', durationMs: 100 },
      }),
      runEvent({
        id: 'web-start-2',
        sequence: 4,
        eventType: 'web_research',
        summary: 'Started web_research',
        status: 'running',
        groupId: 'run-1:tool:web_research',
        detail: {
          phase: 'started',
          toolName: 'web_research',
          inputPreview: JSON.stringify({ query: 'second query' }),
        },
      }),
      runEvent({
        id: 'web-end-2',
        sequence: 5,
        eventType: 'tool_result',
        summary: 'Finished web_research',
        groupId: 'run-1:tool:web_research',
        detail: { phase: 'finished', toolName: 'web_research', durationMs: 200 },
      }),
      runEvent({
        id: 'citations',
        sequence: 6,
        eventType: 'citations_resolved',
        summary: 'Resolved 9 citations',
        detail: { count: 9 },
      }),
    ];

    const log = runEventsToRunLog(events, lane, 'done', 2_000);

    expect(log?.toolUseCount).toBe(2);
    expect(log?.events).toHaveLength(2);
    expect(log?.events.map((event) => event.label)).toEqual([
      'Researched first query',
      'Researched second query',
    ]);
    expect(log?.events.map((event) => runActivityDetailsForDisplay(event))).toEqual([[], []]);
  });

  it('keeps the effort level the run recorded', () => {
    const usage = (detail: Record<string, unknown>) =>
      runEventsToRunLog(
        [runEvent({ id: 'usage-1', eventType: 'model_usage', summary: 'Recorded model usage', detail })],
        lane,
        'done',
        2_000,
      );
    expect(usage({ reasoningEffort: 'high' })?.effort).toBe('high');
    expect(usage({ reasoningEffort: null })?.effort).toBeUndefined();
  });

  it('does not surface model usage bookkeeping as a visible activity row', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'usage-1',
          eventType: 'model_usage',
          summary: 'Recorded model usage',
          detail: { totalTokens: 128 },
        }),
      ],
      lane,
      'done',
      2_000
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Completed run',
      }),
    ]);
  });

  it('hides model bookkeeping rows behind the running placeholder', () => {
    const live = agentSessionToRunLog(
      sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
        { type: 'turn_end', iteration: 1, toolCallCount: 1, timestamp: 1_200 },
      ]),
      lane,
      'running'
    );
    expect(live?.events).toEqual([
      expect.objectContaining({
        label: 'Thinking',
        category: 'progress',
      }),
    ]);

    const durable = runEventsToRunLog(
      [
        runEvent({
          id: 'model-1',
          eventType: 'model_request',
          summary: 'Started model turn 1',
          status: 'running',
        }),
      ],
      lane,
      'running'
    );
    expect(durable?.events).toEqual([
      expect.objectContaining({
        label: 'Thinking',
        category: 'progress',
      }),
    ]);
  });

  it('preserves grounding failures as typed answer warnings even on complete ledger rows', () => {
    const events = runEventsToActivity([runEvent({
      id: 'grounding-1', eventType: 'grounding_warning', status: 'complete',
      summary: 'Answer failed grounding checks',
      detail: { reasons: ['The cited forecast was not retrieved.', 42] },
    })]);
    expect(events).toEqual([expect.objectContaining({
      tone: 'warning', verificationWarnings: ['The cited forecast was not retrieved.'],
    })]);
    expect(runEventsToActivity([runEvent({
      eventType: 'grounding_warning', status: 'complete', detail: { reasons: [] },
    })])[0].verificationWarnings).toEqual([
      'Some claims could not be verified against the sources read in this run.',
    ]);
  });

  it('keeps persisted model fallback visible as a warning row', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'model-1',
          eventType: 'model_request',
          summary: 'Started model turn 1',
          status: 'running',
          detail: { iteration: 1 },
        }),
        runEvent({
          id: 'fallback-1',
          eventType: 'model_fallback',
          summary: 'Switched model to gemini-2.5-flash-lite',
          status: 'complete',
          detail: {
            toProviderType: 'google',
            fromModel: 'gemini-2.5-flash',
            toModel: 'gemini-2.5-flash-lite',
            reasonPreview: 'Google AI API error: overloaded',
          },
        }),
      ],
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Switched model to gemini-2.5-flash-lite',
        category: 'model',
        tone: 'warning',
      }),
    ]);
    expect(log).toMatchObject({
      providerType: 'google',
      model: 'gemini-2.5-flash-lite',
    });
  });

  it('renders a recovered provider retry as a warning row, not Run failed', () => {
    // Durable path: the loop emits progress/provider_retry when a failed
    // model request is retried in-run. Honest framing is a warning row —
    // 'Run failed' is reserved for the terminal error event.
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'retry-1',
          eventType: 'progress',
          summary: 'Provider overloaded — retried',
          status: 'complete',
          detail: { phase: 'provider_retry', iteration: 2 },
        }),
      ],
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        category: 'progress',
        label: 'Provider overloaded — retried',
        tone: 'warning',
      }),
    ]);
  });

  it('renders a live provider retry step as a warning row', () => {
    const log = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'progress',
          content: 'Provider overloaded — retried',
          phase: 'provider_retry',
          iteration: 2,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        category: 'progress',
        label: 'Provider overloaded — retried',
        tone: 'warning',
      }),
    ]);
  });

  it('uses durable model usage as the actual completed model identity', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'usage-1',
          eventType: 'model_usage',
          summary: 'Recorded model usage',
          detail: { providerType: 'kimi', model: 'kimi-k2.6' },
        }),
      ],
      { ...lane, providerType: 'glasswork_pro', model: 'glassrouter/auto' },
      'done',
      2_000,
    );

    expect(log).toMatchObject({ providerType: 'kimi', model: 'kimi-k2.6' });
  });

  it('unwraps the tool result envelope into a readable output preview', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'read-finished',
          eventType: 'tool_result',
          summary: 'Finished file_read',
          detail: {
            phase: 'finished',
            toolName: 'file_read',
            resultPreview: JSON.stringify([{ output: '# GlassRouter\nSecond line', error: null }]),
          },
          status: 'complete',
        }),
      ],
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        category: 'read',
        details: expect.arrayContaining(['output: # GlassRouter\nSecond line']),
      }),
    ]);
  });

  it('formats the partial-failure envelope as an error line plus per-item lines', () => {
    const preview = cleanToolResultPreview(
      JSON.stringify({
        error: 'One or more parallel reads failed',
        output: [
          { toolName: 'file_read', success: true, input: { path: 'src/main.ts' } },
          {
            toolName: 'file_read',
            success: false,
            error: 'File not found: src/missing.ts',
            input: { path: 'src/missing.ts' },
          },
        ],
      })
    );

    expect(preview.isError).toBe(true);
    expect(preview.text).toBe(
      [
        'One or more parallel reads failed',
        'src/main.ts',
        'src/missing.ts: File not found: src/missing.ts',
      ].join('\n')
    );
  });

  it('caps partial-failure envelope previews at six item lines', () => {
    const preview = cleanToolResultPreview(
      JSON.stringify({
        error: 'One or more parallel reads failed',
        output: Array.from({ length: 9 }, (_, index) => ({
          success: true,
          input: { path: `src/file-${index}.ts` },
        })),
      })
    );

    expect(preview.text?.split('\n')).toHaveLength(7);
  });

  it('labels parallel_read batches as Read N files with per-file details', () => {
    const live = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_call',
          toolName: 'parallel_read',
          toolInput: JSON.stringify({
            calls: [
              { toolName: 'file_read', input: { path: 'src/alpha.ts' } },
              { toolName: 'file_read', input: { path: 'src/beta.ts' } },
            ],
          }),
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );
    expect(live?.events).toEqual([
      expect.objectContaining({
        label: 'Reviewed 2 project files',
        category: 'read',
        details: ['Read alpha.ts', 'Read beta.ts'],
      }),
    ]);

    const durable = runEventsToRunLog(
      [
        runEvent({
          id: 'parallel-started',
          eventType: 'tool_call',
          summary: 'Started parallel_read',
          detail: {
            phase: 'started',
            toolName: 'parallel_read',
            inputPreview: JSON.stringify({
              calls: [
                { toolName: 'file_read', input: { path: 'src/alpha.ts' } },
                { toolName: 'file_read', input: { path: 'src/beta.ts' } },
              ],
            }),
          },
          status: 'running',
        }),
      ],
      lane,
      'running'
    );
    expect(durable?.events).toEqual([
      expect.objectContaining({
        label: 'Reviewed 2 project files',
        category: 'read',
        details: expect.arrayContaining(['Read alpha.ts', 'Read beta.ts']),
      }),
    ]);
  });

  it('labels a single-call parallel_read with the file basename', () => {
    const live = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_call',
          toolName: 'parallel_read',
          toolInput: JSON.stringify({
            calls: [{ toolName: 'file_read', input: { path: 'src/alpha.ts' } }],
          }),
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );
    expect(live?.events).toEqual([
      expect.objectContaining({
        label: 'Reviewed alpha.ts',
        category: 'read',
      }),
    ]);
  });

  it('marks envelope errors and detail.isError with the error tone', () => {
    const log = runEventsToRunLog(
      [
        runEvent({
          id: 'shell-finished',
          eventType: 'tool_result',
          summary: 'Finished shell',
          detail: {
            phase: 'finished',
            toolName: 'shell',
            isError: true,
            resultPreview: JSON.stringify([{ output: null, error: 'command not found' }]),
          },
          status: 'complete',
        }),
      ],
      lane,
      'running'
    );

    expect(log?.events).toEqual([
      expect.objectContaining({
        tone: 'error',
        details: expect.arrayContaining(['output: command not found']),
      }),
    ]);
  });

  it('suppresses todo_write bookkeeping on both call and execution-end', () => {
    const live = agentSessionToRunLog(
      sessionWithSteps([
        {
          type: 'tool_execution_end',
          toolName: 'todo_write',
          toolResult: 'ok',
          isError: false,
          timestamp: 1_100,
        },
      ]),
      lane,
      'running'
    );
    expect(live?.events).toEqual([
      expect.objectContaining({ label: 'Thinking', category: 'progress' }),
    ]);

    const durable = runEventsToRunLog(
      [
        runEvent({
          id: 'todo-finished',
          eventType: 'tool_result',
          summary: 'Finished todo_write',
          detail: { phase: 'finished', toolName: 'todo_write', resultPreview: 'ok' },
          status: 'complete',
        }),
      ],
      lane,
      'running'
    );
    expect(durable?.events).toEqual([
      expect.objectContaining({ label: 'Thinking', category: 'progress' }),
    ]);
  });

  it('reports live thinking and writing status from streamed deltas', () => {
    const waiting = sessionWithSteps([{ type: 'turn_start', iteration: 1, timestamp: 1_100 }]);
    expect(workroomRunStatus(waiting, 'work')).toBe('Thinking...');

    expect(
      workroomRunStatus({ ...waiting, streamingReasoning: 'weighing options' }, 'work')
    ).toBe('Thinking...');

    // A streamed answer outranks reasoning: the model moved on to writing.
    expect(
      workroomRunStatus(
        { ...waiting, streamingReasoning: 'weighing options', streamingAnswer: 'Here is' },
        'work'
      )
    ).toBe('Writing response...');
  });

  it('surfaces the drafting-tool-call progress step as the live status', () => {
    expect(
      workroomRunStatus(
        sessionWithSteps([
          { type: 'turn_start', iteration: 1, timestamp: 1_100 },
          {
            type: 'progress',
            content: 'Drafting spreadsheet_model_apply...',
            phase: 'drafting_tool_call',
            iteration: 1,
            timestamp: 1_150,
          },
        ]),
        'workmate'
      )
    ).toBe('Preparing the next action…');
  });

  it('renders streamed reasoning inside a visible thinking row', () => {
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
      ]),
      streamingReasoning: 'The user wants totals per region.',
      streamingReasoningIteration: 1,
    };

    const log = agentSessionToRunLog(session, lane, 'running');

    expect(log?.events).toEqual([
      expect.objectContaining({
        label: 'Thinking',
        category: 'thinking',
        fullText: 'The user wants totals per region.',
      }),
    ]);
  });

  it('gives each turn its own expandable full-text thinking row', () => {
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
        { type: 'turn_start', iteration: 2, timestamp: 2_100 },
        { type: 'thinking', timestamp: 2_101 },
      ]),
      turnReasoning: [
        { iteration: 1, text: 'I need to check the assumptions sheet first.' },
      ],
      streamingReasoning: 'I will verify the balance sheet ties.',
      streamingReasoningIteration: 2,
    };

    const log = agentSessionToRunLog(session, lane, 'running');
    const thinkingRows = (log?.events ?? []).filter(
      (event) => event.category === 'thinking' && event.fullText
    );

    expect(thinkingRows.map((event) => event.fullText)).toEqual([
      'I need to check the assumptions sheet first.',
      'I will verify the balance sheet ties.',
    ]);
    expect(thinkingRows[0]?.detail).toBe('I need to check the assumptions sheet first.');
  });

  it('keeps long provider reasoning whole behind the collapsed row with a bounded title', () => {
    const sentences = [
      'I need to inspect the project files before relying on web research.',
      'I will compare the local product description with the external sources and summarize the material differences and reconcile every mismatch I find along the way.',
      'Let me verify the citations before drafting the answer.',
    ];
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
      ]),
      streamingReasoning: sentences.join(' '),
      streamingReasoningIteration: 1,
    };

    const log = agentSessionToRunLog(session, lane, 'running');
    const row = log?.events.find((event) => event.category === 'thinking');

    // Full text retained — nothing summarized away.
    expect(row?.fullText).toContain(sentences[0]);
    expect(row?.fullText).toContain('Let me verify the citations');
    // The collapsed title is the first sentence, bounded.
    expect(row?.detail).toBe(sentences[0]);
    expect((row?.detail ?? '').length).toBeLessThanOrEqual(80);
  });

  it('never displays an inferred user identity or occupation from reasoning', () => {
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
      ]),
      streamingReasoning: [
        'The user is Avery Example, a hedge fund manager who wants precise numbers.',
        'Based on the username, I may know who this is.',
        'I need to inspect the matching customer rows and calculate the total.',
      ].join(' '),
      streamingReasoningIteration: 1,
    };

    const row = agentSessionToRunLog(session, lane, 'running')
      ?.events.find((event) => event.category === 'thinking');

    expect(row?.fullText).toContain('I need to inspect the matching customer rows');
    expect(row?.fullText).not.toMatch(/Avery|Example|hedge fund|username/i);
  });

  it('keeps a previous turn reasoning on its own row, never the next turn row', () => {
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
        { type: 'turn_end', iteration: 1, toolCallCount: 1, timestamp: 1_150 },
        { type: 'turn_start', iteration: 2, timestamp: 1_200 },
        { type: 'thinking', timestamp: 1_201 },
      ]),
      turnReasoning: [{ iteration: 1, text: 'turn one reasoning' }],
      streamingReasoning: '',
      streamingReasoningIteration: null,
    };

    const log = agentSessionToRunLog(session, lane, 'running');
    const thinkingRows = (log?.events ?? []).filter(
      (event) => event.category === 'thinking' && event.fullText
    );

    // Turn 1's text renders on turn 1's row; turn 2 has no text yet.
    expect(thinkingRows).toHaveLength(1);
    expect(thinkingRows[0]?.fullText).toBe('turn one reasoning');
  });

  it('keeps streamed reasoning visible while the same turn tools run', () => {
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
        { type: 'turn_end', iteration: 1, toolCallCount: 1, timestamp: 1_150 },
        {
          type: 'tool_execution_start',
          toolName: 'file_read',
          toolInput: JSON.stringify({ path: 'src/main.ts' }),
          timestamp: 1_160,
        },
      ]),
      streamingReasoning: 'checking files',
      streamingReasoningIteration: 1,
    };

    const log = agentSessionToRunLog(session, lane, 'running');

    expect(log?.events).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          label: 'Thinking',
          category: 'thinking',
          fullText: 'checking files',
        }),
      ])
    );
  });

  it('does not report a tool as used before approval and shows the wait', () => {
    const session = sessionWithSteps([
      {
        type: 'tool_call',
        toolName: 'document_read',
        toolInput: JSON.stringify({ path: '/tmp/report.docx' }),
        timestamp: 1_100,
      },
      {
        type: 'approval_needed',
        toolName: 'document_read',
        toolInput: JSON.stringify({ path: '/tmp/report.docx' }),
        timestamp: 1_101,
      },
    ]);

    const log = agentSessionToRunLog(session, lane, 'running');

    expect(log?.events).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ label: 'Prepared document read', category: 'read' }),
        expect.objectContaining({
          label: 'Waiting for approval: document read',
          category: 'review',
          tone: 'warning',
        }),
      ])
    );
    expect(log?.events.some((event) => event.label === 'Used document read')).toBe(false);
  });

  it('does not report Thinking... from a stale turn reasoning', () => {
    const session: AgentSession = {
      ...sessionWithSteps([
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'turn_end', iteration: 1, toolCallCount: 0, timestamp: 1_150 },
        { type: 'turn_start', iteration: 2, timestamp: 1_200 },
      ]),
      streamingReasoning: 'left over from turn 1',
      streamingReasoningIteration: 1,
    };

    expect(workroomRunStatus(session, 'work')).toBe('Thinking...');
  });

  it('formats run durations compactly', () => {
    expect(formatRunDuration(1_000)).toBe('1s');
    expect(formatRunDuration(38_000)).toBe('38s');
    expect(formatRunDuration(60_000)).toBe('1m');
    expect(formatRunDuration(2 * 60_000 + 14_000)).toBe('2m 14s');
    expect(formatRunDuration(17 * 60_000 + 8_000)).toBe('17m 8s');
  });

  it('keeps status and error copy friendly at the UI boundary', () => {
    expect(
      workroomRunStatus(
        sessionWithSteps([
          {
            type: 'tool_call',
            toolName: 'web_research',
            toolInput: JSON.stringify({ query: 'NotebookLM source limits' }),
            timestamp: 1_100,
          },
        ]),
        'work'
      )
    ).toBe('Researching NotebookLM source limits…');

    expect(
      friendlyRunError(
        'SimpleLoop run failed: llm.chat failed at iteration 6: Google AI API error: 503 UNAVAILABLE'
      )
    ).toContain('temporarily unavailable');

    expect(
      friendlyRunError(
        'SimpleLoop run failed: llm.chat failed at iteration 15: Google AI API error: Rate limit reached — free tier quota exhausted. Wait a minute and try again, or switch to a different model.'
      )
    ).toBe(
      'Rate limit reached — free tier quota exhausted. Wait a minute and try again, or switch to a different model.'
    );
  });

  it('preserves explicit incomplete handoffs even when partial text mentions provider errors', () => {
    for (const reason of ['turn', 'tool-call', 'output-token']) {
      const handoff = `Run incomplete: the ${reason} limit was reached. Send a follow-up to continue.\n\nPartial finding: source mentions 503 and no response.`;
      expect(friendlyRunError(`SimpleLoop run failed: ${handoff}`)).toBe(handoff);
    }
  });

  it('keeps provider interruption handoffs even when the partial answer mentions another error', () => {
    const handoff = 'Ollama response incomplete: stream ended.\n\nPartial answer:\nThe source recorded 503 requests with no response.';
    expect(friendlyRunError(handoff)).toBe(handoff);
  });

  it('never rewrites a failure GlassWork did not retry into one it retried', () => {
    // A stream cut mid-reasoning can carry the provider's overloaded error;
    // the host did not retry, so the copy must not claim it did.
    const interrupted =
      'The connection to anthropic/claude-opus dropped while the model was thinking (after 42 seconds): ' +
      'overloaded_error: Overloaded. GlassWork did not retry automatically, so you are not charged twice ' +
      'for the same reasoning. Send your message again to retry.';
    expect(friendlyRunError(interrupted)).toBe(interrupted);
    expect(friendlyRunError(`SimpleLoop run failed: ${interrupted}`)).toBe(interrupted);
    const failure = runEventsToActivity([
      runEvent({ eventType: 'error', status: 'failed', summary: interrupted, detail: { error: interrupted } }),
    ]);
    expect(failure.map((event) => event.tone)).toEqual(['error']);
  });

  it('keeps what the host said after its last try on the ChatGPT plan', () => {
    // llm::openai_responses::chatgpt_plan after_refusal: the plan's own copy
    // says the sign-in stands, which the generic rewrite would drop.
    const refused =
      'ChatGPT plan use is unavailable right now. OpenAI said: Direct routing is temporarily unavailable. ' +
      '(request id req_503) GlassWork stopped after 3 of 3 tries. Your sign-in is unchanged: try again later, ' +
      'or choose another model.';
    expect(friendlyRunError(`SimpleLoop run failed: ${refused}`)).toBe(refused);
    const limit = 'GlassWork has reached its ChatGPT limit.';
    expect(friendlyRunError(`SimpleLoop run failed: ${limit}`)).toBe(limit);
  });

  it('keeps a BYOK provider\'s billing stop instead of GlassRouter\'s credits copy', () => {
    // The host's stop for OpenRouter's HTTP 402 (llm::openai_compat
    // account_action_reason): the user funds THAT account, not GlassWork.
    const billing =
      'Insufficient credits. Add more using https://openrouter.ai/settings/credits. The provider account ' +
      'needs credit, quota or a higher spend limit before this request can run. Add credit, raise the spend ' +
      'limit or check billing at the provider, or choose another model. GlassWork did not retry or send a ' +
      'plain-request fallback.';
    expect(friendlyRunError(`SimpleLoop run failed: OpenRouter API error: ${billing}`)).toBe(billing);
  });

  it('puts a failed run\'s provider reason on its durable error row', () => {
    // The ledger keeps only errorPreview (event_sink.rs); without it the row
    // fell back to "Review the technical details, correct the issue, and try
    // again." while the reason sat under Technical details (run_04d63342).
    const [row] = runEventsToActivity([runEvent({
      eventType: 'error', status: 'failed', summary: 'Run failed',
      detail: { errorPreview: 'SimpleLoop run failed: Z.ai API error: Insufficient balance or no resource package. Please recharge.' },
    })]);
    expect(row.detail).toBe('Insufficient balance or no resource package. Please recharge.');
  });
});

describe('live run presentation skip', () => {
  // One alternative value per AgentSession field. The mapped type makes a
  // new session field a compile error here, so every field gets probed.
  const alternatives: { [K in keyof AgentSession]-?: (session: AgentSession) => AgentSession[K] } = {
    runtimeGeneration: (session) => `${session.runtimeGeneration ?? 'launch'}-next`,
    steps: (session) => [
      ...session.steps,
      { type: 'tool_call', toolName: 'search', toolInput: '{"query":"totals"}', timestamp: 1_900 },
    ],
    isRunning: (session) => !session.isRunning,
    pendingApproval: (session) =>
      session.pendingApproval
        ? null
        : { requestId: 'approval-1', toolName: 'shell', toolInput: '{}', reason: 'destructive tool call' },
    planCandidates: (session) => session.planCandidates.length ? [] : [{
      id: 'plan-1', label: 'Plan A', providerType: 'openai', model: 'gpt-5.6-luna',
      plan: { steps: [], originalRequest: 'Build the model' }, generatedAt: '2026-09-28T00:00:00Z',
    }],
    planSelection: (session) => session.planSelection ? null : {
      id: 'selection-1', selectedPlanId: 'plan-1', rejectedPlanIds: [], rationale: 'Simplest.',
      mergedSuggestions: [], confidence: 0.8, reviewerProviderType: 'openai', reviewerModel: 'gpt-5.6-luna',
      createdAt: '2026-09-28T00:00:00Z',
    },
    todos: (session) => session.todos.length
      ? []
      : [{ content: 'Run checks', activeForm: 'Running checks', status: 'in_progress' }],
    streamingAnswer: (session) => session.streamingAnswer.trim() ? '' : 'Drafting the answer',
    streamingAnswerIteration: (session) => (session.streamingAnswerIteration ?? 0) + 1,
    streamingReasoning: (session) => session.streamingReasoning.trim() ? '' : 'Checking the ledger totals.',
    streamingReasoningIteration: (session) => (session.streamingReasoningIteration ?? 0) + 1,
    turnReasoning: (session) => session.turnReasoning.length ? [] : [{ iteration: 1, text: 'Earlier turn thought.' }],
    resolvedCitations: (session) => session.resolvedCitations ? undefined : [{ id: 'citation-1', displayNumber: 1 }],
  };

  // Live states that between them reach every branch the presenter reads.
  const running = (overrides: Partial<AgentSession>): AgentSession => ({
    ...emptyAgentSession(), isRunning: true, runtimeGeneration: 'launch', ...overrides,
  });
  const states: AgentSession[] = [
    running({
      steps: [
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'thinking', timestamp: 1_101 },
        { type: 'turn_start', iteration: 2, timestamp: 1_200 },
      ],
      streamingReasoning: 'Weighing the totals.',
      streamingReasoningIteration: 2,
      turnReasoning: [{ iteration: 1, text: 'Reading the workbook first.' }],
    }),
    running({
      steps: [
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'progress', phase: 'model_waiting', iteration: 1, timestamp: 1_150 },
      ],
      streamingReasoning: 'Weighing the totals.',
      streamingReasoningIteration: 1,
    }),
    running({
      steps: [
        { type: 'turn_start', iteration: 1, timestamp: 1_100 },
        { type: 'progress', phase: 'drafting_tool_call', iteration: 1, timestamp: 1_150 },
      ],
      todos: [{ content: 'Run checks', activeForm: 'Running checks', status: 'in_progress' }],
    }),
  ];
  const present = (session: AgentSession) => JSON.stringify(presentAgentRun({ session, lane, status: 'running' }));

  it('re-projects whenever a session change can change the live presentation', () => {
    // The live reasoning row is stamped with the clock; hold it still so
    // only the probed field can move the output.
    const clock = vi.spyOn(Date, 'now').mockReturnValue(5_000);
    const changedBy = new Set<string>();
    for (const state of states) {
      const output = present(state);
      expect(present({ ...state })).toBe(output);
      for (const key of Object.keys(alternatives) as (keyof AgentSession)[]) {
        const next = { ...state, [key]: alternatives[key](state) } as AgentSession;
        if (present(next) === output) continue;
        changedBy.add(key);
        expect(agentRunPresentationUnchanged(state, next), `${key} changed the live presentation`).toBe(false);
      }
    }
    // The states exercise every compared key, and no other field moves output.
    expect([...changedBy].sort()).toEqual([...AGENT_RUN_PRESENTATION_KEYS].sort());
    clock.mockRestore();
  });

  it('skips answer deltas that keep an answer streaming', () => {
    const drafting = running({ steps: [{ type: 'turn_start', iteration: 1, timestamp: 1_100 }], streamingAnswer: 'Here' });
    expect(agentRunPresentationUnchanged(drafting, { ...drafting, streamingAnswer: 'Here is the total' })).toBe(true);
    expect(agentRunPresentationUnchanged(drafting, { ...drafting, streamingAnswer: ' ' })).toBe(false);
  });
});


it('describes project-root inspection and searches with useful subjects', () => {
  const log = agentSessionToRunLog(sessionWithSteps([
    { type: 'tool_execution_start', toolName: 'inspect', toolInput: JSON.stringify({ target: '.', request: { type: 'summary' } }), timestamp: 1000 },
    { type: 'tool_execution_end', toolName: 'inspect', toolResult: 'README.md', timestamp: 1001 },
    { type: 'tool_execution_start', toolName: 'search', toolInput: JSON.stringify({ scope: 'project', path: '.', query: 'GlassMate' }), timestamp: 1002 },
    { type: 'tool_execution_end', toolName: 'search', toolResult: 'plans/glassmate.md', timestamp: 1003 },
  ]), lane, 'done');
  expect(log?.events.map((event) => event.label)).toEqual(['Reviewed the project root', 'Searched the project for GlassMate']);
});
