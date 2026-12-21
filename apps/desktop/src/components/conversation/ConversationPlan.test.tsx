import { expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { WorkroomTurn } from '@/stores/surfaceSessionStore';
vi.mock('@/lib/shell', () => ({ openInBrowser: vi.fn() }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn(), showSuccess: vi.fn() }));
import { ConversationResult } from './ConversationResultCard';

it('renders the full plan with nested lists, file links and clickable citations', () => {
  const turn: WorkroomTurn = {
    id: 'plan', threadKey: 'task-a', role: 'agent', content: 'Plan ready.', createdAt: 0,
    citations: [{ id: 'kc1', sourceTitle: 'Architecture', sourceId: 'architecture', excerpt: 'Memory is explicit.', supportStrength: 'strong' }],
    result: { kind: 'visual_plan', title: 'GlassMate', summary: 'A short summary',
      mdx: '# GlassMate\n\n1. Build memory [1]\n   - Read `src/memory.ts`\n   - Keep **scope** explicit' },
  };
  const html = renderToStaticMarkup(<ConversationResult turn={turn} onOpenCitation={vi.fn()} onOpenFile={vi.fn()} />);
  expect(html).toContain('>1</button>');
  expect(html).toContain('aria-disabled="false"');
  expect(html).toContain('aria-label="Open src/memory.ts"');
  expect(html).toContain('scope</strong>');
  expect(html).toContain('<ul');
  expect(html).not.toContain('A short summary');
  expect(html).not.toContain('Target: plan');
});
