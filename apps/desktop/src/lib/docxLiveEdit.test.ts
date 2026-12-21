import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DocxLiveEditSession, type DocxLiveEditHost } from '@/lib/docxLiveEdit';
import { applyInlineTextEdit } from '@/lib/glassDocxTransactions';
import type { DocxCaret, DocxDirtyParagraph, GlassDocxEditing } from '@/lib/glassDocxViewer';
import type { DocxApplyResult, DocxParagraph, DocxTransaction, GlassDocxOpenResponse } from '@/lib/ipc/glassDocx';

/** A stand-in for the retained core: paragraphs of text, the three typing
 *  operations, a new content hash per save, and content-derived ids — so a
 *  job that resolved its anchor too early would address a paragraph that no
 *  longer exists, exactly as it would against the real core. */
class FakeCore {
  texts: string[];
  styles: (string | null)[] = [];
  /** Each paragraph's list level, or null outside a list; the one list
   *  defines levels 0 to `deepestLevel`. */
  levels: (number | null)[] = [];
  deepestLevel = 8;
  /** Each paragraph's part kind; the body's when unset. */
  kinds: string[] = [];
  saves = 0;
  transactions: DocxTransaction[] = [];
  refuse: string | null = null;

  constructor(texts: string[]) {
    this.texts = texts;
  }

  descriptor(): GlassDocxOpenResponse {
    const paragraphs = this.texts.map((text, ordinal) => ({
      anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: `id:${text}` },
      ordinal,
      partKind: this.kinds[ordinal] ?? 'main_document',
      text,
      styleId: this.styles[ordinal] ?? null,
      numberingId: this.levels[ordinal] == null ? null : '1',
      numberingLevel: this.levels[ordinal] ?? null,
      runs: [{ index: 0, text }],
    })) as unknown as DocxParagraph[];
    return {
      path: this.saves ? 'memo_v02.docx' : 'memo.docx',
      paragraphs,
      // As the host answers: a working version has saves to undo, and
      // names the one it holds by an id that no later save repeats.
      history: { canUndo: this.saves > 0, canRedo: false, save: this.saves > 0 ? 100 + this.saves : null },
      revision: { byteSize: 1, contentHash: `hash-${this.saves}`, modifiedMillis: 0 },
    } as unknown as GlassDocxOpenResponse;
  }

  private index(operation: { anchor: { paragraphId?: string | null } }): number {
    const at = this.texts.findIndex((text) => `id:${text}` === operation.anchor.paragraphId);
    if (at < 0) throw new Error(`paragraph_id ${operation.anchor.paragraphId} is not in the document`);
    return at;
  }

  apply = async (descriptor: GlassDocxOpenResponse, transaction: DocxTransaction): Promise<DocxApplyResult> => {
    if (this.refuse) throw new Error(this.refuse);
    if (transaction.baseRevision?.contentHash !== `hash-${this.saves}`) throw new Error('transaction refused: stale revision');
    if (descriptor.revision.contentHash !== `hash-${this.saves}`) throw new Error('stale descriptor');
    this.transactions.push(transaction);
    for (const edit of transaction.edits) {
      if (edit.op === 'insert_text') {
        const at = this.index(edit);
        this.texts[at] = applyInlineTextEdit(this.texts[at], { kind: 'insert', offset: edit.offset, text: edit.text });
      } else if (edit.op === 'insert_formatted_text') {
        const at = this.index(edit);
        const text = edit.runs.map((run) => run.text).join('');
        this.texts[at] = applyInlineTextEdit(this.texts[at], { kind: 'insert', offset: edit.offset, text });
      } else if (edit.op === 'replace_text_range') {
        const at = this.index(edit);
        this.texts[at] = applyInlineTextEdit(this.texts[at], { kind: 'replace', start: edit.start, end: edit.end, expectedText: edit.expectedText, text: edit.text });
      } else if (edit.op === 'split_paragraph') {
        const at = this.index(edit);
        const scalars = Array.from(this.texts[at]);
        this.texts.splice(at, 1, scalars.slice(0, edit.offset).join(''), scalars.slice(edit.offset).join(''));
        // As the core does it: Enter at the end of a heading follows `w:next`.
        const next = this.styles[at] === 'Heading1' && edit.offset === scalars.length ? 'Normal' : this.styles[at] ?? null;
        this.styles.splice(at + 1, 0, next);
      } else if (edit.op === 'join_paragraph') {
        const at = this.index(edit);
        this.texts.splice(at - 1, 2, this.texts[at - 1] + this.texts[at]);
      } else if (edit.op === 'replace_text_span') {
        // The core's untracked span: guarded, then one joined paragraph.
        const first = this.index(edit.start);
        const last = this.index(edit.end);
        const [head, tail] = [Array.from(this.texts[first]), Array.from(this.texts[last])];
        const selected = [head.slice(edit.start.offset).join(''), ...this.texts.slice(first + 1, last), tail.slice(0, edit.end.offset).join('')].join('\n');
        if (selected !== edit.expectedText) throw new Error('selected text changed');
        this.texts.splice(first, last - first + 1, head.slice(0, edit.start.offset).join('') + edit.text + tail.slice(edit.end.offset).join(''));
      } else if (edit.op === 'insert_break' && edit.kind === 'page') {
        // The core's page break reads as "\n" at the caret.
        const at = this.index(edit);
        this.texts[at] = applyInlineTextEdit(this.texts[at], { kind: 'insert', offset: edit.offset, text: '\n' });
      } else if (edit.op === 'format_paragraph' && edit.format.listLevel != null) {
        const at = this.index(edit);
        if (this.levels[at] == null) throw new Error('list_level needs a list');
        if (edit.format.listLevel > this.deepestLevel) throw new Error(`list 1 does not define list_level ${edit.format.listLevel}`);
        this.levels[at] = edit.format.listLevel;
      } else throw new Error(`unexpected ${edit.op}`);
    }
    this.saves += 1;
    return {
      outputPath: 'memo_v02.docx',
      savedInPlace: this.saves > 1,
      receipt: { outputRevision: { byteSize: 1, contentHash: `hash-${this.saves}` }, verification: { checksFailed: [] } },
    } as unknown as DocxApplyResult;
  };

  open = async (): Promise<GlassDocxOpenResponse> => this.descriptor();
}

