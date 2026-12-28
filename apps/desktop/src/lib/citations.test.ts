import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import {
  canonicalCitationSourceUri,
  citationFromResolvedEvidence,
  citationSourceUrl,
  distinctCitationAnchorLabel,
  tokenizeAnchoredAnswer,
  tokenizeCitedAnswer,
} from '@/lib/citations';

describe('citation normalization', () => {
  it('moves a resolved evidence passage into durable citation metadata', () => {
    const citation = citationFromResolvedEvidence({
      id: 'evidence-1',
      sourceId: 'source-1',
      sourceTitle: 'Annual report',
      location: '/tmp/annual-report.pdf',
      sourceType: 'document',
      excerpt: 'Operating income was $42 million.',
      passageText: 'The full captured passage says operating income was $42 million.',
      metadata: { snapshotHash: 'snapshot-1' },
    }, 3);

    expect(citation.displayNumber).toBe(3);
    expect(citation.metadata).toMatchObject({
      sourceType: 'document',
      passageText: 'The full captured passage says operating income was $42 million.',
      snapshotHash: 'snapshot-1',
    });
  });

  it('keeps meaningful anchors while removing duplicate source locators', () => {
    expect(
      distinctCitationAnchorLabel(
        'https://example.com/report/',
        'https://example.com/report',
      ),
    ).toBeNull();
    expect(distinctCitationAnchorLabel('Page 7', '/tmp/report.pdf')).toBe('Page 7');
  });

  it('separates retrieval anchors from the source URI', () => {
    expect(
      canonicalCitationSourceUri(
        'https://en.wikipedia.org/wiki/Jannik_Sinner page 2 chunk 7',
      ),
    ).toBe('https://en.wikipedia.org/wiki/Jannik_Sinner');
    expect(
      canonicalCitationSourceUri(
        'https://example.com/video timecode 00:01:05-00:01:20 chunk 4',
      ),
    ).toBe('https://example.com/video');
    expect(
      citationSourceUrl({
        id: 'citation-1',
        location: 'https://en.wikipedia.org/wiki/Jannik_Sinner chunk 7',
      }),
    ).toBe('https://en.wikipedia.org/wiki/Jannik_Sinner');
  });
});

