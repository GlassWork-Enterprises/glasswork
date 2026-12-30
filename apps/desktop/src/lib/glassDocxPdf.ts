import type { DocxDescriptor } from '@glasswork/glassdocx/types';
import { GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';
import viewerCss from '@glasswork/glassdocx-viewer/styles.css?inline';

export interface DocxPdfPage {
  width_points: number;
  height_points: number;
}

export interface DocxPdfPrepared {
  /** A self-contained fragment. The host adds its own restrictive CSP. */
  html: string;
  pages: DocxPdfPage[];
  expected_text: string[];
}

const MAX_HTML_BYTES = 64 * 1024 * 1024;
const MAX_PAGES = 512;
// Keep this policy in the initial document, before the renderer inserts a
// single source image or stylesheet. Host printing adds the same restriction.
const CSP = "default-src 'none'; img-src data:; font-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

/** Prepare from saved bytes, never the interactive DOM (which may contain
 * unsaved typing, hidden pages, search marks, or zoom). Chromium paginates long
 * sections naturally; declared page sizes and breaks remain explicit. */
export async function prepareDocxPdf(source: Uint8Array, descriptor: DocxDescriptor): Promise<DocxPdfPrepared> {
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-same-origin');
  frame.setAttribute('aria-hidden', 'true');
  frame.style.cssText = 'position:fixed;left:-100000px;top:0;width:1600px;height:1200px;visibility:hidden;pointer-events:none;border:0';
  frame.srcdoc = `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="${CSP}"></head><body></body></html>`;
  let viewer: GlassDocxViewerSession | null = null;
  try {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Could not prepare the document for PDF export.')), 10000);
      frame.onload = () => { clearTimeout(timer); resolve(); };
      document.body.append(frame);
    });
    const owner = frame.contentDocument;
    const view = frame.contentWindow;
    if (!owner || !view) throw new Error('Could not prepare the document for PDF export.');
    const style = owner.createElement('style');
    style.textContent = viewerCss;
    owner.head.append(style);
    const host = owner.createElement('div');
    host.className = 'glass-docx-render-root glass-docx-no-markup';
    owner.body.append(host);
    viewer = await GlassDocxViewerSession.render(host, source, descriptor, { openExternalUrl: async () => undefined });
    if (!viewer.renderEvidence().revisionMatches) throw new Error('The saved document changed before export. Reload it and try again.');
    return prepareRenderedDocxPdf(host, (element) => view.getComputedStyle(element));
  } finally {
    viewer?.dispose();
    frame.remove();
  }
}

