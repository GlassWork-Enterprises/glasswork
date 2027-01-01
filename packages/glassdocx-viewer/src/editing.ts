import type { DocxParagraph, DocxTextRun } from '@glasswork/glassdocx/types';
import { pastedHtml } from './paste.js';
import { renderedDocxText } from './selection.js';

/**
 * Click-and-type editing over the rendered pages.
 *
 * This is a VIEW of typing, not a document model. The only state it keeps is
 * which rendered `<p>` stands for which paragraph ordinal, and the run text
 * the core last reported for it (the baseline). A paragraph is dirty when it
 * reads differently from its baseline; the host turns that difference into a
 * retained operation. Everything the browser could do that a retained
 * operation cannot express is stopped in `beforeinput`, before the DOM moves.
 */
export interface DocxCaret {
  /** `DocxParagraph.ordinal` of the paragraph holding the caret. */
  ordinal: number;
  /** Unicode scalars from the start of the paragraph's run text. */
  offset: number;
  /** Which copy: the page (`data-page-number`, from 1) it is drawn on. A
   *  header or footer paragraph is drawn on every page, so `caret()` sets
   *  it there. Left out, or naming a page that draws no copy, the first. */
  page?: number;
}

/** A selection inside one paragraph, in Unicode scalars of its run text.
 * `start === end` is a caret. `page` as `DocxCaret`'s. */
export interface DocxSelectionRange {
  ordinal: number;
  start: number;
  end: number;
  page?: number;
}

export interface DocxDirtyParagraph {
  ordinal: number;
  /** What the paragraph reads now. */
  text: string;
  /** Present when the paragraph shows note marks or pictures, which are
   *  no text: what it reads between them, in order (`text` joined), and
   *  the one stretch that changed since the last capture. The host places
   *  typing beside one by these (`insert_text`'s `after_objects`); an edit
   *  planned from `text` alone could put it on the wrong side. */
  segments?: string[];
  segment?: number;
}

/** How the host wants a structural key handled. `optimistic`: the DOM is
 * changed now and the host commits behind it. `deferred`: the DOM is left
 * alone and the host re-renders once it has committed. `false`: refused. */
export type DocxStructureDecision = 'optimistic' | 'deferred' | false;

/** Why an undo or redo goes to the host rather than the browser.
 * `structural`: since the page was drawn it gained a paragraph break, a
 * join, a line or page break, a span replacement or a list level, which the
 * browser's own undo cannot take back. `drawn`: the page reads as it did
 * when drawn — nothing typed since, or the browser has already undone it —
 * so what is left to undo is a save from before it. */
export type DocxHistoryOrigin = 'structural' | 'drawn';

export type DocxHistoryDirection = 'undo' | 'redo';

export interface GlassDocxEditingHost {
  /** Some paragraph's text changed. */
  onInput(): void;
  /** Enter at a caret. `text` is the whole paragraph as it reads now. */
  onSplit(target: { ordinal: number; offset: number; text: string }): DocxStructureDecision;
  /** Backspace at the start of `ordinal`, or Delete at the end of the one above. */
  onJoin(target: { ordinal: number; text: string; aboveText: string }): DocxStructureDecision;
  /** An input this editor cannot express as a retained operation. */
  onBlocked(reason: string): void;
  /** The rendered pages no longer match the paragraph map; reload from the file. */
  onDesync(reason: string): void;
  /** Tab (`delta` 1) or Shift+Tab (-1) at the start of a list item: move
   *  it a list level. True when the host takes the key; otherwise Tab keeps
   *  moving focus. Optional, so an existing host keeps Tab as it was. */
  onListLevel?(target: { ordinal: number; delta: 1 | -1 }): boolean;
  /** Ctrl+Enter (Cmd+Enter on a Mac), Word's page break, at a caret. `text`
   *  is the whole paragraph as it reads now. `optimistic` shows the break as
   *  the line break the model reads it as ("\n") until the host lays the
   *  pages out again. Optional: without it the key splits, as Enter does. */
  onBreak?(target: { ordinal: number; offset: number; text: string }): DocxStructureDecision;
  /** Typing, deleting or pasting over a selection that runs from `start`
   *  into a later paragraph, `end`: the selection becomes `text` (no line
   *  break) and what is left joins into one paragraph. `selectedText` is what
   *  the selection reads, paragraphs joined with "\n". `continues`: a paste
   *  whose further lines follow as new paragraphs, split after `text`, once
   *  the page shows the join (`optimistic`). Optional: without it such a
   *  selection is refused, as before. */
  onReplaceSpan?(target: {
    start: DocxCaret;
    end: DocxCaret;
    selectedText: string;
    text: string;
    continues: boolean;
  }): DocxStructureDecision;
  /** Cmd/Ctrl+Z (or Edit > Undo) that the browser's own undo cannot do
   *  here. Typing inside a paragraph since the page was drawn stays the
   *  browser's. True when the host takes it; false leaves a `drawn` undo to
   *  the browser (a `structural` one is never the browser's). Optional:
   *  without it, undo after a structural change is refused, as before. */
  onUndo?(origin: DocxHistoryOrigin): boolean;
  /** Cmd+Shift+Z or Ctrl+Y (or Edit > Redo), as `onUndo`. Redo stays the
   *  browser's while it can redo typing it undid on this page. */
  onRedo?(origin: DocxHistoryOrigin): boolean;
  /** Take what is typed now, as a save would (`captureDirty`), before the
   *  next input changes a paragraph on the other side of a note mark or
   *  picture: each capture then changes one stretch between them, the one
   *  its `segment` names. Optional: without it, a paragraph showing a note
   *  mark or picture stays read-only. */
  onCapture?(): void;
  /** Pasting HTML that marks bold, italic, underline or strike (the four
   *  properties the viewer reads) inside one paragraph: each line of runs at
   *  the caret, a selection deleted first as typing over it would, and each
   *  later line after an Enter, as a plain paste splits; an empty line is
   *  the Enter alone. `afterObjects` as
   *  `insert_text`'s, when a note mark or picture sits at the caret. True
   *  when the host takes it; the page shows the runs at once. Optional:
   *  without it, every paste is plain text, as before. */
  onFormattedPaste?(target: { ordinal: number; offset: number; afterObjects?: number; runs: DocxTextRun[] }): boolean;
}

interface Bound {
  ordinal: number;
  baseline: string;
  /** What it read when the page was drawn; a save does not move it. */
  drawn: string;
  /** Why it cannot be typed in on the page (`READ_ONLY`); null when it can.
   *  A header or footer copy is read-only while another page's copy of its
   *  part is typed in (`claim`). */
  readOnly: string | null;
  /** The paragraph's list level, 0 to 8, or null outside a list. */
  listLevel: number | null;
  /** What it read between its inline objects at the last capture (what
   *  the host's model reads once its queue has run), and the stretch the
   *  latest change was in. One stretch, no objects: `[text]`. */
  captured: string[];
  changed: number | null;
  /** Captured since the model last caught up (`rebind`): its save is on
   *  the way, so reading as the model did before it (typing undone or
   *  deleted meanwhile) is a change of its own, not a wrong map, as long
   *  as the new model reads as `captured`. */
  typed: boolean;
}

/** A header or footer part typed in on one page (`claim`): the `header` or
 *  `footer` drawing the copy typed in, whether a capture took any of that
 *  copy's typing, and the part's other copies it made read-only. */
interface Claim {
  region: Element;
  captured: boolean;
  locked: HTMLElement[];
}

/** WordprocessingML's list levels, `w:ilvl` 0 to 8. */
const DEEPEST_LIST_LEVEL = 8;
/** Keys that neither place the caret nor type. */
const NOT_ENGAGING = new Set(['Tab', 'Escape', 'Shift', 'Control', 'Alt', 'Meta', 'CapsLock']);

const PLACEHOLDER = 'data-docx-placeholder';
/** Parts drawn again on every page. */
const REPEATED_PARTS: ReadonlySet<DocxParagraph['partKind']> = new Set(['header', 'footer']);
/** Why a paragraph on the page cannot be typed in, said when a key lands
 *  there: the browser types nothing into read-only text and says nothing. */
const READ_ONLY = {
  acrossPages: 'This paragraph runs across two pages, so it is read-only on the page.',
  part: 'Only the body, headers and footers can be typed in on the page.',
  repeatedCopy: 'This header or footer is being edited on another page; this copy shows the change once the pages are laid out again.',
  textBox: 'This paragraph holds a text box, so it is read-only on the page. Type inside the text box.',
  redrawn: 'This paragraph holds moved text (a tracked change) that the page draws approximately, so it is read-only on the page.',
  objects: 'This paragraph holds a note mark or picture, so it is read-only on the page.',
  notText: 'This paragraph holds something the page does not show as text, such as a field, so it is read-only on the page.',
  elsewhere: 'Place the caret in a paragraph to type.',
  selection: 'This selection reaches text that cannot be edited here; select within editable paragraphs.',
} as const;
/** Keys that type, delete or break a paragraph, whatever the modifiers. */
const EDITING_KEYS = new Set(['Enter', 'Backspace', 'Delete']);
/** A note mark or a picture: one run to the core, holding no text. The
 *  viewer marks them from the parsed model (`markInlineObjects`). */
