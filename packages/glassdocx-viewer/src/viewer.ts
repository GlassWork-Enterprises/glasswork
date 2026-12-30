import { parseAsync, renderDocument, type Options, type WordDocument } from 'docx-preview';
import type { DocxAnchor, DocxDescriptor, DocxViewMode, DocxTextRange } from '@glasswork/glassdocx/types';
import { sourceRevision, type DocxRenderEvidence } from './evidence.js';
import type {
  DocxChange,
  DocxParagraph,
  DocxRun,
} from '@glasswork/glassdocx/types';
import { exactDocxTextRange, renderedDocxText } from './selection.js';
import { GlassDocxEditing, locateDocxOffset, type GlassDocxEditingHost } from './editing.js';
import { normalizeSectionPageBreaks } from './sectionBreaks.js';
import { blankUndeclaredFirstPageHeaderFooters, headerFooterPlace, hideEvenPageHeaderFooters, markHeaderFooterParagraphs, type HeaderFooterModel } from './headerFooter.js';
import {
  PAGE_BREAK_PROBE, PATCH_LIMIT, bodyModel, changedBlocks, changedParagraphs, drawnParagraphs, isPlainModel, isPlainNode, isPlainParagraph,
  keepsPlace, markBodyParagraphs, numberingClass, readDrawnDocument, takeBodyMarks, trackedOrdinals, type DrawnDocument,
} from './patch.js';

export interface DocxRenderedPage {
  pageNumber: number;
  width: number;
  height: number;
  snippet: string;
}

export interface ResolvedDocxViewAnchor {
  pageNumber: number;
  element: HTMLElement;
}

export interface GlassDocxViewerOptions {
  openExternalUrl(url: string): Promise<void>;
}

/**
 * What the current DOM selection maps to in document terms. `ready` names
 * ONE rendered paragraph by its stamped identity; the selected text is
 * context for the user only — an operation anchors on the descriptor's
 * paragraph, never on DOM text.
 */
export type DocxSelectionTarget =
  | { status: 'none' }
  | { status: 'outside' }
  | { status: 'spans_paragraphs' }
  | { status: 'ready'; part: string; paragraphId: string; selectedText: string; range: DocxTextRange | null; rangeBlocker: string | null };

/** docx-preview starts a section at each saved break but leaves unsplit
 * sections as tall as their contents. Partition the measured body at block
 * boundaries, keeping each original node and its edit identity exactly once.
 * A single oversized block stays intact, so no text or table rows are lost. */
function pageGroups(page: HTMLElement, scale: number) {
  const view = page.ownerDocument.defaultView;
  const article = page.querySelector(':scope > article');
  if (!view || !article || page.querySelectorAll(':scope > article').length !== 1) return null;
  const style = view.getComputedStyle(page);
  const paper = parseFloat(style.minHeight) * scale;
  if (!Number.isFinite(paper) || paper <= 0 || page.getBoundingClientRect().height <= paper + 1) return null;
  const body = article.getBoundingClientRect();
  const available = paper - (page.getBoundingClientRect().height - body.height);
  if (available <= 0 || body.height <= available + 1) return null;
  const groups: Element[][] = [[]];
  let top = body.top;
  for (const block of Array.from(article.children)) {
    const rect = block.getBoundingClientRect();
    if (groups[groups.length - 1].length && rect.bottom - top > available + 1) {
      groups.push([]);
      top = rect.top;
    }
    groups[groups.length - 1].push(block);
  }
  return groups.length > 1 ? { article, groups } : null;
}

function paginateSections(sections: HTMLElement[]): HTMLElement[] {
  return sections.flatMap((page) => {
    const split = pageGroups(page, 1);
    if (!split) return [page];
    const { article, groups } = split;
    const pages = [page];
    for (const group of groups.slice(1)) {
      const next = page.cloneNode(false) as HTMLElement;
      const content = article.cloneNode(false);
      for (const block of group) content.appendChild(block);
      for (const child of Array.from(page.children)) {
        if (child === article) next.append(content);
        else if (child.matches('header, footer')) next.append(child.cloneNode(true));
      }
      pages[pages.length - 1].after(next);
      pages.push(next);
    }
    if (pages.length > 1) {
      for (const fragment of pages) fragment.dataset.docxFlow = 'true';
      for (const notes of page.querySelectorAll(':scope > ol')) {
        const last = pages[pages.length - 1];
        last.insertBefore(notes, last.querySelector(':scope > footer'));
      }
    }
    return pages;
  });
}

const RENDER_OPTIONS: Partial<Options> = {
  className: 'glassdocx',
  inWrapper: false,
  breakPages: true,
  ignoreLastRenderedPageBreak: false,
  renderHeaders: true,
  renderFooters: true,
  renderFootnotes: true,
  renderEndnotes: true,
  renderComments: true,
  renderChanges: true,
  renderAltChunks: false,
  experimental: true,
  useBase64URL: true,
};

/** What a session drew, kept for `patchParagraphs`: the document, and each
 *  top-level block's paragraph nodes. */
interface Drawn { document: DrawnDocument; nodes: Map<number, HTMLElement[]> }

/**
 * Browser layout adapter for GlassDocx. The host owns controls; this module owns
 * docx-preview, DOM mapping, stable-anchor resolution, links, highlighting,
 * zoom, and page visibility behind one narrow session interface.
 */
export class GlassDocxViewerSession {
  private readonly pages: HTMLElement[];
  private readonly clickListener: (event: MouseEvent) => void;
  private highlighted: HTMLElement[] = [];
  private scale = 1;
  private editing: GlassDocxEditing | null = null;
  /** Each mounted thumbnail by its cleanup: its page, and how to copy it again. */
  private readonly thumbnails = new Map<() => void, { page: HTMLElement; redraw: () => void }>();
  /** Paragraphs typed in since they were last drawn from a file. */
  private readonly typedIn = new Set<HTMLElement>();

  private constructor(
    private readonly container: HTMLElement,
    pages: HTMLElement[],
    private readonly paragraphs: DocxParagraph[],
    options: GlassDocxViewerOptions,
    private readonly evidence: DocxRenderEvidence,
    private drawn: Drawn,
  ) {
    this.pages = pages;
    this.clickListener = (event) => {
      const target = event.target instanceof Element
        ? event.target.closest<HTMLAnchorElement>('a[href]')
        : null;
      if (!target) {
        // A click on a picture tells a host which picture a command is for.
        // One alone in its paragraph is selected: that paragraph is never
        // stamped (stamping goes by text), so it is a read-only island no
        // caret can enter. One in a stamped paragraph gets a caret in that
        // paragraph, which names it, and is never selected: typing over a
        // selected picture would remove it from the page and not the file.
        const picture = event.target instanceof HTMLImageElement ? event.target : null;
        const paragraph = picture?.closest<HTMLElement>('article p');
        const selection = window.getSelection();
        if (picture && paragraph && selection) {
          const stamped = paragraph.dataset.docxOrdinal !== undefined;
          // A read-only page keeps the previous selection when a picture
          // is clicked; an editable one has already put the caret here.
          if (stamped && selection.rangeCount && selection.getRangeAt(0).intersectsNode(paragraph)) return;
          const range = document.createRange();
          if (stamped) range.setStart(paragraph, 0);
          else range.selectNode(picture);
          selection.removeAllRanges();
          selection.addRange(range);
        }
        return;
      }
      const href = target.getAttribute('href')?.trim();
      if (!href) return;
      event.preventDefault();
      // While the page is being typed in, a click places the caret; a link
      // is followed with the platform's modifier, as in Word.
      if (this.editing && !event.metaKey && !event.ctrlKey) return;
      if (href.startsWith('#')) {
        const destination = this.container.querySelector<HTMLElement>(
          `#${escapeSelector(safeDecodeURIComponent(href.slice(1)))}`
        );
        if (destination) {
          destination.scrollIntoView({ block: 'center' });
        }
        return;
      }
      if (/^https?:\/\//i.test(href) || /^mailto:/i.test(href)) {
        void options.openExternalUrl(href);
      }
    };
    container.addEventListener('click', this.clickListener);
  }

