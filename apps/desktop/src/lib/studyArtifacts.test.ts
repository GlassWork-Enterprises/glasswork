import { describe, expect, it } from 'vitest';
import type { MindMapArtifactContent } from '@/components/artifacts/types';
import { buildMindMapTree, parseStudyArtifact } from './studyArtifacts';

function studyFence(payload: unknown): string {
  return '```glasswork:study\n' + JSON.stringify(payload, null, 2) + '\n```';
}

const flashcardsPayload = {
  kind: 'flashcards',
  title: 'Padel fundamentals',
  cards: [
    { front: 'What is a bandeja?', back: 'A defensive overhead smash [1]', citations: [1] },
    { front: 'Court size?', back: '20m by 10m [2]', citations: [2] },
  ],
  sources: [
    { marker: 1, title: 'Coaching manual', anchor: 'p. 12' },
    { marker: 2, title: 'Court specs' },
  ],
};

const mindMapPayload = {
  kind: 'mind_map',
  title: 'Serve tactics',
  rootId: 'serve',
  nodes: [
    { id: 'serve', label: 'Serve' },
    { id: 'placement', label: 'Placement [1]', citations: [1] },
    { id: 'spin', label: 'Spin [2]', citations: [2] },
  ],
  edges: [
    { from: 'serve', to: 'placement' },
    { from: 'serve', to: 'spin' },
  ],
  sources: [
    { marker: 1, title: 'Coaching manual' },
    { marker: 2, title: 'Match notes' },
  ],
};

describe('parseStudyArtifact', () => {
  it('round-trips a flashcards fence embedded in an answer', () => {
    const body = `Here is your study set.\n\n${studyFence(flashcardsPayload)}\n\nDone.`;

    expect(parseStudyArtifact(body)).toEqual({
      kind: 'flashcards',
      title: 'Padel fundamentals',
      cards: flashcardsPayload.cards,
      sources: flashcardsPayload.sources,
    });
  });

  it('round-trips a mind map fence', () => {
    const parsed = parseStudyArtifact(studyFence(mindMapPayload));

    expect(parsed).toEqual(mindMapPayload);
  });

  it('trims strings and defaults missing citations to an empty list', () => {
    const parsed = parseStudyArtifact(
      studyFence({
        kind: 'flashcards',
        title: '  Padel  ',
        cards: [{ front: ' Q ', back: ' A ' }],
      })
    );

    expect(parsed).toEqual({
      kind: 'flashcards',
      title: 'Padel',
      cards: [{ front: 'Q', back: 'A', citations: [] }],
    });
  });

  it('requires exactly one glasswork:study fence', () => {
    expect(parseStudyArtifact('No fence here.')).toBeNull();
    expect(parseStudyArtifact('```json\n{"kind":"flashcards"}\n```')).toBeNull();
    expect(
      parseStudyArtifact(`${studyFence(flashcardsPayload)}\n${studyFence(flashcardsPayload)}`)
    ).toBeNull();
  });

  it('rejects invalid JSON, non-object payloads, and unknown kinds', () => {
    expect(parseStudyArtifact('```glasswork:study\nnot json\n```')).toBeNull();
    expect(parseStudyArtifact('```glasswork:study\n[1, 2]\n```')).toBeNull();
    expect(parseStudyArtifact(studyFence({ kind: 'quiz', title: 'T' }))).toBeNull();
  });

  it('rejects flashcards with missing or malformed fields', () => {
    const valid = flashcardsPayload;
    expect(parseStudyArtifact(studyFence({ ...valid, title: '  ' }))).toBeNull();
    expect(parseStudyArtifact(studyFence({ ...valid, cards: [] }))).toBeNull();
    expect(parseStudyArtifact(studyFence({ ...valid, cards: 'cards' }))).toBeNull();
    expect(
      parseStudyArtifact(studyFence({ ...valid, cards: [{ front: 'Q', back: '' }] }))
    ).toBeNull();
    expect(
      parseStudyArtifact(studyFence({ ...valid, cards: [{ front: 'Q', back: 'A', citations: [0] }] }))
    ).toBeNull();
    expect(
      parseStudyArtifact(
        studyFence({ ...valid, cards: [{ front: 'Q', back: 'A', citations: ['1'] }] })
      )
    ).toBeNull();
  });

  it('rejects malformed sources legends', () => {
    const base = { kind: 'flashcards', title: 'T', cards: [{ front: 'Q', back: 'A' }] };
    expect(parseStudyArtifact(studyFence({ ...base, sources: 'legend' }))).toBeNull();
    expect(parseStudyArtifact(studyFence({ ...base, sources: [{ title: 'No marker' }] }))).toBeNull();
    expect(
      parseStudyArtifact(studyFence({ ...base, sources: [{ marker: 1.5, title: 'T' }] }))
    ).toBeNull();
    expect(
      parseStudyArtifact(studyFence({ ...base, sources: [{ marker: 1, title: 'T', anchor: 3 }] }))
    ).toBeNull();
  });

  it('caps flashcards at 50 cards and mind maps at 60 nodes', () => {
    const card = { front: 'Q', back: 'A' };
    expect(
      parseStudyArtifact(
        studyFence({ kind: 'flashcards', title: 'T', cards: Array(50).fill(card) })
      )
    ).not.toBeNull();
    expect(
      parseStudyArtifact(
        studyFence({ kind: 'flashcards', title: 'T', cards: Array(51).fill(card) })
      )
    ).toBeNull();

    const nodes = (count: number) =>
      Array.from({ length: count }, (_, i) => ({ id: `n${i}`, label: `Node ${i}` }));
    expect(
      parseStudyArtifact(studyFence({ kind: 'mind_map', title: 'T', nodes: nodes(60), edges: [] }))
    ).not.toBeNull();
    expect(
      parseStudyArtifact(studyFence({ kind: 'mind_map', title: 'T', nodes: nodes(61), edges: [] }))
    ).toBeNull();
  });

  it('rejects mind maps with duplicate node ids or malformed edges', () => {
    const base = {
      kind: 'mind_map',
      title: 'T',
      nodes: [
        { id: 'a', label: 'A' },
        { id: 'b', label: 'B' },
      ],
    };
    expect(
      parseStudyArtifact(
        studyFence({ ...base, nodes: [...base.nodes, { id: 'a', label: 'Again' }] })
      )
    ).toBeNull();
    expect(parseStudyArtifact(studyFence({ ...base, edges: 'a-b' }))).toBeNull();
    expect(parseStudyArtifact(studyFence({ ...base, edges: [{ from: 'a' }] }))).toBeNull();
    expect(parseStudyArtifact(studyFence({ ...base, rootId: 7 }))).toBeNull();
  });

  it('accepts a mind map without edges', () => {
    const parsed = parseStudyArtifact(
      studyFence({ kind: 'mind_map', title: 'T', nodes: [{ id: 'a', label: 'A' }] })
    );

    expect(parsed).toEqual({
      kind: 'mind_map',
      title: 'T',
      nodes: [{ id: 'a', label: 'A' }],
      edges: [],
    });
  });
});