function harness(texts: string[], options: { tracked?: boolean; levels?: (number | null)[]; saves?: number; kinds?: string[] } = {}) {
  const core = new FakeCore(texts);
  core.levels = options.levels ?? [];
  core.kinds = options.kinds ?? [];
  // Drawn from a working version this many saves in, rather than as opened.
  core.saves = options.saves ?? 0;
  let dirty: DocxDirtyParagraph[] = [];
  const events: string[] = [];
  /** What each `onSaved` handed the host: one ledger row apiece. */
  const rows: DocxApplyResult[] = [];
  const hooks: { duringSave: (() => void | Promise<void>) | null } = { duringSave: null };
  const caret: DocxCaret = { ordinal: 0, offset: 0 };
  const host: DocxLiveEditHost = {
    apply: core.apply,
    open: core.open,
    trackChanges: () => Boolean(options.tracked),
    onSaved: async ({ summary, result }) => {
      rows.push(result);
      events.push(`saved:${summary}:${result.savedInPlace ? 'in-place' : 'forked'}`);
      const during = hooks.duringSave;
      hooks.duringSave = null;
      await during?.();
    },
    onStatus: (status) => events.push(`status:${status}`),
    onAdopted: () => events.push('adopted'),
    onRerenderNeeded: () => { events.push('rerender'); },
    onFailure: (message) => events.push(`failure:${message}`),
    onBlocked: (reason) => events.push(`blocked:${reason}`),
    onHistory: (direction, origin, before) => events.push(`history:${direction}:${origin}:${before}`),
  };
  const adopt = vi.fn(() => true);
  const session = new DocxLiveEditSession(core.descriptor(), host, adopt);
  session.attach({
    // Once captured, a paragraph is on its way to being saved: the page
    // reads as the model will, until something more is typed.
    captureDirty: () => dirty.splice(0, dirty.length),
    isDirty: () => dirty.length > 0,
    caret: () => caret,
    hold: (reason: string) => events.push(`held:${reason}`),
    release: () => events.push('released'),
  } as unknown as GlassDocxEditing);
  return {
    core, events, rows, adopt, session, hooks,
    /** What the page reads now; the fake editing reports it until saved. */
    type(next: DocxDirtyParagraph[]) { dirty = next; session.onInput(); },
    /** What the page reads against the model, with no input behind it. */
    show(next: DocxDirtyParagraph[]) { dirty = next; },
    settle() { dirty = []; },
  };
}

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

