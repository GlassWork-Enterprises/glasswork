import type { WorkTreeNode } from '@/lib/ipc/worktree';
export type TreeFilter = 'default' | 'user' | 'labeled' | 'artifacts' | 'all';

export function nodeMatchesFilter(node: WorkTreeNode, filter: TreeFilter) {
  switch (filter) {
    case 'all':
      return true;
    case 'user':
      return node.kind === 'user_prompt' || node.kind === 'answer';
    case 'labeled':
      return Boolean(node.label || node.annotations.length);
    case 'artifacts':
      return node.kind === 'artifact_checkpoint';
    case 'default':
    default:
      return (
        ['user_prompt', 'answer', 'evidence_step', 'citation', 'artifact_checkpoint', 'branch_summary', 'context_boundary'].includes(
          node.kind
        ) || Boolean(node.label || node.annotations.length)
      );
  }
}

export function nodeVisibleWithDescendants(node: WorkTreeNode, filter: TreeFilter): boolean {
  return nodeMatchesFilter(node, filter) || node.children.some((child) => nodeVisibleWithDescendants(child, filter));
}

export function countVisibleNodes(nodes: WorkTreeNode[], filter: TreeFilter): number {
  return nodes.reduce((total, node) => {
    const self = nodeMatchesFilter(node, filter) ? 1 : 0;
    return total + self + countVisibleNodes(node.children, filter);
  }, 0);
}

export function firstVisibleNode(nodes: WorkTreeNode[], filter: TreeFilter): WorkTreeNode | null {
  for (const node of nodes) {
    if (nodeMatchesFilter(node, filter)) return node;
    const child = firstVisibleNode(node.children, filter);
    if (child) return child;
  }
  return null;
}

export function findNodeInForest(nodes: WorkTreeNode[], nodeId: string): WorkTreeNode | null {
  for (const node of nodes) {
    if (node.id === nodeId) return node;
    const child = findNodeInForest(node.children, nodeId);
    if (child) return child;
  }
  return null;
}

export function findPath(nodes: WorkTreeNode[], targetId: string | null): WorkTreeNode[] | null {
  if (!targetId) return null;
  for (const node of nodes) {
    if (node.id === targetId) return [node];
    const childPath = findPath(node.children, targetId);
    if (childPath) {
      return [node, ...childPath];
    }
  }
  return null;
}

export function flattenNodes(nodes: WorkTreeNode[]): WorkTreeNode[] {
  return nodes.flatMap((node) => [node, ...flattenNodes(node.children)]);
}

export function leafNodes(nodes: WorkTreeNode[]): WorkTreeNode[] {
  return flattenNodes(nodes).filter((node) => node.children.length === 0);
}

export function numericMetadata(node: WorkTreeNode, key: string): number | null {
  const value = node.metadata?.[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

export function stringMetadata(node: WorkTreeNode, key: string): string | null {
  const value = node.metadata?.[key];
  return typeof value === 'string' && value.trim() ? value : null;
}

export function stringArrayMetadata(node: WorkTreeNode, key: string): string[] {
  const value = node.metadata?.[key];
  return Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === 'string' && entry.trim().length > 0) : [];
}

export function formatTimestamp(value: number) {
  return new Date(value * 1000).toLocaleString();
}

export function kindLabel(node: WorkTreeNode) {
  if (node.kind === 'artifact_checkpoint') return 'document';
  if (node.kind === 'branch_summary') return 'branch';
  if (node.kind === 'context_boundary') return 'compact';
  return node.kind.replace(/_/g, ' ');
}

export function divergenceIndex(left: WorkTreeNode[], right: WorkTreeNode[]) {
  const len = Math.min(left.length, right.length);
  let index = 0;
  while (index < len && left[index].id === right[index].id) {
    index += 1;
  }
  return index;
}

export function summarizeBranch(path: WorkTreeNode[]) {
  const artifactNodes = path.filter((node) => node.kind === 'artifact_checkpoint');
  const citationNodes = path.filter((node) => node.kind === 'citation');
  const answerNode = [...path].reverse().find((node) => node.kind === 'answer') ?? null;
  const instructionCount = path.reduce(
    (count, node) =>
      count +
      node.annotations.filter((annotation) => annotation.kind === 'instruction' && annotation.status === 'open').length,
    0
  );
  return {
    nodeCount: path.length,
    artifactCount: artifactNodes.length,
    citationCount: citationNodes.length,
    instructionCount,
    labels: path.map((node) => node.label).filter((value): value is string => Boolean(value)),
    artifacts: artifactNodes.map((node) => stringMetadata(node, 'path') ?? node.title).filter(Boolean),
    citedSources: citationNodes
      .map((node) => node.title)
      .filter((value, index, values) => value && values.indexOf(value) === index),
    lastAnswer: answerNode?.summary ?? null,
  };
}
