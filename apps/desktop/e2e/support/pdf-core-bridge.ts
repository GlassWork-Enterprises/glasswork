import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdtempSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assertFreshCli } from './core-cli';

/**
 * The REAL GlassPDF core behind the e2e IPC mock.
 *
 * The default PDF mock answers from constants, which proves what the reader
 * SENDS but not that the file comes out right. This bridge runs the
 * `glasspdf` CLI (the same core the desktop links) over a scratch copy of a
 * corpus fixture, so a spec can edit in the real reader and then read the
 * saved file back through the core.
 *
 * Bridged: `glass_pdf_open`, `_render_page`, `_page_content`,
 * `_form_fields`, `_file_status` and `_apply_edits`; what they answer is
 * the core's, limits included. Only the host's file POLICY is restated
 * here: a verified result forks the next `_vNN` once, then a
 * working-version edit saves into it; nothing is written when verification
 * does not pass. That policy has its own Rust tests in
 * `commands/glass_pdf.rs`. Not restated: undo history (every open reports
 * none) and the reader handle registry's resident bytes. Every other
 * `glass_pdf_*` command refuses as "not bridged" (see `pdfCoreHandlers`),
 * so a spec that reaches one fails instead of mixing the default mock's
 * constants with the real file. One answer differs: an edit whose own
 * checks fail is an error here, because the CLI prints no receipt for it,
 * where the host answers with that failed receipt and writes nothing. Both
 * write nothing.
 *
 * A password the reader sends with `glass_pdf_open` reaches the CLI through
 * `--password-env`, as the host's own password would, and the handle's
 * reads reuse it (the host keeps the unlocked document instead). The core's
 * `password_required` and `password_incorrect` come back as the host's
 * `{kind}` handle errors. An edit on such a handle is not bridged: the
 * CLI's `apply` takes no password.
 *
 * The binary is never built here: cargo locks its target directory, so a
 * build per test queues behind any other build on the machine (the
 * glassdocx bridge's lesson). `GLASSPDF_CLI` names a prebuilt one, and the
 * spec skips without it.
 */
const here = dirname(fileURLToPath(import.meta.url));
const fixtures = resolve(here, '../../../../packages/glasspdf/crates/glasspdf-core/fixtures/pdf');
/** The variable the bridge hands a reader's password to the CLI in. */
const PASSWORD_ENV = 'GLASSPDF_E2E_PASSWORD';

interface CoreRevision { byte_size: number; content_hash: string }
export interface CoreFormField { name: string; kind: string; value: string | null; index_in_group: number | null; options: string[] }
export interface CoreAnnotation { kind: string; page: number; contents: string | null; rect: [number, number, number, number] }
interface CoreFacts {
  revision: CoreRevision;
  capabilities: { edits: boolean } & Record<string, boolean>;
  limits: Record<string, number>;
  permissions: Record<string, boolean> | null;
  pages: unknown[];
  form_fields: CoreFormField[];
}

export interface PdfCoreBridge {
  url: string;
  /** Scratch copy of the fixture: the document the reader is asked to open. */
  sourcePath: string;
  /** What the core reads in a file on disk now. */
  inspect(path: string): CoreFacts;
  /** One page's text spans, links and annotations, read by the core. */
  annotations(path: string, page: number): CoreAnnotation[];
  sha(path: string): string;
  close(): Promise<void>;
}

/** The prebuilt `glasspdf` binary, or null with why the real-core specs skip. */
export function glassPdfCli(): { cli: string } | { skip: string } {
  const cli = process.env.GLASSPDF_CLI;
  if (!cli) {
    return {
      skip: 'GLASSPDF_CLI is unset: build the CLI once (cd packages/glasspdf && cargo build --locked -p glasspdf-cli) and set GLASSPDF_CLI to target/debug/glasspdf, with GLASSPDF_PDFIUM_LIB_DIR naming the PDFium library.',
    };
  }
  if (!existsSync(cli)) throw new Error(`GLASSPDF_CLI does not exist: ${cli}`);
  assertFreshCli(cli, 'GLASSPDF_CLI', 'glasspdf',
    ['glassdocx/crates/glass-tabular', 'glasspdf/vendor/pdfium-render', ...['core', 'agent', 'cli'].map((name) => `glasspdf/crates/glasspdf-${name}`)]);
  return { cli };
}