function mindMap(partial: Partial<MindMapArtifactContent>): MindMapArtifactContent {
  return { kind: 'mind_map', title: 'T', nodes: [], edges: [], ...partial };
}

describe('buildMindMapTree', () => {
  it('nests nodes under the declared root', () => {
    const tree = buildMindMapTree(
      mindMap({
        rootId: 'root',
        nodes: [
          { id: 'root', label: 'Root' },
          { id: 'a', label: 'A', citations: [1] },
          { id: 'a1', label: 'A1' },
        ],
        edges: [
          { from: 'root', to: 'a' },
          { from: 'a', to: 'a1' },
        ],
      })
    );

    expect(tree).toEqual({
      id: 'root',
      label: 'Root',
      citations: [],
      children: [
        {
          id: 'a',
          label: 'A',
          citations: [1],
          children: [{ id: 'a1', label: 'A1', citations: [], children: [] }],
        },
      ],
    });
  });

  it('falls back to the first node without a parent when rootId is missing or unknown', () => {
    const content = mindMap({
      rootId: 'ghost',
      nodes: [
        { id: 'child', label: 'Child' },
        { id: 'top', label: 'Top' },
      ],
      edges: [{ from: 'top', to: 'child' }],
    });

    expect(buildMindMapTree(content)?.id).toBe('top');
  });

  it('breaks cycles instead of recursing forever', () => {
    const tree = buildMindMapTree(
      mindMap({
        rootId: 'a',
        nodes: [
          { id: 'a', label: 'A' },
          { id: 'b', label: 'B' },
        ],
        edges: [
          { from: 'a', to: 'b' },
          { from: 'b', to: 'a' },
        ],
      })
    );

    expect(tree?.children.map((child) => child.id)).toEqual(['b']);
    expect(tree?.children[0].children).toEqual([]);
  });

  it('attaches orphans under the root and ignores self/unknown edges', () => {
    const tree = buildMindMapTree(
      mindMap({
        rootId: 'root',
        nodes: [
          { id: 'root', label: 'Root' },
          { id: 'lost', label: 'Lost' },
          { id: 'lostChild', label: 'Lost child' },
        ],
        edges: [
          { from: 'root', to: 'root' },
          { from: 'root', to: 'missing' },
          { from: 'lost', to: 'lostChild' },
        ],
      })
    );

    expect(tree?.children.map((child) => child.id)).toEqual(['lost']);
    expect(tree?.children[0].children.map((child) => child.id)).toEqual(['lostChild']);
  });

  it('places every node exactly once even in disconnected cyclic clusters', () => {
    const tree = buildMindMapTree(
      mindMap({
        nodes: [
          { id: 'root', label: 'Root' },
          { id: 'x', label: 'X' },
          { id: 'y', label: 'Y' },
        ],
        edges: [
          { from: 'x', to: 'y' },
          { from: 'y', to: 'x' },
        ],
      })
    );

    const ids: string[] = [];
    const walk = (node: NonNullable<typeof tree>) => {
      ids.push(node.id);
      node.children.forEach(walk);
    };
    walk(tree!);
    expect(ids.sort()).toEqual(['root', 'x', 'y']);
  });

  it('returns null for an empty mind map', () => {
    expect(buildMindMapTree(mindMap({}))).toBeNull();
  });
});