const OBJECT = '.glassdocx-object';
/** What typing, deleting or cutting over a selection across paragraphs
 * becomes: `replace_text_span`. */
const SPAN_INPUT = new Set([
  'insertText', 'insertReplacementText',
  'deleteContentBackward', 'deleteContentForward', 'deleteWordBackward', 'deleteWordForward',
  'deleteSoftLineBackward', 'deleteSoftLineForward', 'deleteHardLineBackward', 'deleteHardLineForward',
  'deleteByCut', 'deleteContent',
]);
const ALLOWED_INPUT = new Set([
  'insertText', 'insertCompositionText', 'insertFromComposition', 'insertReplacementText',
  'deleteContentBackward', 'deleteContentForward', 'deleteWordBackward', 'deleteWordForward',
  'deleteSoftLineBackward', 'deleteSoftLineForward', 'deleteHardLineBackward', 'deleteHardLineForward',
  'deleteByCut', 'deleteByDrag', 'deleteContent', 'deleteCompositionText',
]);

/** The key would type, delete or break a paragraph. Ctrl or Cmd with a
 *  character is a shortcut; Ctrl+Alt is AltGr, which types. Alt alone
 *  types on macOS (Option) and is a menu accelerator elsewhere. */
function typesText(key: KeyboardEvent): boolean {
  if (key.isComposing) return false;
  if (EDITING_KEYS.has(key.key)) return true;
  if (Array.from(key.key).length !== 1 || key.metaKey) return false;
  if (key.ctrlKey) return key.altKey;
  return !key.altKey || /^Mac/.test(key.view?.navigator.platform ?? '');
}

function runText(paragraph: DocxParagraph): string {
  return paragraph.runs.map((run) => run.text).join('');
}

function listLevel(paragraph: DocxParagraph): number | null {
  return paragraph.numberingId ? paragraph.numberingLevel ?? 0 : null;
}

/** Typed text may hold tabs and line breaks; every other control character
 * would make the part's XML invalid, so it never reaches the page. */
function typable(text: string): string {
  // eslint-disable-next-line no-control-regex
  return text.replace(/\r\n?/g, '\n').replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g, '');
}

export class GlassDocxEditing {
  /** The paragraphs an input left the caret in: what they hold is no longer
   *  what the renderer drew, even when it reads the same. */
  readonly typedIn = new Set<HTMLElement>();
  private readonly bound = new Map<HTMLElement, Bound>();
  /** By `data-docx-part`: the header and footer parts typed in since the
   *  page was drawn, each held by one copy (`claim`). */
  private readonly claims = new Map<string, Claim>();
  private composing = false;
  /** Native undo cannot cross a change this class made by hand or saved
   * without the browser: a split, a join, a line or page break, a span, a
   * list level, a formatted paste (even of one line). Typing and a
   * single-line paste without formatting go through the browser, so its
   * undo stays coherent across them. */
  private structuralSinceRender = false;
  /** The browser has an undo step on THIS page: its stack outlives a
   *  re-render, and a step from the page before is a no-op here. */
  private typedSinceRender = false;
  /** The `inputType` of the page's latest input: `historyUndo` when the
   *  browser's own undo brought the page back to how it was drawn. */
  private lastInput: string | null = null;
  /** The key behind the next Enter input was Shift+Enter. */
  private shiftEnter = false;
  /** Tab at the start of a list item moves its level only once the user
   *  has worked in the page: a Tab that ARRIVES in the page, or follows
   *  Escape, leaves it, so keyboard navigation never edits a list. A new
   *  instance after a re-render keeps it on; focus coming in from another
   *  control switches it off. */
  private tabMovesLevel = true;
  /** Why the page takes no input now (see `hold`); null while it does. */
  private heldFor: string | null = null;
  private readonly listeners: [string, EventListener][];

  constructor(
    private readonly container: HTMLElement,
    paragraphs: DocxParagraph[],
    private readonly host: GlassDocxEditingHost,
  ) {
    this.listeners = [
      ['keydown', (event) => this.onKeyDown(event as KeyboardEvent)],
      // After focus arrives: a click that focuses the page also places the caret.
      ['pointerup', () => { this.tabMovesLevel = true; }],
      ['focusin', (event) => {
        const from = (event as FocusEvent).relatedTarget;
        if (from instanceof Node && !this.container.contains(from)) this.tabMovesLevel = false;
      }],
      // Only the input this key press produced may read the flag; an Enter
      // input with no key behind it (dictation, assistive tech) splits.
      ['keyup', () => { this.shiftEnter = false; }],
      ['beforeinput', (event) => this.beforeInput(event as InputEvent)],
      ['input', (event) => {
        this.typedSinceRender = true;
        this.lastInput = (event as InputEvent).inputType;
        // The browser's own undo or redo changed the paragraph it leaves
        // the caret in, which no `beforeinput` here claimed.
        if (this.lastInput === 'historyUndo' || this.lastInput === 'historyRedo') {
          const node = this.editableParagraph(this.liveRange()?.startContainer ?? null);
          if (node) this.claim(node);
        }
        const typed = this.editableParagraph(this.liveRange()?.startContainer ?? null);
        if (typed) this.typedIn.add(typed);
        this.releaseClaims();
        if (!this.composing) this.host.onInput();
      }],
      ['compositionstart', () => {
        // Before the flag is up: a capture waits out a composition.
        const live = this.liveRange();
        const node = this.editableParagraph(live?.startContainer ?? null);
        if (node && live) this.keepOneSegment(node, live.startContainer, live.startOffset);
        // A composition cannot be refused: its part is held from the start.
        if (node) this.claim(node);
        this.composing = true;
      }],
      ['compositionend', () => {
        this.composing = false;
        this.releaseClaims();
        this.host.onInput();
      }],
      ['drop', (event) => event.preventDefault()],
      ['paste', (event) => this.onPaste(event as ClipboardEvent)],
    ];
    for (const [type, listener] of this.listeners) container.addEventListener(type, listener);
    container.setAttribute('contenteditable', 'plaintext-only');
    container.setAttribute('spellcheck', 'true');
    container.classList.add('glass-docx-editing');
    container.querySelectorAll<HTMLElement>(`header, footer, .glassdocx-comment-popover, .glassdocx-comment-ref, ${OBJECT}`)
      .forEach((element) => element.setAttribute('contenteditable', 'false'));
    this.bind(paragraphs);
  }

  /** Point every rendered paragraph at the paragraph with its ordinal in a
   * fresh descriptor. Returns false when the new model disagrees with a
   * paragraph that reads as its baseline: the map is wrong and must be
   * rebuilt. Nobody typed in it: the model must read as the baseline. Typed,
   * then undone or deleted back to it while that typing's save was on its
   * way: the model must read as the last capture left it. */
  rebind(paragraphs: DocxParagraph[]): boolean {
    const byOrdinal = new Map(paragraphs.map((paragraph) => [paragraph.ordinal, paragraph]));
    for (const [node, bound] of this.bound) {
      if (!this.container.contains(node)) return false;
      const paragraph = byOrdinal.get(bound.ordinal);
      if (!paragraph) return false;
      const baseline = runText(paragraph);
      const asBaseline = bound.readOnly === null && renderedDocxText(node) === bound.baseline;
      const clean = asBaseline && !bound.typed;
      if (clean && baseline !== bound.baseline) return false;
      // A tracked save keeps deleted text in the model that the page shows
      // only once laid out again, so such a paragraph cannot be compared.
      const tracked = paragraph.runs.some((run) => run.change?.kind === 'deleted');
      if (asBaseline && bound.typed && !tracked && baseline !== bound.captured.join('')) return false;
      bound.baseline = baseline;
      bound.typed = false;
      if (clean) bound.captured = segmentsOf(node);
      bound.listLevel = listLevel(paragraph);
      node.dataset.docxPart = paragraph.anchor.part;
      node.dataset.docxParagraphId = paragraph.anchor.paragraphId ?? '';
    }
    return true;
  }

  /** Paragraphs that read differently from the model, or null while an IME
   * composition is open or the pages no longer match the map. */
  captureDirty(): DocxDirtyParagraph[] | null {
    const read = this.readDirty();
    if (!read) return null;
    for (const { node, bound, text, segments } of read) {
      bound.typed = true;
      const claim = this.claims.get(node.dataset.docxPart ?? '');
      if (claim) claim.captured = true;
      if (segments) {
        const changed = changedSegment(bound.captured, segments);
        if (changed === -1) {
          this.host.onDesync('Typing on both sides of a note mark or picture could not be saved in order.');
          return null;
        }
        if (changed !== null) bound.changed = changed;
      }
      bound.captured = segments ?? [text];
    }
    return read.map(({ bound, text, segments }) => (segments
      ? { ordinal: bound.ordinal, text, segments, segment: bound.changed ?? undefined }
      : { ordinal: bound.ordinal, text }));
  }

  isDirty(): boolean {
    return Boolean(this.readDirty()?.length);
  }

