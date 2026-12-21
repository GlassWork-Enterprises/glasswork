import type { DocxCaret, DocxDirtyParagraph, DocxHistoryDirection, DocxHistoryOrigin, DocxSelectionRange, DocxStructureDecision, GlassDocxEditing, GlassDocxEditingHost } from '@/lib/glassDocxViewer';
import {
  breakTransaction,
  formattedTextOperation,
  inlineTextOperation,
  joinParagraphOperation,
  liveEditTransaction,
  planInlineTextEdit,
  planSegmentedTextEdit,
  replaceTextSpanOperation,
  splitParagraphOperation,
} from '@/lib/glassDocxTransactions';
import type { DocxApplyResult, DocxOperation, DocxParagraph, DocxTextRun, DocxTransaction, GlassDocxOpenResponse } from '@/lib/ipc/glassDocx';

/**
 * In-document typing, saved the way an online editor saves: the first change
 * forks a new version, and from then on the document is saved into that
 * version about every two seconds.
 *
 * The rendered pages are edited optimistically; this class is what makes them
 * true. It owns ONE thing: a first-in-first-out queue of jobs, each naming
 * paragraphs by ordinal and resolved against the newest descriptor only when
 * it runs. That ordering is the whole correctness argument — a job captured
 * after a paragraph break refers to ordinals the break has already shifted,
 * and it runs after the break has been committed, so capture-time ordinals
 * always mean the same paragraphs at run time.
 *
 * Every job is its own transaction because the core verifies each step
 * against the reopened document: two steps on one paragraph would make the
 * first one's promise false.
 */
export type DocxLiveEditStatus = 'idle' | 'pending' | 'saving' | 'saved' | 'failed';

export interface DocxLiveSave {
  result: DocxApplyResult;
  /** The document as the core reads it after this save. */
  descriptor: GlassDocxOpenResponse;
  summary: string;
}

export interface DocxLiveEditHost {
  apply(descriptor: GlassDocxOpenResponse, transaction: DocxTransaction): Promise<DocxApplyResult>;
  open(path: string): Promise<GlassDocxOpenResponse>;
  trackChanges(): boolean;
  /** A save landed. Awaited, so the ledger row exists before the next save. */
  onSaved(save: DocxLiveSave): Promise<void> | void;
  onStatus(status: DocxLiveEditStatus): void;
  /** The pages were adopted into `descriptor` without re-rendering. */
  onAdopted(descriptor: GlassDocxOpenResponse): void;
  /** The saved file would render differently from the pages (a heading's
   *  next style, tracked-change markup). The host lays the file out OFF the
   *  page and swaps it in only if `activity()` is unchanged by then — a
   *  keystroke typed while it rendered must never be replaced. */
  onRerenderNeeded(): void;
  /** Editing has stopped. Preserve the visible draft before an explicit reload. */
  onFailure(message: string): void;
  onBlocked(reason: string): void;
  /** Undo or redo a save in the working version, as the host's reader
   *  does (flush, `glass_docx_undo`/`_redo`, record, lay the pages out
   *  again). `before` is the id of the save the pages were drawn from, for
   *  a `drawn` undo: the host goes back to the save before it. */
  onHistory(direction: DocxHistoryDirection, origin: DocxHistoryOrigin, before: number | null): void;
}

type Job =
  | { kind: 'text'; targets: DocxDirtyParagraph[] }
  | { kind: 'split'; ordinal: number; offset: number }
  | { kind: 'join'; ordinal: number }
  | { kind: 'span'; start: DocxCaret; end: DocxCaret; selectedText: string; text: string }
  | { kind: 'listLevel'; ordinal: number; delta: 1 | -1 }
  | { kind: 'formatted'; ordinal: number; offset: number; afterObjects?: number; runs: DocxTextRun[] }
  | { kind: 'break'; ordinal: number; offset: number };

