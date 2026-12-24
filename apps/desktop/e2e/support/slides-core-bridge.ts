import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdtempSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { basename, dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateRawSync } from 'node:zlib';
import type { Page } from '@playwright/test';
import { assertFreshCli } from './core-cli';

/**
 * The REAL GlassSlides core behind the e2e IPC mock.
 *
 * The default slides mock answers from constants, which proves what the
 * reader SENDS but not that a deck comes out right. This bridge runs the
 * `glassslides` CLI (the retained core the desktop links) over a scratch
 * copy of a corpus fixture, so a spec drives the real reader and then reads
 * the saved file back through the core and through `zipEntries`, which
 * never asks the core.
 *
 * It exercises the UI and the core, not the Tauri host commands; the
 * packaged smoke chain (src/lib/smokeIpc.ts) covers those. Three host
 * policies are restated here, and each has its own Rust tests: the file
 * policy (fork the next `_vNN` once, then save into it; commands/
 * glass_slides.rs), Blank presentation (a one-slide deck titled after the
 * file; artifact_import.rs), and undo/redo. The host keeps undo history in
 * its process, which the CLI does not, so this bridge keeps the working
 * version's bytes before and after each batch instead: a spec can prove the
 * reader steps the live revision and rereads the restored file, while the
 * host's own test proves it restores the exact bytes. Every other
 * `glass_slides_*` command refuses as "not bridged".
 */
const here = dirname(fileURLToPath(import.meta.url));
const sdk = resolve(here, '../../../../packages/glassslides');

interface SlidesRevision { byte_size: number; content_hash: string }
interface SlidesShape { anchor: { part: string; shape_id: string }; name: string; paragraphs: { runs: { text: string }[] }[] }
export interface SlidesCoreDeck { revision: SlidesRevision; slides: { part: string; title: string; notes: string; shapes: SlidesShape[] }[] }
interface SlidesCoreReceipt { verification: { passed: boolean }; preservation: { untouched_parts_byte_identical: boolean } }
type Request = Record<string, unknown>;

export interface SlidesCoreBridge {
  /** Scratch copy of the fixture: the deck the reader is asked to open. */
  sourcePath: string;
  /** Answer one bridged command (`glass_slides_*`, `artifact_mode_create`) as the host would. */
  call(command: string, request: Request): unknown;
  /** What the core reads in a file on disk now. */
  inspect(path: string): SlidesCoreDeck;
  sha(path: string): string;
  close(): void;
}

let builtCli: string | null = null;

/** The `glassslides` binary, built ONCE per worker: call it from
 *  `beforeAll` with a build-sized timeout, since a cold build outlasts a
 *  test's. Cargo locks the target directory, so building per test would
 *  queue every test behind any other build on the machine — build first,
 *  never beside a `cargo test`. `GLASSSLIDES_CLI` names a prebuilt binary
 *  and skips cargo. */