/** Export preparation is separately exercised with real DOM/browser tests. */
export function prepareRenderedDocxPdf(host: HTMLElement, computed: (element: Element) => CSSStyleDeclaration): DocxPdfPrepared {
  const root = host.cloneNode(true) as HTMLElement;
  root.className = 'glass-docx-print glass-docx-no-markup';
  root.removeAttribute('style');
  root.querySelectorAll('script,meta,link,base,iframe,object,embed,form,input,button,audio,video,del,.glassdocx-comment-ref,.glassdocx-comment-popover').forEach((node) => node.remove());
  // The viewer constructs inline picture DIVs inside paragraph SPANs via
  // DOM calls. Serializing and reparsing that invalid HTML closes the P,
  // introducing empty paragraphs and extra printed pages. An inline SPAN
  // preserves the exact picture geometry and remains valid paragraph HTML.
  for (const wrapper of Array.from(root.querySelectorAll<HTMLElement>('p div')).reverse()) {
    if (wrapper.querySelector('p,table,section,article,div')) continue;
    const inline = root.ownerDocument.createElement('span');
    for (const attribute of Array.from(wrapper.attributes)) inline.setAttribute(attribute.name, attribute.value);
    inline.replaceChildren(...wrapper.childNodes);
    wrapper.replaceWith(inline);
  }
  for (const node of root.querySelectorAll<HTMLElement>('*')) {
    for (const attribute of Array.from(node.attributes)) {
      if (/^on/i.test(attribute.name) || attribute.name === 'contenteditable' || attribute.name === 'tabindex') node.removeAttribute(attribute.name);
    }
    node.classList.remove('glass-docx-anchor-highlight');
  }
  const originals = Array.from(host.querySelectorAll<HTMLElement>('section.glassdocx'));
  const sections = Array.from(root.querySelectorAll<HTMLElement>('section.glassdocx'));
  if (sections.length === 0 || sections.length > MAX_PAGES) throw new Error(`PDF export requires between 1 and ${MAX_PAGES} document sections.`);
  let pageCss = '';
  const pages = sections.map((section, index) => {
    const sourceStyle = computed(originals[index]);
    const width = parseFloat(sourceStyle.width) * 0.75;
    const height = parseFloat(sourceStyle.minHeight) * 0.75;
    if (![width, height].every((value) => Number.isFinite(value) && value > 0 && value <= 14400)) throw new Error(`Page ${index + 1} has no supported paper size.`);
    const margins = ['paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft'] as const;
    const marginPoints = margins.map((side) => parseFloat(sourceStyle[side]) * 0.75 || 0);
    const padding = [0, 0];
    for (const [position, kind] of (['header', 'footer'] as const).entries()) {
      const original = originals[index].querySelector<HTMLElement>(`:scope > ${kind}`);
      const part = section.querySelector<HTMLElement>(`:scope > ${kind}`);
      if (!original || !part) continue;
      const partStyle = computed(original);
      const offset = parseFloat(partStyle[kind === 'header' ? 'marginTop' : 'marginBottom']) * 0.75 || 0;
      const side = position === 0 ? 0 : 2;
      // Include the authored header/footer band in the printable area, then
      // restore the body's inset as section padding. Negative coordinates
      // outside @page's content area can move a header onto the prior page
      // or strand a footer on an otherwise empty page in Chromium.
      padding[position] = Math.min(marginPoints[side], Math.max(0, -offset));
      marginPoints[side] -= padding[position];
      // A logo or table can exceed the nominal band. Reserve its rendered
      // height so the body never paints underneath the header or footer.
      padding[position] = Math.max(padding[position], parseFloat(partStyle.height) * 0.75 || 0);
      part.style.position = 'absolute';
      part.style[kind === 'header' ? 'top' : 'bottom'] = '0';
      part.style.left = '0';
      part.style.right = '0';
      part.style.margin = '0';
      part.style.minHeight = '0';
    }
    const margin = marginPoints.map((points) => `${points}pt`).join(' ');
    pageCss += `@page docx${index}{size:${width}pt ${height}pt;margin:${margin}}`;
    section.hidden = false;
    // Leave one CSS pixel for Chromium's paper-unit rounding; an exact
    // full-page min-height can otherwise create an empty trailing page.
    section.style.cssText += `;page:docx${index};position:relative;width:auto;min-height:${Math.max(0, height - marginPoints[0] - marginPoints[2] - 0.75)}pt;height:auto;padding:${padding[0]}pt 0 ${padding[1]}pt;margin:0;display:flex;flex-direction:column;overflow:visible;contain:none;content-visibility:visible;contain-intrinsic-size:none;break-after:${index + 1 === sections.length ? 'auto' : 'page'}`;
    return { width_points: width, height_points: height };
  });
  const expected_text = Array.from(root.querySelectorAll<HTMLElement>('p')).flatMap((node) => {
    if (!node.querySelector('p')) return [node.textContent?.trim() ?? ''];
    // A paragraph may own a floating text box with paragraphs of its own.
    // Its text is visually interleaved; verify the outer runs individually
    // and the inner paragraphs in their own turn instead of inventing one
    // contiguous reading order around the box.
    const walker = node.ownerDocument.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    const parts: string[] = [];
    let text: Node | null;
    while ((text = walker.nextNode())) {
      if (text.parentElement?.closest('p') === node) parts.push(text.textContent?.trim() ?? '');
    }
    return parts;
  }).filter(Boolean);
  // Keep target-engine print rules in raw CSS: WebKit drops unsupported
  // inline declarations while preparing HTML for Chromium. Note wrapper
  // margins are browser defaults, not authored paragraph spacing; leaving
  // them in can strand a footnote/footer on an otherwise empty extra page.
  // Disable automatic line-end hyphenation. Chromium exposes discretionary
  // hyphens as real characters to PDFium, breaking saved-text verification.
  const printCss = `${viewerCss}\n${pageCss}\nhtml,body{margin:0;padding:0} .glass-docx-print section.glassdocx *{hyphens:none!important} .glass-docx-print{display:block;color:black;background:white;zoom:1} .glass-docx-print section.glassdocx{box-shadow:none;box-decoration-break:clone;print-color-adjust:exact;-webkit-print-color-adjust:exact} .glass-docx-print section.glassdocx>article{margin-bottom:auto} .glass-docx-print .glass-docx-notes{margin-top:0;margin-bottom:0} .glass-docx-print .glassdocx ins{color:inherit;text-decoration:none} .glass-docx-print table{break-inside:auto} .glass-docx-print tr{break-inside:avoid}`;
  // Escape the HTML raw-text terminator before putting CSS in a style tag.
  const html = `<style>${printCss.replace(/<\/style/gi, '<\\/style')}</style>${root.outerHTML}`;
  if (new TextEncoder().encode(html).byteLength > MAX_HTML_BYTES) throw new Error('The rendered document exceeds the 64 MB PDF export limit.');
  return { html, pages, expected_text };
}