/** WordprocessingML's deepest list level (`w:ilvl` 8). */
const DEEPEST_LIST_LEVEL = 8;

const runText = (paragraph: DocxParagraph) => paragraph.runs.map((run) => run.text).join('');

/** Drawn again on every page from one part: the copy typed in holds its
 *  part, and the other copies show a save only once the pages are laid out
 *  again. */
const repeated = (paragraph: DocxParagraph) => paragraph.partKind === 'header' || paragraph.partKind === 'footer';

/** What typing did to a paragraph, as the one edit its save sends. Beside
 *  a note mark or picture the page's segments say which side it went. */
function planTyping(paragraph: DocxParagraph, target: DocxDirtyParagraph) {
  return target.segments
    ? planSegmentedTextEdit(runText(paragraph), target.segments, target.segment ?? -1)
    : planInlineTextEdit(runText(paragraph), target.text);
}

export class DocxLiveEditSession implements GlassDocxEditingHost {
  private editing: GlassDocxEditing | null = null;
  private readonly queue: Job[] = [];
  private running: Promise<void> | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private failed = false;
  private disposed = false;
  private viewDetached = false;
  private rerenderWanted = false;
  /** The host is taking an undo or redo (see `hold`). */
  private held = false;
  private activityCount = 0;
  /** What this session last told the host, if anything. */
  private reported: DocxLiveEditStatus | null = null;
  /** The id of the save the pages were drawn from, which the editing is
   *  bound to; null when the file was no save the host can name (the
   *  document as opened, before its first edit forks a version). */
  private readonly drawn: number | null;

  constructor(
    private descriptor: GlassDocxOpenResponse,
    private readonly host: DocxLiveEditHost,
    private readonly adopt: (paragraphs: DocxParagraph[]) => boolean,
    private readonly delayMs = 2000,
  ) {
    this.drawn = descriptor.history.save;
  }

  attach(editing: GlassDocxEditing): void {
    this.editing = editing;
  }

  current(): GlassDocxOpenResponse {
    return this.descriptor;
  }

  /** Changes whenever the user does anything to the page. */
  activity(): number {
    return this.activityCount;
  }

  /** The caret or selection, when it lies inside one editable paragraph. */
  selection(): DocxSelectionRange | null {
    return this.editing?.selection() ?? null;
  }

  /** Where to put the caret or selection back once the pages are laid out
   *  again: `selection()`, or its place in a header or footer copy held
   *  while another page's copy is typed in, which takes typing again then. */
  selectionToRestore(): DocxSelectionRange | null {
    return this.editing?.selectionToRestore() ?? null;
  }

  /** Put a collapsed caret `offset` scalars into paragraph `ordinal`, in
   *  its copy on page `caret.page` (a header or footer is drawn on every
   *  page), else its first rendered copy, focused as typing there needs;
   *  false when the pages draw no such paragraph. */
  placeCaret(caret: DocxCaret): boolean {
    return this.editing?.placeCaret(caret) ?? false;
  }

  /** A save is on its way. The file can already hold it before the pages
   *  adopt it, so a look at the file now would take this session's own save
   *  for another program's change. */
  saving(): boolean {
    return this.running !== null;
  }

  /** A re-render was thrown away because the user kept typing; ask again
   *  after the next save. */
  deferRerender(): void {
    this.rerenderWanted = true;
  }

  // ---- GlassDocxEditingHost -------------------------------------------

  onInput(): void {
    if (this.failed || this.disposed || this.held) return;
    this.activityCount += 1;
    this.schedule();
  }

  onSplit(target: { ordinal: number; offset: number; text: string }): DocxStructureDecision {
    if (this.failed || this.disposed) return false;
    // Before the page splits: what is typed so far belongs to the ordinals
    // as they are NOW.
    this.activityCount += 1;
    this.capture();
    this.queue.push({ kind: 'split', ordinal: target.ordinal, offset: target.offset });
    void this.run();
    return 'optimistic';
  }