describe('answer anchors', () => {
  it('keeps ambiguous prose literal even when it matches a resolved cell', () => {
    for (const answer of ['The latest filing is Q2 2026.', 'The model is K3.', 'Compare B4 with the prior result.']) {
      expect(tokenizeAnchoredAnswer(answer, [], [
        { kind: 'cell', reference: 'Summary!Q2' },
        { kind: 'cell', reference: 'Summary!K3' },
        { kind: 'cell', reference: 'Summary!B4' },
      ])).toEqual([{ kind: 'text', value: answer }]);
    }
  });

  it('requires cell context and a unique target for implicit cell links', () => {
    expect(tokenizeAnchoredAnswer('Cell **Q2** is selected; Q2 2026 stays prose.', [], [
      { kind: 'cell', reference: 'Summary!Q2' },
    ])).toEqual([
      { kind: 'text', value: 'Cell ' },
      expect.objectContaining({ kind: 'anchor', anchorRef: 'Summary!Q2', value: '**Q2**' }),
      { kind: 'text', value: ' is selected; Q2 2026 stays prose.' },
    ]);
    expect(tokenizeAnchoredAnswer('Cell Q2 is ambiguous; `cell Q2` is code.', [], [
      { kind: 'cell', reference: 'Summary!Q2' },
      { kind: 'cell', reference: 'Other!Q2' },
    ])).toEqual([{ kind: 'text', value: 'Cell Q2 is ambiguous; `cell Q2` is code.' }]);
    expect(tokenizeAnchoredAnswer('`cell Q2` stays code; [[cell:Summary!Q2]] is explicit.', [], [
      { kind: 'cell', reference: 'Summary!Q2' },
    ])).toEqual([
      { kind: 'text', value: '`cell Q2` stays code; ' },
      expect.objectContaining({ kind: 'anchor', anchorRef: 'Summary!Q2' }),
      { kind: 'text', value: ' is explicit.' },
    ]);
  });

  it('locks implicit cell promotion to the same prose/code cases as the native resolver', () => {
    const fixture: {
      cellAnchors: string[];
      cases: Array<{ answer: string; references: string[]; raw: string[] }>;
    } = JSON.parse(
      readFileSync(new URL('../../src-tauri/fixtures/spreadsheet/implicit_answer_anchors.json', import.meta.url), 'utf8'),
    );
    const anchors = fixture.cellAnchors.map((reference) => ({ kind: 'cell', reference }));
    for (const test of fixture.cases) {
      const tokens = tokenizeAnchoredAnswer(test.answer, [], anchors);
      const anchorTokens = tokens.filter((token) => token.kind === 'anchor');
      expect(anchorTokens.map((token) => token.anchorRef), test.answer).toEqual(test.references);
      expect(anchorTokens.map((token) => token.value), test.answer).toEqual(test.raw);
      expect(tokens.map((token) => token.value).join('')).toBe(test.answer);
    }
  });

  it('locks implicit value chips to the same spans the native resolver rewrites', () => {
    const fixture: {
      valueAnchor: { reference: string; value: string };
      valueCases: Array<{ answer: string; raw: string[]; anchored: string }>;
    } = JSON.parse(
      readFileSync(new URL('../../src-tauri/fixtures/spreadsheet/implicit_answer_anchors.json', import.meta.url), 'utf8'),
    );
    const { reference, value } = fixture.valueAnchor;
    for (const test of fixture.valueCases) {
      const tokens = tokenizeAnchoredAnswer(test.answer, [], [
        { kind: 'val', reference, liveValueSnapshot: value },
      ]);
      const anchorTokens = tokens.filter((token) => token.kind === 'anchor');
      expect(anchorTokens.map((token) => token.value), test.answer).toEqual(test.raw);
      expect(tokens.map((token) => token.value).join('')).toBe(test.answer);
      expect(
        tokens
          .map((token) => (token.kind === 'anchor' ? `[[${token.anchorKind}:${token.anchorRef}]]` : token.value))
          .join(''),
        test.answer,
      ).toBe(test.anchored);
    }
  });

  it('reads anchors that name their workbook as the native resolver does', () => {
    const fixture: {
      cases: Array<{ answer: string; anchors: Array<{ kind: string; reference: string }> }>;
    } = JSON.parse(
      readFileSync(new URL('../../src-tauri/fixtures/spreadsheet/workbook_answer_anchors.json', import.meta.url), 'utf8'),
    );
    for (const test of fixture.cases) {
      const tokens = tokenizeAnchoredAnswer(test.answer, []);
      expect(
        tokens
          .filter((token) => token.kind === 'anchor')
          .map((token) => ({ kind: token.anchorKind, reference: token.anchorRef })),
        test.answer,
      ).toEqual(test.anchors.map(({ kind, reference }) => ({ kind, reference })));
      expect(tokens.map((token) => token.value).join('')).toBe(test.answer);
    }
  });

  it('keeps the same cell of two workbooks apart', () => {
    const anchors = [
      { kind: 'val', reference: '[05-fixed.xlsx]Model!G8', liveValueSnapshot: '1,373.6' },
      { kind: 'val', reference: '[05-broken.xlsx]Model!G8', liveValueSnapshot: '2,115.0' },
      { kind: 'cell', reference: '[05-fixed.xlsx]Model!G8', liveValueSnapshot: '1,373.6' },
      { kind: 'cell', reference: '[05-broken.xlsx]Model!G8', liveValueSnapshot: '2,115.0' },
    ];
    const tokens = tokenizeAnchoredAnswer('It was 2,115.0 and is 1,373.6. See cell G8.', [], anchors);
    expect(tokens.filter((token) => token.kind === 'anchor').map((token) => [token.value, token.anchorRef])).toEqual([
      ['2,115.0', '[05-broken.xlsx]Model!G8'],
      ['1,373.6', '[05-fixed.xlsx]Model!G8'],
    ]);
  });

  it('splits anchors while preserving the existing citation tokens', () => {
    const tokens = tokenizeAnchoredAnswer(
      'Revenue [[val:Sheet1!B4]] is supported [1].',
      ['kc_source_1'],
    );

    expect(tokens).toEqual([
      { kind: 'text', value: 'Revenue ' },
      expect.objectContaining({
        kind: 'anchor',
        anchorKind: 'val',
        anchorRef: 'Sheet1!B4',
      }),
      { kind: 'text', value: ' is supported ' },
      expect.objectContaining({ kind: 'citation', citationId: 'kc_source_1' }),
      { kind: 'text', value: '.' },
    ]);
  });

  it('keeps unknown references typed so the renderer can show a ghost chip', () => {
    expect(tokenizeAnchoredAnswer('Missing [[val:Sheet1!ZZ9]].', [])).toContainEqual(
      expect.objectContaining({ kind: 'anchor', anchorKind: 'val', anchorRef: 'Sheet1!ZZ9' }),
    );
  });

  it('promotes an evidence-resolved bare cell without breaking bold markdown', () => {
    expect(
      tokenizeAnchoredAnswer(
        'Cell **J10** contains the result; `J10` in code stays literal.',
        [],
        [{ kind: 'cell', reference: 'tlog!J10' }],
      ),
    ).toEqual([
      { kind: 'text', value: 'Cell ' },
      expect.objectContaining({
        kind: 'anchor',
        anchorKind: 'cell',
        anchorRef: 'tlog!J10',
        value: '**J10**',
      }),
      { kind: 'text', value: ' contains the result; `J10` in code stays literal.' },
    ]);
  });

  it('promotes the unique evidence-resolved display value as a value chip', () => {
    expect(
      tokenizeAnchoredAnswer(
        'Cell **J10** contains **$3,283.4**.',
        [],
        [
          { kind: 'cell', reference: 'tlog!J10', liveValueSnapshot: '$3,283.4' },
          { kind: 'val', reference: 'tlog!J10', liveValueSnapshot: '$3,283.4' },
        ],
      ),
    ).toEqual([
      { kind: 'text', value: 'Cell ' },
      expect.objectContaining({
        kind: 'anchor',
        anchorKind: 'cell',
        anchorRef: 'tlog!J10',
      }),
      { kind: 'text', value: ' contains ' },
      expect.objectContaining({
        kind: 'anchor',
        anchorKind: 'val',
        anchorRef: 'tlog!J10',
        value: '**$3,283.4**',
      }),
      { kind: 'text', value: '.' },
    ]);
  });
});