  /** What `captureDirty` reports, read without taking it. */
  private readDirty(): { node: HTMLElement; bound: Bound; text: string; segments: string[] | null }[] | null {
    if (this.composing) return null;
    const dirty: { node: HTMLElement; bound: Bound; text: string; segments: string[] | null }[] = [];
    for (const [node, bound] of this.bound) {
      // Inside the HOST, not inside the document: a host that was unmounted
      // whole still holds exactly what was typed, and that is saved. Only a
      // paragraph that left the host on its own means the map is wrong.
      if (!this.container.contains(node)) {
        this.host.onDesync('A paragraph was removed from the page outside an edit.');
        return null;
      }
      if (bound.readOnly !== null) continue;
      const segments = objectsOf(node).length ? segmentsOf(node) : null;
      const text = segments ? segments.join('') : typable(renderedDocxText(node));
      if (text !== bound.baseline) dirty.push({ node, bound, text, segments });
    }
    return dirty;
  }

  caret(): DocxCaret | null {
    const selection = this.container.ownerDocument.getSelection();
    if (!selection || selection.rangeCount === 0) return null;
    const range = selection.getRangeAt(0);
    const node = this.editableParagraph(range.startContainer);
    const bound = node && this.bound.get(node);
    if (!node || !bound) return null;
    return { ordinal: bound.ordinal, offset: this.offsetIn(node, range.startContainer, range.startOffset), ...copyPage(node) };
  }

  placeCaret(caret: DocxCaret): boolean {
    return this.placeSelection({ ordinal: caret.ordinal, start: caret.offset, end: caret.offset, page: caret.page });
  }

  /** The selection, when it lies inside one editable paragraph. */
  selection(): DocxSelectionRange | null {
    const selection = this.container.ownerDocument.getSelection();
    if (!selection || selection.rangeCount === 0) return null;
    const range = selection.getRangeAt(0);
    const node = this.editableParagraph(range.startContainer);
    const bound = node && this.bound.get(node);
    if (!node || !bound || node !== this.editableParagraph(range.endContainer)) return null;
    return {
      ordinal: bound.ordinal,
      start: this.offsetIn(node, range.startContainer, range.startOffset),
      end: this.offsetIn(node, range.endContainer, range.endOffset),
      ...copyPage(node),
    };
  }

  /** What `placeSelection` puts back once the pages are laid out again:
   *  `selection()`, or a selection in one header or footer copy held while
   *  another page's is typed in (`claim`). That copy still reads as drawn
   *  and the new pages draw the part as typed, so its place moves past the
   *  typing as the text beside it does: a caret at its end stays at the
   *  end. Not for an edit at the selection, whose offsets would name text
   *  the held copy does not show. */
  selectionToRestore(): DocxSelectionRange | null {
    const editable = this.selection();
    if (editable) return editable;
    const range = this.liveRange();
    const node = range && this.heldCopy(range.startContainer);
    const bound = node && this.bound.get(node);
    if (!range || !node || !bound || node !== this.heldCopy(range.endContainer)) return null;
    const holder = Array.from(this.claims.get(node.dataset.docxPart ?? '')?.region.querySelectorAll<HTMLElement>('p[data-docx-ordinal]') ?? [])
      .find((copy) => this.bound.get(copy)?.ordinal === bound.ordinal);
    const shown = Array.from(renderedDocxText(node));
    const typed = holder ? Array.from(renderedDocxText(holder)) : shown;
    return {
      ordinal: bound.ordinal,
      start: movedOffset(shown, typed, this.offsetIn(node, range.startContainer, range.startOffset)),
      end: movedOffset(shown, typed, this.offsetIn(node, range.endContainer, range.endOffset)),
      ...copyPage(node),
    };
  }

  /** Put a selection (or a caret) back after the pages were re-rendered:
   *  in the copy on `target.page`, else the paragraph's first copy. */
  placeSelection(target: DocxSelectionRange): boolean {
    const node = this.nodeFor(target.ordinal, target.page);
    const selection = this.container.ownerDocument.getSelection();
    if (!node || !selection) return false;
    // A paragraph inside a read-only region (a header, a text box) is an
    // editing host of its own: keys reach it only while it has the focus.
    // A read-only paragraph (`contenteditable="false"`) takes no focus, and
    // focusing the page AFTER placing a selection in one drops it (Chromium):
    // focus goes first, so a key typed there is still answered.
    const host = node.getAttribute('contenteditable') === 'plaintext-only' ? node : this.container;
    if (this.container.ownerDocument.activeElement !== host) host.focus({ preventScroll: true });
    // The browser lays out no page that is off screen or not yet known to be
    // on it (`content-visibility`), so text this editor has just moved there
    // has no box. WebKit then types not at the caret but at the nearest text
    // that has one, in another paragraph, while the selection still reads
    // right. Measuring lays it out.
    node.getBoundingClientRect();
    const start = locateDocxOffset(node, target.start);
    const end = target.end === target.start ? start : locateDocxOffset(node, target.end);
    const range = this.container.ownerDocument.createRange();
    range.setStart(start.node, start.offset);
    range.setEnd(end.node, end.offset);
    selection.removeAllRanges();
    selection.addRange(range);
    return true;
  }

  /** Undo or redo as Cmd/Ctrl+Z would: through the host where the
   *  browser's own cannot, otherwise the browser's. For a ribbon button. */
  historyStep(direction: DocxHistoryDirection): void {
    if (this.routeHistory(direction)) return;
    // `execCommand` fires no `beforeinput`: capture here, as the keys do.
    this.captureBeforeBrowserHistory();
    this.container.ownerDocument.execCommand(direction);
  }

  /** Take no input until `release`, while the host takes a step of its own
   *  (an undo or redo) that must apply to the document as it read when the
   *  step was asked for. Typing, deleting, pasting, Enter and a further undo
   *  or redo are refused, each saying `reason` through `onBlocked`. The
   *  paragraph map is kept, so a save already in flight is still adopted
   *  (`rebind`). An IME composition cannot be refused: what it leaves on
   *  the page is the host's not to save. */
  hold(reason: string): void {
    this.heldFor = reason;
  }

  release(): void {
    this.heldFor = null;
  }

  dispose(): void {
    for (const [type, listener] of this.listeners) this.container.removeEventListener(type, listener);
    this.container.removeAttribute('contenteditable');
    this.container.classList.remove('glass-docx-editing');
    this.bound.clear();
    this.claims.clear();
  }

  private bind(paragraphs: DocxParagraph[]): void {
    const byOrdinal = new Map(paragraphs.map((paragraph) => [paragraph.ordinal, paragraph]));
    const nodes = Array.from(this.container.querySelectorAll<HTMLElement>('p[data-docx-ordinal]'));
    const seen = new Map<number, number>();
    for (const node of nodes) {
      const ordinal = Number(node.dataset.docxOrdinal);
      seen.set(ordinal, (seen.get(ordinal) ?? 0) + 1);
    }
    for (const node of nodes) {
      const ordinal = Number(node.dataset.docxOrdinal);
      const paragraph = byOrdinal.get(ordinal);
      if (!paragraph) continue;
      const baseline = runText(paragraph);
      const readOnly = this.readOnlyReason(node, paragraph, baseline, seen.get(ordinal) ?? 0);
      this.bound.set(node, {
        ordinal, baseline, drawn: baseline, readOnly, listLevel: listLevel(paragraph), captured: segmentsOf(node), changed: null, typed: false,
      });
      const editable = readOnly === null;
      this.markEditable(node, editable);
      // A saved Shift+Enter at the end renders as a bare trailing <br>,
      // which draws no line: give it back the line it had while typing. An
      // empty paragraph (a new header's) draws none either, so a caret has
      // no line to sit on until it is given one.
      if (editable && (baseline === '' || baseline.endsWith('\n'))) ensurePlaceholder(node);
    }
    this.container.querySelectorAll<HTMLElement>('article p:not([data-docx-ordinal])')
      .forEach((node) => node.setAttribute('contenteditable', 'false'));
  }

  /** Null when this one `<p>` IS the paragraph, character for character;
   *  otherwise why it stays read-only, said when a key lands in it. A
   *  paragraph the viewer redrew from the model reads the same as the model
   *  by construction, so it is refused by name: its run formatting is an
   *  approximation, and typing would save against it. A header or footer is
   *  drawn on every page from one part, and each copy is checked as itself:
   *  every page's copy can be typed in, until one is (`claim`). A note mark
   *  or picture needs a host that captures typing one side of it at a time
   *  (`onCapture`). */
  private readOnlyReason(node: HTMLElement, paragraph: DocxParagraph, baseline: string, copies: number): string | null {
    if (paragraph.partKind === 'main_document') {
      if (copies > 1) return READ_ONLY.acrossPages;
    } else if (!REPEATED_PARTS.has(paragraph.partKind)) {
      return READ_ONLY.part;
    }
    if (node.querySelector('p')) return READ_ONLY.textBox;
    if (node.dataset.docxReconstructed !== undefined) return READ_ONLY.redrawn;
    if (this.host.onCapture === undefined && objectsOf(node).length) return READ_ONLY.objects;
    return renderedDocxText(node) === baseline ? null : READ_ONLY.notText;
  }

