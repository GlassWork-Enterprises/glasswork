import { readdirSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const packages = resolve(dirname(fileURLToPath(import.meta.url)), '../../../../packages');

function rustSources(directory: string): string[] {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return rustSources(path);
    return entry.name.endsWith('.rs') ? [path] : [];
  });
}

/** Refuse a prebuilt core CLI older than the source it is built from: a
 *  real-core spec would pass or fail for a core this checkout does not hold.
 *  `sdk` is its workspace under packages/, `crates` everything it links. */
export function assertFreshCli(cli: string, variable: string, sdk: string, crates: string[]): void {
  const built = statSync(cli).mtimeMs;
  const inputs = ['Cargo.toml', 'Cargo.lock'].map((name) => join(packages, sdk, name));
  for (const crate of crates) {
    inputs.push(join(packages, crate, 'Cargo.toml'), ...rustSources(join(packages, crate, 'src')));
  }
  const newer = inputs.find((path) => statSync(path).mtimeMs > built);
  if (newer) throw new Error(`Stale ${cli}: ${newer} is newer. Rebuild it from this checkout before setting ${variable}.`);
}