  static async render(
    container: HTMLElement,
    source: Uint8Array,
    descriptor: DocxDescriptor,
    options: GlassDocxViewerOptions,
  ): Promise<GlassDocxViewerSession> {
    // A new retained package may reuse the render host after a version
    // switch. Measure its page geometry before applying the previous zoom.
    if (!descriptor.revision || !Number.isSafeInteger(descriptor.revision.byteSize) || typeof descriptor.revision.contentHash !== 'string') {
      throw new Error('GlassDocx rendering requires an inspected source revision.');
    }
    const started = performance.now();
    const ownedSource = new Uint8Array(source);
    const renderedSourceRevision = await sourceRevision(ownedSource);
    container.style.zoom = '1';
    container.style.setProperty('--glass-docx-scale', '1');
    // docx-preview's renderAsync, with the parsed model marked in between.
    const parsed = await parseAsync(ownedSource, RENDER_OPTIONS);
    const document = readDrawnDocument(parsed);
    markBodyParagraphs(parsed);
    normalizeSectionPageBreaks(parsed);
    if (!evenPagesMayShow(descriptor)) hideEvenPageHeaderFooters(parsed);
    blankUndeclaredFirstPageHeaderFooters(parsed);
    markInlineObjects(parsed);
    const headerFooters = markHeaderFooterParagraphs(parsed);
    const rendered = await renderDocument(parsed, RENDER_OPTIONS);
    const drawn: Drawn = { document, nodes: takeBodyMarks(rendered) };
    container.replaceChildren(...rendered);
    const sections = Array.from(container.querySelectorAll<HTMLElement>('section.glassdocx'));
    sections.forEach((section) => section.classList.add('glass-docx-page'));
    await container.ownerDocument.fonts.ready;
    // Keep the source pagination when the file already supplies page
    // breaks. Only estimate breaks for a continuous document.
    const pages = sections.length === 1 ? paginateSections(sections) : sections;
    if (pages.length === 0) {
      throw new Error('GlassDocx did not produce any rendered pages.');
    }
    pages.forEach((page, index) => {
      page.dataset.pageNumber = String(index + 1);
      page.setAttribute('role', 'region');
      page.setAttribute('aria-label', `Page ${index + 1}`);
    });
    // Every height is read before any page is contained: a read that
    // follows a write lays the whole document out again, once per page.
    const heights = pages.map((page) => Math.max(1, page.getBoundingClientRect().height));
    pages.forEach((page, index) => {
      page.style.contentVisibility = 'auto';
      page.style.containIntrinsicSize = `auto ${heights[index]}px`;
    });
    const unstamped = assignParagraphAnchors(pages, descriptor.paragraphs, headerFooters);
    const moves = reconstructMovedText(container, descriptor.paragraphs);
    markChangeAuthors(container, descriptor.paragraphs);
    // docx-preview appends each page's footnotes, and the last page's
    // endnotes, as a bare list directly under the page.
    pages.forEach((page) => page.querySelectorAll(':scope > ol').forEach((notes) => notes.classList.add('glass-docx-notes')));
    if (unstamped > 0) {
      // Normally zero. Non-zero means docx-preview rendered text this
      // reader cannot tie to a document paragraph, so citation
      // highlighting, search reveal and "Comment on paragraph" are all
      // dead on those paragraphs — a systematic failure worth a
      // developer-visible line, not a banner over a healthy document.
      console.warn(
        `GlassDocx: ${unstamped} rendered paragraph(s) carry text no document paragraph claims; `
        + 'anchors are unavailable on them.'
      );
    }
    const measured = pages.map((page, index) => {
      const rect = page.getBoundingClientRect();
      return {
        pageNumber: index + 1,
        width: rect.width,
        height: rect.height,
        anchors: pageAnchors(page),
      };
    });
    const revisionMatches = renderedSourceRevision !== null && renderedSourceRevision.byteSize === descriptor.revision.byteSize
      && renderedSourceRevision.contentHash === descriptor.revision.contentHash;
    const evidence: DocxRenderEvidence = {
      renderer: 'docx-preview',
      descriptorRevision: { byteSize: descriptor.revision.byteSize, contentHash: descriptor.revision.contentHash },
      renderedSourceRevision,
      revisionMatches,
      renderedPagesVerified: revisionMatches && measured.every((page) => Number.isFinite(page.width) && Number.isFinite(page.height) && page.width > 0 && page.height > 0),
      wordVisualFidelity: 'unverified',
      pages: measured,
      unmappedParagraphs: unstamped,
      reconstructedParagraphs: moves.redrawn,
      undrawnMoveParagraphs: moves.undrawn,
      renderMillis: performance.now() - started,
      warnings: [
        'Browser pagination uses saved breaks and measured blocks. Word may reflow.',
        ...(revisionMatches ? [] : [renderedSourceRevision
          ? 'The supplied descriptor revision does not match the rendered source bytes.'
          : 'Source revision verification requires WebCrypto in a secure browser context.']),
        ...(unstamped ? [`${unstamped} rendered paragraphs could not be mapped to structural anchors.`] : []),
        ...(moves.redrawn ? [`${moves.redrawn} paragraphs with tracked moves were redrawn from the document model; their run fonts, sizes and colours are approximate.`] : []),
        ...(moves.undrawn ? [`${moves.undrawn} paragraphs with tracked moves do not show their moved text: the renderer draws no moves, and these could not be redrawn from the document model.`] : []),
      ],
    };
    // Owned: `adoptParagraphs` replaces the contents, and the caller's
    // descriptor must not change underneath it.
    return new GlassDocxViewerSession(container, pages, [...descriptor.paragraphs], options, evidence, drawn);
  }

  /** A copy of the measurements of the last render or patch, before UI zoom or hiding. */
  renderEvidence(): DocxRenderEvidence {
    return structuredClone(this.evidence);
  }

  describePages(): DocxRenderedPage[] {
    return this.pages.map((page, index) => {
      const rect = page.getBoundingClientRect();
      const articleText = Array.from(page.querySelectorAll('article'))
        .map((article) => article.textContent ?? '')
        .join(' ');
      return {
        pageNumber: index + 1,
        width: rect.width / this.scale,
        height: rect.height / this.scale,
        snippet: normalizeText(articleText).slice(0, 110),
      };
    });
  }

  /**
   * A scaled copy of the rendered page, including media and typed edits.
   * The host owns the surrounding navigation button and calls the returned
   * cleanup when it hides the thumbnail. Mount outside the render container.
   */
  mountThumbnail(host: HTMLElement, pageNumber: number, width: number): () => void {
    const page = this.pages[pageNumber - 1];
    if (!page || !Number.isFinite(width) || width <= 0 || this.container.contains(host)) {
      throw new Error('A DOCX thumbnail needs a valid page, positive width, and a separate host.');
    }
    const prefix = `glassdocx-thumbnail-${++thumbnailId}-`;
    const originalStyle = host.style.cssText;
    let frame = 0;
    let disposed = false;
    let rendered = false;
    let dirty = false;
    const refresh = () => {
      frame = 0;
      // Chromium ends a native typing/Undo group on DOM removal anywhere
      // in the document. Refresh after the editor loses focus, not after
      // each keystroke, so a thumbnail never fragments the user's Undo.
      if (rendered && this.editing && this.container.contains(document.activeElement)) return;
      dirty = false;
      const measured = this.evidence.pages[pageNumber - 1];
      const naturalWidth = page.getBoundingClientRect().width / this.scale || measured.width;
      const scale = width / naturalWidth;
      const copy = page.cloneNode(true) as HTMLElement;
      copy.hidden = false;
      copy.style.contentVisibility = 'visible';
      copy.style.containIntrinsicSize = 'none';
      copy.style.width = `${naturalWidth}px`;
      copy.style.boxShadow = 'none';
      const pageStyle = getComputedStyle(page);
      copy.style.font = pageStyle.font;
      copy.style.letterSpacing = pageStyle.letterSpacing;
      copy.style.textAlign = pageStyle.textAlign;
      // Contenteditable preserves typed spaces; its thumbnail is read-only
      // and deliberately does not inherit the editor's margin affordances.
      const originals = page.querySelectorAll<HTMLElement>('[data-docx-editable]');
      copy.querySelectorAll<HTMLElement>('[data-docx-editable]').forEach((element, index) => {
        const style = getComputedStyle(originals[index]);
        element.style.whiteSpace = style.whiteSpace;
        element.style.minHeight = style.minHeight;
      });
      isolateThumbnail(copy, prefix);
      const wrapper = document.createElement('div');
      wrapper.className = 'glass-docx-render-root';
      wrapper.classList.toggle('glass-docx-no-markup', !!this.container.closest('.glass-docx-no-markup'));
      wrapper.inert = true;
      wrapper.setAttribute('aria-hidden', 'true');
      wrapper.style.cssText = `display:block;min-width:0;width:${naturalWidth}px;padding:0;gap:0;zoom:1;transform:scale(${scale});transform-origin:top left;pointer-events:none;user-select:none;`;
      wrapper.append(copy);
      host.style.width = `${width}px`;
      host.style.overflow = 'hidden';
      host.replaceChildren(wrapper);
      // Hidden/offscreen source pages can report their containment estimate;
      // the visible clone supplies the actual painted height at this scale.
      host.style.height = `${copy.getBoundingClientRect().height}px`;
      rendered = true;
    };
    const schedule = () => {
      dirty = true;
      if (!frame) frame = requestAnimationFrame(refresh);
    };
    const afterFocus = () => { if (dirty) schedule(); };
    this.container.addEventListener('focusout', afterFocus);
    const observer = new MutationObserver(schedule);
    observer.observe(page, { subtree: true, childList: true, characterData: true, attributes: true });
    // The host's markup toggle lives above the source pages. Observe only
    // ancestor class changes, never the thumbnail's own DOM.
    for (let ancestor: HTMLElement | null = this.container; ancestor; ancestor = ancestor.parentElement) {
      if (!ancestor.contains(host)) observer.observe(ancestor, { attributes: true, attributeFilter: ['class'] });
    }
    const cleanup = () => {
      if (disposed) return;
      disposed = true;
      observer.disconnect();
      this.container.removeEventListener('focusout', afterFocus);
      if (frame) cancelAnimationFrame(frame);
      host.replaceChildren();
      host.style.cssText = originalStyle;
      this.thumbnails.delete(cleanup);
    };
    this.thumbnails.set(cleanup, {
      page,
      redraw: () => {
        observer.takeRecords();
        if (frame) cancelAnimationFrame(frame);
        refresh();
      },
    });
    refresh();
    return cleanup;
  }