  private markEditable(node: HTMLElement, editable: boolean): void {
    if (!editable) {
      node.setAttribute('contenteditable', 'false');
      delete node.dataset.docxEditable;
      return;
    }
    node.dataset.docxEditable = 'true';
    // Inside a read-only region (a text box's outer paragraph) editing has
    // to be switched back on explicitly.
    if (node.parentElement?.closest('[contenteditable="false"]')) node.setAttribute('contenteditable', 'plaintext-only');
    else node.removeAttribute('contenteditable');
  }

  /** The paragraph's copy on `page`, else its first copy. */
  private nodeFor(ordinal: number, page?: number): HTMLElement | null {
    let first: HTMLElement | null = null;
    for (const [node, bound] of this.bound) {
      if (bound.ordinal !== ordinal || !this.container.contains(node)) continue;
      if (page === undefined || pageOf(node) === page) return node;
      first ??= node;
    }
    return first;
  }

  /** Before the first change to a copy of a header or footer: hold its
   *  part there. Every other copy of the part, on the other pages, becomes
   *  read-only until the pages are laid out again, which is when they show
   *  the saved text. Two copies typed at once would save one over the other;
   *  a copy left typable after another's save would read as the part before
   *  it, and save that back; a split or join renumbers paragraphs the other
   *  copies still draw. Taken before the DOM moves, and so before the
   *  browser's undo group opens: it only switches editing off, and removes
   *  no node, which would end that group. The next render releases it, as
   *  does `releaseClaims`. A paragraph outside a header or footer, or a part
   *  already held, is left alone. */
  private claim(node: HTMLElement): void {
    const region = node.closest('header, footer');
    const part = node.dataset.docxPart;
    if (!region || !part || this.claims.has(part)) return;
    const locked: HTMLElement[] = [];
    for (const [copy, bound] of this.bound) {
      if (copy.dataset.docxPart !== part || bound.readOnly !== null || region.contains(copy)) continue;
      bound.readOnly = READ_ONLY.repeatedCopy;
      // Its placeholder stays: removing it would end the undo group too.
      this.markEditable(copy, false);
      locked.push(copy);
    }
    this.claims.set(part, { region, captured: false, locked });
  }

  /** A held part whose copy reads as drawn again, typing undone or deleted
   *  before any capture took it and nothing structural done since the page
   *  was drawn, lets its other copies be typed in again: no save of it is
   *  coming, and so no re-render to release them. */
  private releaseClaims(): void {
    if (this.composing || this.structuralSinceRender) return;
    for (const [part, claim] of this.claims) {
      if (claim.captured) continue;
      const drawn = Array.from(claim.region.querySelectorAll<HTMLElement>('p[data-docx-ordinal]')).every((node) => {
        const bound = this.bound.get(node);
        return !bound || bound.readOnly !== null || typable(renderedDocxText(node)) === bound.drawn;
      });
      if (!drawn) continue;
      for (const copy of claim.locked) {
        const bound = this.bound.get(copy);
        if (bound?.readOnly !== READ_ONLY.repeatedCopy) continue;
        bound.readOnly = null;
        this.markEditable(copy, true);
      }
      this.claims.delete(part);
    }
  }

  private liveRange(): Range | null {
    const selection = this.container.ownerDocument.getSelection();
    return selection && selection.rangeCount ? selection.getRangeAt(0) : null;
  }

  private editableParagraph(target: Node | null): HTMLElement | null {
    const element = target instanceof Element ? target : target?.parentElement;
    const node = element?.closest<HTMLElement>('p[data-docx-editable]') ?? null;
    return node && this.bound.get(node)?.readOnly === null ? node : null;
  }

  /** The header or footer copy `claim` made read-only that holds `target`. */
  private heldCopy(target: Node | null): HTMLElement | null {
    const element = target instanceof Element ? target : target?.parentElement;
    const node = element?.closest<HTMLElement>('p[data-docx-ordinal]') ?? null;
    return node && this.bound.get(node)?.readOnly === READ_ONLY.repeatedCopy ? node : null;
  }

  private offsetIn(paragraph: HTMLElement, container: Node, offset: number): number {
    const prefix = paragraph.ownerDocument.createRange();
    prefix.selectNodeContents(paragraph);
    prefix.setEnd(container, offset);
    return Array.from(renderedDocxText(prefix.cloneContents())).length;
  }

  private onKeyDown(key: KeyboardEvent): void {
    const history = historyChord(key);
    if (history) {
      if (this.routeHistory(history)) key.preventDefault();
      else this.captureBeforeBrowserHistory();
      return;
    }
    // Held, a key's edit arrives as `beforeinput` and is refused there; Tab
    // and Ctrl+Enter must not reach the host either.
    if (this.heldFor !== null) return;
    this.shiftEnter = key.key === 'Enter' && key.shiftKey;
    // The browser types nothing into read-only text, and fires no input to
    // refuse there: a key that would type is answered here, never dropped.
    // A control drawn inside the page (not content-editable) types itself.
    const page = key.target instanceof HTMLElement && key.target.isContentEditable;
    // WebKit sends no beforeinput for a selection wholly inside a
    // non-editable picture; Backspace can navigate away instead. Refuse
    // that same destructive selection at the key boundary as well.
    if (page && typesText(key)) {
      const live = this.liveRange();
      const node = live && this.editableParagraph(live.startContainer);
      const covered = node && coveredObject(node, live);
      if (covered) {
        key.preventDefault();
        this.host.onBlocked(`${covered} cannot be deleted or typed over here.`);
        return;
      }
    }
    if (page && !key.shiftKey && !key.ctrlKey && !key.altKey && !key.metaKey && !key.isComposing
      && (key.key === 'ArrowUp' || key.key === 'ArrowDown') && this.enterEmptyParagraph(key.key === 'ArrowDown' ? 1 : -1)) {
      key.preventDefault();
    }
    const readOnly = page && typesText(key) ? this.readOnlyAtSelection() : null;
    if (readOnly) {
      key.preventDefault();
      this.host.onBlocked(readOnly);
      return;
    }
    if (key.key === 'Enter' && (key.ctrlKey || key.metaKey) && !key.altKey && !key.shiftKey && this.host.onBreak) {
      key.preventDefault();
      this.pageBreak();
      return;
    }
    if (key.key === 'Escape') this.tabMovesLevel = false;
    if (!NOT_ENGAGING.has(key.key)) this.tabMovesLevel = true;
    if (key.key !== 'Tab' || key.ctrlKey || key.altKey || key.metaKey || !this.tabMovesLevel || !this.host.onListLevel) return;
    // Word's Tab and Shift+Tab at the start of a list item. Past the
    // deepest or top level the key is left alone, so Tab still leaves.
    const delta = key.shiftKey ? -1 : 1;
    const item = this.listItemAtCaretStart();
    if (!item || item.listLevel === null) return;
    const level = item.listLevel + delta;
    if (level < 0 || level > DEEPEST_LIST_LEVEL) return;
    if (!this.host.onListLevel({ ordinal: item.ordinal, delta })) return;
    key.preventDefault();
    const node = this.editableParagraph(this.liveRange()?.startContainer ?? null);
    if (node) this.claim(node);
    this.structuralSinceRender = true;
    // The next Tab reads the level this one asked for, as the host's queue
    // will; the rebind after the save puts the saved level back.
    item.listLevel = level;
  }

  /** WebKit can stop before an empty list paragraph (its marker is
   * generated content). Enter that paragraph only from the adjacent visual
   * line; leave movement within wrapped text and every other arrow native. */
  private enterEmptyParagraph(step: 1 | -1): boolean {
    const live = this.liveRange();
    const node = live?.collapsed ? this.editableParagraph(live.startContainer) : null;
    if (!live || !node) return false;
    const next = this.neighbour(node, step);
    const bound = next && this.bound.get(next);
    if (!next || !bound || renderedDocxText(next) !== '') return false;
    const edgeOffset = step === 1 ? Array.from(renderedDocxText(node)).length : 0;
    if (this.offsetIn(node, live.startContainer, live.startOffset) !== edgeOffset) {
      const edge = locateDocxOffset(node, edgeOffset);
      const range = node.ownerDocument.createRange();
      range.setStart(edge.node, edge.offset);
      range.collapse(true);
      const caretRect = live.getClientRects()[0];
      const edgeRect = range.getClientRects()[0];
      if (!caretRect || !edgeRect || caretRect.bottom <= edgeRect.top || edgeRect.bottom <= caretRect.top) return false;
    }
    const moved = this.placeCaret({ ordinal: bound.ordinal, offset: 0, page: pageOf(next) });
    if (moved) next.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    return moved;
  }

  /** Why a key or paste on the page now would land nowhere: the selection
   *  starts outside every paragraph that can be typed in, or there is none
   *  on the page. Null when it starts in one. Every input starting there is
   *  refused anyway (`beforeInput`); this names why. */
  private readOnlyAtSelection(): string | null {
    const live = this.liveRange();
    // The page has focus but no caret: the browser has nowhere to type.
    if (!live || !this.container.contains(live.startContainer)) return READ_ONLY.elsewhere;
    if (this.editableParagraph(live.startContainer)) return null;
    if (!live.collapsed) return READ_ONLY.selection;
    const element = live.startContainer instanceof Element ? live.startContainer : live.startContainer.parentElement;
    const node = element?.closest<HTMLElement>('p[data-docx-ordinal]');
    return (node && this.bound.get(node)?.readOnly) || READ_ONLY.elsewhere;
  }