  onJoin(target: { ordinal: number }): DocxStructureDecision {
    if (this.failed || this.disposed) return false;
    this.activityCount += 1;
    this.capture();
    this.queue.push({ kind: 'join', ordinal: target.ordinal });
    void this.run();
    // Tracked, the two paragraphs stay two until the deletion of the mark
    // between them is accepted, so the page must not pretend otherwise.
    return this.host.trackChanges() ? 'deferred' : 'optimistic';
  }

  /** Typing, deleting or pasting over a selection across paragraphs: one
   *  span job, guarded by what the selection read on the page. Tracked, the
   *  paragraphs stay apart, their text struck through, until the change is
   *  accepted: the page keeps them and shows the typed text where the file
   *  puts it (after the last paragraph's selected head), so the adopt after
   *  the save agrees, and the struck-through look waits for the re-render.
   *  A tracked paste of several lines is refused: only one line over the
   *  selection is built and tested; the rest can be pasted after it. */
  onReplaceSpan(target: { start: DocxCaret; end: DocxCaret; selectedText: string; text: string; continues: boolean }): DocxStructureDecision {
    if (this.failed || this.disposed) return false;
    const tracked = this.host.trackChanges();
    if (tracked && target.continues) {
      this.host.onBlocked('With Track changes on, paste one line over text across paragraphs, then paste the rest after it.');
      return false;
    }
    this.activityCount += 1;
    this.capture();
    this.queue.push({ kind: 'span', start: target.start, end: target.end, selectedText: target.selectedText, text: target.text });
    void this.run();
    return tracked ? 'deferred' : 'optimistic';
  }

  /** Tab or Shift+Tab at a list item's start. The level is read when the
   *  job runs, from the newest save, so two quick presses move it twice. */
  onListLevel(target: { ordinal: number; delta: 1 | -1 }): boolean {
    if (this.failed || this.disposed) return false;
    this.activityCount += 1;
    // Everything typed is taken now, so no timer is left to fire on an empty
    // page: the re-render this change needs waits for a quiet queue.
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.capture();
    this.queue.push({ kind: 'listLevel', ordinal: target.ordinal, delta: target.delta });
    void this.run();
    return true;
  }

  /** Ctrl+Enter (Cmd+Enter): a page break at the caret. The page shows it
   *  at once as the "\n" the model reads; the saved file starts a new page
   *  there, so the pages are laid out again once the queue is quiet, and
   *  the paragraph, now drawn across two pages, is read-only there (a key
   *  typed in it says so, through `onBlocked`). */
  onBreak(target: { ordinal: number; offset: number }): DocxStructureDecision {
    if (this.failed || this.disposed) return false;
    this.activityCount += 1;
    // As for a list level: no timer is left to hold the re-render back.
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.capture();
    this.queue.push({ kind: 'break', ordinal: target.ordinal, offset: target.offset });
    void this.run();
    return 'optimistic';
  }

  /** A paste that keeps its bold, italic, underline and strike: one job,
   *  after what is typed so far, which it may follow in the paragraph. */
  onFormattedPaste(target: { ordinal: number; offset: number; afterObjects?: number; runs: DocxTextRun[] }): boolean {
    if (this.failed || this.disposed) return false;
    this.activityCount += 1;
    this.capture();
    this.queue.push({ kind: 'formatted', ...target });
    void this.run();
    return true;
  }

  onBlocked(reason: string): void {
    this.host.onBlocked(reason);
  }

  /** Typing is about to go on the other side of a note mark or picture:
   *  what is typed so far is saved as a job of its own, so each job changes
   *  one segment and its side can be told. */
  onCapture(): void {
    if (this.failed || this.disposed) return;
    this.capture();
    void this.run();
  }

