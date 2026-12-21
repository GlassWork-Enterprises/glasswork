import { describe, expect, it } from 'vitest';
import { planGapAssignment, planPictureGap, planSequentialAssignment, textsOverlap } from '@/lib/glassDocxViewer';

// The sequential DOM→paragraph stamping advances on this predicate. When it
// said yes to any two texts of 12+ characters, docx-preview's second page
// ("Cash generation remained strong.") was stamped with the previous
// paragraph's id and a comment would have anchored on the wrong paragraph;
// the search highlight hid it by falling back to text matching.
describe('textsOverlap', () => {
  it('is false for two unrelated paragraphs', () => {
    expect(textsOverlap(
      'Cash generation remained strong.',
      'Quarterly performance improved. Open evidence'
    )).toBe(false);
  });

  it('is true when one text contains the other, whitespace-normalized', () => {
    expect(textsOverlap('cash generation  remained strong.', 'Cash generation remained strong.')).toBe(true);
    expect(textsOverlap('Cash generation', 'Cash generation remained strong.')).toBe(true);
  });

  it('is true when a long node text starts a longer paragraph split across pages', () => {
    const paragraph = 'A paragraph long enough to split across a rendered page break in the viewer.';
    expect(textsOverlap('A paragraph long enough to split', paragraph)).toBe(true);
    expect(textsOverlap(paragraph, 'A paragraph long enough to split')).toBe(true);
  });

  // docx-preview's textContent joins adjacent runs with no separator while
  // the descriptor's paragraph text may carry one; the two are still the
  // same paragraph, and stamping stopped at it when this said no.
  it('ignores whitespace between runs', () => {
    expect(textsOverlap(
      'Quarterly performance improved.Open evidence',
      'Quarterly performance improved. Open evidence'
    )).toBe(true);
    expect(textsOverlap(
      'Cash generation remained strong.',
      'Quarterly performance improved. Open evidence'
    )).toBe(false);
  });

  it('is false for short or empty texts that merely share a prefix', () => {
    expect(textsOverlap('', 'Cash')).toBe(false);
    expect(textsOverlap('Cash flow', 'Cash generation remained strong.')).toBe(false);
  });
});

/**
 * The stamped-anchor walk, measured on the real review corpus.
 *
 * `REVIEW_RENDERED` is what docx-preview 0.4.0 renders for
 * `src-tauri/fixtures/docx/review.docx` — one `<p>` per entry, in order,
 * from `section.glassdocx article p` under the viewer's own render options
 * (captured from a headless Chromium render). `REVIEW_PARAGRAPHS` is the
 * reader's descriptor text for the same document's `main_document`
 * paragraphs, in reader order.
 *
 * The two disagree wherever docx-preview has no handler for what the
 * reader read: it drops the base and guide text of a `w:ruby` phonetic
 * guide ("Ruby: かんじ漢字 after." renders as "Ruby:  after.") and the runs
 * of a tracked move ("Move source: relocated stays." renders as
 * "Move source:  stays."). Those two nodes cannot be matched by text at
 * all. What matters is that they cost only themselves: every later node
 * must still be stamped, because the stamps are how citation highlighting,
 * search reveal and "Comment on paragraph" find their paragraph.
 */
const REVIEW_RENDERED = [
  'GlassDocx review corpus',
  'Label Value',
  'Page 1',
  'Nested: oldnew',
  'Control: content control text',
  'Links: firstsecond',
  'Kept gone too',
  'Linked insert: link ',
  'Bolded later and plain.',
  'Terms target.',
  'Ruby:  after.',
  'Joined first',
  'Joined second',
  'Split first',
  'Split second',
  'Property changed paragraph.',
  'Move source:  stays.',
  'Move target: ',
  'Reviewed table:',
  'Item',
  'Value',
  'Old item',
  '1',
  'New item',
  '2',
  'Deleted note: footnoted1',
  'Deleted comment: flagged',
  'Numbered change.',
];

const REVIEW_PARAGRAPHS = [
  'GlassDocx review corpus',
  '\tLabel\tValue',
  'Page  PAGE 1',
  'Nested: oldnew',
  'Control: content control text',
  'Links: firstsecond',
  'Kept gone too',
  'Linked insert: link added',
  'Bolded later and plain.',
  'Terms target.',
  'Ruby: かんじ漢字 after.',
  'Joined first',
  'Joined second',
  'Split first',
  'Split second',
  'Property changed paragraph.',
  'Move source: relocated stays.',
  'Move target: relocated',
  'Reviewed table:',
  'Item',
  'Value',
  'Old item',
  '1',
  'New item',
  '2',
  'Deleted note: footnoted',
  'Deleted comment: flagged',
  'Numbered change.',
];

/** Indexes of the two nodes docx-preview renders unrecognizably. */
const UNMATCHABLE = [10, 16];

function stampedCount(plan: (number | null)[]): number {
  return plan.filter((index) => index !== null).length;
}

