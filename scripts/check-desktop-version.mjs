import fs from 'node:fs';

const expectedFlagIndex = process.argv.indexOf('--expected');
const expectedVersion =
  expectedFlagIndex === -1 ? undefined : process.argv[expectedFlagIndex + 1];
if (expectedFlagIndex !== -1 && !expectedVersion) {
  console.error('Usage: check-desktop-version.mjs [--expected <version>]');
  process.exit(1);
}

const desktopPackage = JSON.parse(
  fs.readFileSync(new URL('../apps/desktop/package.json', import.meta.url), 'utf8'),
);
const tauriConfig = JSON.parse(
  fs.readFileSync(new URL('../apps/desktop/src-tauri/tauri.conf.json', import.meta.url), 'utf8'),
);
const cargoToml = fs.readFileSync(
  new URL('../apps/desktop/src-tauri/Cargo.toml', import.meta.url),
  'utf8',
);
const cargoVersion = cargoToml.match(
  /^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m,
)?.[1];
// Cargo rewrites a stale lock on the next unlocked build, leaving a dirty
// checkout, and `--locked` refuses it, so the lock's own entry must agree too.
const cargoLock = fs.readFileSync(
  new URL('../apps/desktop/src-tauri/Cargo.lock', import.meta.url),
  'utf8',
);
const cargoLockVersion = cargoLock.match(
  /^\[\[package\]\]\r?\nname = "glasswork"\r?\nversion = "([^"]+)"/m,
)?.[1];

const versions = {
  'apps/desktop/package.json': desktopPackage.version,
  'apps/desktop/src-tauri/tauri.conf.json': tauriConfig.version,
  'apps/desktop/src-tauri/Cargo.toml': cargoVersion,
  'apps/desktop/src-tauri/Cargo.lock': cargoLockVersion,
};
const unique = new Set(Object.values(versions));
if (unique.size !== 1 || unique.has(undefined)) {
  console.error('Desktop release versions must match:');
  for (const [file, version] of Object.entries(versions)) {
    console.error(`- ${file}: ${version ?? 'missing'}`);
  }
  process.exit(1);
}

if (expectedVersion && desktopPackage.version !== expectedVersion) {
  console.error(
    `Requested release version ${expectedVersion} does not match desktop version ${desktopPackage.version}.`,
  );
  process.exit(1);
}

console.log(`Desktop release version contract passed: ${desktopPackage.version}`);