  /** Undo the browser cannot do here. `structural`: always the host's.
   *  `drawn`: the host's when the pages were drawn from a save it can name
   *  and the working version has a save to go back to (or a save in flight
   *  may make one); otherwise the browser keeps it. Pages drawn from no
   *  named save (the document as opened) have nothing before them: every
   *  save since holds what the browser typed or took back. */
  onUndo(origin: DocxHistoryOrigin): boolean {
    return this.history('undo', origin);
  }

  onRedo(origin: DocxHistoryOrigin): boolean {
    return this.history('redo', origin);
  }

  /** The ribbon's Undo and Redo: exactly what the keys do. */
  historyStep(direction: DocxHistoryDirection): void {
    this.editing?.historyStep(direction);
  }

  onDesync(reason: string): void {
    this.fail(reason);
  }

  // ---- lifecycle -------------------------------------------------------

  /** Save whatever is typed now and wait for the queue to drain. */
  async flush(): Promise<boolean> {
    do {
      if (this.timer) {
        clearTimeout(this.timer);
        this.timer = null;
      }
      if (!this.failed && !this.disposed) this.capture();
      await this.run();
      // Again when adopting the save that was on its way showed a change
      // this capture could not see (`drain`).
    } while (this.timer && !this.failed && !this.disposed);
    return !this.failed;
  }

  /** Capture the departing page now, finish its saved-file/ledger work,
   *  and release view ownership. A verified save must not fail merely
   *  because there is no longer a page on which to adopt its paragraphs. */
  finishInBackground(): Promise<boolean> {
    const saved = this.flush();
    this.viewDetached = true;
    return saved;
  }

