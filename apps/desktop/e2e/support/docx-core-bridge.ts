import { execFile, execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdtempSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { basename, dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { assertFreshCli } from './core-cli';
import { zipPart } from './slides-core-bridge';

/**
 * The REAL GlassDocx core behind the e2e IPC mock.
 *
 * The default docx mock answers from constants, which can prove what the
 * reader SENDS but not that a document comes out right. This bridge runs the
 * `glassdocx` CLI (the same retained core the desktop links) over a scratch
 * copy of a corpus fixture, so a spec can type into the real reader and then
 * read the saved file back through the core.
 *
 * Only the host's file POLICY is restated here — fork the next `_vNN` once,
 * then save into it, keeping each save's bytes for undo and redo — and that
 * policy has its own Rust tests in `commands/glass_docx.rs`. Every document
 * behaviour is the core's. Every other `glass_docx_*` command refuses as
 * "not bridged" (see `docxCoreHandlers`), so a spec that reaches one fails
 * instead of mixing the default mock's constants with the real file.
 *
 * The app's commands run the core in a child process, never synchronously:
 * the bridge lives in the Playwright worker that sends the keys, and a
 * blocked worker holds keys back for seconds under load, so a test would
 * type more slowly than any user and hide every race between typing and a
 * save in flight. They run one at a time, in the order they arrive. What a
 * test reads itself (`inspect`, `sha`, `part`) stays synchronous.
 */
const here = dirname(fileURLToPath(import.meta.url));
const sdk = resolve(here, '../../../../packages/glassdocx');
const execFileAsync = promisify(execFile);

export interface DocxCoreBridge {
  url: string;
  /** Scratch copy of the fixture: the document the reader is asked to open. */
  sourcePath: string;
  /** A small PNG beside it, for a spec to pick in the file chooser. */
  imagePath: string;
  /** One part of a saved package, as text. */
  part(path: string, name: string): string;
  /** What the core reads in a file on disk now. */
  inspect(path: string): { descriptor: { paragraphs: CoreParagraph[]; structure: Record<string, number | boolean> }; revision: CoreRevision; image_placements: CorePlacement[] | null; sections: CoreSection[] | null };
  sha(path: string): string;
  close(): Promise<void>;
}

interface CoreRevision { byte_size: number; content_hash: string }
interface CoreParagraph { text: string; ordinal: number; style_id: string | null; runs: { text: string; bold: boolean; change: unknown }[]; mark_change: unknown }
interface CoreAxis { relative_from: string | null; offset_twips: number | null; align: string | null }
interface CorePlacement {
  placement_index: number;
  anchor: { part: string; paragraph_id: string | null };
  paragraph_ordinal: number;
  paragraph_image_only: boolean;
  kind: 'inline' | 'floating';
  alt_text: string | null;
  media: { content_hash: string } | null;
  geometry: { edit_size_twips: { width_twips: number; height_twips: number } | null };
  position: { horizontal: CoreAxis; vertical: CoreAxis } | null;
}

interface CoreSlot { variant: 'default' | 'first' | 'even'; shown: boolean; part: string | null; inherited_from: number | null; replaceable: boolean; text: string }
interface CoreSection {
  ordinal: number; title_page: boolean; headers: CoreSlot[]; footers: CoreSlot[];
  start: string; first_paragraph_ordinal: number | null; last_paragraph_ordinal: number | null; page: { orientation?: string };
}

/** One of the core's image size limits, read from its source. */
function imageLimit(name: string): number {
  const source = readFileSync(join(sdk, 'crates/glassdocx-core/src/glass_docx/create_images.rs'), 'utf8');
  const value = source.match(new RegExp(`pub const ${name}: u32 = (\\d+);`))?.[1];
  if (!value) throw new Error(`create_images.rs no longer declares ${name}`);
  return Number(value);
}

/** What the host builds from a picked PNG, whose own header gives its
 *  pixels: `DocxImageSpec::fitted`, or with `frameWidth` (the picture it
 *  replaces) `fitted_within`; `header` adds `within_header`. */
function imageSpec(path: string, altText: string, { frameWidth, header }: { frameWidth?: number; header?: boolean } = {}) {
  const bytes = readFileSync(path);
  const pixels = { width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
  const [maxWidth, maxHeight] = [imageLimit('MAX_CREATE_IMAGE_WIDTH_TWIPS'), imageLimit('MAX_CREATE_IMAGE_HEIGHT_TWIPS')];
  // 96 pixels to the inch, or as wide as the old picture and as tall as the
  // new one's shape makes it; then down, never up, to the text column and page.
  const natural = frameWidth === undefined ? pixels.width * 15 : Math.min(frameWidth, maxWidth);
  const tall = natural * (pixels.height / pixels.width);
  const scale = Math.min(maxWidth / natural, maxHeight / tall, 1);
  let [width, height] = [Math.max(1, Math.round(natural * scale)), Math.max(1, Math.round(tall * scale))];
  const maxHeader = imageLimit('MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS');
  if (header && height > maxHeader) {
    [width, height] = [Math.max(1, Math.round(width * (maxHeader / height))), maxHeader];
  }
  return { bytes: [...bytes], format: 'png', width_twips: width, height_twips: height, alt_text: altText };
}

let builtCli: string | null = null;

/** An override must describe this checkout's contract and be newer than the
 * source it replaces. Record its hash so a real-file run is reproducible. */
function checkedCli(cli: string): string {
  const expected = Number(readFileSync(join(sdk, 'crates/glassdocx-agent/src/lib.rs'), 'utf8')
    .match(/pub const CONTRACT_VERSION: u32 = (\d+);/)?.[1]);
  const version = JSON.parse(execFileSync(cli, ['version'], { encoding: 'utf8' }));
  assertFreshCli(cli, 'GLASSDOCX_CLI', 'glassdocx',
    ['glass-opc', 'glass-tabular', 'glassdocx-core', 'glassdocx-agent', 'glassdocx-cli'].map((name) => `glassdocx/crates/${name}`));
  if (version.contract_version !== expected) {
    throw new Error(`Stale GlassDocx CLI ${cli}: contract ${version.contract_version}, checkout ${expected}. Build glassdocx-cli from this checkout before setting GLASSDOCX_CLI.`);
  }
  console.info(`GlassDocx CLI ${JSON.stringify({ path: cli, ...version, sha256: createHash('sha256').update(readFileSync(cli)).digest('hex') })}`);
  return cli;
}

/** The `glassdocx` binary, built ONCE per worker. Cargo takes a lock on the
 *  target directory, so building per test queued every test behind any other
 *  build on the machine — a suite that passed in 12 s alone timed out beside
 *  a `cargo test`. `GLASSDOCX_CLI` names a prebuilt binary and skips cargo. */
function buildCli(): string {
  if (builtCli) return builtCli;
  if (process.env.GLASSDOCX_CLI) {
    if (!existsSync(process.env.GLASSDOCX_CLI)) throw new Error(`GLASSDOCX_CLI does not exist: ${process.env.GLASSDOCX_CLI}`);
    return (builtCli = checkedCli(process.env.GLASSDOCX_CLI));
  }
  const cargo = process.env.CARGO ?? join(homedir(), '.cargo', 'bin', process.platform === 'win32' ? 'cargo.exe' : 'cargo');
  const manifest = join(sdk, 'Cargo.toml');
  execFileSync(cargo, ['build', '--locked', '--quiet', '--manifest-path', manifest, '--bin', 'glassdocx'], { stdio: 'inherit' });
  const metadata = JSON.parse(execFileSync(cargo, ['metadata', '--locked', '--no-deps', '--format-version', '1', '--manifest-path', manifest], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
  return (builtCli = checkedCli(join(metadata.target_directory, 'debug', process.platform === 'win32' ? 'glassdocx.exe' : 'glassdocx')));
}

export async function startDocxCoreBridge(fixture: string): Promise<DocxCoreBridge> {
  const cli = buildCli();
  const dir = mkdtempSync(join(tmpdir(), 'glassdocx-e2e-'));
  // A corpus fixture by its name there, which may sit in a subfolder
  // (`native-word/…`; the copy does not), or any document by absolute path.
  const sourcePath = join(dir, basename(fixture));
  copyFileSync(resolve(sdk, 'crates/glassdocx-core/fixtures/docx', fixture), sourcePath);
  /** Each forked working version's saves, oldest first (the file it was
   *  forked from, then every save), and which one the file holds: the
   *  host's undo history (`glass_docx_history.rs`), unbounded here. A save
   *  is named by an id no other save repeats, as the host names it. */
  type Save = { id: number; bytes: Buffer };
  type History = { saves: Save[]; at: number };
  const histories = new Map<string, History>();
  let nextSave = 1;
  const saveOf = (bytes: Buffer): Save => ({ id: nextSave++, bytes });

  const sha = (path: string) => createHash('sha256').update(readFileSync(path)).digest('hex');
  const inspect = (path: string) => JSON.parse(execFileSync(cli, ['inspect', path], { encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 }));
  const inspectAsync = async (path: string) => JSON.parse((await execFileAsync(cli, ['inspect', path], { encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 })).stdout);
  const fileRevision = (path: string, revision: CoreRevision) => ({ ...revision, modified_millis: Math.round(statSync(path).mtimeMs) });
  const coreRevision = (bytes: Buffer): CoreRevision => ({ byte_size: bytes.length, content_hash: createHash('sha256').update(bytes).digest('hex') });
  /** The host's `history_of`: `save` only while the file, read as
   *  `contentHash`, holds the current save. */
  const historyOf = (path: string, contentHash: string) => {
    const history = histories.get(path);
    const current = history?.saves[history.at];
    return {
      can_undo: Boolean(history && history.at > 0),
      can_redo: Boolean(history && history.at + 1 < history.saves.length),
      save: current && coreRevision(current.bytes).content_hash === contentHash ? current.id : null,
    };
  };
  /** A new save: redo is gone. */
  const push = (history: History, bytes: Buffer) => {
    history.saves.splice(history.at + 1);
    history.saves.push(saveOf(bytes));
    history.at = history.saves.length - 1;
  };
  /** The host's `adopt`: bytes the history does not hold now (another
   *  program's save) become a step of their own. */
  const adopt = (history: History, bytes: Buffer) => {
    if (!history.saves[history.at].bytes.equals(bytes)) push(history, bytes);
  };
  /** The host's `restore`: only a forked working version still holding
   *  exactly `expected` is written, with an earlier (or later) save. */
  const restore = (path: string, expected: CoreRevision, before: number | null | undefined, direction: 'undo' | 'redo') => {
    requireFile(path);
    const history = histories.get(path);
    if (!history) throw new Error('this document is not a version the reader is editing in this session, so it has no undo history; use Versions to go back');
    const onDisk = readFileSync(path);
    const from = coreRevision(onDisk);
    if (from.content_hash !== expected.content_hash) throw new Error('the document changed on disk since the reader last saved it; nothing was written — reload it and retry');
    adopt(history, onDisk);
    let target: number;
    if (direction === 'redo') {
      if (history.at + 1 >= history.saves.length) throw new Error('there is nothing to redo');
      target = history.at + 1;
    } else {
      let start = history.at;
      if (before != null) {
        start = history.saves.slice(0, history.at + 1).findIndex((save) => save.id === before);
        if (start < 0) throw new Error("the save to undo past is no longer in this document's undo history; use Versions to go back further");
      }
      if (start === 0) throw new Error('there is nothing further to undo in this editing session');
      target = start - 1;
    }
    const restored = history.saves[target].bytes;
    writeFileSync(path, restored);
    history.at = target;
    const to = coreRevision(restored);
    return { output_path: path, revision: fileRevision(path, to), from_revision: from, to_revision: to, history: historyOf(path, to.content_hash) };
  };
  const requireFile = (path: string) => {
    if (!existsSync(path)) throw new Error(`DOCX/DOCM file does not exist: ${path}`);
  };
  const nextVersion = (path: string) => {
    const extension = extname(path);
    const stem = basename(path, extension).replace(/_v\d+$/, '');
    for (let number = 2; ; number += 1) {
      const candidate = join(dirname(path), `${stem}_v${String(number).padStart(2, '0')}${extension}`);
      if (!existsSync(candidate)) return candidate;
    }
  };

  /** The host's save policy, shared by every command that applies an edit. */
  const applyTransaction = async (path: string, transaction: any, save: string | undefined) => {
    requireFile(path);
    if (!transaction.base_revision) throw new Error('glass_docx_apply requires base_revision');
    const stamped = { ...transaction, author: transaction.author ?? 'e2e-user', date: transaction.date ?? '2026-09-19T00:00:00Z' };
    const transactionPath = join(dir, `.transaction-${Date.now()}-${Math.random().toString(16).slice(2)}.json`);
    const staged = `${transactionPath}.docx`;
    writeFileSync(transactionPath, JSON.stringify(stamped));
    try {
      let applied: { receipt: any };
      try {
        applied = JSON.parse((await execFileAsync(cli, ['apply', path, transactionPath, staged], { encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 })).stdout);
      } catch (error) {
        const stderr = String((error as { stderr?: unknown }).stderr ?? '').trim();
        throw new Error(stderr.replace(/^error:\s*/i, '') || (error as Error).message);
      }
      if (!applied.receipt.verification.passed) {
        return { output_path: null, saved_in_place: false, revision: null, transaction: stamped, receipt: applied.receipt };
      }
      const history = save === 'working_version' ? histories.get(path) : undefined;
      const inPlace = Boolean(history);
      const output = inPlace ? path : nextVersion(path);
      const read = readFileSync(path);
      renameSync(staged, output);
      const written = readFileSync(output);
      if (history) {
        adopt(history, read);
        push(history, written);
      } else if (save === 'working_version') {
        histories.set(output, { saves: [saveOf(read), saveOf(written)], at: 1 });
      }
      return {
        output_path: output,
        saved_in_place: inPlace,
        revision: fileRevision(output, applied.receipt.output_revision),
        transaction: stamped,
        receipt: applied.receipt,
      };
    } finally {
      rmSync(transactionPath, { force: true });
      rmSync(staged, { force: true });
    }
  };

  const commands: Record<string, (request: any) => unknown> = {
    glass_docx_open: async ({ path }) => {
      requireFile(path);
      const { descriptor, revision, image_placements, sections } = await inspectAsync(path);
      return {
        ...descriptor,
        image_placements,
        sections,
        history: historyOf(path, revision.content_hash),
        path,
        revision: fileRevision(path, revision),
        reader_compatibility: { renderer: 'docx_preview_0_4', pagination: 'source_declared_breaks', fidelity_warnings: ['Microsoft Word may paginate differently.'] },
        preferred_external_app: null,
      };
    },
    glass_docx_read_source: ({ path }) => {
      requireFile(path);
      return readFileSync(path);
    },
    glass_docx_file_status: ({ path, expected_revision }) => {
      if (!existsSync(path)) return { status: 'missing', current_revision: null };
      const current = fileRevision(path, { byte_size: statSync(path).size, content_hash: sha(path) });
      return { status: current.content_hash === expected_revision.content_hash ? 'unchanged' : 'changed', current_revision: current };
    },
    glass_docx_apply: ({ path, transaction, save }) => applyTransaction(path, transaction, save),
    glass_docx_undo: ({ path, expected_revision, before }) => restore(path, expected_revision, before, 'undo'),
    glass_docx_redo: ({ path, expected_revision }) => restore(path, expected_revision, null, 'redo'),
    // The host reads the image file and sizes it (`imageSpec`); a picture
    // placed in a header or footer is scaled to a header's height.
    glass_docx_insert_image: async ({ path, base_revision, after, before, image_path, alt_text, track_changes, save }) => {
      const placed = (after ?? before) as { part?: string } | null | undefined;
      const response = await applyTransaction(path, {
        base_revision, track_changes: track_changes ?? false, author: null,
        edits: [{
          op: 'insert_image', after, ...(before ? { before } : {}),
          image: imageSpec(image_path, alt_text, { header: Boolean(placed && placed.part !== 'word/document.xml') }),
        }],
      }, save) as { transaction: { edits: { image: { bytes: number[] } }[] } };
      // As the host does: the pixels stay out of what the ledger records.
      response.transaction.edits[0].image.bytes = [];
      return response;
    },
    // As the host does: find the placement in the file as it is now, in the
    // anchored paragraph, and swap it by index, as wide as the old one.
    glass_docx_replace_image: async ({ path, base_revision, anchor, placement_index, image_path, alt_text, track_changes, save }) => {
      requireFile(path);
      const placement = (((await inspectAsync(path)).image_placements ?? []) as CorePlacement[])[placement_index];
      if (!placement || placement.anchor.part !== anchor.part || placement.anchor.paragraph_id !== anchor.paragraph_id) {
        throw new Error('that picture is not in that paragraph in the saved document');
      }
      const response = await applyTransaction(path, {
        base_revision, track_changes: track_changes ?? false, author: null,
        edits: [{ op: 'replace_image', anchor, placement_index, image: imageSpec(image_path, alt_text, { frameWidth: placement.geometry.edit_size_twips?.width_twips }) }],
      }, save) as { transaction: { edits: { image: { bytes: number[] } }[] } };
      response.transaction.edits[0].image.bytes = [];
      return response;
    },
    glass_docx_set_header_footer_image: async ({ path, base_revision, kind, variant, section, image_path, alt_text, track_changes, save }) => {
      const response = await applyTransaction(path, {
        base_revision, track_changes: track_changes ?? false, author: null,
        edits: [{ op: 'set_header_footer_image', kind, variant, section, image: imageSpec(image_path, alt_text, { header: true }) }],
      }, save) as { transaction: { edits: { image: { bytes: number[] } }[] } };
      response.transaction.edits[0].image.bytes = [];
      return response;
    },
  };

  // One command at a time, in arrival order: an undo must never rewrite a
  // file, or its history, while an apply's core run still reads the bytes
  // before it (the host holds one lock over its working versions).
  let commandQueue: Promise<unknown> = Promise.resolve();
  const server: Server = createServer((request, response) => {
    response.setHeader('Access-Control-Allow-Origin', '*');
    response.setHeader('Access-Control-Allow-Headers', 'content-type');
    if (request.method === 'OPTIONS') {
      response.writeHead(204).end();
      return;
    }
    const chunks: Buffer[] = [];
    request.on('data', (chunk) => chunks.push(chunk));
    request.on('end', () => {
      const run = async () => {
        const command = commands[(request.url ?? '').slice(1)];
        if (!command) throw new Error(`No bridged command ${request.url}`);
        return command(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}'));
      };
      const result = commandQueue.then(run);
      commandQueue = result.catch(() => undefined);
      result.then(
        (value) => (Buffer.isBuffer(value)
          ? response.writeHead(200, { 'content-type': 'application/octet-stream' }).end(value)
          : response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))),
        (error) => response.writeHead(400, { 'content-type': 'text/plain' }).end(error instanceof Error ? error.message : String(error)),
      );
    });
  });
  await new Promise<void>((ready) => server.listen(0, '127.0.0.1', ready));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('The docx core bridge did not bind a port.');

  // An 8x4 opaque PNG, written once: enough for the core to decode and size.
  const imagePath = join(dir, 'quarterly-chart.png');
  writeFileSync(imagePath, Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAARElEQVR4nA3JMQHAQAwDMSMJEiMJEiP5+UAYSRC1WiWJERYrIp6oOCGZMTZrYp6pOf8RJjhsSHih4fJHmeKyJeWVlisffz0sYQVMlsoAAAAASUVORK5CYII=', 'base64'));

  return {
    url: `http://127.0.0.1:${address.port}`,
    sourcePath,
    imagePath,
    part: zipPart,
    inspect,
    sha,
    close: () => new Promise<void>((done) => server.close(() => {
      rmSync(dir, { recursive: true, force: true });
      done();
    })),
  };
}

/** Tauri-mock handlers that forward to the bridge. `installTauriMock`
 *  serializes each handler's source into the page, so none may close over
 *  anything: each names its own command and reads the bridge URL from
 *  `window.__DOCX_CORE_BRIDGE__`, which the spec sets before the app loads. */
/* eslint-disable @typescript-eslint/no-explicit-any */
export const docxCoreHandlers = {
  glass_docx_open: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_open`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  // The file's raw bytes, as the host's command returns them.
  glass_docx_read_source: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_read_source`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.arrayBuffer(); }),
  glass_docx_file_status: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_file_status`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_docx_insert_image: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_insert_image`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_docx_replace_image: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_replace_image`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_docx_set_header_footer_image: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_set_header_footer_image`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_docx_apply: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_apply`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_docx_undo: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_undo`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_docx_redo: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__DOCX_CORE_BRIDGE__}/glass_docx_redo`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  // Not bridged. The default mock would answer from constants; these refuse
  // so a real-core spec that reaches one fails and names it. A spec that
  // means to stand in for one mocks it itself.
  glass_docx_search: () => { throw new Error('not bridged: glass_docx_search'); },
  glass_docx_resolve_anchor: () => { throw new Error('not bridged: glass_docx_resolve_anchor'); },
  glass_docx_save_as: () => { throw new Error('not bridged: glass_docx_save_as'); },
  glass_docx_word_snapshot: () => { throw new Error('not bridged: glass_docx_word_snapshot'); },
  glass_docx_open_external: () => { throw new Error('not bridged: glass_docx_open_external'); },
  glass_docx_export_pdf: () => { throw new Error('not bridged: glass_docx_export_pdf'); },
};