  setScale(scale: number): void {
    this.scale = Math.max(0.25, Math.min(4, scale));
    this.container.style.zoom = String(this.scale);
    this.container.style.setProperty('--glass-docx-scale', String(this.scale));
  }

  setViewMode(mode: DocxViewMode, pageNumber: number): void {
    this.pages.forEach((page, index) => {
      page.hidden = mode === 'single_page' && index + 1 !== pageNumber;
    });
  }

  navigateToPage(pageNumber: number): void {
    this.pages[pageNumber - 1]?.scrollIntoView({ block: 'start' });
  }

  currentPage(viewport: HTMLElement): number {
    const viewportRect = viewport.getBoundingClientRect();
    let closest = { page: 1, distance: Number.POSITIVE_INFINITY };
    for (let index = 0; index < this.pages.length; index += 1) {
      const page = this.pages[index];
      if (page.hidden) continue;
      const rect = page.getBoundingClientRect();
      const distance = Math.abs(rect.top - viewportRect.top - 8);
      if (distance < closest.distance) {
        closest = { page: index + 1, distance };
      }
    }
    return closest.page;
  }

  resolveAnchor(anchor: DocxAnchor): ResolvedDocxViewAnchor | null {
    const candidates = this.anchorCandidates(anchor);
    if (candidates.length === 0) return null;
    const text = comparableText(anchor.text ?? '');
    const element = text
      ? candidates.find((candidate) => comparableText(candidate.textContent ?? '').includes(text))
        ?? candidates[0]
      : candidates[0];
    const page = element.closest<HTMLElement>('[data-page-number]');
    return {
      pageNumber: Number(page?.dataset.pageNumber) || 1,
      element,
    };
  }

  highlight(anchor: DocxAnchor | null): ResolvedDocxViewAnchor | null {
    this.highlighted.forEach((element) => element.classList.remove('glass-docx-anchor-highlight'));
    this.highlighted = [];
    if (!anchor) return null;
    const resolved = this.resolveAnchor(anchor);
    if (!resolved) return null;
    resolved.element.classList.add('glass-docx-anchor-highlight');
    this.highlighted.push(resolved.element);
    return resolved;
  }

  /**
   * Identity is the stamped part + paragraph id, not node identity:
   * `assignSequential` stamps one paragraph on two `<p>` when docx-preview
   * splits it across a page break, and a selection spanning that break is
   * still one paragraph.
   */
  selectionTarget(selection: Selection | null): DocxSelectionTarget {
    if (!selection || selection.rangeCount === 0 || selection.isCollapsed) {
      return { status: 'none' };
    }
    const range = selection.getRangeAt(0);
    if (!this.container.contains(range.commonAncestorContainer)) {
      return { status: 'outside' };
    }
    const start = paragraphIdentity(range.startContainer);
    const end = paragraphIdentity(range.endContainer);
    if (!start || !end) return { status: 'outside' };
    if (start.part !== end.part || start.paragraphId !== end.paragraphId) {
      return { status: 'spans_paragraphs' };
    }
    const selectedText = renderedDocxText(range.cloneContents());
    if (!selectedText) return { status: 'none' };
    const startElement = (range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement)?.closest<HTMLElement>('[data-docx-paragraph-id]');
    const endElement = (range.endContainer instanceof Element ? range.endContainer : range.endContainer.parentElement)?.closest<HTMLElement>('[data-docx-paragraph-id]');
    const paragraph = this.paragraphs.find((candidate) => candidate.anchor.part === start.part && candidate.anchor.paragraphId === start.paragraphId);
    let exactRange: DocxTextRange | null = null;
    if (startElement && startElement === endElement && paragraph) {
      const prefix = range.cloneRange();
      prefix.selectNodeContents(startElement);
      prefix.setEnd(range.startContainer, range.startOffset);
      exactRange = exactDocxTextRange(paragraph.runs.map((run) => run.text).join(''), renderedDocxText(startElement), renderedDocxText(prefix.cloneContents()), selectedText);
    }
    return { status: 'ready', ...start, selectedText, range: exactRange,
      rangeBlocker: exactRange ? null : 'This selection cannot be mapped exactly to the retained text. Select plain text within one rendered paragraph.' };
  }

  /**
   * The page-text paragraphs a selection touches — one for a caret —
   * innermost only, so a text box's content does not also name the
   * paragraph holding the box. This is what paragraph formatting applies
   * to. A selection inside one header or footer names its paragraphs; any
   * other names body paragraphs only, since a page draws its footer and the
   * next page its header between two body paragraphs a range spans.
   */
  paragraphsInSelection(selection: Selection | null): { part: string; paragraphId: string; ordinal: number }[] {
    if (!selection || selection.rangeCount === 0) return [];
    const range = selection.getRangeAt(0);
    if (!this.container.contains(range.commonAncestorContainer)) return [];
    const common = range.commonAncestorContainer;
    const region = (common instanceof Element ? common : common.parentElement)?.closest<HTMLElement>('header, footer');
    const candidates = region && this.container.contains(region)
      ? nodesAbout(region, common, 'p[data-docx-ordinal]')
      : nodesAbout(this.container, common, 'article p[data-docx-ordinal]');
    const touched = candidates.filter((node) => range.intersectsNode(node));
    const seen = new Set<number>();
    return touched
      .filter((node) => !touched.some((other) => other !== node && node.contains(other)))
      .flatMap((node) => {
        const ordinal = Number(node.dataset.docxOrdinal);
        const part = node.dataset.docxPart;
        const paragraphId = node.dataset.docxParagraphId;
        if (!part || !paragraphId || seen.has(ordinal)) return [];
        seen.add(ordinal);
        return [{ part, paragraphId, ordinal }];
      });
  }