  /** The list paragraph whose start holds a collapsed caret. */
  private listItemAtCaretStart(): Bound | null {
    const selection = this.container.ownerDocument.getSelection();
    const live = selection && selection.rangeCount ? selection.getRangeAt(0) : null;
    const node = live?.collapsed ? this.editableParagraph(live.startContainer) : null;
    const bound = node && this.bound.get(node);
    if (!node || !bound || bound.listLevel === null) return null;
    return this.offsetIn(node, live!.startContainer, live!.startOffset) === 0 ? bound : null;
  }

  private beforeInput(event: InputEvent): void {
    if (this.heldFor !== null) {
      event.preventDefault();
      this.host.onBlocked(this.heldFor);
      return;
    }
    const selection = this.container.ownerDocument.getSelection();
    const target = event.getTargetRanges()[0];
    const live = selection && selection.rangeCount ? selection.getRangeAt(0) : null;
    const start = this.editableParagraph(target?.startContainer ?? live?.startContainer ?? null);
    const end = this.editableParagraph(target?.endContainer ?? live?.endContainer ?? null);
    const caretParagraph = this.editableParagraph(live?.startContainer ?? null);
    const collapsed = Boolean(live?.collapsed);
    const type = event.inputType;

    // Edit > Undo and Redo. The keys are routed in `keydown`: Chromium
    // sends no such event while its own stack is empty.
    if (type === 'historyUndo' || type === 'historyRedo') {
      if (this.routeHistory(type === 'historyUndo' ? 'undo' : 'redo')) event.preventDefault();
      else this.captureBeforeBrowserHistory();
      return;
    }
    // Enter splits the paragraph and Shift+Enter breaks the line. The key
    // decides, not the input type: plaintext-only editing names both
    // `insertLineBreak`.
    const enter = type === 'insertParagraph' || type === 'insertLineBreak';
    const shiftEnter = enter && this.shiftEnter;
    this.shiftEnter = false;
    if (enter && !shiftEnter) {
      event.preventDefault();
      if (!caretParagraph || !live || !collapsed) {
        this.host.onBlocked(caretParagraph ? 'Clear the selection before pressing Enter.' : 'Place the caret in a paragraph to start a new one.');
        return;
      }
      this.split(caretParagraph, live);
      return;
    }
    // Backspace at the very start, or Delete at the very end, is a join —
    // decided from the caret itself. The browser's target range is not
    // trusted for this: when it reports none, the default action would
    // merge the two blocks natively, behind the model's back.
    if (type.startsWith('delete') && collapsed && caretParagraph && live) {
      const offset = this.offsetIn(caretParagraph, live.startContainer, live.startOffset);
      const forward = type.endsWith('Forward');
      // A note mark or picture between the caret and the edge is what the
      // key would take: that is refused below, not a join.
      const sides = this.objectSides(caretParagraph, live.startContainer, live.startOffset);
      const atEdge = forward
        ? offset === Array.from(renderedDocxText(caretParagraph)).length && !sides.after
        : offset === 0 && !sides.before;
      if (atEdge) {
        event.preventDefault();
        const lower = forward ? this.neighbour(caretParagraph, 1) : caretParagraph;
        if (lower) this.join(lower);
        else this.host.onBlocked('There is no paragraph here to join with.');
        return;
      }
    }
    // Pasted and dropped content arrives through the `paste` listener as
    // plain text, or as formatted runs through `onFormattedPaste`; the
    // browser's own insertion could bring markup or blocks.
    if (type === 'insertFromPaste' || type === 'insertFromDrop' || type === 'insertFromYank') {
      event.preventDefault();
      return;
    }
    // Typing or deleting over a selection across paragraphs is one span
    // replacement, read from the live selection: WebKit's target ranges
    // differ from Blink's there.
    const spanStart = live && !collapsed ? this.editableParagraph(live.startContainer) : null;
    const spanEnd = live && !collapsed ? this.editableParagraph(live.endContainer) : null;
    if (live && !collapsed && (!spanStart || !spanEnd)) {
      event.preventDefault();
      this.host.onBlocked(READ_ONLY.selection);
      return;
    }
    if (spanStart && spanEnd && spanStart !== spanEnd && this.host.onReplaceSpan) {
      event.preventDefault();
      if (!SPAN_INPUT.has(type)) {
        this.host.onBlocked('Clear the selection, or type over it, before composing text across paragraphs.');
        return;
      }
      const typed = type.startsWith('delete') ? '' : typable(event.data ?? event.dataTransfer?.getData('text/plain') ?? '');
      if (typed.includes('\n')) {
        this.host.onBlocked('Paste several lines over a selection across paragraphs; a typed line break cannot replace it.');
        return;
      }
      this.replaceSpan(live!, typed, false);
      return;
    }
    if (!start || start !== end) {
      event.preventDefault();
      this.host.onBlocked(!start || !end
        ? READ_ONLY.selection
        : 'Edit within one paragraph at a time. To remove a paragraph, empty it and press Backspace.');
      return;
    }
    // A picture or a note mark is not text: the text diff cannot see it
    // go, so deleting or typing over one would show a removal the file
    // never gets. A paragraph without one is left alone, caret and all.
    const covered = start.querySelector(COVERABLE)
      ? coveredObject(start, collapsed && selection ? deletionReach(selection, type) : (target ?? live))
      : null;
    if (covered) {
      event.preventDefault();
      this.host.onBlocked(`${covered} cannot be deleted or typed over here.`);
      return;
    }
    const at = target ?? live;
    if (at) this.keepOneSegment(start, at.startContainer, at.startOffset);
    // Shift+Enter is Word's line break (`w:br`): to the model it is the
    // typed text "\n", so the text diff saves it like any other typing. The
    // browser's own insertion is not used: at the end of a block it adds a
    // second, unmarked break that would read as a second "\n".
    if (shiftEnter) {
      event.preventDefault();
      this.claim(start);
      const offset = live ? this.offsetIn(start, live.startContainer, live.startOffset) : 0;
      this.insertAtCaret(this.container.ownerDocument.createElement('br'));
      ensurePlaceholder(start);
      // WebKit canonicalizes a caret after a trailing BR backwards until
      // its next line has a box. Place it again after adding that box.
      this.placeCaret({ ordinal: this.bound.get(start)!.ordinal, offset: offset + 1, ...copyPage(start) });
      this.host.onInput();
      return;
    }
    if (ALLOWED_INPUT.has(type)) this.claim(start);
    else event.preventDefault();
  }

  /** True when the undo or redo is handled here and the browser's own
   *  must not run. */
  private routeHistory(direction: DocxHistoryDirection): boolean {
    if (this.heldFor !== null) {
      this.host.onBlocked(this.heldFor);
      return true;
    }
    if (this.composing) return false;
    const origin = this.historyOrigin(direction);
    const toHost = direction === 'undo' ? this.host.onUndo : this.host.onRedo;
    if (!toHost) {
      if (origin !== 'structural') return false;
      this.host.onBlocked('Undo cannot cross a paragraph break or line break made in this session yet. Use Versions to go back.');
      return true;
    }
    if (!origin) return false;
    // The browser's undo would take back typing around a structural change
    // and leave the change: never that, whatever the host answers.
    return toHost.call(this.host, origin) || origin === 'structural';
  }

  /** Null while the browser's own undo (or redo) is the right one: typing
   *  on this page, with nothing structural since it was drawn. */
  private historyOrigin(direction: DocxHistoryDirection): DocxHistoryOrigin | null {
    if (this.structuralSinceRender) return 'structural';
    if (!this.readsAsDrawn()) return null;
    if (!this.typedSinceRender) return 'drawn';
    // As drawn after the browser undid typing here: it can redo that.
    if (direction === 'redo') return null;
    // As drawn because the typing was deleted, not undone ("a", then
    // Backspace): the browser's undo still holds it, as Word's would.
    return this.lastInput === 'historyUndo' ? 'drawn' : null;
  }

  /** Before typing lands in a paragraph showing note marks or pictures:
   *  a change already made on another side of one is captured first, so
   *  every capture changes one segment (see `onCapture`). */
  private keepOneSegment(node: HTMLElement, container: Node, offset: number): void {
    const bound = this.bound.get(node);
    if (!bound || !this.host.onCapture || !objectsOf(node).length) return;
    const changed = changedSegment(bound.captured, segmentsOf(node));
    if (changed !== null && changed !== this.objectSides(node, container, offset).segment) this.host.onCapture();
  }

  /** The browser's own undo takes back one change wherever it was: what
   *  is typed beside a note mark or picture is captured before it runs. */
  private captureBeforeBrowserHistory(): void {
    if (!this.host.onCapture) return;
    for (const [node, bound] of this.bound) {
      if (bound.readOnly === null && objectsOf(node).length && changedSegment(bound.captured, segmentsOf(node)) !== null) {
        this.host.onCapture();
        return;
      }
    }
  }