export async function startPdfCoreBridge(cli: string, fixture: string): Promise<PdfCoreBridge> {
  const dir = mkdtempSync(join(tmpdir(), 'glasspdf-e2e-'));
  const sourcePath = join(dir, basename(fixture));
  copyFileSync(join(fixtures, fixture), sourcePath);
  const handles = new Map<string, string>();
  const passwords = new Map<string, string>();
  const forked = new Set<string>();
  let opened = 0;

  /** Runs the CLI, with `password` in the environment variable it names;
   *  its stdout as text. A failure throws its JSON error's message, with
   *  the tool error code as `code`. */
  const run = (args: string[], password?: string): { status: number; stdout: string } => {
    const result = spawnSync(cli, password === undefined ? args : [...args, '--password-env', PASSWORD_ENV], {
      encoding: 'utf8',
      maxBuffer: 256 * 1024 * 1024,
      env: password === undefined ? process.env : { ...process.env, [PASSWORD_ENV]: password },
    });
    if (result.error) throw result.error;
    if (result.status === 1 || result.status === null) {
      const stderr = result.stderr.trim();
      let message = stderr;
      let code: string | undefined;
      try {
        ({ message, code } = JSON.parse(stderr).error);
      } catch {
        // Not the CLI's JSON error line: report it as it is.
      }
      throw Object.assign(new Error(message || `glasspdf ${args[0]} failed`), { code });
    }
    return { status: result.status, stdout: result.stdout };
  };
  const inspect = (path: string, password?: string): CoreFacts => JSON.parse(run(['inspect', path], password).stdout);
  const sha = (path: string) => createHash('sha256').update(readFileSync(path)).digest('hex');
  const fileRevision = (path: string, revision: CoreRevision) => ({ ...revision, modified_millis: Math.round(statSync(path).mtimeMs) });
  const pathOf = (pdfId: string) => {
    const path = handles.get(pdfId);
    if (!path) throw new Error(`unknown pdf_id ${pdfId}`);
    return path;
  };
  const nextVersion = (path: string) => {
    const extension = extname(path);
    const stem = basename(path, extension).replace(/_v\d+$/, '');
    for (let number = 2; ; number += 1) {
      const candidate = join(dirname(path), `${stem}_v${String(number).padStart(2, '0')}${extension}`);
      if (!existsSync(candidate)) return candidate;
    }
  };

  /* eslint-disable @typescript-eslint/no-explicit-any -- wire requests, read as the host's serde does */
  const commands: Record<string, (request: any) => unknown> = {
    glass_pdf_open: ({ path, password }) => {
      if (!existsSync(path)) throw new Error(`PDF file does not exist: ${path}`);
      let facts: CoreFacts;
      try {
        facts = inspect(path, password);
      } catch (error) {
        // The host's handle errors for the core's password refusals.
        const code = (error as { code?: string }).code;
        if (code === 'password_required' || code === 'password_incorrect') throw { kind: code };
        throw error;
      }
      opened += 1;
      const pdfId = `pdf_core_${opened}`;
      handles.set(pdfId, path);
      if (password !== undefined) passwords.set(pdfId, password);
      return {
        pdf_id: pdfId,
        path,
        title: basename(path),
        format: 'pdf',
        capabilities: facts.capabilities,
        host_capabilities: { versioned_saving: facts.capabilities.edits },
        permissions: facts.permissions,
        limits: facts.limits,
        revision: fileRevision(path, facts.revision),
        pages: facts.pages,
        preferred_external_app: null,
        history: { can_undo: false, can_redo: false, limit: null },
      };
    },
    glass_pdf_render_page: ({ pdf_id, page_number, target_width_px }) => {
      const output = join(dir, `.render-${Date.now()}-${Math.random().toString(16).slice(2)}.png`);
      try {
        run(['render', pathOf(pdf_id), String(page_number), String(target_width_px), output], passwords.get(pdf_id));
        return readFileSync(output);
      } finally {
        rmSync(output, { force: true });
      }
    },
    glass_pdf_page_content: ({ pdf_id, page_number }) =>
      JSON.parse(run(['content', pathOf(pdf_id), String(page_number)], passwords.get(pdf_id)).stdout),
    glass_pdf_form_fields: ({ pdf_id }) => inspect(pathOf(pdf_id), passwords.get(pdf_id)).form_fields,
    // A revision is the file's size and SHA-256 (the core's PdfRevision),
    // which needs no password.
    glass_pdf_file_status: ({ path, expected_revision }) => {
      if (!existsSync(path)) return { status: 'missing', current_revision: null };
      const current = fileRevision(path, { byte_size: statSync(path).size, content_hash: sha(path) });
      return { status: current.content_hash === expected_revision.content_hash ? 'unchanged' : 'changed', current_revision: current };
    },
    // The host's save policy (commands/glass_pdf.rs apply_edits). The CLI
    // refuses a stale base revision and never replaces a file, so a save in
    // place is staged beside the working version and renamed over it.
    glass_pdf_apply_edits: ({ pdf_id, transaction, actor, save }) => {
      const path = pathOf(pdf_id);
      if (passwords.has(pdf_id)) throw new Error('not bridged: an edit on a password-opened PDF (the CLI apply takes no password)');
      const stamped = { ...transaction, actor: actor || 'e2e-user' };
      const transactionPath = join(dir, `.transaction-${Date.now()}-${Math.random().toString(16).slice(2)}.json`);
      const staged = `${transactionPath}.pdf`;
      writeFileSync(transactionPath, JSON.stringify(stamped));
      try {
        const applied = JSON.parse(run(['apply', path, transactionPath, staged]).stdout);
        const unwritten = { output_path: null, saved_in_place: false, revision: null, transaction: stamped, receipt: applied.receipt, actor: stamped.actor };
        if (!applied.receipt.verification.passed) return unwritten;
        const inPlace = save === 'working_version' && forked.has(path);
        const output = inPlace ? path : nextVersion(path);
        renameSync(staged, output);
        if (save === 'working_version') forked.add(output);
        return {
          output_path: output,
          saved_in_place: inPlace,
          revision: fileRevision(output, applied.revision),
          transaction: stamped,
          receipt: applied.receipt,
          actor: stamped.actor,
        };
      } finally {
        rmSync(transactionPath, { force: true });
        rmSync(staged, { force: true });
      }
    },
  };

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
      try {
        const command = commands[(request.url ?? '').slice(1)];
        if (!command) throw new Error(`No bridged command ${request.url}`);
        const result = command(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}'));
        if (Buffer.isBuffer(result)) {
          response.writeHead(200, { 'content-type': 'application/octet-stream' }).end(result);
        } else {
          response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(result));
        }
      } catch (error) {
        if (error instanceof Error) {
          response.writeHead(400, { 'content-type': 'text/plain' }).end(error.message);
        } else {
          // A host handle error ({kind}), passed through as the host
          // serializes it.
          response.writeHead(400, { 'content-type': 'application/json' }).end(JSON.stringify(error));
        }
      }
    });
  });
  await new Promise<void>((ready) => server.listen(0, '127.0.0.1', ready));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('The PDF core bridge did not bind a port.');

  return {
    url: `http://127.0.0.1:${address.port}`,
    sourcePath,
    inspect,
    annotations: (path, page) => JSON.parse(run(['content', path, String(page)]).stdout).annotations,
    sha,
    close: () => new Promise<void>((done) => server.close(() => {
      rmSync(dir, { recursive: true, force: true });
      done();
    })),
  };
}