  /**
   * The document paragraph of the picture a selection is on, when that
   * paragraph shows the picture and no text: such a node is never stamped
   * (stamping goes by text), so `paragraphsInSelection` cannot name it.
   * `pictureOrdinals` are the body paragraphs the host knows hold a
   * picture (`image_placements`); position pairs them with the rendered
   * nodes (`planPictureGap`). Null when the selection is not on exactly one
   * such node, or the pairing is not certain.
   */
  pictureParagraphAt(selection: Selection | null, pictureOrdinals: number[]): number | null {
    if (!selection || selection.rangeCount === 0) return null;
    const range = selection.getRangeAt(0);
    if (!this.container.contains(range.commonAncestorContainer)) return null;
    const isPicture = (node: HTMLElement) => node.dataset.docxOrdinal === undefined
      && node.querySelector('img') !== null && !comparableText(paragraphOwnText(node));
    const selected = nodesAbout(this.container, range.commonAncestorContainer, 'article p')
      .filter((node) => isPicture(node) && range.intersectsNode(node));
    if (selected.length !== 1) return null;
    // Only for a selection on a picture is every paragraph put in order.
    const nodes = this.pages.flatMap((page) => paragraphsInClosingOrder(page, 'article p'));
    const at = nodes.indexOf(selected[0]);
    const stampedAt = (index: number) => nodes[index].dataset.docxOrdinal !== undefined;
    let start = at;
    while (start > 0 && !stampedAt(start - 1)) start -= 1;
    let end = at;
    while (end < nodes.length - 1 && !stampedAt(end + 1)) end += 1;
    const ordinalOf = (index: number) => (index >= 0 && index < nodes.length ? Number(nodes[index].dataset.docxOrdinal) : null);
    const gap = nodes.slice(start, end + 1).filter(isPicture);
    const paired = planPictureGap(ordinalOf(start - 1), ordinalOf(end + 1), gap.length, pictureOrdinals);
    return paired?.[gap.indexOf(selected[0])] ?? null;
  }

  /** Let the user click into the rendered pages and type. The host turns
   * what changed into retained operations; see `GlassDocxEditing`. */
  enableEditing(host: GlassDocxEditingHost): GlassDocxEditing {
    this.disableEditing();
    this.editing = new GlassDocxEditing(this.container, this.paragraphs, host);
    return this.editing;
  }

  disableEditing(): void {
    this.editing?.typedIn.forEach((node) => this.typedIn.add(node));
    this.editing?.dispose();
    this.editing = null;
  }

  /** Adopt a fresh descriptor for the SAME rendered pages after an edit the
   * pages already show. False means the pages and the model disagree. */
  adoptParagraphs(paragraphs: DocxParagraph[]): boolean {
    const adopted = this.editing ? this.editing.rebind(paragraphs) : false;
    if (adopted) this.paragraphs.splice(0, this.paragraphs.length, ...paragraphs);
    return adopted;
  }

  /**
   * Show a save that changed a few plain body paragraphs by redrawing those
   * paragraphs alone. `source` and `descriptor` are the saved file. True when
   * the pages now show it, exactly as a full render would; false when they
   * were not touched, and the host renders the file in full.
   *
   * False on any doubt: another part, the page setup, a table or the number
   * of paragraphs changed; more than `PATCH_LIMIT` paragraphs did, or none; or
   * one of them is not plain text drawn once, directly in the body. Also
   * while editing is on, or when `isCurrent`, asked right before the pages
   * are touched, says the host no longer wants this save shown.
   *
   * What typing has changed since the last render is redrawn with the rest.
   * The selection is put back where it was, character for character.
   */
  async patchParagraphs(source: Uint8Array, descriptor: DocxDescriptor, isCurrent: () => boolean = () => true): Promise<boolean> {
    if (this.editing) return false;
    const started = performance.now();
    // What the descriptors alone can refuse, before the file is parsed.
    const differing = changedParagraphs(this.paragraphs, descriptor.paragraphs);
    if (!differing?.length || differing.length > PATCH_LIMIT || !differing.every(isPlainParagraph)) return false;
    const owned = new Uint8Array(source);
    const revision = await sourceRevision(owned);
    if (revision?.contentHash !== descriptor.revision.contentHash || revision.byteSize !== descriptor.revision.byteSize) return false;
    const parsed = await parseAsync(owned, RENDER_OPTIONS);
    const document = readDrawnDocument(parsed);
    const blocks = changedBlocks(this.drawn.document, document);
    const before = drawnParagraphs(this.paragraphs);
    const after = drawnParagraphs(descriptor.paragraphs);
    if (!blocks || after.length !== document.paragraphCount || before.length !== after.length) return false;

    // Everything the core, the renderer's model or typing says changed.
    const changed = new Set(blocks);
    for (const paragraph of differing) changed.add(document.places.indexOf(after.indexOf(paragraph)));
    for (const typed of this.typedIn) changed.add([...this.drawn.nodes].find(([, nodes]) => nodes.includes(typed))?.[0] ?? -1);
    if (changed.size > PATCH_LIMIT) return false;
    const tracked = trackedOrdinals(descriptor);
    const model = bodyModel(parsed);
    const patches: { index: number; old: HTMLElement; paragraph: DocxParagraph }[] = [];
    for (const index of [...changed].sort((left, right) => left - right)) {
      const place = document.places[index];
      const nodes = this.drawn.nodes.get(index);
      if (place == null || nodes?.length !== 1) return false;
      const [old] = nodes;
      const paragraph = after[place];
      if (old.dataset.docxOrdinal !== String(paragraph.ordinal) || tracked.has(paragraph.ordinal)
        || !isPlainParagraph(before[place]) || !isPlainParagraph(paragraph)
        || !isPlainModel(model.children[index]) || !isPlainNode(old, before[place])
        || !keepsPlace(before[place], paragraph, old)) return false;
      patches.push({ index, old, paragraph });
    }

    model.children = patches.flatMap(({ index }) => [PAGE_BREAK_PROBE(), model.children[index]]);
    // Notes, headers and fonts are drawn already. Comments are off because
    // drawing them replaces the page's one comment highlight registry.
    const sections = (await renderDocument(parsed, {
      ...RENDER_OPTIONS, ignoreFonts: true, renderHeaders: false, renderFooters: false, renderFootnotes: false, renderEndnotes: false, renderComments: false,
    })).filter((node): node is HTMLElement => node instanceof HTMLElement && node.matches('section'));
    const drawn = sections.length === 1 ? Array.from(sections[0].querySelectorAll<HTMLElement>('article > p')) : [];
    if (drawn.length !== patches.length * 2) return false;
    const fresh = patches.map((_, position) => drawn[position * 2 + 1]);
    if (patches.some(({ old, paragraph }, position) => numberingClass(old) !== numberingClass(fresh[position]) || !isPlainNode(fresh[position], paragraph))) return false;
    // The pages could have been typed in, or let go of, during the awaits.
    if (this.editing || !isCurrent()) return false;
    const mapped = [...this.drawn.nodes.values()].flat();
    if (mapped.some((node) => !this.container.contains(node))) return false;

    // A patch can move a break. Re-layout split sections in full and
    // roll back an overflowing patch before committing the new descriptor.
    const pages = new Set(patches.map(({ old }) => this.pages.findIndex((page) => page.contains(old))));
    if ([...pages].some((index) => this.pages[index].dataset.docxFlow)) return false;
    const replacements = new Map(patches.map(({ old }, position) => [old, fresh[position]]));
    const restoreSelection = this.holdSelection(replacements);
    patches.forEach(({ old, paragraph }, position) => {
      markParagraph(fresh[position], paragraph);
      old.replaceWith(fresh[position]);
    });
    if (!this.measurePages([...pages])) {
      for (const [old, node] of replacements) {
        node.replaceWith(old);
        replacements.set(old, old);
      }
      restoreSelection();
      return false;
    }
    patches.forEach(({ index, old }, position) => {
      const node = fresh[position];
      if (this.highlighted.includes(old)) {
        node.classList.add('glass-docx-anchor-highlight');
        this.highlighted = this.highlighted.map((element) => (element === old ? node : element));
      }
      this.drawn.nodes.set(index, [node]);
    });
    restoreSelection();
    this.drawn.document = document;
    this.typedIn.clear();
    this.paragraphs.splice(0, this.paragraphs.length, ...descriptor.paragraphs);
    this.evidence.descriptorRevision = { ...revision };
    this.evidence.renderedSourceRevision = { ...revision };
    this.evidence.renderMillis = performance.now() - started;
    // Now, while the pages take no typing: a refresh after it starts again
    // would wait for the focus to leave them.
    for (const { page, redraw } of this.thumbnails.values()) if (pages.has(this.pages.indexOf(page))) redraw();
    return true;
  }