  /** Where a DOM position in `node` sits among its inline objects: the
   *  segment it is in (how many objects precede it), and whether one sits
   *  right before or right after it at the same text offset. */
  private objectSides(node: HTMLElement, container: Node, offset: number): { segment: number; before: boolean; after: boolean } {
    const objects = objectsOf(node);
    const point = node.ownerDocument.createRange();
    point.setStart(container, offset);
    const segment = objects.filter((object) => point.comparePoint(object, 0) < 0).length;
    const segments = segmentsOf(node);
    const local = this.offsetIn(node, container, offset) - Array.from(segments.slice(0, segment).join('')).length;
    return {
      segment,
      before: segment > 0 && local === 0,
      after: segment < objects.length && local === Array.from(segments[segment]).length,
    };
  }

  private readsAsDrawn(): boolean {
    for (const [node, bound] of this.bound) {
      if (bound.readOnly === null && this.container.contains(node) && typable(renderedDocxText(node)) !== bound.drawn) return false;
    }
    return true;
  }

  private neighbour(node: HTMLElement, step: 1 | -1): HTMLElement | null {
    const sibling = step === 1 ? node.nextElementSibling : node.previousElementSibling;
    return sibling instanceof HTMLElement && this.bound.get(sibling)?.readOnly === null ? sibling : null;
  }

  /** True when the page split (the host committed optimistically). */
  private split(node: HTMLElement, caret: Range): boolean {
    const bound = this.bound.get(node);
    if (!bound) return false;
    // The core splits between the paragraph's top-level children. A run
    // with no text at the caret stays with the text before it, so the page
    // would carry a mark or picture right after the caret into the new
    // paragraph. A tracked change or link holding text past the caret goes
    // to the new paragraph whole, so a mark or picture opening one would
    // move below the caret while the page keeps it above.
    const sides = this.objectSides(node, caret.startContainer, caret.startOffset);
    if (sides.after) {
      this.host.onBlocked('Place the caret after the note mark or picture to start a new paragraph there.');
      return false;
    }
    if (sides.before && sharesContainerPast(node, objectsOf(node)[sides.segment - 1], caret)) {
      this.host.onBlocked('The note mark or picture before the caret shares a tracked change or link with the text after it. Start the new paragraph outside that.');
      return false;
    }
    const offset = this.offsetIn(node, caret.startContainer, caret.startOffset);
    const decision = this.host.onSplit({ ordinal: bound.ordinal, offset, text: typable(renderedDocxText(node)) });
    if (!decision) return false;
    this.claim(node);
    this.structuralSinceRender = true;
    if (decision !== 'optimistic') return false;
    const tail = node.ownerDocument.createRange();
    tail.selectNodeContents(node);
    tail.setStart(caret.startContainer, caret.startOffset);
    const created = node.cloneNode(false) as HTMLElement;
    created.removeAttribute('id');
    created.append(tail.extractContents());
    created.dataset.docxParagraphId = '';
    node.after(created);
    ensurePlaceholder(node);
    ensurePlaceholder(created);
    this.shift(bound.ordinal, 1);
    const head = Array.from(renderedDocxText(node));
    // Both halves already read as the model will once the host commits.
    this.bound.set(created, {
      ordinal: bound.ordinal + 1, baseline: renderedDocxText(created), drawn: '', readOnly: null, listLevel: bound.listLevel,
      captured: segmentsOf(created), changed: null, typed: false,
    });
    created.dataset.docxOrdinal = String(bound.ordinal + 1);
    bound.baseline = head.join('');
    bound.captured = segmentsOf(node);
    this.placeCaret({ ordinal: bound.ordinal + 1, offset: 0, page: pageOf(created) });
    return true;
  }

  private pageBreak(): void {
    const selection = this.container.ownerDocument.getSelection();
    const live = selection && selection.rangeCount ? selection.getRangeAt(0) : null;
    const node = live?.collapsed ? this.editableParagraph(live.startContainer) : null;
    const bound = node && this.bound.get(node);
    if (!live || !node || !bound) {
      this.host.onBlocked('Place the caret in a paragraph, with nothing selected, to break the page there.');
      return;
    }
    // The core places breaks in body text only: Word splits a table instead.
    if (node.closest('td, th, header, footer') || node.parentElement?.closest('p')) {
      this.host.onBlocked('A page break goes in body text, not in a table cell, a text box, a header or a footer.');
      return;
    }
    // Beside a note mark or picture the break would land on the text's
    // side of it, whichever side the caret is on.
    const sides = this.objectSides(node, live.startContainer, live.startOffset);
    if (sides.before || sides.after) {
      this.host.onBlocked('Move the caret off the note mark or picture to break the page there.');
      return;
    }
    const offset = this.offsetIn(node, live.startContainer, live.startOffset);
    const decision = this.host.onBreak!({ ordinal: bound.ordinal, offset, text: typable(renderedDocxText(node)) });
    if (!decision) return;
    this.structuralSinceRender = true;
    if (decision !== 'optimistic') return;
    this.insertAtCaret(node.ownerDocument.createElement('br'));
    ensurePlaceholder(node);
    // The host took what was typed before the break; the model reads the
    // paragraph as it does now once both are saved.
    bound.baseline = typable(renderedDocxText(node));
    bound.captured = segmentsOf(node);
  }

  private join(lower: HTMLElement): void {
    const bound = this.bound.get(lower);
    const upper = this.neighbour(lower, -1);
    const above = upper && this.bound.get(upper);
    if (!bound || !upper || !above || above.ordinal !== bound.ordinal - 1) {
      this.host.onBlocked('These paragraphs cannot be joined here (a table, text box or page break lies between them).');
      return;
    }
    const aboveText = typable(renderedDocxText(upper));
    const decision = this.host.onJoin({ ordinal: bound.ordinal, text: typable(renderedDocxText(lower)), aboveText });
    if (!decision) return;
    this.claim(upper);
    // Deferred (tracked) too: the saved file has the change the page lacks.
    this.structuralSinceRender = true;
    const offset = Array.from(aboveText).length;
    if (decision === 'optimistic') {
      upper.querySelectorAll(`[${PLACEHOLDER}]`).forEach((placeholder) => placeholder.remove());
      upper.append(...Array.from(lower.childNodes));
      lower.remove();
      this.bound.delete(lower);
      ensurePlaceholder(upper);
      this.shift(bound.ordinal, -1);
      above.baseline = renderedDocxText(upper);
      above.captured = segmentsOf(upper);
    }
    this.placeCaret({ ordinal: above.ordinal, offset, page: pageOf(upper) });
  }

  /** Replace the selection `range`, which runs across paragraphs, with
   * `text`, through the host's `onReplaceSpan`. Optimistic, the page joins
   * the paragraphs at once and the caret follows `text`. Deferred (a
   * tracked change), the paragraphs and their text stay, as the saved file
   * reads them, until the host lays that file out; `text` goes where the
   * core writes it, after the last paragraph's selected head, and the caret
   * follows it there, so typing on lands after it as it does in the file.
   * Deleting leaves the page as it is and the caret at the selection's
   * start. */
  private replaceSpan(range: Range, text: string, continues: boolean): DocxStructureDecision {
    const first = this.editableParagraph(range.startContainer);
    const last = this.editableParagraph(range.endContainer);
    const firstBound = first && this.bound.get(first);
    if (!first || !last || !firstBound) return false;
    // Every paragraph from the first to the last is an editable paragraph
    // of this page, in order: a table, a text box or a page break between
    // them is not a span the core joins. Each drawn page is its own
    // container, so a selection across the end of a page is refused too.
    const nodes = [first];
    for (let node = first; node !== last;) {
      const next = this.neighbour(node, 1);
      if (!next || this.bound.get(next)!.ordinal !== this.bound.get(node)!.ordinal + 1) {
        this.host.onBlocked('This selection crosses a table, a text box, a page break or the end of a page; replace the text on either side of it separately.');
        return false;
      }
      nodes.push(next);
      node = next;
    }
    // The core joins body paragraphs only.
    if (nodes.some((node) => node.closest('td, th, header, footer') || node.parentElement?.closest('p'))) {
      this.host.onBlocked('Paragraphs in a table cell, a text box, a header or a footer cannot be joined by typing over them; edit each paragraph on its own.');
      return false;
    }
    const covered = nodes.map((node) => coveredObject(node, range)).find(Boolean);
    if (covered) {
      this.host.onBlocked(`${covered} cannot be deleted or typed over here.`);
      return false;
    }
    // The core types at the first caret after the text before it: a mark
    // or picture right before the caret would end up after the text.
    if (this.objectSides(first, range.startContainer, range.startOffset).before) {
      this.host.onBlocked('Start the selection before the note mark or picture, or after the text that follows it.');
      return false;
    }
    const from = this.offsetIn(first, range.startContainer, range.startOffset);
    const to = this.offsetIn(last, range.endContainer, range.endOffset);
    const texts = nodes.map((node) => Array.from(typable(renderedDocxText(node))));
    const selectedText = [
      texts[0].slice(from).join(''),
      ...texts.slice(1, -1).map((scalars) => scalars.join('')),
      texts[texts.length - 1].slice(0, to).join(''),
    ].join('\n');
    const decision = this.host.onReplaceSpan!({
      start: { ordinal: firstBound.ordinal, offset: from },
      end: { ordinal: this.bound.get(last)!.ordinal, offset: to },
      selectedText,
      text,
      continues,
    });
    if (!decision) return false;
    // Deferred (tracked) too: the saved file changes where the page does not.
    this.structuralSinceRender = true;
    if (decision === 'optimistic') {
      // One range across the paragraphs would collapse BETWEEN them once
      // deleted, so each end is cut on its own: the last paragraph's head,
      // then the text typed at the first one's caret, in its run, and the
      // first one's tail after it.
      const owner = first.ownerDocument;
      const { startContainer, startOffset, endContainer, endOffset } = range;
      const head = owner.createRange();
      head.setStart(last, 0);
      head.setEnd(endContainer, endOffset);
      head.deleteContents();
      const tail = owner.createRange();
      tail.setStart(startContainer, startOffset);
      if (text) {
        const typed = owner.createTextNode(text);
        tail.insertNode(typed);
        tail.setStartAfter(typed);
      }
      tail.setEnd(first, first.childNodes.length);
      tail.deleteContents();
      for (const node of nodes.slice(1, -1)) node.remove();
      first.querySelectorAll(`[${PLACEHOLDER}]`).forEach((placeholder) => placeholder.remove());
      last.querySelectorAll(`[${PLACEHOLDER}]`).forEach((placeholder) => placeholder.remove());
      first.append(...Array.from(last.childNodes));
      last.remove();
      for (const node of nodes.slice(1)) this.bound.delete(node);
      this.shift(firstBound.ordinal, 1 - nodes.length);
      ensurePlaceholder(first);
      // It reads as the model will once the host commits.
      firstBound.baseline = renderedDocxText(first);
      firstBound.captured = segmentsOf(first);
      this.placeCaret({ ordinal: firstBound.ordinal, offset: from + Array.from(text).length, page: pageOf(first) });
      return decision;
    }
    if (!text) {
      this.placeCaret({ ordinal: firstBound.ordinal, offset: from, page: pageOf(first) });
      return decision;
    }
    // Tracked, the saved file keeps every paragraph and its text, the
    // selection struck through, and inserts `text` in the last paragraph
    // after its selected head: the page shows that text there now, so it
    // reads as the model will, and the struck-through look follows with
    // the re-render.
    const lastBound = this.bound.get(last)!;
    const at = first.ownerDocument.createRange();
    at.setStart(range.endContainer, range.endOffset);
    at.insertNode(first.ownerDocument.createTextNode(text));
    ensurePlaceholder(last);
    lastBound.baseline = renderedDocxText(last);
    lastBound.captured = segmentsOf(last);
    this.placeCaret({ ordinal: lastBound.ordinal, offset: to + Array.from(text).length, page: pageOf(last) });
    return decision;
  }