/** Tauri-mock handlers for every `glass_pdf_*` command: the bridged ones
 *  forward to the bridge, the rest refuse. `installTauriMock` serializes
 *  each handler's source into the page, so none may close over anything:
 *  each names its own command and reads the bridge URL from
 *  `window.__PDF_CORE_BRIDGE__`, which the spec sets before the app loads. */
/* eslint-disable @typescript-eslint/no-explicit-any */
export const pdfCoreHandlers = {
  // A host handle error arrives as JSON and is thrown as the host's {kind}.
  glass_pdf_open: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__PDF_CORE_BRIDGE__}/glass_pdf_open`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => {
        if (!response.ok) {
          const text = await response.text();
          throw response.headers.get('content-type') === 'application/json' ? JSON.parse(text) : new Error(text);
        }
        return response.json();
      }),
  // Raw PNG bytes, as the host's command returns them.
  glass_pdf_render_page: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__PDF_CORE_BRIDGE__}/glass_pdf_render_page`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.arrayBuffer(); }),
  glass_pdf_page_content: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__PDF_CORE_BRIDGE__}/glass_pdf_page_content`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_pdf_form_fields: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__PDF_CORE_BRIDGE__}/glass_pdf_form_fields`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_pdf_file_status: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__PDF_CORE_BRIDGE__}/glass_pdf_file_status`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  glass_pdf_apply_edits: (args: Record<string, unknown>) =>
    fetch(`${(window as any).__PDF_CORE_BRIDGE__}/glass_pdf_apply_edits`, { method: 'POST', body: JSON.stringify(args.request ?? {}) })
      .then(async (response) => { if (!response.ok) throw new Error(await response.text()); return response.json(); }),
  // Not bridged. The default mock would answer from constants; these refuse
  // so a real-core spec that reaches one fails and names it. The reader
  // closes a handle on every reopen and ignores a failed close.
  glass_pdf_annotations: () => { throw new Error('not bridged: glass_pdf_annotations'); },
  glass_pdf_search: () => { throw new Error('not bridged: glass_pdf_search'); },
  glass_pdf_undo_edit: () => { throw new Error('not bridged: glass_pdf_undo_edit'); },
  glass_pdf_redo_edit: () => { throw new Error('not bridged: glass_pdf_redo_edit'); },
  glass_pdf_resolve_anchor: () => { throw new Error('not bridged: glass_pdf_resolve_anchor'); },
  glass_pdf_open_external: () => { throw new Error('not bridged: glass_pdf_open_external'); },
  glass_pdf_close: () => { throw new Error('not bridged: glass_pdf_close'); },
};