  /** The host takes an undo or redo from here, which must apply to the
   *  document as it read at the key: what is typed so far is queued now,
   *  and nothing after it is saved — the page takes no input (it says
   *  `reason` instead), and what reaches it anyway (an IME composition) is
   *  never captured, because the host lays the pages out again from the
   *  file. The pages stay bound, so saves in flight are still adopted;
   *  `flush` waits for them. */
  hold(reason: string): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.capture();
    this.held = true;
    this.editing?.hold(reason);
    void this.run();
  }

  /** The step changed nothing (the host refused it): typing is saved again. */
  release(): void {
    this.held = false;
    this.editing?.release();
  }

  dispose(): void {
    this.disposed = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.queue.length = 0;
  }

  private history(direction: DocxHistoryDirection, origin: DocxHistoryOrigin): boolean {
    if (this.failed || this.disposed) return false;
    const drawnUndo = origin === 'drawn' && direction === 'undo';
    if (drawnUndo && this.drawn === null) return false;
    const { canUndo, canRedo } = this.descriptor.history;
    const busy = Boolean(this.running || this.queue.length || this.timer);
    if (origin === 'drawn' && !(direction === 'undo' ? canUndo : canRedo) && !busy) return false;
    this.activityCount += 1;
    this.host.onHistory(direction, origin, drawnUndo ? this.drawn : null);
    return true;
  }

  // ---- queue -----------------------------------------------------------

  /** Save what the page reads about `delayMs` from now, unless a save is
   *  already due. Not a debounce: steady typing is still saved about every
   *  `delayMs`. */
  private schedule(): void {
    this.report('pending');
    this.timer ??= setTimeout(() => {
      this.timer = null;
      this.capture();
      void this.run();
    }, this.delayMs);
  }

  private capture(): void {
    if (this.held) return;
    const dirty = this.editing?.captureDirty();
    if (dirty?.length) this.queue.push({ kind: 'text', targets: dirty });
  }

  private run(): Promise<void> {
    this.running ??= this.drain().finally(() => {
      this.running = null;
    });
    return this.running;
  }

  private async drain(): Promise<void> {
    const activity = this.activityCount;
    let saved = false;
    while (this.queue.length && !this.failed && !this.disposed) {
      const job = this.queue.shift()!;
      try {
        saved = (await this.commit(job)) || saved;
      } catch (error) {
        this.fail(error instanceof Error ? error.message : String(error));
        return;
      }
    }
    if (this.failed || this.disposed) return;
    if (!saved) {
      // Nothing new is saved, so the pages still read as the file they were
      // drawn from or last saved. Only a status this session raised needs
      // settling: an empty flush, as when the pages are swapped for a
      // re-render, has nothing to say and must not hide "Saved".
      if (this.timer) this.report('pending');
      else if (this.reported === 'pending' || this.reported === 'saving') {
        this.report(this.descriptor.history.save === null ? 'idle' : 'saved');
      }
      return;
    }
    if (this.viewDetached) {
      this.report('saved');
      return;
    }
    // Only with the queue empty do the pages and the model describe the
    // same paragraphs, so only now can the pages be pointed at it.
    if (!this.adopt(this.descriptor.paragraphs)) {
      this.fail('The page no longer matches the saved document.');
      return;
    }
    this.host.onAdopted(this.descriptor);
    // Typing undone or deleted, while this save was on its way, back to how
    // the paragraph read before it: no capture could see that change (the
    // page read as the model then did), but against this model it is one.
    // Held, the host's step owns the page: nothing more is captured.
    if (!this.held && !this.timer && this.activityCount !== activity && this.editing?.isDirty()) this.schedule();
    this.report(this.timer ? 'pending' : 'saved');
    // Held, the host's step lays the pages out again from its own file; a
    // re-render of this save could land after it.
    if (this.rerenderWanted && !this.held && !this.timer && !this.editing?.isDirty()) {
      this.rerenderWanted = false;
      this.host.onRerenderNeeded();
    }
  }

  private paragraph(ordinal: number): DocxParagraph {
    const paragraph = this.descriptor.paragraphs.find((candidate) => candidate.ordinal === ordinal);
    if (!paragraph) throw new Error(`Paragraph ${ordinal} is not in the saved document.`);
    return paragraph;
  }

  private async commit(job: Job): Promise<boolean> {
    let edits: DocxOperation[];
    let summary: string;
    let copies = false;
    if (job.kind === 'text') {
      edits = job.targets.flatMap((target) => {
        const paragraph = this.paragraph(target.ordinal);
        const edit = planTyping(paragraph, target);
        if (edit && repeated(paragraph)) copies = true;
        return edit ? [inlineTextOperation(paragraph.anchor, edit)] : [];
      });
      summary = edits.length === 1 ? 'Edited a paragraph' : `Edited ${edits.length} paragraphs`;
    } else if (job.kind === 'split') {
      const paragraph = this.paragraph(job.ordinal);
      copies = repeated(paragraph);
      edits = [splitParagraphOperation(paragraph.anchor, job.offset)];
      summary = 'Started a new paragraph';
    } else if (job.kind === 'join') {
      const paragraph = this.paragraph(job.ordinal);
      copies = repeated(paragraph);
      edits = [joinParagraphOperation(paragraph.anchor)];
      summary = 'Joined two paragraphs';
    } else if (job.kind === 'span') {
      edits = [replaceTextSpanOperation(
        { anchor: this.paragraph(job.start.ordinal).anchor, offset: job.start.offset },
        { anchor: this.paragraph(job.end.ordinal).anchor, offset: job.end.offset },
        job.selectedText,
        job.text,
      )];
      const count = job.end.ordinal - job.start.ordinal + 1;
      summary = job.text ? `Typed over ${count} paragraphs` : `Deleted across ${count} paragraphs`;
    } else if (job.kind === 'formatted') {
      const paragraph = this.paragraph(job.ordinal);
      copies = repeated(paragraph);
      edits = [formattedTextOperation(paragraph.anchor, { offset: job.offset, runs: job.runs, afterObjects: job.afterObjects })];
      summary = 'Pasted formatted text';
    } else if (job.kind === 'break') {
      const { anchor } = this.paragraph(job.ordinal);
      edits = breakTransaction({ revision: this.descriptor.revision, anchor, offset: job.offset, kind: 'page' }).edits;
      summary = 'Inserted a page break';
    } else {
      return this.commitListLevel(job);
    }
    if (!edits.length) return false;
    this.report('saving');
    const transaction = liveEditTransaction({
      revision: this.descriptor.revision,
      edits,
      trackChanges: this.host.trackChanges(),
    });
    const result = await this.host.apply(this.descriptor, transaction);
    if (!result.outputPath) {
      throw new Error(
        `Nothing was saved. ${result.receipt.verification.checksFailed.join('; ') || 'The reopened document did not show the expected result.'}`
      );
    }
    const descriptor = await this.host.open(result.outputPath);
    if (descriptor.revision.contentHash !== result.receipt.outputRevision.contentHash) {
      throw new Error('The saved document changed on disk before it could be reopened.');
    }
    // The pages were edited optimistically and already read right. They
    // only LOOK wrong where the saved file renders differently: revision
    // markup, a page break, or a new paragraph the style's `w:next` restyled.
    // A header or footer's other copies still show the text before the save.
    if (transaction.trackChanges || job.kind === 'break' || copies) this.rerenderWanted = true;
    if (job.kind === 'split') {
      const styles = [job.ordinal, job.ordinal + 1]
        .map((ordinal) => descriptor.paragraphs.find((candidate) => candidate.ordinal === ordinal)?.styleId ?? null);
      if (styles[0] !== styles[1]) this.rerenderWanted = true;
    }
    this.descriptor = descriptor;
    await this.host.onSaved({ result, descriptor, summary });
    return true;
  }

  /** A level change leaves the text alone, so the pages still read as the
   *  model does whatever the core answers: a refusal (a level the list does
   *  not define, a paragraph already carrying a tracked format change) is
   *  said and the session goes on. The saved file draws the new label and
   *  indent, so the pages are laid out again. */
  private async commitListLevel(job: Extract<Job, { kind: 'listLevel' }>): Promise<boolean> {
    const paragraph = this.paragraph(job.ordinal);
    if (!paragraph.numberingId) {
      this.host.onBlocked('This paragraph is no longer in a list.');
      return false;
    }
    const level = (paragraph.numberingLevel ?? 0) + job.delta;
    if (level < 0 || level > DEEPEST_LIST_LEVEL) {
      this.host.onBlocked(`This list item is already at the ${level < 0 ? 'top' : 'deepest'} level.`);
      return false;
    }
    this.report('saving');
    const transaction = liveEditTransaction({
      revision: this.descriptor.revision,
      edits: [{ op: 'format_paragraph', anchor: paragraph.anchor, format: { listLevel: level } }],
      trackChanges: this.host.trackChanges(),
    });
    let result: DocxApplyResult;
    try {
      result = await this.host.apply(this.descriptor, transaction);
      if (!result.outputPath) throw new Error(result.receipt.verification.checksFailed.join('; ') || 'The reopened document did not show the list level.');
    } catch (error) {
      this.host.onBlocked(`The list level was not changed: ${error instanceof Error ? error.message : String(error)}`);
      return false;
    }
    const descriptor = await this.host.open(result.outputPath);
    if (descriptor.revision.contentHash !== result.receipt.outputRevision.contentHash) {
      throw new Error('The saved document changed on disk before it could be reopened.');
    }
    this.rerenderWanted = true;
    this.descriptor = descriptor;
    await this.host.onSaved({ result, descriptor, summary: `Moved a list item to level ${level + 1}` });
    return true;
  }

  private fail(message: string): void {
    if (this.failed || this.disposed) return;
    this.failed = true;
    this.queue.length = 0;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.editing?.hold('This edit could not be saved. Copy the retained text before reloading.');
    this.report('failed');
    this.host.onFailure(message);
  }

  private report(status: DocxLiveEditStatus): void {
    this.reported = status;
    this.host.onStatus(status);
  }
}
