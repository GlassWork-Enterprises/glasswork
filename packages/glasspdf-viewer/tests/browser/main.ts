// A minimal host for the viewer helpers: it lays pages out the way
// GlassWork's PDF reader does (a page box sized to the view-rotated page, a
// centred frame CSS-rotated inside it, the core's raster, and transparent
// text, link and annotation boxes placed with positionPdfBox), from the real
// core's JSON and PNGs that scripts/prepare-fixtures.mjs wrote for the
// document `?doc=` names (`linked` by default, or `rotated`). It converts
// the Rust wire's spelling with the public @glasswork/glasspdf/wire mappers.
import {
  fromWirePageContent,
  fromWirePageDescriptor,
  type WirePdfPageContent,
  type WirePdfPageDescriptor,
} from '@glasswork/glasspdf/wire';
import type { PdfPageContent, PdfPageDescriptor } from '@glasswork/glasspdf/types';
import {
  pdfPointFromClient,
  positionPdfBox,
  selectedPageRects,
  spanBboxAttribute,
  textSpanStyle,
  type PdfRect,
  type PdfTextSelection,
  type PdfViewRotation,
} from '@glasswork/glasspdf-viewer';
import { rotatedPageSize, type PositionedBox } from '@glasswork/paged-surface';

export interface RasterSample {
  /** Mean red, green and blue over the box's inner half. */
  mean: [number, number, number];
  /** Darkest luma anywhere in the box; 255 when the box holds no pixel. */
  minLuma: number;
}

export interface Harness {
  pages: PdfPageDescriptor[];
  contents: PdfPageContent[];
  layout(scale: number, rotation: PdfViewRotation): void;
  selection(): PdfTextSelection | null;
  clicks: Array<{ pageNumber: number; point: [number, number] | null }>;
  /** The core's raster under a user-space rect placed by positionPdfBox. */
  sample(pageNumber: number, rect: PdfRect): RasterSample;
}

declare global {
  interface Window { harness: Harness }
}

const fixture = (name: string) => fetch(`/.test-fixtures/${name}`).then((response) => {
  if (!response.ok) throw new Error(`Missing fixture ${name}: run scripts/prepare-fixtures.mjs`);
  return response;
});
const doc = new URLSearchParams(location.search).get('doc') ?? 'linked';
const inspected = await fixture(`${doc}.json`).then((response) => response.json() as Promise<{ pages: WirePdfPageDescriptor[] }>);
const pages = inspected.pages.map(fromWirePageDescriptor);
const contents = await Promise.all(pages.map((page) =>
  fixture(`${doc}-page-${page.pageNumber}.json`).then(async (response) => fromWirePageContent(await response.json() as WirePdfPageContent))));
const rasters = await Promise.all(pages.map(async (page) => {
  const image = await createImageBitmap(await (await fixture(`${doc}-page-${page.pageNumber}.png`)).blob());
  const canvas = new OffscreenCanvas(image.width, image.height);
  const context = canvas.getContext('2d')!;
  context.drawImage(image, 0, 0);
  return { url: URL.createObjectURL(await canvas.convertToBlob()), data: context.getImageData(0, 0, image.width, image.height) };
}));

const container = document.querySelector<HTMLElement>('#pages')!;
const clicks: Harness['clicks'] = [];

function place(element: HTMLElement, box: PositionedBox) {
  element.style.left = `${box.leftPercent}%`;
  element.style.top = `${box.topPercent}%`;
  element.style.width = `${box.widthPercent}%`;
  element.style.height = `${box.heightPercent}%`;
}

function layout(scale: number, rotation: PdfViewRotation) {
  container.replaceChildren();
  pages.forEach((page, index) => {
    const content = contents[index];
    const rotated = rotatedPageSize(page, rotation, scale);
    const baseWidth = page.widthPoints * scale;
    const baseHeight = page.heightPoints * scale;
    const section = document.createElement('section');
    section.className = 'page';
    section.dataset.pageNumber = String(page.pageNumber);
    section.style.width = `${rotated.width}px`;
    section.style.height = `${rotated.height}px`;
    section.addEventListener('click', (event) => {
      if (getSelection()?.isCollapsed === false) return;
      clicks.push({
        pageNumber: page.pageNumber,
        point: pdfPointFromClient(event, section.getBoundingClientRect(), page, scale, rotation),
      });
    });
    const frame = document.createElement('div');
    frame.className = 'frame';
    frame.style.width = `${baseWidth}px`;
    frame.style.height = `${baseHeight}px`;
    frame.style.transform = `translate(-50%, -50%) rotate(${rotation}deg)`;
    const image = document.createElement('img');
    image.className = 'raster';
    image.src = rasters[index].url;
    image.alt = `Page ${page.pageNumber}`;
    image.draggable = false;
    frame.append(image);
    for (const span of content.textSpans) {
      const element = document.createElement('span');
      element.className = 'text-span';
      element.setAttribute('data-bbox', spanBboxAttribute(span.bbox));
      element.textContent = span.text;
      place(element, positionPdfBox(span.bbox, page));
      Object.assign(element.style, textSpanStyle(span.bbox, page, scale));
      frame.append(element);
    }
    content.links.forEach((link, linkIndex) => {
      const element = document.createElement('div');
      element.className = 'box link';
      element.dataset.linkIndex = String(linkIndex);
      place(element, positionPdfBox(link.bbox, page));
      frame.append(element);
    });
    for (const annotation of content.annotations.filter((entry) => entry.kind !== 'link' && entry.kind !== 'widget')) {
      const element = document.createElement('div');
      element.className = 'box annotation';
      element.dataset.kind = annotation.kind;
      place(element, positionPdfBox(annotation.rect, page));
      frame.append(element);
    }
    section.append(frame);
    container.append(section);
  });
}

function sample(pageNumber: number, rect: PdfRect): RasterSample {
  const box = positionPdfBox(rect, pages[pageNumber - 1]);
  const { data } = rasters[pageNumber - 1];
  const x0 = Math.max(0, Math.floor((box.leftPercent / 100) * data.width));
  const y0 = Math.max(0, Math.floor((box.topPercent / 100) * data.height));
  const x1 = Math.min(data.width, Math.ceil(((box.leftPercent + box.widthPercent) / 100) * data.width));
  const y1 = Math.min(data.height, Math.ceil(((box.topPercent + box.heightPercent) / 100) * data.height));
  const pixel = (x: number, y: number) => data.data.subarray((y * data.width + x) * 4, (y * data.width + x) * 4 + 3);
  let minLuma = 255;
  for (let y = y0; y < y1; y += 1) {
    for (let x = x0; x < x1; x += 1) {
      const [r, g, b] = pixel(x, y);
      minLuma = Math.min(minLuma, 0.299 * r + 0.587 * g + 0.114 * b);
    }
  }
  const sum = [0, 0, 0];
  let count = 0;
  const insetX = Math.floor((x1 - x0) / 4);
  const insetY = Math.floor((y1 - y0) / 4);
  for (let y = y0 + insetY; y < y1 - insetY; y += 1) {
    for (let x = x0 + insetX; x < x1 - insetX; x += 1) {
      pixel(x, y).forEach((channel, at) => { sum[at] += channel; });
      count += 1;
    }
  }
  const mean = sum.map((total) => (count ? total / count : 255)) as [number, number, number];
  return { mean, minLuma };
}

window.harness = {
  pages,
  contents,
  layout,
  selection: () => selectedPageRects(getSelection()!, container.querySelectorAll('.text-span')),
  clicks,
  sample,
};
layout(1, 0);
document.body.dataset.ready = 'true';
