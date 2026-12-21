import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

/**
 * Playwright global setup for the latency probes: the documents they open,
 * and the release CLIs that answer for the real cores.
 *
 * Nothing is committed. Each core's bench (`packages/<core>/bench`) writes
 * its deterministic documents into a scratch directory, named by
 * `GLASSWORK_LATENCY_DOCUMENTS`. A CLI named by `GLASSDOCX_CLI` or
 * `GLASSPDF_CLI` is used as it is; otherwise this builds one, in release,
 * so a bridged command costs what the app's would.
 */
const packages = resolve(dirname(fileURLToPath(import.meta.url)), '../../../../packages');
const cargo = process.env.CARGO ?? join(homedir(), '.cargo', 'bin', process.platform === 'win32' ? 'cargo.exe' : 'cargo');
const executable = (name: string) => (process.platform === 'win32' ? `${name}.exe` : name);

/** Page counts of the memos: 10, 100 and 300 are the probe's rows, 75 and
 *  300 the gate's sides. */
export const MEMO_PAGES = [10, 75, 100, 300];
export const PDF_PAGES = 14;

function run(args: string[]): void {
  execFileSync(cargo, args, { stdio: 'inherit' });
}

/** Build `binary` of the `core` workspace in release, and say where it is. */
function releaseCli(core: string, crate: string, binary: string): string {
  const manifest = join(packages, core, 'Cargo.toml');
  run(['build', '--release', '--locked', '--quiet', '--manifest-path', manifest, '-p', crate]);
  const metadata = JSON.parse(execFileSync(
    cargo,
    ['metadata', '--locked', '--no-deps', '--format-version', '1', '--manifest-path', manifest],
    { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
  ));
  return join(metadata.target_directory, 'release', executable(binary));
}

function bench(core: string, args: string[]): void {
  run(['run', '--release', '--locked', '--quiet', '--manifest-path', join(packages, core, 'bench', 'Cargo.toml'), '--', ...args]);
}

export default function globalSetup(): void {
  const documents = mkdtempSync(join(tmpdir(), 'glasswork-latency-'));
  process.env.GLASSWORK_LATENCY_DOCUMENTS = documents;

  bench('glassdocx', ['--write', documents, ...MEMO_PAGES.map(String)]);
  process.env.GLASSDOCX_CLI ??= releaseCli('glassdocx', 'glassdocx-cli', 'glassdocx');

  // PDFium is a run-time library the checkout does not carry. Without it the
  // PDF probe says so and skips.
  if (process.env.GLASSPDF_PDFIUM_LIB_DIR) {
    bench('glasspdf', ['--write', documents, String(PDF_PAGES)]);
    process.env.GLASSPDF_CLI ??= releaseCli('glasspdf', 'glasspdf-cli', 'glasspdf');
  }
}

/** A generated document, by the name its bench gave it. */
export function latencyDocument(name: string): string {
  const path = join(process.env.GLASSWORK_LATENCY_DOCUMENTS ?? '', name);
  if (!existsSync(path)) throw new Error(`The latency probes' global setup did not write ${name}.`);
  return path;
}