export function buildSlidesCli(): string {
  if (builtCli) return builtCli;
  if (process.env.GLASSSLIDES_CLI) {
    if (!existsSync(process.env.GLASSSLIDES_CLI)) throw new Error(`GLASSSLIDES_CLI does not exist: ${process.env.GLASSSLIDES_CLI}`);
    assertFreshCli(process.env.GLASSSLIDES_CLI, 'GLASSSLIDES_CLI', 'glassslides',
      ['glassdocx/crates/glass-opc', ...['core', 'agent', 'cli'].map((name) => `glassslides/crates/glassslides-${name}`)]);
    return (builtCli = process.env.GLASSSLIDES_CLI);
  }
  const cargo = process.env.CARGO ?? join(homedir(), '.cargo', 'bin', process.platform === 'win32' ? 'cargo.exe' : 'cargo');
  const manifest = join(sdk, 'Cargo.toml');
  execFileSync(cargo, ['build', '--locked', '--quiet', '--manifest-path', manifest, '-p', 'glassslides-cli'], { stdio: 'inherit' });
  // `cargo metadata` honours CARGO_TARGET_DIR, as the build did.
  const metadata = JSON.parse(execFileSync(cargo, ['metadata', '--locked', '--no-deps', '--format-version', '1', '--manifest-path', manifest], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
  return (builtCli = join(metadata.target_directory, 'debug', process.platform === 'win32' ? 'glassslides.exe' : 'glassslides'));
}

/** `tamperReceipt` rewrites each receipt after the core wrote the file and
 *  before the reader sees it, for a spec proving the reader refuses one. */
export function startSlidesCoreBridge(fixture: string, options: { tamperReceipt?: (receipt: SlidesCoreReceipt) => void } = {}): SlidesCoreBridge {
  const cli = buildSlidesCli();
  const dir = mkdtempSync(join(tmpdir(), 'glassslides-e2e-'));
  const sourcePath = join(dir, fixture);
  copyFileSync(join(sdk, 'crates/glassslides-core/fixtures/slides', fixture), sourcePath);
  // Each working version's undo and redo stacks of whole-file bytes.
  const history = new Map<string, { undo: Buffer[]; redo: Buffer[] }>();

  const run = (args: string[]) => {
    try {
      return JSON.parse(execFileSync(cli, args, { encoding: 'utf8', maxBuffer: 256 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] }));
    } catch (error) {
      const stderr = String((error as { stderr?: unknown }).stderr ?? '').trim();
      throw new Error(stderr || (error as Error).message);
    }
  };
  const sha = (path: string) => createHash('sha256').update(readFileSync(path)).digest('hex');
  const revisionOf = (path: string): SlidesRevision => ({ byte_size: statSync(path).size, content_hash: sha(path) });
  const inspect = (path: string): SlidesCoreDeck => run(['inspect', path]).descriptor;
  const requireRevision = (path: string, expected: SlidesRevision, action: string) => {
    if (!existsSync(path)) throw new Error(`Could not open presentation: ${path} does not exist`);
    const current = revisionOf(path);
    if (current.content_hash !== expected.content_hash || current.byte_size !== expected.byte_size) {
      throw new Error(`Presentation changed outside GlassWork; reload before ${action}`);
    }
  };
  const nextVersion = (path: string) => {
    const extension = extname(path);
    const stem = basename(path, extension).replace(/_v\d+$/, '');
    for (let number = 2; ; number += 1) {
      const candidate = join(dirname(path), `${stem}_v${String(number).padStart(2, '0')}${extension}`);
      if (!existsSync(candidate)) return candidate;
    }
  };

  /** The core's self-contained render, sent as the host sends it: the SVG
   *  with its faces' rules left out (`<style></style>`), and the rule of each
   *  face the caller does not hold yet. Each rule is one `@font-face{…}` in
   *  `faces` order; a render that does not split that way fails loudly. */
  const render = ({ path, expected_revision, slide_index, cached_faces }: Request) => {
    requireRevision(String(path), expected_revision as SlidesRevision, 'rendering');
    const inline = run(['render', String(path), String(slide_index)]) as { svg: string; faces: string[] };
    const rules = inline.faces.length ? inline.svg.match(/@font-face\{[^}]*\}/g) ?? [] : [];
    const style = `<style>${rules.join('')}</style>`;
    if (rules.length !== inline.faces.length || inline.svg.split(style).length !== 2) {
      throw new Error(`The core's render of slide ${slide_index} does not hold one @font-face rule per face`);
    }
    const cached = cached_faces as string[];
    return {
      ...inline,
      svg: inline.svg.replace(style, '<style></style>'),
      face_css: Object.fromEntries(inline.faces.map((face, index) => [face, rules[index]]).filter(([face]) => !cached.includes(face))),
    };
  };

  /** The host's save policy: the opened deck is never written; a working
   *  version forks the next `_vNN` once, then saves into it. */
  const apply = ({ path, transaction, save }: Request) => {
    const source = String(path);
    const stamped = { ...(transaction as Request), actor: 'e2e-user' };
    const inPlace = save === 'working_version' && history.has(source);
    const transactionPath = join(dir, `.transaction-${Date.now()}-${Math.random().toString(16).slice(2)}.json`);
    const staged = `${transactionPath}${extname(source)}`;
    writeFileSync(transactionPath, JSON.stringify(stamped));
    try {
      const before = readFileSync(source);
      // The core refuses a transaction whose base revision is not the file's.
      const applied = run(['apply', source, transactionPath, staged]) as { receipt: SlidesCoreReceipt };
      const output = inPlace ? source : nextVersion(source);
      renameSync(staged, output);
      // Undo of a fork's first batch writes the opened deck's bytes into it.
      const steps = save === 'working_version' ? history.get(output) ?? { undo: [], redo: [] } : null;
      if (steps) history.set(output, { undo: [...steps.undo, before], redo: [] });
      options.tamperReceipt?.(applied.receipt);
      return { path: output, saved_in_place: inPlace, transaction: stamped, receipt: applied.receipt, can_undo: steps !== null, can_redo: false };
    } finally {
      rmSync(transactionPath, { force: true });
      rmSync(staged, { force: true });
    }
  };

  /** Restore the working version to its bytes before (undo) or after
   *  (redo) one applied batch, from the live revision only. */
  const step = (direction: 'undo' | 'redo') => ({ path, expected_revision }: Request) => {
    const file = String(path);
    const steps = history.get(file);
    if (!steps) throw new Error('Undo and redo work in the version this editing session saved. Earlier files are in Versions');
    requireRevision(file, expected_revision as SlidesRevision, 'undoing or redoing');
    const [from, to] = direction === 'undo' ? [steps.undo, steps.redo] : [steps.redo, steps.undo];
    const restored = from.pop();
    if (!restored) throw new Error(`No retained revision is available to ${direction}`);
    to.push(readFileSync(file));
    writeFileSync(file, restored);
    return { revision: revisionOf(file), can_undo: steps.undo.length > 0, can_redo: steps.redo.length > 0 };
  };

  /** Blank presentation: one slide titled after the file, in this folder,
   *  never over an existing file. The host asks where in a save dialog.
   *  Like the host, it describes the deck as an import would: the core's
   *  plain text (`[slide N]`, then each paragraph) as the preview, and each
   *  slide's non-empty lines as its title and body. A created deck has no
   *  groups or tables, so its paragraphs are its shapes' paragraphs in
   *  order, which is what the descriptor lists. */
  const create = ({ kind, title }: Request) => {
    if (kind !== 'slides') throw new Error(`The bridge creates presentations only, not ${String(kind)}`);
    const name = String(title);
    const output = join(dir, `${name}.pptx`);
    const spec = join(dir, `.create-${Date.now()}.json`);
    writeFileSync(spec, JSON.stringify([{ title: name, bullets: [], notes: [] }]));
    try {
      run(['create', spec, output]);
    } finally {
      rmSync(spec, { force: true });
    }
    const paragraphs = inspect(output).slides.map((slide) => slide.shapes.flatMap((shape) => shape.paragraphs.map((paragraph) => paragraph.runs.map((textRun) => textRun.text).join(''))));
    const lines = paragraphs.map((slide) => slide.map((line) => line.trim()).filter(Boolean));
    return {
      kind: 'slides', path: output, title: basename(output), format: 'pptx',
      summary: 'Created a blank PPTX presentation in Workbench.', spreadsheet: null, document: null,
      textPreview: [...paragraphs.flatMap((slide, index) => [`[slide ${index + 1}]`, ...slide]).join('\n')].slice(0, 1800).join(''),
      slides: { slides: lines.flatMap((slide, index) => slide.length ? [{ number: index + 1, title: slide[0], body: slide.slice(1).join('\n') }] : []) },
    };
  };

  const commands: Record<string, (request: Request) => unknown> = {
    artifact_mode_create: create,
    glass_slides_open: ({ path }) => inspect(String(path)),
    glass_slides_render: render,
    glass_slides_file_status: ({ path, expected_revision }) => {
      if (!existsSync(String(path))) return 'missing';
      return revisionOf(String(path)).content_hash === (expected_revision as SlidesRevision).content_hash ? 'unchanged' : 'changed';
    },
    glass_slides_apply: apply,
    glass_slides_undo: step('undo'),
    glass_slides_redo: step('redo'),
  };

  return {
    sourcePath,
    call: (command, request) => {
      const handler = commands[command];
      if (!handler) throw new Error(`No bridged command ${command}`);
      return handler(request);
    },
    inspect,
    sha,
    close: () => rmSync(dir, { recursive: true, force: true }),
  };
}

