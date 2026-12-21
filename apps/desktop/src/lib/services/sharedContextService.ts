import type { ContextLedgerEvent } from '@/lib/ipc/research';
import type { WorkTreeNode, WorkTreeView } from '@/lib/ipc/worktree';
import { api } from '@/lib/tauri';
import type { SurfaceId } from '@/lib/surfaces';

export interface SharedProjectTask {
  request: string;
  summary: string;
}

export interface SharedContextSnapshot {
  recentTasks: SharedProjectTask[];
  recentProjectEvents: ContextLedgerEvent[];
  recentSessionEvents: ContextLedgerEvent[];
  workTree: WorkTreeView | null;
}

function truncate(value: string, max: number): string {
  const trimmed = value.trim();
  if (trimmed.length <= max) return trimmed;
  return `${trimmed.slice(0, Math.max(0, max - 3)).trimEnd()}...`;
}

function parseRecentTask(value: unknown): SharedProjectTask | null {
  if (!value || typeof value !== 'object') return null;
  const request = 'request' in value && typeof value.request === 'string' ? value.request.trim() : '';
  if (!request) return null;
  const summary = 'summary' in value && typeof value.summary === 'string' ? value.summary.trim() : '';
  return {
    request,
    summary,
  };
}

function summarizeWorkTreeNode(
  node: WorkTreeNode,
  activeNodeId: string | null | undefined,
  lines: string[],
  depth = 0
) {
  if (lines.length >= 5) return;
  const indent = depth > 0 ? `${'  '.repeat(depth)}` : '';
  const activeMarker = node.id === activeNodeId ? ' (active)' : '';
  const summary = node.summary ? ` - ${truncate(node.summary, 120)}` : '';
  lines.push(`${indent}- ${node.title || node.kind}${activeMarker}${summary}`);
  node.children.forEach((child) => summarizeWorkTreeNode(child, activeNodeId, lines, depth + 1));
}

function summarizeWorkTree(view: WorkTreeView | null): string[] {
  if (!view?.nodes?.length) return [];
  const lines: string[] = [];
  view.nodes.forEach((node) => summarizeWorkTreeNode(node, view.activeNodeId, lines));
  return lines.slice(0, 5);
}

export async function loadSharedContextSnapshot(args: {
  surface: SurfaceId;
  projectId: string;
  sessionId: string;
}): Promise<SharedContextSnapshot> {
  const [recentTasksRaw, recentProjectEvents, recentSessionEvents, workTree] = await Promise.all([
    api.projectMemoryRecentTasks(args.projectId).catch(() => []),
    api.contextLedgerRecentForProject(args.projectId, 6).catch(() => []),
    api.contextLedgerRecentForSession(args.sessionId, 4).catch(() => []),
    api
      .workTreeLoad({
        surface: args.surface,
        projectId: args.projectId,
        sessionId: args.sessionId,
      })
      .catch(() => null),
  ]);

  return {
    recentTasks: recentTasksRaw
      .map((value) => parseRecentTask(value))
      .filter((value): value is SharedProjectTask => value !== null)
      .slice(0, 4),
    recentProjectEvents,
    recentSessionEvents,
    workTree,
  };
}

export function formatSharedContextForPrompt(snapshot: SharedContextSnapshot): string | null {
  const sections: string[] = [];

  if (snapshot.recentTasks.length > 0) {
    sections.push(
      [
        '[Recent project tasks]',
        ...snapshot.recentTasks.map((task) =>
          `- ${truncate(task.request, 220)}${task.summary ? ` -> ${truncate(task.summary, 220)}` : ''}`
        ),
      ].join('\n')
    );
  }

  const eventLines = [...snapshot.recentProjectEvents, ...snapshot.recentSessionEvents]
    .filter((event, index, all) => all.findIndex((candidate) => candidate.id === event.id) === index)
    .filter((event) => event.summary.trim().length > 0)
    .slice(0, 6)
    .map((event) => `- ${event.eventType}: ${truncate(event.summary, 220)}`);
  if (eventLines.length > 0) {
    sections.push(['[Context ledger]', ...eventLines].join('\n'));
  }

  const workTreeLines = summarizeWorkTree(snapshot.workTree);
  if (workTreeLines.length > 0) {
    sections.push(['[Work tree]', ...workTreeLines].join('\n'));
  }

  if (sections.length === 0) return null;
  return [
    'Background project context:',
    'Use this only as continuity context. Do not treat it as GR book evidence or cite it as a source.',
    '',
    sections.join('\n\n'),
  ].join('\n');
}
