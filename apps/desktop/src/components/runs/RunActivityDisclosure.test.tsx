import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkroomTurn } from '@/stores/surfaceSessionStore';
import { RunActivityDisclosure } from './RunActivityDisclosure';

// Simulate a mounted disclosure whose last material change was 150 seconds
// ago. A quiet UI is not evidence that a provider request is idle.
vi.mock('react', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react')>();
  return {
    ...actual,
    useRef: (initialValue: unknown) => actual.useRef(
      typeof initialValue === 'number' ? initialValue - 150_000 : initialValue,
    ),
  };
});

afterEach(() => { vi.useRealTimers(); });

describe('run activity current status', () => {
  it('shows verification warnings while completed activity is collapsed, without claiming the answer is verified', () => {
    const turn: WorkroomTurn = {
      id: 'warning', threadKey: 'session:test', role: 'agent', content: 'A forecast claim.',
      status: 'done', createdAt: 1,
      runLog: { startedAt: 1, completedAt: 2, status: 'done', events: [{
        id: 'grounding', label: 'Answer failed grounding checks', category: 'tool',
        tone: 'warning', timestamp: 2,
        verificationWarnings: ['The forecast source was missing.', 'The forecast source was missing.'],
      }] },
    };
    const markup = renderToStaticMarkup(<RunActivityDisclosure turn={turn} />);
    expect(markup).toContain('aria-expanded="false"');
    expect(markup).toContain('data-testid="run-verification-warning"');
    expect(markup).toContain('Answer needs verification');
    expect(markup.match(/The forecast source was missing\./g)).toHaveLength(1);
    expect(markup).not.toContain('text-status-green');
    const clean = renderToStaticMarkup(<RunActivityDisclosure turn={{
      ...turn, runLog: { ...turn.runLog!, events: [] },
    }} />);
    expect(clean).not.toContain('run-verification-warning');
    expect(clean).toContain('text-status-green');
    // A finished run whose trace failed to load is not a verified answer.
    const unknown = renderToStaticMarkup(<RunActivityDisclosure turn={{
      ...turn, runLog: { ...turn.runLog!, events: [], traceUnavailable: true },
    }} />);
    expect(unknown).toContain('data-testid="run-trace-unavailable"');
    expect(unknown).toContain('verification status is unknown');
    expect(unknown).not.toContain('text-status-green');
    // Once the trace loads, the recorded warning wins over the unknown note.
    const loaded = renderToStaticMarkup(<RunActivityDisclosure turn={{
      ...turn, runLog: { ...turn.runLog!, traceUnavailable: true },
    }} />);
    expect(loaded).toContain('Answer needs verification');
    expect(loaded).not.toContain('run-trace-unavailable');
  });

  it('offers Manage usage and another model only when the ChatGPT limit ended the run', () => {
    const turn: WorkroomTurn = {
      id: 'limit', threadKey: 'session:test', role: 'agent', content: 'Run paused',
      status: 'failed', createdAt: 1,
      runLog: { startedAt: 1, completedAt: 2, status: 'failed', events: [], stopReason: 'chatgpt_plan_limit' },
    };
    const markup = renderToStaticMarkup(<RunActivityDisclosure turn={turn} />);
    expect(markup).toContain('GlassWork has reached its ChatGPT limit.');
    expect(markup).toContain('Manage usage');
    expect(markup).toContain('Choose another model');
    expect(markup).toContain('Run paused');
    // OpenAI gives no reset time, so none is invented.
    expect(markup).not.toMatch(/reset|try again (in|at)/i);
    const other = renderToStaticMarkup(<RunActivityDisclosure turn={{
      ...turn, runLog: { ...turn.runLog!, stopReason: 'max_iterations' },
    }} />);
    expect(other).not.toContain('chatgpt-limit');
  });

  it('shows elapsed command time without implying streamed output or a completed result', () => {
    vi.useFakeTimers();
    vi.setSystemTime(91_000);
    const turn: WorkroomTurn = {
      id: 'command', threadKey: 'session:test', role: 'agent', content: 'Working...',
      status: 'running', createdAt: 1_000,
      runLog: { startedAt: 1_000, status: 'running', events: [{
        id: 'shell-start', label: 'Ran cargo test', category: 'command', timestamp: 1_000,
        technicalDetails: [{ kind: 'tool', label: 'Tool', value: 'shell' },
          { kind: 'arguments', label: 'Arguments', value: '{"command":"cargo test"}' }],
      }] },
    };
    const markup = renderToStaticMarkup(<RunActivityDisclosure turn={turn} />);
    expect(markup).toContain('1m 30s elapsed');
    expect(markup).toContain('Output appears when the command finishes');
    expect(markup).not.toContain('Completed');
    const completed = renderToStaticMarkup(<RunActivityDisclosure turn={{ ...turn, status: 'done' }} />);
    expect(completed).not.toContain('run-command-elapsed');
  });

  it.each([
    ['review', 'text_edit', {}, 'edit'],
    ['command', 'shell', {}, 'command'],
    ['read', 'inspect', { target: '/tmp/chart.png' }, 'image'],
    ['read', 'file_read', { path: '/tmp/README.md' }, 'read'],
  ] as const)('renders the %s/%s activity icon without adding an interactive control', (category, tool, input, icon) => {
    const turn: WorkroomTurn = {
      id: 'icons', threadKey: 'session:test', role: 'agent', content: 'Thinking...',
      status: 'running', createdAt: 1,
      runLog: { startedAt: 1, status: 'running', events: [{
        id: 'action', label: 'Recorded action', category, tone: 'success', timestamp: 1,
        technicalDetails: [
          { kind: 'tool', label: 'Tool', value: tool },
          { kind: 'arguments', label: 'Arguments', value: JSON.stringify(input) },
        ],
      }] },
    };
    const markup = renderToStaticMarkup(<RunActivityDisclosure turn={turn} />);
    expect(markup).toContain(`data-testid="run-activity-icon-${icon}"`);
    expect(markup).toMatch(new RegExp(`data-testid="run-activity-icon-${icon}"[^>]*aria-hidden="true"`));
  });

  it.each([
    ['openai', 'Reviewing the workbook...', 'read'],
    ['openai', 'Waiting for the model...', 'model'],
    ['ollama', 'Waiting for the model...', 'model'],
    ['openai', 'Waiting for your approval', 'review'],
  ] as const)('shows the runtime status without inventing an idle deadline: %s/%s', (providerType, content, category) => {
    vi.useFakeTimers();
    vi.setSystemTime(151_000);
    const turn: WorkroomTurn = {
      id: 'turn', threadKey: 'session:test', role: 'agent', content,
      status: 'running', createdAt: 1_000,
      runLog: {
        startedAt: 1_000, status: 'running', providerType,
        events: [{ id: 'started', label: content, category, timestamp: 1_000,
          ...(category === 'read' ? { aggregationKey: 'inspect:map:workbook' } : {}) }],
      },
    };
    const markup = renderToStaticMarkup(<RunActivityDisclosure turn={turn} />);
    expect(markup).toContain('data-testid="run-current-activity"');
    expect(markup).toContain(content);
    expect(markup).not.toContain('No model output');
    expect(markup).not.toContain('stops automatically');
  });
});