describe('citation markers without backing records', () => {
  it('removes a detached numeric marker when the run has no backing citation', () => {
    const tokens = tokenizeCitedAnswer(
      'Ran two probes: all expected text confirmed present [2].',
      [],
    );

    expect(tokens.every((token) => token.kind === 'text')).toBe(true);
    expect(tokens.map((token) => token.value).join('')).toBe(
      'Ran two probes: all expected text confirmed present.',
    );
  });

  it('removes a numeric marker when it exceeds the citation list', () => {
    const tokens = tokenizeCitedAnswer(
      'Supported claim [1]. Probe count note [2].',
      ['kc_source_1'],
    );

    const citationTokens = tokens.filter((token) => token.kind === 'citation');
    expect(citationTokens).toEqual([
      expect.objectContaining({ citationId: 'kc_source_1', label: '1', clickable: true }),
    ]);
    expect(tokens.map((token) => token.value).join('')).toBe(
      'Supported claim [1]. Probe count note.',
    );
  });

  it('preserves identifier-attached numeric brackets as ordinary notation', () => {
    const tokens = tokenizeCitedAnswer('Use items[2] and matrix[1, 3].', []);

    expect(tokens).toEqual([
      { kind: 'text', value: 'Use items[2] and matrix[1, 3].' },
    ]);
  });

  it('still chips a cited answer whose markers all have citation records', () => {
    const tokens = tokenizeCitedAnswer(
      'First claim [1]. Second claim [2].',
      ['kc_source_1', 'kc_source_2'],
    );

    expect(tokens.filter((token) => token.kind === 'citation')).toEqual([
      expect.objectContaining({ citationId: 'kc_source_1', label: '1', clickable: true }),
      expect.objectContaining({ citationId: 'kc_source_2', label: '2', clickable: true }),
    ]);
  });

  it('consumes provider-specific brackets around a normal citation marker', () => {
    const tokens = tokenizeCitedAnswer(
      'Evidence【[1]】【[2]】.',
      ['kc_source_1', 'kc_source_2'],
    );

    expect(tokens.filter((token) => token.kind === 'citation')).toEqual([
      expect.objectContaining({ citationId: 'kc_source_1', label: '1', clickable: true }),
      expect.objectContaining({ citationId: 'kc_source_2', label: '2', clickable: true }),
    ]);
    expect(tokens.filter((token) => token.kind === 'text').map((token) => token.value).join('')).toBe(
      'Evidence.',
    );
  });
});