  /** Remember where the selection is, by character, in the paragraphs about
   *  to be replaced; the returned function puts it back in the new ones. */
  private holdSelection(replaced: Map<HTMLElement, HTMLElement>): () => void {
    const selection = this.container.ownerDocument.getSelection();
    const range = selection?.rangeCount ? selection.getRangeAt(0) : null;
    if (!selection || !range) return () => undefined;
    const backward = selection.anchorNode === range.endContainer && selection.anchorOffset === range.endOffset && !range.collapsed;
    const hold = (node: Node, offset: number): (() => { node: Node; offset: number }) => {
      const old = [...replaced.keys()].find((paragraph) => paragraph.contains(node));
      if (!old) return () => ({ node, offset });
      const prefix = document.createRange();
      prefix.setStart(old, 0);
      prefix.setEnd(node, offset);
      const scalars = Array.from(renderedDocxText(prefix.cloneContents())).length;
      return () => locateDocxOffset(replaced.get(old)!, scalars);
    };
    if (![...replaced.keys()].some((paragraph) => range.intersectsNode(paragraph))) return () => undefined;
    const start = hold(range.startContainer, range.startOffset);
    const end = hold(range.endContainer, range.endOffset);
    return () => {
      const [from, to] = backward ? [end(), start()] : [start(), end()];
      selection.setBaseAndExtent(from.node, from.offset, to.node, to.offset);
    };
  }

  /** Measure pages again after their paragraphs changed, at the size a full
   *  render gives them: whole, shown and unscaled. */
  private measurePages(indexes: number[]): boolean {
    const states = indexes.map((index) => {
      const page = this.pages[index];
      const hidden = page.hidden;
      page.hidden = false;
      page.style.contentVisibility = 'visible';
      return { index, page, hidden };
    });
    if (this.pages.length === 1 && states.some(({ page }) => pageGroups(page, this.scale))) {
      for (const { page, hidden } of states) {
        page.style.contentVisibility = 'auto';
        page.hidden = hidden;
      }
      return false;
    }
    const sizes = states.map(({ page }) => page.getBoundingClientRect());
    states.forEach(({ index, page, hidden }, position) => {
      const measured = this.evidence.pages[index];
      measured.width = sizes[position].width / this.scale;
      measured.height = sizes[position].height / this.scale;
      measured.anchors = pageAnchors(page);
      page.style.contentVisibility = 'auto';
      page.style.containIntrinsicSize = `auto ${Math.max(1, measured.height)}px`;
      page.hidden = hidden;
    });
    return true;
  }

  dispose(): void {
    this.detach();
    this.container.replaceChildren();
  }

  /** Let go of the container without clearing it: a newer session has
   * already rendered into it, and the pages there are no longer this one's. */
  detach(): void {
    for (const cleanup of [...this.thumbnails.keys()]) cleanup();
    this.disableEditing();
    this.container.removeEventListener('click', this.clickListener);
    this.highlight(null);
  }

  private anchorCandidates(anchor: DocxAnchor): HTMLElement[] {
    const candidates = Array.from(
      this.container.querySelectorAll<HTMLElement>('[data-docx-paragraph-id]')
    ).filter((element) => element.dataset.docxPart === anchor.part);
    if (anchor.paragraphId) {
      const exact = candidates.filter(
        (element) => element.dataset.docxParagraphId === anchor.paragraphId
      );
      if (exact.length) return exact;
    }
    if (anchor.bookmark) {
      const bookmark = anchor.bookmark;
      const exact = candidates.filter((element) =>
        (element.dataset.docxBookmarks ?? '').split('\u001f').includes(bookmark)
      );
      if (exact.length) return exact;
    }
    const text = comparableText(anchor.text ?? '');
    return text
      ? candidates.filter((element) => comparableText(element.textContent ?? '').includes(text))
      : [];
  }
}

let thumbnailId = 0;

function pageAnchors(page: HTMLElement): { part: string; paragraphId: string }[] {
  return Array.from(page.querySelectorAll<HTMLElement>('[data-docx-paragraph-id]'))
    .map((element) => ({ part: element.dataset.docxPart ?? '', paragraphId: element.dataset.docxParagraphId ?? '' }));
}

