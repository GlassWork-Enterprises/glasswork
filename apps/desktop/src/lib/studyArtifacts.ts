import type {
  Flashcard,
  FlashcardsArtifactContent,
  MindMapArtifactContent,
  MindMapEdge,
  MindMapNode,
  StudyArtifactSource,
} from '@/components/artifacts/types';

export type StudyArtifactContent = FlashcardsArtifactContent | MindMapArtifactContent;

/** Defensive caps: a payload past these is malformed output, not a study set. */
const MAX_FLASHCARDS = 50;
const MAX_MIND_MAP_NODES = 60;

const STUDY_FENCE = /```glasswork:study[^\S\r\n]*\r?\n([\s\S]*?)```/g;

/**
 * Extract a study artifact from an agent answer body. The contract is exactly
 * one fenced block tagged `glasswork:study` containing JSON with a `kind`
 * discriminator. Returns null on any failure — callers fall back to today's
 * plain document artifact, so a malformed block never regresses the answer.
 */
export function parseStudyArtifact(body: string): StudyArtifactContent | null {
  const fences = [...body.matchAll(STUDY_FENCE)];
  if (fences.length !== 1) return null;
  let payload: unknown;
  try {
    payload = JSON.parse(fences[0][1]);
  } catch {
    return null;
  }
  if (!isRecord(payload)) return null;
  if (payload.kind === 'flashcards') return parseFlashcards(payload);
  if (payload.kind === 'mind_map') return parseMindMap(payload);
  return null;
}

function parseFlashcards(payload: Record<string, unknown>): FlashcardsArtifactContent | null {
  const title = cleanString(payload.title);
  const sources = parseSources(payload.sources);
  if (!title || !sources) return null;
  const { cards: rawCards } = payload;
  if (!Array.isArray(rawCards) || rawCards.length === 0 || rawCards.length > MAX_FLASHCARDS) {
    return null;
  }
  const cards: Flashcard[] = [];
  for (const entry of rawCards) {
    if (!isRecord(entry)) return null;
    const front = cleanString(entry.front);
    const back = cleanString(entry.back);
    const citations = citationMarkers(entry.citations);
    if (!front || !back || !citations) return null;
    cards.push({ front, back, citations });
  }
  return { kind: 'flashcards', title, cards, ...sources };
}

function parseMindMap(payload: Record<string, unknown>): MindMapArtifactContent | null {
  const title = cleanString(payload.title);
  const sources = parseSources(payload.sources);
  if (!title || !sources) return null;
  const { nodes: rawNodes, edges: rawEdges, rootId: rawRootId } = payload;
  if (!Array.isArray(rawNodes) || rawNodes.length === 0 || rawNodes.length > MAX_MIND_MAP_NODES) {
    return null;
  }
  const nodes: MindMapNode[] = [];
  const nodeIds = new Set<string>();
  for (const entry of rawNodes) {
    if (!isRecord(entry)) return null;
    const id = cleanString(entry.id);
    const label = cleanString(entry.label);
    const citations = citationMarkers(entry.citations);
    if (!id || !label || !citations || nodeIds.has(id)) return null;
    nodeIds.add(id);
    nodes.push(citations.length > 0 ? { id, label, citations } : { id, label });
  }
  const edges: MindMapEdge[] = [];
  if (rawEdges !== undefined) {
    if (!Array.isArray(rawEdges)) return null;
    for (const entry of rawEdges) {
      if (!isRecord(entry)) return null;
      const from = cleanString(entry.from);
      const to = cleanString(entry.to);
      if (!from || !to) return null;
      edges.push({ from, to });
    }
  }
  if (rawRootId !== undefined && typeof rawRootId !== 'string') return null;
  const rootId = rawRootId === undefined ? undefined : cleanString(rawRootId) ?? undefined;
  return {
    kind: 'mind_map',
    title,
    nodes,
    edges,
    ...(rootId ? { rootId } : {}),
    ...sources,
  };
}

export interface MindMapTreeNode {
  id: string;
  label: string;
  citations: number[];
  children: MindMapTreeNode[];
}

/**
 * Fold a parsed mind map into one renderable tree. Robust against model
 * output the parser can't rule out structurally: cycles are broken at the
 * first revisit, self-edges and edges naming unknown nodes are ignored, and
 * nodes unreachable from the root are attached under it. Every node appears
 * exactly once. Returns null only for an empty node list.
 */
export function buildMindMapTree(content: MindMapArtifactContent): MindMapTreeNode | null {
  if (content.nodes.length === 0) return null;
  const byId = new Map(content.nodes.map((node) => [node.id, node]));
  const childIds = new Map<string, string[]>();
  const hasParent = new Set<string>();
  for (const edge of content.edges) {
    if (edge.from === edge.to || !byId.has(edge.from) || !byId.has(edge.to)) continue;
    const siblings = childIds.get(edge.from) ?? [];
    siblings.push(edge.to);
    childIds.set(edge.from, siblings);
    hasParent.add(edge.to);
  }
  const rootId =
    content.rootId && byId.has(content.rootId)
      ? content.rootId
      : (content.nodes.find((node) => !hasParent.has(node.id)) ?? content.nodes[0]).id;

  const visited = new Set<string>([rootId]);
  const build = (id: string): MindMapTreeNode => {
    const node = byId.get(id)!;
    const children: MindMapTreeNode[] = [];
    for (const childId of childIds.get(id) ?? []) {
      if (visited.has(childId)) continue;
      visited.add(childId);
      children.push(build(childId));
    }
    return { id, label: node.label, citations: node.citations ?? [], children };
  };
  const root = build(rootId);
  for (const node of content.nodes) {
    if (visited.has(node.id)) continue;
    visited.add(node.id);
    root.children.push(build(node.id));
  }
  return root;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function cleanString(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed || null;
}

/** [n] markers must be positive integers; absent means uncited, not invalid. */
function citationMarkers(value: unknown): number[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value)) return null;
  for (const entry of value) {
    if (typeof entry !== 'number' || !Number.isInteger(entry) || entry < 1) return null;
  }
  return value as number[];
}

/** Returns a spreadable `{ sources?: ... }` fragment, or null when malformed. */
function parseSources(value: unknown): { sources?: StudyArtifactSource[] } | null {
  if (value === undefined) return {};
  if (!Array.isArray(value)) return null;
  const sources: StudyArtifactSource[] = [];
  for (const entry of value) {
    if (!isRecord(entry)) return null;
    const title = cleanString(entry.title);
    const { marker } = entry;
    if (!title || typeof marker !== 'number' || !Number.isInteger(marker) || marker < 1) {
      return null;
    }
    if (entry.anchor !== undefined && typeof entry.anchor !== 'string') return null;
    const anchor = cleanString(entry.anchor) ?? undefined;
    sources.push(anchor ? { marker, title, anchor } : { marker, title });
  }
  return { sources };
}