/** Route the page's bridged commands to `bridge`. Call before `page.goto`. */
export async function exposeSlidesCoreBridge(page: Page, bridge: SlidesCoreBridge): Promise<void> {
  await page.exposeFunction('__glassSlidesBridge', (command: string, request: Request) => bridge.call(command, request));
}

/** Tauri-mock handlers that forward to the bridge. `installTauriMock`
 *  serializes each handler's source into the page, so none may close over
 *  anything: each names its own command. */
/* eslint-disable @typescript-eslint/no-explicit-any */
export const slidesCoreHandlers = {
  glass_slides_open: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('glass_slides_open', args.request),
  glass_slides_render: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('glass_slides_render', args.request),
  glass_slides_file_status: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('glass_slides_file_status', args.request),
  glass_slides_apply: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('glass_slides_apply', args.request),
  glass_slides_undo: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('glass_slides_undo', args.request),
  glass_slides_redo: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('glass_slides_redo', args.request),
  artifact_mode_create: (args: Record<string, unknown>) => (window as any).__glassSlidesBridge('artifact_mode_create', args.request),
  // Not bridged. The default mock would answer from constants (its layout
  // oracle always agrees); these refuse so a real-core spec that reaches
  // one fails and names it.
  glass_slides_check_assertions: () => { throw new Error('not bridged: glass_slides_check_assertions'); },
  glass_slides_export_pdf: () => { throw new Error('not bridged: glass_slides_export_pdf'); },
  glass_slides_insert_image: () => { throw new Error('not bridged: glass_slides_insert_image'); },
  glass_slides_layout_oracle: () => { throw new Error('not bridged: glass_slides_layout_oracle'); },
  glass_slides_open_external: () => { throw new Error('not bridged: glass_slides_open_external'); },
  glass_slides_resolve_anchor: () => { throw new Error('not bridged: glass_slides_resolve_anchor'); },
};
/* eslint-enable @typescript-eslint/no-explicit-any */

