import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { ConversationResult } from './ConversationResultCard';
import { changedFileDiff } from '@/lib/changedFileDiff';
import { api } from '@/lib/tauri';
import type { WorkroomTurn } from '@/stores/surfaceSessionStore';

const plan: WorkroomTurn = {
  id: 'plan', role: 'agent', threadKey: 'thread', content: '', createdAt: 0,
  result: { kind: 'visual_plan', title: 'Monthly report', mdx: 'January revenue is [[val:monthly!B2]].' },
  anchors: [{ kind: 'val', reference: 'monthly!B2', alive: true, role: 'input', liveValueSnapshot: '1200' }],
};

describe('saved plan spreadsheet references', () => {
  it('renders captured values through the same chip contract as ordinary answers', () => {
    const html = renderToStaticMarkup(<ConversationResult turn={plan} onOpenAnchor={() => {}} />);
    expect(html).toContain('>1200</button>');
    expect(html).toContain('aria-disabled="false"');
    expect(html).not.toContain('[[val:');
  });

  it('distinguishes pending and failed resolution without exposing raw markers', () => {
    const pending = renderToStaticMarkup(<ConversationResult turn={{ ...plan, anchors: [], anchorsPending: true }} />);
    expect(pending).toContain('>…</button>');
    expect(pending).not.toContain('#REF!');
    const missing = renderToStaticMarkup(<ConversationResult turn={{ ...plan, anchors: [] }} />);
    expect(missing).toContain('>#REF!</button>');
    expect(missing).not.toContain('[[val:');
  });
});

describe('grounded answers', () => {
  it('says when the answer check did not finish', () => {
    const render = (answerCheckFailed?: boolean) => renderToStaticMarkup(
      <ConversationResult turn={{
        ...plan,
        result: { kind: 'gr', analysis: {
          query: 'What was billed?', mode: 'ask', answer: 'The invoice total is 125.',
          citations: [], claims: [], contradictions: [], unsupported: false, answerCheckFailed,
        } },
      }} />,
    );
    expect(render(true)).toContain('The answer check did not finish');
    expect(render(true)).toContain('The invoice total is 125.');
    expect(render()).not.toContain('gr-answer-check-notice');
  });
});

describe('changed-file previews', () => {
  it.each(['constructor', '__proto__'])('renders a change to a file named %s', (path) => {
    const turn: WorkroomTurn = {
      ...plan,
      result: { kind: 'changes', cwd: '/copy', changedFiles: [
        { path, status: 'added', additions: 1, deletions: 0 },
      ] },
    };
    expect(renderToStaticMarkup(<ConversationResult turn={turn} />)).toContain(path);
  });

  it('names the original path of a renamed file', () => {
    const turn: WorkroomTurn = {
      ...plan,
      result: { kind: 'changes', cwd: '/copy', baseHead: 'abc123', changedFiles: [
        { path: 'after.md', originalPath: 'before.md', status: 'renamed', additions: 0, deletions: 0 },
      ] },
    };
    const html = renderToStaticMarkup(<ConversationResult turn={turn} />);
    expect(html).toContain('after.md');
    expect(html).toContain('renamed from before.md');
  });

  it('diffs a run copy against its base commit, as its file list was measured', async () => {
    const againstBase = vi.spyOn(api, 'gitWorktreeRunCopyFileDiff').mockResolvedValue('+added');
    const againstHead = vi.spyOn(api, 'gitFileDiff').mockResolvedValue('');

    await expect(changedFileDiff('/copy', 'src/a.ts', 'abc123')).resolves.toBe('+added');
    expect(againstBase).toHaveBeenCalledWith('/copy', 'src/a.ts', 'abc123');
    expect(againstHead).not.toHaveBeenCalled();

    await changedFileDiff('/project', 'src/a.ts');
    expect(againstHead).toHaveBeenCalledWith('/project', 'src/a.ts');
  });
});