/** Keep painted content, but give the snapshot no document/edit identities. */
function isolateThumbnail(page: HTMLElement, prefix: string): void {
  const elements = [page, ...page.querySelectorAll<HTMLElement>('*')];
  const ids = new Map<string, string>();
  for (const element of elements) {
    if (element.id) {
      const next = `${prefix}${ids.size}`;
      ids.set(element.id, next);
      element.id = next;
    }
  }
  for (const element of elements) {
    element.classList.remove('glass-docx-anchor-highlight');
    for (const attribute of [...element.attributes]) {
      const name = attribute.name;
      if (name === 'contenteditable' || name === 'tabindex' || name === 'role'
        || name.startsWith('aria-') || name.startsWith('on')
        || name === 'data-page-number' || name === 'data-docx-ordinal'
        || name === 'data-docx-editable' || name === 'data-docx-readonly'
        || name === 'data-docx-part' || name === 'data-docx-paragraph-id' || name === 'data-docx-bookmarks'
        || (name === 'href' && element instanceof HTMLAnchorElement)) {
        element.removeAttribute(name);
        continue;
      }
      // SVG clip paths and image references must keep working without
      // duplicating the source document's DOM ids.
      let value = attribute.value.replace(/url\(\s*(['"]?)#([^\s)'"]+)\1\s*\)/g,
        (match, quote: string, id: string) => ids.has(id) ? `url(${quote}#${ids.get(id)}${quote})` : match);
      if ((name === 'href' || name === 'xlink:href') && value.startsWith('#') && ids.has(value.slice(1))) {
        value = `#${ids.get(value.slice(1))}`;
      }
      if (value !== attribute.value) element.setAttribute(name, value);
    }
  }
  page.contentEditable = 'false';
}

/** docx-preview's model types for what the core counts as an inline
 *  object (`RunSpan::holds_object`): a note reference, a DrawingML picture
 *  and a VML shape. docx-preview draws a footnote reference as a bare
 *  `<sup>` numbered per page, which nothing in the page tells apart from
 *  superscript text, so the model is marked before it is drawn. */
const NOTE_REFERENCES = new Set(['footnoteReference', 'endnoteReference']);
const PICTURES = new Set(['drawing', 'vmlPicture']);

interface ModelElement { type?: string; className?: string; children?: ModelElement[] }

/**
 * Class every run of the parsed model that holds an inline object:
 * `glassdocx-object`, and `glassdocx-note-mark` or `glassdocx-picture`.
 * docx-preview draws a run as one `<span>` carrying its model's class, so
 * each object on the page is exactly one such span, as each is exactly one
 * run to the core. Text sharing a run with an object would be hidden
 * inside it; the paragraph then reads differently from the core and stays
 * read-only.
 */
function markInlineObjects(document: WordDocument): void {
  const visit = (element: ModelElement): void => {
    const children = element.children ?? [];
    if (element.type === 'run') {
      const kinds = children.map((child) => child.type ?? '');
      const kind = kinds.some((type) => NOTE_REFERENCES.has(type)) ? 'glassdocx-note-mark'
        : kinds.some((type) => PICTURES.has(type)) ? 'glassdocx-picture' : null;
      if (kind) element.className = [element.className, 'glassdocx-object', kind].filter(Boolean).join(' ');
    }
    children.forEach(visit);
  };
  const model = document as { documentPart?: { body?: ModelElement }; parts?: { rootElement?: ModelElement }[] };
  if (model.documentPart?.body) visit(model.documentPart.body);
  for (const part of model.parts ?? []) if (part.rootElement) visit(part.rootElement);
}

/** Whether a document's even pages may show their own header and footer:
 *  false only when the core's complete limitations say odd and even pages
 *  do not differ (`w:evenAndOddHeaders` is off). */
function evenPagesMayShow(descriptor: DocxDescriptor): boolean {
  return !descriptor.limitationsComplete || !descriptor.limitations
    || descriptor.limitations.some((limitation) => limitation.code === 'even_page_header_footer');
}

function paragraphIdentity(node: Node): { part: string; paragraphId: string } | null {
  const element = node instanceof Element ? node : node.parentElement;
  const paragraph = element?.closest<HTMLElement>('[data-docx-paragraph-id]');
  const part = paragraph?.dataset.docxPart;
  const paragraphId = paragraph?.dataset.docxParagraphId;
  return part && paragraphId ? { part, paragraphId } : null;
}

/**
 * The `selector` matches under `root` that can touch a range whose common
 * ancestor is `common`: those around it and those inside it, in document
 * order. Any other node ends before the range starts or starts after it
 * ends. A host asks what the selection names on every selection change, so
 * a caret must not read every paragraph of the document.
 */
function nodesAbout(root: HTMLElement, common: Node, selector: string): HTMLElement[] {
  const scope = common instanceof Element ? common : common.parentElement;
  if (!scope) return [];
  const around: HTMLElement[] = [];
  for (let node = scope.closest<HTMLElement>(selector); node && root.contains(node); node = node.parentElement?.closest<HTMLElement>(selector) ?? null) {
    around.unshift(node);
  }
  return [...around, ...scope.querySelectorAll<HTMLElement>(selector)];
}

/** Returns how many rendered paragraphs carry text but no anchor. */
/** Match the engine's postorder paragraph ordinals without including a
 * text box's text in the paragraph that contains the shape. */
function paragraphsInClosingOrder(root: HTMLElement, selector: string): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(selector)).sort((left, right) => {
    if (left.contains(right)) return 1;
    if (right.contains(left)) return -1;
    return 0;
  });
}

/**
 * The picture paragraphs a run of unstamped picture nodes stands for: those
 * of `pictureOrdinals` strictly between the stamped paragraphs before and
 * after the run (`null`: the document's start or end), in order — only
 * when there are exactly as many as there are nodes. The renderer may draw
 * a picture paragraph as nothing, or draw another picture it knows nothing
 * of; a count that disagrees says so, and then nothing is named, because
 * naming the wrong paragraph would change the wrong picture.
 */
export function planPictureGap(
  previous: number | null,
  next: number | null,
  pictureNodes: number,
  pictureOrdinals: number[],
): number[] | null {
  const between = [...new Set(pictureOrdinals)]
    .filter((ordinal) => (previous === null || ordinal > previous) && (next === null || ordinal < next))
    .sort((left, right) => left - right);
  return pictureNodes > 0 && between.length === pictureNodes ? between : null;
}

/** A node's text for matching it to its paragraph: not a text box's inside
 *  it, nor a note mark's number, which the renderer draws and the core
 *  never reads (a mark mid-paragraph left the node matching nothing). */
function paragraphOwnText(node: HTMLElement): string {
  const copy = node.cloneNode(true) as HTMLElement;
  copy.querySelectorAll('p, .glassdocx-object').forEach((nested) => nested.remove());
  return copy.textContent ?? '';
}

/** A text box Word saved twice renders once, from whichever copy the
 * renderer takes (docx-preview 0.4.0 takes the VML fallback). Its nodes are
 * stamped with the `choice` copy's identity: the one search finds and edits
 * address, and whose edits the core mirrors into the fallback. */
function assignParagraphAnchors(
  pages: HTMLElement[],
  paragraphs: DocxParagraph[],
  headerFooters: HeaderFooterModel,
): number {
  const shown = paragraphs.filter((paragraph) => paragraph.alternate?.branch !== 'fallback');
  const unplaced = assignHeaderFooter(
    pages.flatMap((page) => paragraphsInClosingOrder(page, 'header p, footer p')),
    shown.filter((paragraph) => paragraph.partKind === 'header' || paragraph.partKind === 'footer'),
    headerFooters,
  );
  return assignSequential(
    pages.flatMap((page) => paragraphsInClosingOrder(page, 'article p')),
    shown.filter((paragraph) => paragraph.partKind === 'main_document')
  )
    + assignRepeated(
      unplaced.filter((node) => node.closest('header')),
      shown.filter((paragraph) => paragraph.partKind === 'header')
    )
    + assignRepeated(
      unplaced.filter((node) => node.closest('footer')),
      shown.filter((paragraph) => paragraph.partKind === 'footer')
    );
}

/**
 * Stamp each header and footer node with the paragraph its part and place
 * name (`markHeaderFooterParagraphs`): empty ones included, and each part's
 * own, whatever text another part shares. Only where the renderer read as
 * many paragraphs in the part as the core did, and the node reads as its
 * paragraph; the nodes left over are returned, to be matched by text.
 */
function assignHeaderFooter(nodes: HTMLElement[], paragraphs: DocxParagraph[], model: HeaderFooterModel): HTMLElement[] {
  const byPart = new Map<string, DocxParagraph[]>();
  for (const paragraph of paragraphs) {
    const inPart = byPart.get(paragraph.anchor.part) ?? [];
    inPart.push(paragraph);
    byPart.set(paragraph.anchor.part, inPart);
  }
  return nodes.filter((node) => {
    const place = headerFooterPlace(node, model);
    const inPart = place ? byPart.get(place.part) : undefined;
    const paragraph = place && inPart?.length === place.count ? inPart[place.index] : undefined;
    const text = paragraphOwnText(node);
    if (!paragraph || !(readsAsRunsOf(text, paragraph.runs.map((run) => run.text)) || textsOverlap(text, paragraph.text))) return true;
    markParagraph(node, paragraph);
    return false;
  });
}

function assignSequential(nodes: HTMLElement[], paragraphs: DocxParagraph[]): number {
  const nodeTexts = nodes.map(paragraphOwnText);
  const plan = planGapAssignment(
    planSequentialAssignment(nodeTexts, paragraphs.map((paragraph) => paragraph.text)),
    nodeTexts,
    paragraphs.map((paragraph) => paragraph.runs.map((run) => run.text)),
  );
  let unstamped = 0;
  plan.forEach((paragraphIndex, position) => {
    if (paragraphIndex !== null) {
      markParagraph(nodes[position], paragraphs[paragraphIndex]);
    } else if (comparableText(nodeTexts[position])) {
      unstamped += 1;
    }
  });
  return unstamped;
}

/**
 * How many descriptor paragraphs that DO have text the walk may look past
 * for a node's match. Paragraphs with no comparable text are looked past
 * for free — they can never match any node, and blank spacer lines and
 * image-only paragraphs come in runs. A paragraph that has text but did
 * not render recognizably is the bounded case: docx-preview 0.4.0 has no
 * `w:ruby` handler and drops the runs of a tracked move, so its `<p>` and
 * the reader's paragraph share no text at all. Three covers a small
 * cluster of those, while a repeated paragraph — a "Total" cell, a
 * recurring heading — four paragraphs further down stays out of reach and
 * cannot steal the walk, which would consume every real paragraph on the
 * way and stamp the wrong text.
 */
const PARAGRAPH_LOOKAHEAD = 3;

/**
 * The DOM→paragraph ordering rule, over text alone: which descriptor
 * paragraph each rendered node belongs to, or `null` for a node no
 * paragraph within the lookahead claims. The DOM stays in the adapter
 * above so the ordering can be driven by a test.
 *
 * An unmatchable node costs at most itself. The walk used to abandon the
 * whole document at the first one — one `w:ruby` paragraph left 18 of
 * review.docx's 28 rendered paragraphs unstamped, and an unstamped
 * paragraph cannot be highlighted, revealed by search, or commented on.
 */
export function planSequentialAssignment(
  nodeTexts: string[],
  paragraphTexts: string[],
): (number | null)[] {
  const paragraphs = paragraphTexts.map(comparableText);
  const plan: (number | null)[] = [];
  let paragraphIndex = 0;
  let accumulated = '';
  for (const rawText of nodeTexts) {
    const nodeText = comparableText(rawText);
    if (!nodeText) {
      plan.push(null);
      continue;
    }
    const match = findParagraph(paragraphs, paragraphIndex, nodeText);
    if (match === null) {
      // No paragraph in reach: leave the cursor where it is, so the next
      // node still meets the paragraph this one failed to claim.
      plan.push(null);
      continue;
    }
    if (match !== paragraphIndex) accumulated = '';
    paragraphIndex = match;
    plan.push(paragraphIndex);
    const paragraph = paragraphs[paragraphIndex];
    accumulated += nodeText;
    if (
      nodeText.includes(paragraph)
      || accumulated.includes(paragraph)
      || accumulated.length >= paragraph.length
    ) {
      paragraphIndex += 1;
      accumulated = '';
    }
  }
  return plan;
}

/**
 * A second, stricter look at the nodes the sequential walk left unstamped.
 * docx-preview draws nothing for a `w:ruby` phonetic guide or the runs of a
 * tracked move, so such a node shows only part of its paragraph and shares
 * too little text with it to match. Position can still name it. A gap is a
 * run of unstamped nodes between two stamped ones, or between one and the
 * start or end of the document; its paragraphs are those strictly between
 * the two stamped nodes' paragraphs (the walk only moves forward, so none
 * is claimed), or before the first or after the last.
 *
 * The gap's nodes that carry text and its paragraphs with text pair one to
 * one — but only when they are equal in number and every node reads as its
 * paragraph with some whole runs left out. When they differ in number, a
 * node with no text at all may be a paragraph the renderer drew none of: a
 * paragraph moved whole, whose every run is inside the move. Then every
 * node of the gap and every paragraph of the gap, blank ones included,
 * pair in order under the same conditions, and the empty nodes paired with
 * a paragraph that has text are stamped too; blank nodes stay as they are.
 * Anything less certain stays unstamped, because a wrong stamp comments on
 * text the user never selected.
 */
export function planGapAssignment(
  plan: (number | null)[],
  nodeTexts: string[],
  paragraphRuns: string[][],
): (number | null)[] {
  const result = [...plan];
  let previous = -1;
  for (let start = 0; start < plan.length;) {
    const stamped = plan[start];
    if (stamped !== null) {
      previous = stamped;
      start += 1;
      continue;
    }
    let end = start;
    while (end < plan.length && plan[end] === null) end += 1;
    const next = plan[end] ?? paragraphRuns.length;
    const nodes = Array.from({ length: end - start }, (_, offset) => start + offset);
    const paragraphs = Array.from({ length: Math.max(0, next - previous - 1) }, (_, offset) => previous + 1 + offset);
    const hasText = (index: number) => comparableText(paragraphRuns[index].join('')) !== '';
    const pairs = pairGap(
      nodes.filter((position) => comparableText(nodeTexts[position])),
      paragraphs.filter(hasText),
      nodeTexts,
      paragraphRuns,
    ) ?? pairGap(nodes, paragraphs, nodeTexts, paragraphRuns);
    pairs?.forEach(([position, index]) => { if (hasText(index)) result[position] = index; });
    start = end;
  }
  return result;
}

/** The nodes and paragraphs paired in order, or null unless they are equal
 *  in number and each node reads as its paragraph with whole runs left out. */
function pairGap(
  nodes: number[],
  paragraphs: number[],
  nodeTexts: string[],
  paragraphRuns: string[][],
): [number, number][] | null {
  if (nodes.length !== paragraphs.length) return null;
  const pairs = nodes.map((position, pair): [number, number] => [position, paragraphs[pair]]);
  return pairs.every(([position, index]) => readsAsRunsOf(nodeTexts[position], paragraphRuns[index])) ? pairs : null;
}

/** Whether a rendered node reads as these runs in order with some whole
 *  runs left out — what docx-preview draws of a paragraph whose phonetic
 *  guide, move or field code it has no handler for. An empty node reads as
 *  any paragraph (every run left out); a node with text never reads as a
 *  blank one. */
function readsAsRunsOf(nodeText: string, runs: string[]): boolean {
  let rest = comparableText(nodeText);
  for (const run of runs) {
    const text = comparableText(run);
    if (text && rest.startsWith(text)) rest = rest.slice(text.length);
  }
  return rest === '';
}

/** The first paragraph from `cursor` on whose text overlaps the node's,
 *  looking past at most `PARAGRAPH_LOOKAHEAD` paragraphs that have text. */
function findParagraph(paragraphs: string[], cursor: number, nodeText: string): number | null {
  let lookedPast = 0;
  for (let index = cursor; index < paragraphs.length; index += 1) {
    const paragraph = paragraphs[index];
    if (!paragraph) continue;
    if (textsOverlap(nodeText, paragraph)) return index;
    lookedPast += 1;
    if (lookedPast > PARAGRAPH_LOOKAHEAD) return null;
  }
  return null;
}

/**
 * The header and footer nodes `assignHeaderFooter` could not place, by text.
 * Headers and footers repeat their paragraphs on every page, so each node
 * is matched independently against every part of its kind: an unmatchable
 * one costs only itself, and the walk has no cursor to lose.
 */
function assignRepeated(nodes: HTMLElement[], paragraphs: DocxParagraph[]): number {
  let unstamped = 0;
  for (const node of nodes) {
    const nodeText = comparableText(paragraphOwnText(node));
    if (!nodeText) continue;
    const paragraph = paragraphs.find((candidate) => textsOverlap(nodeText, candidate.text));
    if (paragraph) markParagraph(node, paragraph);
    else unstamped += 1;
  }
  return unstamped;
}

function markParagraph(node: HTMLElement, paragraph: DocxParagraph): void {
  node.dataset.docxOrdinal = String(paragraph.ordinal);
  node.dataset.docxPart = paragraph.anchor.part;
  node.dataset.docxParagraphId = paragraph.anchor.paragraphId ?? '';
  node.dataset.docxBookmarks = paragraph.bookmarks.join('\u001f');
  if (paragraph.listLabel?.text != null) {
    node.dataset.docxListLabel = paragraph.listLabel.text;
    node.dataset.docxListSuffix = paragraph.listLabel.suffix;
  }
  if (paragraph.listLabel?.warning) node.title = paragraph.listLabel.warning;
}

const MOVE_KINDS: ReadonlySet<DocxChange['kind']> = new Set(['moved_from', 'moved_to']);
/** Elements docx-preview draws a plain text paragraph with. A paragraph
 *  holding anything else (a picture, a note mark, a field) is never
 *  redrawn: the model could not bring it back. */
const TEXT_MARKUP = new Set(['SPAN', 'A', 'INS', 'DEL', 'BR']);

function isMove(run: DocxRun): boolean {
  return run.change !== null && MOVE_KINDS.has(run.change.kind);
}

/**
 * docx-preview 0.4.0 has no handler for `w:moveFrom`/`w:moveTo`, so a
 * tracked move draws as a gap at both ends. A body paragraph is redrawn
 * from its descriptor runs only when the page shows exactly its text minus
 * the moved runs, so nothing the renderer did draw is lost. The redraw
 * keeps the paragraph element (its style and alignment) and bookmark
 * targets; run fonts, sizes and colours are approximate. It is marked
 * `data-docx-reconstructed` and never made typable. A paragraph holding
 * anything but text markup — a picture, a note mark, a field, or the
 * comment markers a comment's highlight is bound to — is not redrawn.
 *
 * Returns how many paragraphs were redrawn, and how many paragraphs with
 * moved text were not, in any part: their moved text is not on the page.
 *
 * A `w:ruby` phonetic guide is dropped the same way, but the descriptor
 * reads its guide and base as plain runs, indistinguishable from the field
 * codes docx-preview also (rightly) does not draw — so it is not redrawn.
 */
function reconstructMovedText(container: HTMLElement, paragraphs: DocxParagraph[]): { redrawn: number; undrawn: number } {
  let redrawn = 0;
  let undrawn = 0;
  let bodyNodes: Map<number, HTMLElement | null> | undefined;
  for (const paragraph of paragraphs) {
    if (paragraph.alternate?.branch === 'fallback' || !paragraph.runs.some((run) => run.text && isMove(run))) continue;
    if (paragraph.partKind !== 'main_document') {
      undrawn += 1;
      continue;
    }
    bodyNodes ??= indexBodyNodes(container);
    const node = bodyNodes.get(paragraph.ordinal);
    if (!node || !canRedraw(node, paragraph)) {
      undrawn += 1;
      continue;
    }
    const bookmarks = Array.from(node.querySelectorAll('[id]'));
    node.replaceChildren(...bookmarks, ...paragraph.runs.filter((run) => run.text).map((run) => runElement(node.ownerDocument, run)));
    node.dataset.docxReconstructed = 'true';
    redrawn += 1;
  }
  return { redrawn, undrawn };
}

/** A paragraph split across pages has no single redrawable node. */
function indexBodyNodes(container: HTMLElement): Map<number, HTMLElement | null> {
  const nodes = new Map<number, HTMLElement | null>();
  for (const node of container.querySelectorAll<HTMLElement>('article p[data-docx-ordinal]')) {
    const ordinal = Number(node.dataset.docxOrdinal);
    nodes.set(ordinal, nodes.has(ordinal) ? null : node);
  }
  return nodes;
}

/** Whether this node shows exactly the paragraph minus its moved runs, in plain text markup. */
function canRedraw(node: HTMLElement, paragraph: DocxParagraph): boolean {
  if (!Array.from(node.querySelectorAll('*')).every((element) => TEXT_MARKUP.has(element.tagName))) return false;
  if (node.ownerDocument.createTreeWalker(node, NodeFilter.SHOW_COMMENT).nextNode()) return false;
  const drawn = paragraph.runs.filter((run) => !isMove(run)).map((run) => run.text).join('');
  return renderedDocxText(node) === drawn;
}

/** One run as docx-preview would draw it, from the descriptor alone. */
function runElement(document: Document, run: DocxRun): HTMLElement {
  const span = document.createElement('span');
  run.text.split(/(\t|\n)/).forEach((token) => {
    if (token === '\t') {
      const tab = document.createElement('span');
      tab.className = 'glassdocx-tab-stop';
      tab.textContent = ' ';
      span.append(tab);
    } else if (token === '\n') {
      span.append(document.createElement('br'));
    } else if (token) {
      span.append(token);
    }
  });
  if (run.bold) span.style.fontWeight = 'bold';
  if (run.italic) span.style.fontStyle = 'italic';
  span.style.textDecorationLine = [run.underline && 'underline', run.strike && 'line-through'].filter(Boolean).join(' ');
  let element: HTMLElement = span;
  if (run.hyperlink) {
    const link = document.createElement('a');
    link.setAttribute('href', run.hyperlink);
    link.append(element);
    element = link;
  }
  if (run.change) {
    const change = document.createElement(changeTag(run.change.kind).toLowerCase());
    if (run.change.date) change.setAttribute('datetime', run.change.date);
    if (run.change.kind === 'moved_from') change.dataset.docxMove = 'from';
    if (run.change.kind === 'moved_to') change.dataset.docxMove = 'to';
    change.append(element);
    element = change;
  }
  return element;
}

function changeTag(kind: DocxChange['kind']): 'INS' | 'DEL' {
  return kind === 'inserted' || kind === 'moved_to' ? 'INS' : 'DEL';
}

/** How many author colours styles.css defines; a ninth author reuses the
 *  first colour and is told apart by the element's title. */
const AUTHOR_COLOURS = 8;

/**
 * Tell each rendered `<ins>`/`<del>` who made it: `data-docx-author-index`
 * (a colour slot, stable by the author's first appearance in the document)
 * and a title such as "Inserted by Editor, Sep 8, 2026".
 *
 * The descriptor, not docx-preview, names the author: each rendered
 * character is lined up with the paragraph's run text from both ends, and
 * an element is attributed only when every character that lines up, read
 * from either end, belongs to one tracked change of the element's kind.
 * Where the two texts cannot be lined up — a field code the page does not
 * show, a change with no text — the element keeps no author rather than a
 * guessed one.
 */
function markChangeAuthors(container: HTMLElement, paragraphs: DocxParagraph[]): void {
  const slots = new Map<string, number>();
  for (const paragraph of paragraphs) {
    for (const change of [...paragraph.runs.map((run) => run.change), paragraph.markChange]) {
      const author = authorName(change);
      if (author !== null && !slots.has(author)) slots.set(author, slots.size);
    }
  }
  if (!slots.size) return;
  let formatter: Intl.DateTimeFormat | undefined;
  const formatDate = (date: string) => {
    const parsed = new Date(date);
    if (Number.isNaN(parsed.getTime())) return date;
    // Keep the written day regardless of the reader's time zone.
    formatter ??= new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeZone: 'UTC' });
    return formatter.format(parsed);
  };
  const byOrdinal = new Map(paragraphs.map((paragraph) => [paragraph.ordinal, paragraph]));
  for (const node of Array.from(container.querySelectorAll<HTMLElement>('p[data-docx-ordinal]'))) {
    const paragraph = byOrdinal.get(Number(node.dataset.docxOrdinal));
    if (!paragraph || !node.querySelector('ins, del')) continue;
    for (const [element, change] of attributeChanges(node, paragraph.runs)) {
      element.dataset.docxAuthorIndex = String((slots.get(authorName(change) ?? '') ?? 0) % AUTHOR_COLOURS);
      element.title = describeChange(change, formatDate);
    }
  }
}