export interface ZipEntry { method: number; crc32: number; compressed: Buffer }

/** Every entry of a package as stored — method, CRC-32 and compressed bytes,
 *  what a receipt's "byte-identical" means — read from the zip central
 *  directory here, never through the core. ZIP64 packages are refused. */
export function zipEntries(path: string): Map<string, ZipEntry> {
  const zip = readFileSync(path);
  const end = zip.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
  if (end < 0) throw new Error(`${path} has no zip end-of-central-directory record`);
  const count = zip.readUInt16LE(end + 10);
  let at = zip.readUInt32LE(end + 16);
  if (count === 0xffff || at === 0xffffffff) throw new Error(`${path} is a ZIP64 package`);
  const entries = new Map<string, ZipEntry>();
  for (let index = 0; index < count; index += 1) {
    if (zip.readUInt32LE(at) !== 0x02014b50) throw new Error(`${path}: central directory entry ${index} is malformed`);
    const [method, crc32, size] = [zip.readUInt16LE(at + 10), zip.readUInt32LE(at + 16), zip.readUInt32LE(at + 20)];
    const [nameLength, extraLength, commentLength] = [zip.readUInt16LE(at + 28), zip.readUInt16LE(at + 30), zip.readUInt16LE(at + 32)];
    const local = zip.readUInt32LE(at + 42);
    const name = zip.toString('utf8', at + 46, at + 46 + nameLength);
    const data = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28);
    entries.set(name, { method, crc32, compressed: zip.subarray(data, data + size) });
    at += 46 + nameLength + extraLength + commentLength;
  }
  return entries;
}

/** One part of a package as text, inflated here, not by the core. */
export function zipPart(path: string, name: string): string {
  const entry = zipEntries(path).get(name);
  if (!entry) throw new Error(`${path} has no part ${name}`);
  if (entry.method !== 0 && entry.method !== 8) throw new Error(`${name} uses zip method ${entry.method}`);
  return (entry.method === 8 ? inflateRawSync(entry.compressed) : entry.compressed).toString('utf8');
}

/** How `output` differs from `source`, entry by entry, as stored. */
export function packageDiff(source: string, output: string) {
  const [before, after] = [zipEntries(source), zipEntries(output)];
  const same = (a: ZipEntry, b: ZipEntry) => a.method === b.method && a.crc32 === b.crc32 && a.compressed.equals(b.compressed);
  const names = [...before.keys()];
  return {
    changed: names.filter((name) => after.has(name) && !same(before.get(name)!, after.get(name)!)).sort(),
    added: [...after.keys()].filter((name) => !before.has(name)).sort(),
    removed: names.filter((name) => !after.has(name)).sort(),
    identical: names.filter((name) => after.has(name) && same(before.get(name)!, after.get(name)!)).length,
  };
}