describe('planSequentialAssignment on review.docx', () => {
  it('stamps every node docx-preview rendered recognizably', () => {
    const plan = planSequentialAssignment(REVIEW_RENDERED, REVIEW_PARAGRAPHS);
    expect(plan).toHaveLength(REVIEW_RENDERED.length);
    expect(stampedCount(plan)).toBe(REVIEW_RENDERED.length - UNMATCHABLE.length);
  });

  it('leaves exactly the unrenderable nodes unstamped', () => {
    const plan = planSequentialAssignment(REVIEW_RENDERED, REVIEW_PARAGRAPHS);
    const unstamped = plan.flatMap((index, position) => (index === null ? [position] : []));
    expect(unstamped).toEqual(UNMATCHABLE);
  });

  // A stamp on the wrong paragraph is worse than no stamp: it would comment
  // or highlight text the user never selected.
  it('stamps each matched node with its own paragraph', () => {
    const plan = planSequentialAssignment(REVIEW_RENDERED, REVIEW_PARAGRAPHS);
    plan.forEach((index, position) => {
      if (index === null) return;
      expect(index, `node ${position} (${REVIEW_RENDERED[position]})`).toBe(position);
    });
  });
});

describe('planSequentialAssignment ordering', () => {
  it('keeps one paragraph split across a page break on one paragraph', () => {
    const paragraph = 'A paragraph long enough to split across a rendered page break in the viewer.';
    const plan = planSequentialAssignment(
      ['A paragraph long enough to split', 'across a rendered page break in the viewer.', 'Next one.'],
      [paragraph, 'Next one.'],
    );
    expect(plan).toEqual([0, 0, 1]);
  });

  it('skips descriptor paragraphs that render no text, however many', () => {
    const plan = planSequentialAssignment(
      ['First paragraph here.', 'Last paragraph here.'],
      ['First paragraph here.', '', '  ', '', '', '', '', 'Last paragraph here.'],
    );
    expect(plan).toEqual([0, 7]);
  });

  it('costs an unmatchable node only itself', () => {
    const plan = planSequentialAssignment(
      ['Alpha region.', 'Unrenderable node.', 'Beta region.'],
      ['Alpha region.', 'Unrenderable paragraph.', 'Beta region.'],
    );
    expect(plan).toEqual([0, null, 2]);
  });

  it('clears a short run of paragraphs that rendered unrecognizably', () => {
    const plan = planSequentialAssignment(
      ['Alpha region.', 'Beta region.'],
      ['Alpha region.', 'One unrendered.', 'Two unrendered.', 'Three unrendered.', 'Beta region.'],
    );
    expect(plan).toEqual([0, 4]);
  });

  // A repeated paragraph further away than the bound must stay out of
  // reach: matching it would consume every real paragraph on the way and
  // stamp the wrong text.
  it('refuses a match past the lookahead bound', () => {
    const plan = planSequentialAssignment(
      ['Total due.', 'Total due.'],
      ['Total due.', 'One.', 'Two.', 'Three.', 'Four.', 'Total due.'],
    );
    expect(plan).toEqual([0, null]);
  });
});

/** The reader's runs for REVIEW_PARAGRAPHS: one run each is enough here,
 *  except where docx-preview leaves whole runs out. */
const REVIEW_RUNS = REVIEW_PARAGRAPHS.map((text) => [text]);
REVIEW_RUNS[10] = ['Ruby: ', 'かんじ', '漢字', ' after.'];
REVIEW_RUNS[16] = ['Move source: ', 'relocated', ' stays.'];