  /** Ordinals are positions in the descriptor, so a paragraph added or
   * removed at `at` moves every later one — in every part. */
  private shift(at: number, delta: number): void {
    for (const [node, bound] of this.bound) {
      if (bound.ordinal > at) {
        bound.ordinal += delta;
        node.dataset.docxOrdinal = String(bound.ordinal);
      }
    }
  }

  private onPaste(event: ClipboardEvent): void {
    event.preventDefault();
    if (this.heldFor !== null) {
      this.host.onBlocked(this.heldFor);
      return;
    }
    const readOnly = this.readOnlyAtSelection();
    if (readOnly) {
      this.host.onBlocked(readOnly);
      return;
    }
    const selection = this.container.ownerDocument.getSelection();
    const range = selection && selection.rangeCount ? selection.getRangeAt(0) : null;
    const start = this.editableParagraph(range?.startContainer ?? null);
    const end = this.editableParagraph(range?.endContainer ?? null);
    // Formatting is kept through the host's `onFormattedPaste`; the HTML is
    // read only when a host takes it.
    const html = this.host.onFormattedPaste ? event.clipboardData?.getData('text/html') ?? '' : '';
    const parser = this.container.ownerDocument.defaultView?.DOMParser;
    const rich = html && parser ? pastedHtml(html, new parser()) : null;
    if (range && start && end && start !== end && this.host.onReplaceSpan) {
      if (rich?.kind === 'formatted') this.host.onBlocked('Pasted as plain text: formatting is kept only when pasting inside one paragraph.');
      // The first line replaces the span; the rest follow as new
      // paragraphs, the way a paste inside one paragraph splits.
      const lines = pastedLines(event.clipboardData?.getData('text/plain') ?? '');
      const decision = this.replaceSpan(range, lines[0], lines.length > 1);
      if (decision === 'optimistic' && lines.length > 1) this.paste(['', ...lines.slice(1)].join('\n'));
      else if (decision) this.host.onInput();
      return;
    }
    if (!start || start !== end) {
      this.host.onBlocked('Paste inside one paragraph.');
      return;
    }
    const covered = coveredObject(start, range);
    if (covered) {
      this.host.onBlocked(`${covered} cannot be pasted over here.`);
      return;
    }
    if (range) this.keepOneSegment(start, range.startContainer, range.startOffset);
    this.claim(start);
    if (rich?.kind === 'formatted') {
      this.pasteFormatted(rich.lines);
      if (rich.dropped) this.host.onBlocked('Pictures and other objects in the pasted content were left out.');
      return;
    }
    this.paste(event.clipboardData?.getData('text/plain') ?? '');
    if (rich?.reason) this.host.onBlocked(rich.reason);
  }

  /** Each line of runs through the host's `onFormattedPaste`, shown at
   *  once, with an Enter between lines. A selection is deleted first by the
   *  browser, as typing over it would, and saved before the paste. */
  private pasteFormatted(lines: DocxTextRun[][]): void {
    const owner = this.container.ownerDocument;
    for (const [index, runs] of lines.entries()) {
      if (index > 0) {
        const caret = this.liveRange();
        const node = this.editableParagraph(caret?.startContainer ?? null);
        if (!caret || !node || !this.split(node, caret)) return;
      }
      let live = this.liveRange();
      if (live && !live.collapsed) {
        if (!owner.execCommand('delete')) {
          this.host.onBlocked('The browser did not accept this paste here.');
          return;
        }
        live = this.liveRange();
      }
      const node = this.editableParagraph(live?.startContainer ?? null);
      const bound = node && this.bound.get(node);
      if (!live || !node || !bound) return;
      if (!runs.length) continue;
      const offset = this.offsetIn(node, live.startContainer, live.startOffset);
      const afterObjects = this.objectsBeforeCaret(node, live.startContainer, live.startOffset);
      if (!this.host.onFormattedPaste!({ ordinal: bound.ordinal, offset, runs, ...(afterObjects === undefined ? {} : { afterObjects }) })) return;
      const shown = owner.createDocumentFragment();
      for (const run of runs) shown.append(styledRun(owner, run));
      const last = shown.lastChild!;
      live.insertNode(shown);
      // Native undo never saw this; the host's takes it back.
      this.structuralSinceRender = true;
      ensurePlaceholder(node);
      const caret = owner.createRange();
      caret.setStartAfter(last);
      const selection = owner.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(caret);
      // It reads as the model will once the host commits.
      bound.baseline = typable(renderedDocxText(node));
      bound.captured = segmentsOf(node);
    }
  }

  /** `insert_text`'s `afterObjects` for a caret: how many of the note marks
   *  or pictures at its text offset come before it, or undefined when none
   *  sits there. */
  private objectsBeforeCaret(node: HTMLElement, container: Node, offset: number): number | undefined {
    const sides = this.objectSides(node, container, offset);
    if (!sides.before && !sides.after) return undefined;
    const segments = segmentsOf(node);
    let count = 0;
    if (sides.before) {
      for (let at = sides.segment; at > 0; at -= 1) {
        count += 1;
        if (segments[at - 1] !== '') break;
      }
    }
    return count;
  }

  private paste(raw: string): void {
    const lines = pastedLines(raw);
    for (const [index, line] of lines.entries()) {
      if (index > 0) {
        const selection = this.container.ownerDocument.getSelection();
        const range = selection && selection.rangeCount ? selection.getRangeAt(0) : null;
        const node = this.editableParagraph(range?.startContainer ?? null);
        if (!node || !range) break;
        this.split(node, range);
      }
      // Typed through the browser, not inserted by hand, so native undo
      // records each line with the typing around it.
      if (line && !this.container.ownerDocument.execCommand('insertText', false, line)) {
        this.host.onBlocked('The browser did not accept this paste here.');
        break;
      }
    }
    this.host.onInput();
  }

  /** Replace the selection with `node` and put the caret after it. Native
   * undo never sees this change: it would undo the typing around it and leave
   * the insertion, a state the user never had. */
  private insertAtCaret(node: Node): void {
    const selection = this.container.ownerDocument.getSelection();
    if (!selection || selection.rangeCount === 0) return;
    const range = selection.getRangeAt(0);
    range.deleteContents();
    range.insertNode(node);
    this.structuralSinceRender = true;
    range.setStartAfter(node);
    range.collapse(true);
    selection.removeAllRanges();
    selection.addRange(range);
  }
}

/** The page (`data-page-number`, from 1) a rendered node is drawn on. */
function pageOf(node: Element): number | undefined {
  const page = Number(node.closest<HTMLElement>('.glass-docx-page')?.dataset.pageNumber);
  return Number.isInteger(page) && page > 0 ? page : undefined;
}