function authorName(change: DocxChange | null): string | null {
  return change ? change.author?.trim() ?? '' : null;
}

function attributeChanges(node: HTMLElement, runs: DocxRun[]): Map<HTMLElement, DocxChange> {
  // UTF-16 units on both sides, like every string index here.
  const model = runs.flatMap((run) => Array.from({ length: run.text.length }, () => run.change));
  const modelText = runs.map((run) => run.text).join('');
  const shownText = renderedDocxText(node);
  // Which rendered character each element owns; the innermost one wins, so
  // a deletion nested in an insertion owns its own characters.
  const owners: (HTMLElement | null)[] = new Array(shownText.length).fill(null);
  const elements = Array.from(node.querySelectorAll<HTMLElement>('ins, del')).filter((element) => element.closest('p') === node);
  for (const element of elements) {
    const before = node.ownerDocument.createRange();
    before.setStart(node, 0);
    before.setEndBefore(element);
    const start = renderedDocxText(before.cloneContents()).length;
    owners.fill(element, start, start + renderedDocxText(element).length);
  }
  const verdicts = [true, false].map((prefixFirst) => {
    const aligned = alignEnds(shownText, modelText, prefixFirst);
    const seen = new Map<HTMLElement, Set<string>>();
    owners.forEach((owner, position) => {
      const index = aligned[position];
      if (!owner || index < 0) return;
      const set = seen.get(owner) ?? new Set<string>();
      set.add(changeKey(model[index]));
      seen.set(owner, set);
    });
    return seen;
  });
  const attributed = new Map<HTMLElement, DocxChange>();
  for (const element of elements) {
    const [fromStart, fromEnd] = verdicts.map((seen) => [...(seen.get(element) ?? [])]);
    if (fromStart.length !== 1 || fromEnd.length !== 1 || fromStart[0] !== fromEnd[0]) continue;
    const change = model.find((candidate) => changeKey(candidate) === fromStart[0]);
    if (change && changeTag(change.kind) === element.tagName) attributed.set(element, change);
  }
  return attributed;
}