describe('planGapAssignment', () => {
  // What the walk left unstamped, position still names: each drew its
  // paragraph with the guide or moved runs left out.
  it('stamps the ruby and move nodes of review.docx with their own paragraphs', () => {
    const sequential = planSequentialAssignment(REVIEW_RENDERED, REVIEW_PARAGRAPHS);
    const plan = planGapAssignment(sequential, REVIEW_RENDERED, REVIEW_RUNS);
    expect(plan).toEqual(REVIEW_RENDERED.map((_, position) => position));
  });

  it('stamps a paragraph whose field code the renderer does not draw', () => {
    const plan = planGapAssignment(
      [0, null, 2],
      ['Alpha region.', 'See page 4.', 'Beta region.'],
      [['Alpha region.'], ['See page ', ' PAGEREF _Ref1 \\h ', '4', '.'], ['Beta region.']],
    );
    expect(plan).toEqual([0, 1, 2]);
  });

  // Two nodes and one paragraph, or the reverse, cannot be paired without
  // guessing which one the renderer dropped.
  it('stamps nothing in a gap whose nodes and paragraphs differ in number', () => {
    expect(planGapAssignment(
      [0, null, null, 3],
      ['Alpha.', 'Left out: .', 'Other: .', 'Beta.'],
      [['Alpha.'], ['Left out: ', 'x', '.'], [''], ['Beta.']],
    )).toEqual([0, null, null, 3]);
    expect(planGapAssignment(
      [0, null, 3],
      ['Alpha.', 'Left out: .', 'Beta.'],
      [['Alpha.'], ['Left out: ', 'x', '.'], ['Other: ', 'y', '.'], ['Beta.']],
    )).toEqual([0, null, 3]);
  });

  it('stamps nothing when a node is not its paragraph with whole runs left out', () => {
    expect(planGapAssignment(
      [0, null, 2],
      ['Alpha.', 'Something else entirely.', 'Beta.'],
      [['Alpha.'], ['Left out: ', 'x', '.'], ['Beta.']],
    )).toEqual([0, null, 2]);
    // Part of a run is not a whole run left out.
    expect(planGapAssignment(
      [0, null, 2],
      ['Alpha.', 'Left out: xy', 'Beta.'],
      [['Alpha.'], ['Left out: ', 'xyz'], ['Beta.']],
    )).toEqual([0, null, 2]);
  });

  // The paragraph a split node's first half claimed is not a candidate for
  // its second half, whatever the second half reads as.
  it('never offers the paragraph on either side of the gap', () => {
    expect(planGapAssignment(
      [0, null, 1],
      ['Alpha: one.', 'Alpha: .', 'Beta: two.'],
      [['Alpha: ', 'one', '.'], ['Beta: ', 'two', '.']],
    )).toEqual([0, null, 1]);
  });

  // The start and end of the document bound a gap as a stamped node does.
  it('pairs a gap at the start or the end of the document', () => {
    expect(planGapAssignment(
      [null, 1],
      ['Left out: .', 'Beta.'],
      [['Left out: ', 'x', '.'], ['Beta.']],
    )).toEqual([0, 1]);
    expect(planGapAssignment(
      [0, null],
      ['Alpha.', 'Left out: .'],
      [['Alpha.'], ['Left out: ', 'x', '.']],
    )).toEqual([0, 1]);
    // One more paragraph than nodes before the first stamp: no guess.
    expect(planGapAssignment(
      [null, 2],
      ['Left out: .', 'Beta.'],
      [['Other: ', 'y', '.'], ['Left out: ', 'x', '.'], ['Beta.']],
    )).toEqual([null, 2]);
  });

  // Word moves a paragraph whole: every run is inside the move, so the
  // renderer draws an empty <p> that shares no text with anything.
  it('stamps the empty node of a paragraph moved whole, at an edge or between stamps', () => {
    expect(planGapAssignment(
      [null, 1, null, 3, null],
      ['', 'Title.', '', 'Closing.', ''],
      [['Moved first.'], ['Title.'], ['Moved between.'], ['Closing.'], ['Moved last.']],
    )).toEqual([0, 1, 2, 3, 4]);
  });

  // Blank paragraphs count when pairing, so the moved paragraph lines up
  // with its own node; the blank node itself is never stamped.
  it('counts blank nodes and paragraphs to pair an empty node, and leaves the blank ones unstamped', () => {
    expect(planGapAssignment(
      [0, null, null, 3],
      ['Alpha.', '', '', 'Beta.'],
      [['Alpha.'], [], ['Moved whole.'], ['Beta.']],
    )).toEqual([0, null, 2, 3]);
    // A node with text still has to read as its paragraph.
    expect(planGapAssignment(
      [0, null, null, 3],
      ['Alpha.', 'Something else.', '', 'Beta.'],
      [['Alpha.'], ['Left out: ', 'x', '.'], ['Moved whole.'], ['Beta.']],
    )).toEqual([0, null, null, 3]);
  });

  // An extra empty node (a bare <w:p/> the reader does not count) or a
  // paragraph the renderer drew no node for: position no longer names it.
  it('stamps no empty node when the gap holds more nodes or more paragraphs', () => {
    expect(planGapAssignment(
      [0, null, null, 2],
      ['Alpha.', '', '', 'Beta.'],
      [['Alpha.'], ['Moved whole.'], ['Beta.']],
    )).toEqual([0, null, null, 2]);
    expect(planGapAssignment(
      [0, null, 3],
      ['Alpha.', '', 'Beta.'],
      [['Alpha.'], ['Moved whole.'], [], ['Beta.']],
    )).toEqual([0, null, 3]);
  });
});

describe('planPictureGap', () => {
  // report.docx: the caption is paragraph 21, the figure 22 (no text, so
  // never stamped), the note under it 23.
  it('names the one picture paragraph between two stamped paragraphs', () => {
    expect(planPictureGap(21, 23, 1, [22])).toEqual([22]);
    expect(planPictureGap(21, 25, 2, [30, 24, 22, 24])).toEqual([22, 24]);
  });

  it('reaches to the start or end of the document', () => {
    expect(planPictureGap(null, 3, 1, [0, 7])).toEqual([0]);
    expect(planPictureGap(40, null, 1, [2, 41])).toEqual([41]);
  });

  // The renderer drew a picture the host knows nothing of, or none for one
  // it knows: naming a paragraph then could change the wrong picture.
  it('names nothing when the pictures and paragraphs differ in number', () => {
    expect(planPictureGap(21, 23, 2, [22])).toBeNull();
    expect(planPictureGap(21, 25, 1, [22, 24])).toBeNull();
    expect(planPictureGap(21, 23, 0, [])).toBeNull();
  });
});