/** `{ page }` for a header or footer paragraph's copy, which only its page
 *  tells apart from the others; nothing for a paragraph drawn once. */
function copyPage(node: HTMLElement): { page?: number } {
  const page = node.closest('header, footer') ? pageOf(node) : undefined;
  return page === undefined ? {} : { page };
}

/** Where `offset` scalars into `before` lands in `after`, the same text
 *  with one run of it changed: unmoved before the change, carried past it
 *  at or after its end (by what it added or took away), and at its end
 *  from inside it. */
function movedOffset(before: string[], after: string[], offset: number): number {
  let head = 0;
  while (head < before.length && head < after.length && before[head] === after[head]) head += 1;
  let tail = 0;
  while (tail < before.length - head && tail < after.length - head
    && before[before.length - 1 - tail] === after[after.length - 1 - tail]) tail += 1;
  return offset < head ? offset : Math.max(offset + after.length - before.length, after.length - tail);
}

/** Word's undo and redo keys: Cmd/Ctrl+Z, Cmd/Ctrl+Shift+Z and Ctrl+Y. */
function historyChord(key: KeyboardEvent): DocxHistoryDirection | null {
  if (!(key.metaKey || key.ctrlKey) || key.altKey || key.isComposing) return null;
  const letter = key.key.toLowerCase();
  if (letter === 'z') return key.shiftKey ? 'redo' : 'undo';
  return letter === 'y' && key.ctrlKey && !key.metaKey && !key.shiftKey ? 'redo' : null;
}

/** A pasted run as the page shows it until the pages are laid out again:
 *  its text inside the run at the caret, with its format drawn over it. */
function styledRun(owner: Document, run: DocxTextRun): Node {
  const text = owner.createTextNode(run.text);
  const format = run.format ?? {};
  const lines = [format.underline ? 'underline' : '', format.strike ? 'line-through' : ''].filter(Boolean).join(' ');
  if (!format.bold && !format.italic && !lines) return text;
  const span = owner.createElement('span');
  if (format.bold) span.style.fontWeight = 'bold';
  if (format.italic) span.style.fontStyle = 'italic';
  if (lines) span.style.textDecorationLine = lines;
  span.append(text);
  return span;
}

/** Pasted text as lines. A trailing newline is the end of the last line,
 * not an empty paragraph. */
function pastedLines(raw: string): string[] {
  const lines = typable(raw).split('\n');
  if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
  return lines;
}

/** What no input may take: an inline object, and any picture docx-preview
 *  draws (DrawingML as `img`, VML as `svg`), marked or not. */
const COVERABLE = `${OBJECT}, img, svg`;

/** What an input's range inside `paragraph` would take that is not text:
 *  "A note mark" or "A picture", or null when it takes neither. */
function coveredObject(paragraph: HTMLElement, bounds: StaticRange | Range | null): string | null {
  if (!bounds || bounds.collapsed) return null;
  const range = paragraph.ownerDocument.createRange();
  range.setStart(bounds.startContainer, bounds.startOffset);
  range.setEnd(bounds.endContainer, bounds.endOffset);
  const hit = Array.from(paragraph.querySelectorAll(COVERABLE)).find((node) => range.intersectsNode(node));
  if (!hit) return null;
  return hit.closest('.glassdocx-note-mark') ? 'A note mark' : 'A picture';
}

/** The paragraph's own inline objects in order, not a text box's inside it. */
function objectsOf(paragraph: HTMLElement): HTMLElement[] {
  return Array.from(paragraph.querySelectorAll<HTMLElement>(OBJECT)).filter((object) => object.parentElement?.closest('p') === paragraph);
}

/** Whether an element holding `object` inside its paragraph (docx-preview
 *  draws a tracked change as `ins`/`del` and a link as `a`) holds text past
 *  the caret. A content control is drawn as no element: its runs join the
 *  paragraph's, so this cannot see one. */
function sharesContainerPast(paragraph: HTMLElement, object: HTMLElement, caret: Range): boolean {
  for (let element = object.parentElement; element && element !== paragraph; element = element.parentElement) {
    const rest = paragraph.ownerDocument.createRange();
    rest.selectNodeContents(element);
    const at = rest.comparePoint(caret.startContainer, caret.startOffset);
    if (at > 0) continue;
    if (at === 0) rest.setStart(caret.startContainer, caret.startOffset);
    if (renderedDocxText(rest.cloneContents()) !== '') return true;
  }
  return false;
}

/** What the paragraph reads between its inline objects, in order: one
 *  more segment than objects, each as typing would save it. */
function segmentsOf(paragraph: HTMLElement): string[] {
  const range = paragraph.ownerDocument.createRange();
  range.selectNodeContents(paragraph);
  const segments: string[] = [];
  for (const object of objectsOf(paragraph)) {
    range.setEndBefore(object);
    segments.push(typable(renderedDocxText(range.cloneContents())));
    range.setStartAfter(object);
    range.setEnd(paragraph, paragraph.childNodes.length);
  }
  segments.push(typable(renderedDocxText(range.cloneContents())));
  return segments;
}

/** The one segment that differs between two readings of a paragraph; null
 *  when none does, -1 when they are not one change apart. */
function changedSegment(before: string[], after: string[]): number | null {
  if (before.length !== after.length) return -1;
  const changed = after.flatMap((text, index) => (text === before[index] ? [] : [index]));
  if (changed.length === 0) return null;
  return changed.length === 1 ? changed[0] : -1;
}

const DELETE_GRANULARITY: Readonly<Record<string, string>> = {
  deleteContentBackward: 'character', deleteContentForward: 'character',
  deleteWordBackward: 'word', deleteWordForward: 'word',
  deleteSoftLineBackward: 'lineboundary', deleteSoftLineForward: 'lineboundary',
  deleteHardLineBackward: 'paragraphboundary', deleteHardLineForward: 'paragraphboundary',
};

/** What a delete at a collapsed caret will take. Blink and WebKit report
 * no target range for it; they extend the caret by the key's granularity
 * and delete that, so the same extension, undone at once, measures it.
 * Null for an input that deletes nothing at a caret. */
function deletionReach(selection: Selection, type: string): Range | null {
  const granularity = DELETE_GRANULARITY[type];
  if (!granularity) return null;
  const caret = selection.getRangeAt(0).cloneRange();
  selection.modify('extend', type.endsWith('Forward') ? 'forward' : 'backward', granularity);
  const reach = selection.getRangeAt(0).cloneRange();
  selection.removeAllRanges();
  selection.addRange(caret);
  return reach;
}

/** An empty block has no line box, and neither has the line after a break
 * that ends a block, so a caret there would be invisible. The placeholder
 * break gives that line a box; `renderedDocxText` skips it: it is never text. */
function ensurePlaceholder(node: HTMLElement): void {
  node.querySelectorAll(`[${PLACEHOLDER}]`).forEach((placeholder) => placeholder.remove());
  const text = renderedDocxText(node);
  if (text !== '' && !text.endsWith('\n')) return;
  const placeholder = node.ownerDocument.createElement('br');
  placeholder.setAttribute(PLACEHOLDER, '');
  // An empty run needs the line box inside it. With a sibling BR, native
  // plaintext editing inserts outside the run and loses its inherited font.
  let host = node;
  if (text === '') {
    host = Array.from(node.querySelectorAll<HTMLSpanElement>('span'))
      .find((span) => span.closest('p') === node
        && !span.closest(`${OBJECT}, .glassdocx-comment-ref, .glassdocx-comment-popover`))
      ?? node.appendChild(node.ownerDocument.createElement('span'));
  }
  host.append(placeholder);
}

/** The DOM position `offset` scalars into a paragraph, walking exactly the
 * tokens `renderedDocxText` reads: text, tab stops and breaks. */
export function locateDocxOffset(paragraph: HTMLElement, offset: number): { node: Node; offset: number } {
  let remaining = offset;
  let last: { node: Node; offset: number } = { node: paragraph, offset: 0 };
  const visit = (node: Node): { node: Node; offset: number } | null => {
    if (node.nodeType === Node.TEXT_NODE) {
      const text = node.textContent ?? '';
      const scalars = Array.from(text);
      if (remaining <= scalars.length) return { node, offset: scalars.slice(0, remaining).join('').length };
      remaining -= scalars.length;
      last = { node, offset: text.length };
      return null;
    }
    if (!(node instanceof Element)) return null;
    if (node.matches(`.glassdocx-comment-ref, .glassdocx-comment-popover, ${OBJECT}`)) return null;
    if (node.hasAttribute(PLACEHOLDER)) {
      return remaining === 0 ? { node: node.parentNode!, offset: Array.prototype.indexOf.call(node.parentNode!.childNodes, node) as number } : null;
    }
    if (node.matches('.glassdocx-tab-stop') || node.tagName === 'BR') {
      const parent = node.parentNode!;
      const index = Array.prototype.indexOf.call(parent.childNodes, node) as number;
      if (remaining === 0) return { node: parent, offset: index };
      remaining -= 1;
      last = { node: parent, offset: index + 1 };
      return null;
    }
    for (const child of Array.from(node.childNodes)) {
      const found = visit(child);
      if (found) return found;
    }
    return null;
  };
  return visit(paragraph) ?? last;
}