describe('DocxLiveEditSession', () => {
  it('forks a version on the first change and saves into it afterwards', async () => {
    const h = harness(['Hello world']);
    h.type([{ ordinal: 0, text: 'Hello big world' }]);
    expect(h.core.saves).toBe(0);
    await vi.advanceTimersByTimeAsync(2000);
    h.settle();
    expect(h.core.texts).toEqual(['Hello big world']);
    expect(h.core.transactions[0].edits).toEqual([expect.objectContaining({ op: 'insert_text', offset: 6, text: 'big ' })]);
    h.type([{ ordinal: 0, text: 'Hello big wide world' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts).toEqual(['Hello big wide world']);
    expect(h.events.filter((event) => event.startsWith('saved'))).toEqual([
      'saved:Edited a paragraph:forked',
      'saved:Edited a paragraph:in-place',
    ]);
    expect(h.adopt).toHaveBeenCalledTimes(2);
  });

  it('saves about every two seconds during steady typing instead of waiting for a pause', async () => {
    const h = harness(['']);
    for (let tick = 1; tick <= 5; tick += 1) {
      h.type([{ ordinal: 0, text: 'x'.repeat(tick) }]);
      await vi.advanceTimersByTimeAsync(500);
    }
    // 2.5 s of typing with no pause longer than 0.5 s: one save has landed.
    expect(h.core.saves).toBe(1);
    expect(h.core.texts[0].length).toBeGreaterThan(0);
  });

  // The ledger keeps one row per save and never merges them: each save is
  // handed to the host on its own, and each starts from the one before, so
  // the rows replay in order to the file with nothing missing between them.
  it('hands the host every save of a minute of typing, each from the save before it', async () => {
    const h = harness(['']);
    for (let tick = 1; tick <= 120; tick += 1) {
      h.type([{ ordinal: 0, text: 'x'.repeat(tick) }]);
      await vi.advanceTimersByTimeAsync(500);
    }
    h.settle();
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts[0]).toBe('x'.repeat(120));
    // A save about every two seconds: 30 in the minute.
    expect(h.core.saves).toBe(30);
    expect(h.rows).toHaveLength(h.core.saves);
    h.rows.forEach((row, index) => {
      expect(row.receipt.outputRevision.contentHash).toBe(`hash-${index + 1}`);
      const next = h.core.transactions[index + 1];
      if (next) expect(next.baseRevision?.contentHash).toBe(row.receipt.outputRevision.contentHash);
    });
    expect(h.rows.map((row) => row.savedInPlace)).toEqual([false, ...Array(h.core.saves - 1).fill(true)]);
  });

  it('commits what was typed before Enter, then the split, then what is typed after it', async () => {
    const h = harness(['Title', 'Body']);
    h.type([{ ordinal: 1, text: 'Body text' }]);
    expect(h.session.onSplit({ ordinal: 1, offset: 4, text: 'Body text' })).toBe('optimistic');
    // The page has already split; typing continues in the new paragraph.
    h.type([{ ordinal: 2, text: 'NEW text' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts).toEqual(['Title', 'Body', 'NEW text']);
    expect(h.core.transactions.map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([
      ['insert_text'], ['split_paragraph'], ['insert_text'],
    ]);
    // The split addressed the paragraph by the id it had AFTER the typing
    // was saved — resolved when the job ran, not when Enter was pressed.
    expect(h.core.transactions[1].edits[0]).toMatchObject({ anchor: { paragraphId: 'id:Body text' }, offset: 4 });
  });

  it('saves a Shift+Enter line break as typed text in its own paragraph, never as a split', async () => {
    const h = harness(['Bulleted beta', 'Bulleted gamma']);
    // Mid-paragraph with typing after it, and ending a paragraph.
    h.type([{ ordinal: 0, text: 'Bulleted\nNEW beta' }, { ordinal: 1, text: 'Bulleted gamma\n' }]);
    await vi.advanceTimersByTimeAsync(2000);
    h.settle();
    expect(h.core.texts).toEqual(['Bulleted\nNEW beta', 'Bulleted gamma\n']);
    expect(h.core.transactions.map((transaction) => transaction.edits)).toEqual([[
      expect.objectContaining({ op: 'insert_text', offset: 8, text: '\nNEW' }),
      expect.objectContaining({ op: 'insert_text', offset: 14, text: '\n' }),
    ]]);
    // Over a selection, the break replaces it in one operation.
    h.type([{ ordinal: 0, text: 'Bulleted\n\nbeta' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.transactions[1].edits).toEqual([
      expect.objectContaining({ op: 'replace_text_range', start: 9, end: 13, expectedText: 'NEW ', text: '\n' }),
    ]);
    expect(h.core.texts).toEqual(['Bulleted\n\nbeta', 'Bulleted gamma\n']);
  });

  // "Claim.¹": the page's segments say which side of the note mark typing
  // went, one side per save, which the text alone cannot.
  it('types beside a note mark on the side the page shows, saving one side before the other', async () => {
    const h = harness(['Claim.']);
    h.type([{ ordinal: 0, text: 'Claim. More.', segments: ['Claim.', ' More.'], segment: 1 }]);
    // The page asks for a capture before typing on the mark's other side.
    h.session.onCapture();
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.transactions[0].edits).toEqual([expect.objectContaining({ op: 'insert_text', offset: 6, text: ' More.', afterObjects: 1 })]);
    h.type([{ ordinal: 0, text: 'Claim.! More.', segments: ['Claim.!', ' More.'], segment: 0 }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.transactions[1].edits).toEqual([expect.objectContaining({ op: 'insert_text', offset: 6, text: '!', afterObjects: 0 })]);
    expect(h.core.texts).toEqual(['Claim.! More.']);
    expect(h.events.some((event) => event.startsWith('failure'))).toBe(false);
  });

  it('saves what was typed, then a formatted paste as its own step, then the Enter between its lines', async () => {
    const h = harness(['Title', 'Body']);
    h.type([{ ordinal: 1, text: 'Body!' }]);
    const runs = [{ text: 'a', format: { bold: true } }, { text: ' b', format: {} }];
    expect(h.session.onFormattedPaste({ ordinal: 1, offset: 5, runs })).toBe(true);
    // The page split after the first line; the second is pasted below it.
    expect(h.session.onSplit({ ordinal: 1, offset: 8, text: 'Body!a b' })).toBe('optimistic');
    expect(h.session.onFormattedPaste({ ordinal: 2, offset: 0, afterObjects: 0, runs: [{ text: 'c', format: { italic: true } }] })).toBe(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.texts).toEqual(['Title', 'Body!a b', 'c']);
    expect(h.core.transactions.map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([
      ['insert_text'], ['insert_formatted_text'], ['split_paragraph'], ['insert_formatted_text'],
    ]);
    // Resolved when the job ran, after the typing was saved.
    expect(h.core.transactions[1].edits[0]).toMatchObject({ anchor: { paragraphId: 'id:Body!' }, offset: 5, runs });
    expect(h.core.transactions[3].edits[0]).toMatchObject({ offset: 0, afterObjects: 0 });
    expect(h.events).toContain('saved:Pasted formatted text:in-place');
    expect(h.events).not.toContain('rerender');
    const tracked = harness(['Body'], { tracked: true });
    tracked.session.onFormattedPaste({ ordinal: 0, offset: 4, runs });
    await vi.advanceTimersByTimeAsync(0);
    expect(tracked.core.transactions[0].trackChanges).toBe(true);
    expect(tracked.events).toContain('rerender');
  });

  it('lays the pages out again after typing in a header, so its copies on other pages show it', async () => {
    const h = harness(['Body', 'Quarterly report'], { kinds: ['main_document', 'header'] });
    h.type([{ ordinal: 1, text: 'Quarterly report draft' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts).toEqual(['Body', 'Quarterly report draft']);
    expect(h.events).toContain('rerender');
  });

  it('never puts two operations on one paragraph in a transaction', async () => {
    const h = harness(['One', 'Two']);
    h.type([{ ordinal: 0, text: 'One!' }, { ordinal: 1, text: 'Two!' }]);
    h.session.onJoin({ ordinal: 1 });
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.texts).toEqual(['One!Two!']);
    for (const transaction of h.core.transactions) {
      const ids = transaction.edits.map((edit) => ('anchor' in edit ? edit.anchor.paragraphId : null));
      expect(new Set(ids).size).toBe(ids.length);
    }
    expect(h.core.transactions).toHaveLength(2);
  });

  it('leaves a tracked join to a re-render, because the paragraphs stay two until accepted', () => {
    expect(harness(['One', 'Two'], { tracked: true }).session.onJoin({ ordinal: 1 })).toBe('deferred');
    expect(harness(['One', 'Two']).session.onJoin({ ordinal: 1 })).toBe('optimistic');
  });

  it('saves what was typed, then a span typed over paragraphs, guarded by what the page showed', async () => {
    const h = harness(['Alpha one', 'Bravo two', 'Charlie three', 'Delta']);
    h.type([{ ordinal: 0, text: 'Alpha one!' }]);
    const span = { start: { ordinal: 0, offset: 6 }, end: { ordinal: 2, offset: 8 }, selectedText: 'one!\nBravo two\nCharlie ', text: 'x', continues: false };
    expect(h.session.onReplaceSpan(span)).toBe('optimistic');
    // The page joined at once; typing continues in the paragraph after it.
    h.type([{ ordinal: 1, text: 'Delta!' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts).toEqual(['Alpha xthree', 'Delta!']);
    expect(h.core.transactions.map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([
      ['insert_text'], ['replace_text_span'], ['insert_text'],
    ]);
    // Both ends resolved when the job ran, after the typing was saved.
    expect(h.core.transactions[1].edits[0]).toMatchObject({
      start: { anchor: { paragraphId: 'id:Alpha one!' }, offset: 6 },
      end: { anchor: { paragraphId: 'id:Charlie three' }, offset: 8 },
      expectedText: 'one!\nBravo two\nCharlie ', text: 'x',
    });
    expect(h.events).toContain('saved:Typed over 3 paragraphs:in-place');
    expect(h.events).not.toContain('rerender');
  });

  it('leaves a tracked span to a re-render and refuses a tracked multi-line paste before queuing it', async () => {
    const span = { start: { ordinal: 0, offset: 1 }, end: { ordinal: 1, offset: 1 }, selectedText: 'ne\nT', text: '', continues: false };
    const tracked = harness(['One', 'Two'], { tracked: true });
    expect(tracked.session.onReplaceSpan({ ...span, continues: true })).toBe(false);
    expect(tracked.events.filter((event) => event.startsWith('blocked:'))).toEqual([
      'blocked:With Track changes on, paste one line over text across paragraphs, then paste the rest after it.',
    ]);
    await vi.advanceTimersByTimeAsync(0);
    expect(tracked.core.transactions).toEqual([]);
    expect(tracked.session.onReplaceSpan(span)).toBe('deferred');
    const plain = harness(['One', 'Two']);
    expect(plain.session.onReplaceSpan({ ...span, continues: true })).toBe('optimistic');
    await vi.advanceTimersByTimeAsync(0);
    expect(plain.core.texts).toEqual(['Owo']);
    expect(plain.events).toContain('saved:Deleted across 2 paragraphs:forked');
  });

  it('re-renders only where the saved file would look different, and never while typing', async () => {
    // A plain Enter: the optimistic page is already right.
    const plain = harness(['Body text']);
    plain.session.onSplit({ ordinal: 0, offset: 4, text: 'Body text' });
    await vi.advanceTimersByTimeAsync(0);
    expect(plain.events).not.toContain('rerender');

    // Enter after a heading: the style's `w:next` restyles the new paragraph.
    const heading = harness(['Title']);
    heading.core.styles = ['Heading1'];
    heading.session.onSplit({ ordinal: 0, offset: 5, text: 'Title' });
    await vi.advanceTimersByTimeAsync(0);
    expect(heading.core.styles).toEqual(['Heading1', 'Normal']);
    expect(heading.events).toContain('rerender');

    // Tracked typing: the saved file carries revision markup the page lacks.
    const tracked = harness(['Body'], { tracked: true });
    tracked.type([{ ordinal: 0, text: 'Body!' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(tracked.events.filter((event) => event === 'rerender')).toHaveLength(1);

    // …but never while the user is still typing: more text arrived during
    // the save, so the page is left alone until a later, quiet save.
    const busy = harness(['Body'], { tracked: true });
    busy.hooks.duringSave = () => busy.type([{ ordinal: 0, text: 'Body!!' }]);
    busy.type([{ ordinal: 0, text: 'Body!' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(busy.events).not.toContain('rerender');
    await vi.advanceTimersByTimeAsync(2000);
    expect(busy.core.texts).toEqual(['Body!!']);
    expect(busy.events.filter((event) => event === 'rerender')).toHaveLength(1);
  });

  it('saves what was typed, then Ctrl+Enter\'s page break at the caret, and lays the pages out again', async () => {
    const h = harness(['Title', 'Body']);
    h.type([{ ordinal: 1, text: 'Body text' }]);
    expect(h.session.onBreak({ ordinal: 1, offset: 4 })).toBe('optimistic');
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.texts).toEqual(['Title', 'Body\n text']);
    expect(h.core.transactions.map((transaction) => transaction.edits)).toEqual([
      [expect.objectContaining({ op: 'insert_text', text: ' text' })],
      [{ op: 'insert_break', anchor: expect.objectContaining({ paragraphId: 'id:Body text' }), offset: 4, kind: 'page' }],
    ]);
    expect(h.events).toContain('saved:Inserted a page break:in-place');
    // The saved file starts a new page there, which the optimistic "\n"
    // does not show.
    expect(h.events.filter((event) => event === 'rerender')).toHaveLength(1);
  });

  it('counts activity so a host can tell whether a staged re-render is still safe to swap in', () => {
    const h = harness(['One', 'Two']);
    const before = h.session.activity();
    h.type([{ ordinal: 0, text: 'One!' }]);
    h.session.onSplit({ ordinal: 0, offset: 1, text: 'One!' });
    h.session.onJoin({ ordinal: 1 });
    expect(h.session.activity()).toBe(before + 3);
  });

  it('stops at a refusal: says why once, drops the queue, and accepts nothing further', async () => {
    const h = harness(['Text']);
    h.core.refuse = 'the caret is inside a tracked insertion';
    h.type([{ ordinal: 0, text: 'Text!' }]);
    h.session.onSplit({ ordinal: 0, offset: 2, text: 'Text!' });
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.events.filter((event) => event.startsWith('failure'))).toEqual(['failure:the caret is inside a tracked insertion']);
    expect(h.core.saves).toBe(0);
    expect(h.session.onSplit({ ordinal: 0, offset: 1, text: 'Text!' })).toBe(false);
    expect(await h.session.flush()).toBe(false);
  });

  // Typing undone while its save is on its way reads as the model did before
  // that save, so a capture finds nothing; only against the model the save
  // adopts does the page read differently. The save waits in `onSaved`
  // until `resume`, after `during` has run.
  const undoneMidSave = (h: ReturnType<typeof harness>, during: () => void = () => undefined) => {
    let resume = () => {};
    h.type([{ ordinal: 0, text: 'Hello big world' }]);
    h.hooks.duringSave = () => {
      h.type([]);
      during();
      return new Promise<void>((resolve) => { resume = resolve; });
    };
    h.adopt.mockImplementationOnce(() => { h.show([{ ordinal: 0, text: 'Hello world' }]); return true; });
    return () => resume();
  };

  it('saves typing undone while its save was on its way, once that save is adopted', async () => {
    const h = harness(['Hello world']);
    const resume = undoneMidSave(h);
    await vi.advanceTimersByTimeAsync(2000);
    // The undo's own save comes due mid-save and captures nothing.
    await vi.advanceTimersByTimeAsync(2000);
    resume();
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.texts).toEqual(['Hello big world']);
    // Adopted, and not said to be saved: the undo is still to save.
    expect(h.events).toContain('adopted');
    expect(h.events.at(-1)).toBe('status:pending');
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts).toEqual(['Hello world']);
    expect(h.events.filter((event) => event.startsWith('failure'))).toEqual([]);
  });

  it('flush also saves typing undone while the save it waits for was on its way', async () => {
    const h = harness(['Hello world']);
    let flushed: Promise<boolean> | null = null;
    const resume = undoneMidSave(h, () => { flushed = h.session.flush(); });
    await vi.advanceTimersByTimeAsync(2000);
    resume();
    await vi.advanceTimersByTimeAsync(0);
    expect(await flushed).toBe(true);
    expect(h.core.texts).toEqual(['Hello world']);
  });

  it('flush saves immediately and reports whether the document is safe to act on', async () => {
    const h = harness(['Draft']);
    h.type([{ ordinal: 0, text: 'Draft saved' }]);
    const flushed = h.session.flush();
    await vi.advanceTimersByTimeAsync(0);
    expect(await flushed).toBe(true);
    expect(h.core.texts).toEqual(['Draft saved']);
    expect(h.session.current().revision.contentHash).toBe('hash-1');
  });

  // The reader flushes the session it lets go of whenever the pages are
  // swapped for a re-render: with nothing to save, that is no news, and it
  // must not take "Saved" off the status bar.
  it('says nothing on a flush with nothing to save, and settles typing that saved nothing to what the file is', async () => {
    const h = harness(['Draft']);
    h.type([{ ordinal: 0, text: 'Draft!' }]);
    await vi.advanceTimersByTimeAsync(2000);
    h.settle();
    expect(h.events.at(-1)).toBe('status:saved');
    const said = h.events.length;
    expect(await h.session.flush()).toBe(true);
    expect(h.events.slice(said)).toEqual([]);

    // Typed, then taken back before the save: drawn from a working
    // version's save, the page is still saved; as opened, there is no status.
    for (const [saves, settled] of [[1, 'status:saved'], [0, 'status:idle']] as const) {
      const back = harness(['Draft'], { saves });
      back.type([{ ordinal: 0, text: 'Draft' }]);
      await vi.advanceTimersByTimeAsync(2000);
      expect(back.core.transactions).toEqual([]);
      expect(back.events).toEqual(['status:pending', settled]);
    }
  });

  it('held for an undo, saves what was typed before the key and nothing after it until released', async () => {
    const h = harness(['Draft'], { tracked: true });
    h.type([{ ordinal: 0, text: 'Draft one' }]);
    h.session.hold('Wait for the undo to finish.');
    expect(await h.session.flush()).toBe(true);
    expect(h.core.texts).toEqual(['Draft one']);
    // Tracked, that save would be laid out again; the host's step lays the
    // pages out from its own file instead.
    expect(h.events).not.toContain('rerender');
    // What reaches the page after the key anyway (an IME composition) is
    // never captured or saved, and raises no status.
    const said = h.events.length;
    h.type([{ ordinal: 0, text: 'Draft one x' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(await h.session.flush()).toBe(true);
    expect(h.core.transactions).toHaveLength(1);
    expect(h.events.slice(said)).toEqual([]);
    // Released, as when the host refused the step, typing is saved again.
    h.session.release();
    expect(await h.session.flush()).toBe(true);
    expect(h.core.texts).toEqual(['Draft one x']);
    expect(h.events).toContain('rerender');
    expect(h.events.filter((event) => event.startsWith('held') || event === 'released')).toEqual(['held:Wait for the undo to finish.', 'released']);
  });

  it('moves a list item a level after saving what was typed, reading the level when the job runs', async () => {
    const h = harness(['Intro', 'Item'], { levels: [null, 0] });
    h.type([{ ordinal: 1, text: 'Item one' }]);
    // Two quick Tabs: each moves the item one level deeper than the save before it.
    expect(h.session.onListLevel({ ordinal: 1, delta: 1 })).toBe(true);
    expect(h.session.onListLevel({ ordinal: 1, delta: 1 })).toBe(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.texts).toEqual(['Intro', 'Item one']);
    expect(h.core.levels).toEqual([null, 2]);
    expect(h.core.transactions.map((transaction) => transaction.edits)).toEqual([
      [expect.objectContaining({ op: 'insert_text' })],
      [{ op: 'format_paragraph', anchor: expect.objectContaining({ paragraphId: 'id:Item one' }), format: { listLevel: 1 } }],
      [{ op: 'format_paragraph', anchor: expect.objectContaining({ paragraphId: 'id:Item one' }), format: { listLevel: 2 } }],
    ]);
    expect(h.events.filter((event) => event.startsWith('saved'))).toEqual([
      'saved:Edited a paragraph:forked',
      'saved:Moved a list item to level 2:in-place',
      'saved:Moved a list item to level 3:in-place',
    ]);
    // The page shows the old label until the saved file is laid out again.
    expect(h.events).toContain('rerender');
    h.session.onListLevel({ ordinal: 1, delta: -1 });
    await vi.advanceTimersByTimeAsync(0);
    expect(h.core.levels).toEqual([null, 1]);
  });

  it('says why a level was refused and keeps the session saving', async () => {
    const h = harness(['Item', 'Plain'], { levels: [0, null] });
    h.core.deepestLevel = 0;
    h.session.onListLevel({ ordinal: 0, delta: 1 });
    await vi.advanceTimersByTimeAsync(0);
    expect(h.events).toContain('blocked:The list level was not changed: list 1 does not define list_level 1');
    expect(h.events.filter((event) => event.startsWith('failure'))).toEqual([]);
    // Nothing moves above the top level or outside a list, and nothing is sent for it.
    h.session.onListLevel({ ordinal: 0, delta: -1 });
    h.session.onListLevel({ ordinal: 1, delta: 1 });
    await vi.advanceTimersByTimeAsync(0);
    expect(h.events).toContain('blocked:This list item is already at the top level.');
    expect(h.events).toContain('blocked:This paragraph is no longer in a list.');
    // Only the refused level was ever sent, and nothing was saved.
    expect(h.core.transactions).toHaveLength(1);
    expect(h.core.saves).toBe(0);
    // Typing still saves.
    h.type([{ ordinal: 1, text: 'Plain text' }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.core.texts).toEqual(['Item', 'Plain text']);
    expect(h.core.levels).toEqual([0, null]);
  });

  it('hands an undo the browser cannot do to the host, and leaves it the rest', async () => {
    // Drawn from the document as opened: no save the host can name comes
    // before the page, so a drawn undo stays the browser's, typing pending
    // or saved.
    const fresh = harness(['Hello']);
    expect(fresh.session.onUndo('drawn')).toBe(false);
    expect(fresh.session.onRedo('drawn')).toBe(false);
    fresh.type([{ ordinal: 0, text: 'Hello there' }]);
    expect(fresh.session.onUndo('drawn')).toBe(false);
    await vi.advanceTimersByTimeAsync(2000);
    fresh.settle();
    expect(fresh.session.onUndo('drawn')).toBe(false);
    // After a structural change the browser never undoes: always the host.
    expect(fresh.session.onUndo('structural')).toBe(true);
    expect(fresh.events).toContain('history:undo:structural:null');
    expect(fresh.events.filter((event) => event.startsWith('history:undo:drawn'))).toEqual([]);

    // Drawn from a working version's save (id 101): a drawn undo goes back
    // past THAT save by its id, however many saves land after it.
    const h = harness(['Hello'], { saves: 1 });
    expect(h.session.onUndo('drawn')).toBe(true);
    expect(h.events.at(-1)).toBe('history:undo:drawn:101');
    h.type([{ ordinal: 0, text: 'Hello again' }]);
    await vi.advanceTimersByTimeAsync(2000);
    h.settle();
    expect(h.session.current().history.save).toBe(102);
    expect(h.session.onUndo('drawn')).toBe(true);
    expect(h.events.at(-1)).toBe('history:undo:drawn:101');
    // A redo names nothing to skip.
    expect(h.session.onRedo('structural')).toBe(true);
    expect(h.events.at(-1)).toBe('history:redo:structural:null');
    // No redo on the host's side and nothing pending: the browser's.
    expect(h.session.onRedo('drawn')).toBe(false);
    const activity = h.session.activity();
    h.session.onUndo('structural');
    expect(h.session.activity()).toBe(activity + 1);
  });
});

it('halts failed editing without adopting or replaying an unsaved operation', async () => {
  const h = harness(['Saved paragraph']);
  h.type([{ ordinal: 99, text: 'Unsaved draft' }]);
  expect(await h.session.flush()).toBe(false);
  expect(h.events).toContain('status:failed');
  expect(h.events.some((event) => event.startsWith('held:'))).toBe(true);
  expect(h.adopt).not.toHaveBeenCalled();
  expect(h.core.saves).toBe(0);
  h.type([{ ordinal: 0, text: 'Must not restart after failure' }]);
  expect(await h.session.flush()).toBe(false);
  expect(h.core.saves).toBe(0);
});


it('finishes a departed editor save without adopting missing pages or reporting a false failure', async () => {
  const h = harness(['Saved source']);
  h.adopt.mockReturnValue(false); // the departing reader has no live page
  h.type([{ ordinal: 0, text: 'Saved source with captured input' }]);
  expect(await h.session.finishInBackground()).toBe(true);
  expect(h.core.texts).toEqual(['Saved source with captured input']);
  expect(h.rows).toHaveLength(1);
  expect(h.adopt).not.toHaveBeenCalled();
  expect(h.events).toContain('status:saved');
  expect(h.events.some((event) => event.startsWith('failure:'))).toBe(false);
});
