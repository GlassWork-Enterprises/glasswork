import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./check-desktop-version.mjs', import.meta.url));

/** Runs the check in a checkout whose files say `version`. */
function check(t, version, expected, overrides = {}) {
  const root = mkdtempSync(join(tmpdir(), 'glasswork-version-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const files = {
    'package.json': JSON.stringify({ version }),
    'apps/desktop/package.json': JSON.stringify({ version }),
    'apps/desktop/src-tauri/tauri.conf.json': JSON.stringify({ version }),
    'apps/desktop/src-tauri/Cargo.toml': `[package]\nname = "glasswork"\nversion = "${version}"\n`,
    'apps/desktop/src-tauri/Cargo.lock': `[[package]]\nname = "glasswork"\nversion = "${version}"\n`,
    ...overrides,
  };
  for (const [file, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), content);
  }
  const copy = join(root, 'scripts/check-desktop-version.mjs');
  cpSync(script, copy);
  const args = expected ? ['--expected', expected] : [];
  return spawnSync(process.execPath, [copy, ...args], { encoding: 'utf8' });
}

for (const version of ['0.0.1', '0.0.2-beta.1']) {
  test(`a tag passes when every file carries it: ${version}`, (t) => {
    const result = check(t, version, version);
    assert.equal(result.status, 0, result.stderr);
  });
}

// v0.0.1-beta.2 was tagged on files that said 0.0.1.
test('a beta tag on an unstamped version fails and says what to change', (t) => {
  const result = check(t, '0.0.1', '0.0.1-beta.2');
  assert.equal(result.status, 1);
  assert.match(result.stderr, /set the version to 0\.0\.1-beta\.2 in:/);
  assert.match(result.stderr, /apps\/desktop\/src-tauri\/Cargo\.lock/);
});

test('a final tag on a beta version, and a different beta, both fail', (t) => {
  assert.equal(check(t, '0.0.2-beta.1', '0.0.2').status, 1);
  assert.equal(check(t, '0.0.2-beta.1', '0.0.2-beta.2').status, 1);
});

test('one file left behind fails, the root package included', (t) => {
  for (const file of ['package.json', 'apps/desktop/src-tauri/tauri.conf.json']) {
    const result = check(t, '0.0.1', undefined, { [file]: '{"version":"1.0.0"}' });
    assert.equal(result.status, 1, file);
  }
});
