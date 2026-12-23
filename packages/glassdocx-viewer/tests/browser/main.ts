import { GlassDocxViewerSession, docxCaretFont, type DocxStructureDecision, type GlassDocxEditing } from '@glasswork/glassdocx-viewer';
import type { DocxDescriptor, DocxImagePlacement, DocxViewMode } from '@glasswork/glassdocx/types';
import '@glasswork/glassdocx-viewer/styles.css';
import './styles.css';

declare global {
  interface Window { docxCaretFont: typeof docxCaretFont; GlassDocxViewerSession: typeof GlassDocxViewerSession; readDocx: (data: { descriptor: object; revision: object }, base64: string) => { descriptor: DocxDescriptor; source: Uint8Array } }
  interface Window { viewer: GlassDocxViewerSession; descriptor: DocxDescriptor; imagePlacements: DocxImagePlacement[]; externalUrls: string[]; editEvents: Record<string, unknown>[]; editing: GlassDocxEditing | null; structure: DocxStructureDecision; takesListLevel: boolean; takesHistory: boolean }
}
window.docxCaretFont = docxCaretFont;
window.GlassDocxViewerSession = GlassDocxViewerSession;
// This tiny host converts the Rust JSON wire's field spelling. The package
// accepts the typed semantic descriptor; it does not own transport or files.
function camel(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(camel);
  if (value !== null && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, child]) => [key.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase()), camel(child)]));
  return value;
}
/** A file a test saved, as a host would hand it to the session. */
function readDocx(data: { descriptor: object; revision: object }, base64: string): { descriptor: DocxDescriptor; source: Uint8Array } {
  return {
    descriptor: camel({ ...data.descriptor, revision: data.revision }) as DocxDescriptor,
    source: Uint8Array.from(atob(base64), (character) => character.charCodeAt(0)),
  };
}
window.readDocx = readDocx;
const filename = new URL(location.href).searchParams.get('fixture') ?? 'report.docx';
const [data, bytes] = await Promise.all([
  fetch(`/.test-fixtures/${filename}.json`).then((response) => response.json()),
  fetch(`/.test-fixtures/${filename}`).then((response) => response.arrayBuffer()),
]);
const descriptor = camel({ ...data.descriptor, revision: data.revision }) as DocxDescriptor;
if (new URL(location.href).searchParams.has('stale')) descriptor.revision.contentHash = '0'.repeat(64);
window.descriptor = descriptor;
// Where the core says the pictures are, as a host would pass them on.
window.imagePlacements = camel(data.image_placements ?? []) as DocxImagePlacement[];
window.externalUrls = [];
const status = document.querySelector<HTMLElement>('#status')!;
const viewer = await GlassDocxViewerSession.render(document.querySelector<HTMLElement>('#document')!, new Uint8Array(bytes), descriptor, {
  openExternalUrl: async (url) => { window.externalUrls.push(url); status.textContent = `External link: ${url}`; },
});
window.viewer = viewer;
// Editing is opt-in (`?edit`): the host here only records what the editor
// asked for, so a test can assert the intents without any core behind it.
window.editEvents = [];
window.structure = 'optimistic';
window.takesListLevel = true;
window.takesHistory = true;
const history = new URL(location.href).searchParams.has('history');
window.editing = new URL(location.href).searchParams.has('edit') ? viewer.enableEditing({
  onInput: () => window.editEvents.push({ type: 'input' }),
  onSplit: (target) => { window.editEvents.push({ type: 'split', ...target }); return window.structure; },
  onJoin: (target) => { window.editEvents.push({ type: 'join', ...target }); return window.structure; },
  onBlocked: (reason) => window.editEvents.push({ type: 'blocked', reason }),
  onDesync: (reason) => window.editEvents.push({ type: 'desync', reason }),
  onListLevel: (target) => { window.editEvents.push({ type: 'listLevel', ...target }); return window.takesListLevel; },
  onBreak: (target) => { window.editEvents.push({ type: 'break', ...target }); return window.structure; },
  // `?nospan` is a host that predates span replacement.
  onReplaceSpan: new URL(location.href).searchParams.has('nospan') ? undefined
    : (target) => { window.editEvents.push({ type: 'span', ...target }); return window.structure; },
  // `?history` is a host with its own undo (the reader's working version).
  onUndo: history ? (origin) => { window.editEvents.push({ type: 'undo', origin }); return window.takesHistory; } : undefined,
  onRedo: history ? (origin) => { window.editEvents.push({ type: 'redo', origin }); return window.takesHistory; } : undefined,
  // A host's capture takes what is typed, as its save timer would; `?nocapture`
  // is a host that predates it.
  onCapture: new URL(location.href).searchParams.has('nocapture') ? undefined
    : () => { window.editEvents.push({ type: 'capture', dirty: window.editing!.captureDirty() }); },
  // A host takes what is typed before a formatted paste, as the reader's
  // queue does; `?noformatted` is a host that predates it.
  onFormattedPaste: new URL(location.href).searchParams.has('noformatted') ? undefined
    : (target) => { window.editEvents.push({ type: 'formatted', ...target, dirty: window.editing!.captureDirty() }); return true; },
}) : null;
let page = 1;
let scale = 1;
let mode: DocxViewMode = 'continuous';
const pageCount = viewer.describePages().length;
function showPage() {
  viewer.setViewMode(mode, page);
  viewer.navigateToPage(page);
  document.querySelector('#page-status')!.textContent = `Page ${page} of ${pageCount}`;
  (document.querySelector('#previous') as HTMLButtonElement).disabled = page === 1;
  (document.querySelector('#next') as HTMLButtonElement).disabled = page === pageCount;
}
function setMode(next: DocxViewMode) {
  mode = next;
  document.querySelector('#single')!.setAttribute('aria-pressed', String(mode === 'single_page'));
  document.querySelector('#continuous')!.setAttribute('aria-pressed', String(mode === 'continuous'));
  showPage();
}
document.querySelector('#previous')!.addEventListener('click', () => { page = Math.max(1, page - 1); showPage(); });
document.querySelector('#next')!.addEventListener('click', () => { page = Math.min(pageCount, page + 1); showPage(); });
document.querySelector('#single')!.addEventListener('click', () => setMode('single_page'));
document.querySelector('#continuous')!.addEventListener('click', () => setMode('continuous'));
document.querySelector('#zoom-in')!.addEventListener('click', () => { scale = Math.min(4, scale + .25); viewer.setScale(scale); });
document.querySelector('#zoom-out')!.addEventListener('click', () => { scale = Math.max(.25, scale - .25); viewer.setScale(scale); });
document.querySelector('#dispose')!.addEventListener('click', () => { viewer.dispose(); status.textContent = 'Document closed'; });
showPage();
status.textContent = 'Document ready';