function changeKey(change: DocxChange | null): string {
  return change ? JSON.stringify([change.kind, change.author, change.date]) : '';
}

/** Rendered position → model position for the text the two share at each
 *  end (-1 elsewhere). `prefixFirst` decides which end claims characters
 *  both could: where the two disagree, the text is ambiguous there. */
function alignEnds(shown: string, model: string, prefixFirst: boolean): number[] {
  const aligned: number[] = new Array(shown.length).fill(-1);
  const limit = Math.min(shown.length, model.length);
  const common = (fromEnd: boolean, cap: number) => {
    let length = 0;
    while (length < cap && (fromEnd
      ? shown[shown.length - 1 - length] === model[model.length - 1 - length]
      : shown[length] === model[length])) length += 1;
    return length;
  };
  const prefix = prefixFirst ? common(false, limit) : common(false, limit - common(true, limit));
  const suffix = common(true, limit - prefix);
  for (let index = 0; index < prefix; index += 1) aligned[index] = index;
  for (let back = 1; back <= suffix; back += 1) aligned[shown.length - back] = model.length - back;
  return aligned;
}

const CHANGE_VERBS: Record<DocxChange['kind'], string> = {
  inserted: 'Inserted',
  deleted: 'Deleted',
  moved_from: 'Moved from here',
  moved_to: 'Moved here',
};

function describeChange(change: DocxChange, formatDate: (date: string) => string): string {
  const author = authorName(change);
  return `${CHANGE_VERBS[change.kind]}${author ? ` by ${author}` : ''}${change.date ? `, ${formatDate(change.date)}` : ''}`;
}

/** Whether a rendered node's text and a paragraph's text are the same
 *  paragraph — containment, or the shorter's prefix inside the LONGER. The
 *  prefix must be checked against the other string only: checked against
 *  both, it matched itself and any two 12+ character texts "overlapped",
 *  which stamped the page-2 paragraph with its predecessor's id. */
export function textsOverlap(left: string, right: string): boolean {
  const a = comparableText(left);
  const b = comparableText(right);
  if (!a || !b) return false;
  if (a.includes(b) || b.includes(a)) return true;
  const [shorter, longer] = a.length <= b.length ? [a, b] : [b, a];
  return shorter.length >= 12 && longer.includes(shorter.slice(0, 48));
}

/** Text for matching a rendered node to a descriptor paragraph. Whitespace
 *  is dropped entirely: docx-preview's `textContent` joins adjacent runs
 *  with no separator while a paragraph's text may carry one, and a
 *  single-space normalization left "improved.Open" ≠ "improved. Open". */
function comparableText(value: string): string {
  return value.replace(/\s+/g, '').toLocaleLowerCase();
}

function normalizeText(value: string): string {
  return value.replace(/\s+/g, ' ').trim().toLocaleLowerCase();
}

function escapeSelector(value: string): string {
  return window.CSS?.escape ? window.CSS.escape(value) : value.replace(/[^a-z0-9_-]/gi, '\\$&');
}

function safeDecodeURIComponent(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}
