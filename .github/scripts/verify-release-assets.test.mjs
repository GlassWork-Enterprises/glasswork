import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./verify-release-assets.mjs', import.meta.url));
const dmgName = 'GlassWork_0.0.2-beta.1_universal.dmg';
const localArchive = 'GlassWork.app.tar.gz';
const remoteArchive = 'GlassWork_universal.app.tar.gz';
const digest = (text) => createHash('sha256').update(text).digest('hex');
const canonical = (map) => JSON.stringify(Object.fromEntries(Object.keys(map).sort().map((name) => [name, map[name]])));

function run(...args) {
  const result = spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' });
  assert.ifError(result.error);
  return result;
}

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'glasswork-release-assets-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const bundle = join(root, 'bundle');
  mkdirSync(join(bundle, 'dmg'), { recursive: true });
  mkdirSync(join(bundle, 'macos'), { recursive: true });
  writeFileSync(join(bundle, 'dmg', dmgName), 'checked DMG');
  writeFileSync(join(bundle, 'macos', localArchive), 'checked archive');
  writeFileSync(join(bundle, 'macos', `${localArchive}.sig`), 'checked signature');

  const assets = join(root, 'assets');
  mkdirSync(assets);
  const files = {
    [dmgName]: 'checked DMG',
    [remoteArchive]: 'checked archive',
    [`${remoteArchive}.sig`]: 'checked signature',
    'latest.json': 'checked manifest',
  };
  for (const [name, bytes] of Object.entries(files)) writeFileSync(join(assets, name), bytes);
  const draft = join(root, 'draft.json');
  writeFileSync(draft, JSON.stringify({ assets: Object.keys(files).map((name) => ({ name })) }));

  const local = run('inspect', bundle);
  assert.equal(local.status, 0, local.stderr);
  const lines = Object.fromEntries(local.stdout.trimEnd().split('\n').map((line) => {
    const at = line.indexOf('=');
    return [line.slice(0, at), line.slice(at + 1)];
  }));
  assert.equal(lines.dmg_name, dmgName);
  const map = canonical(Object.fromEntries(Object.entries(files).map(([name, text]) => [name, digest(text)])));
  return { bundle, assets, draft, localReceipt: lines.receipt, map, files };
}

test('accepts one checked local build and exact four downloaded assets, including uploader archive rename', (t) => {
  const f = fixture(t);
  assert.equal(run('draft', f.draft).status, 0);
  const bound = run('bind', f.bundle, f.assets, f.localReceipt);
  assert.equal(bound.status, 0, bound.stderr);
  assert.equal(bound.stdout, `${f.map}\n`);
  assert.equal(run('check-draft', f.draft, f.map).status, 0);
  assert.equal(run('match', f.assets, f.map).status, 0);
});

for (const filename of [dmgName, remoteArchive, `${remoteArchive}.sig`, 'latest.json']) {
  test(`rejects changed same-name ${filename} after approval`, (t) => {
    const f = fixture(t);
    assert.equal(run('bind', f.bundle, f.assets, f.localReceipt).status, 0);
    writeFileSync(join(f.assets, filename), 'replacement bytes');
    // The asset listing is unchanged; matching the actual digests catches it.
    assert.equal(run('check-draft', f.draft, f.map).status, 0);
    assert.equal(run('match', f.assets, f.map).status, 1);
  });
}

for (const filename of [dmgName, remoteArchive, `${remoteArchive}.sig`]) {
  test(`rejects draft bytes different from checked local ${filename}`, (t) => {
    const f = fixture(t);
    writeFileSync(join(f.assets, filename), 'other local build');
    assert.equal(run('bind', f.bundle, f.assets, f.localReceipt).status, 1);
  });
}

test('rejects local DMG changed during checks', (t) => {
  const f = fixture(t);
  writeFileSync(join(f.bundle, 'dmg', dmgName), 'modified after checks');
  assert.equal(run('bind', f.bundle, f.assets, f.localReceipt).status, 1);
});

test('rejects local ambiguity and symlink', (t) => {
  const f = fixture(t);
  writeFileSync(join(f.bundle, 'dmg', 'Extra.dmg'), 'different');
  assert.equal(run('inspect', f.bundle).status, 1);
  rmSync(join(f.bundle, 'dmg', 'Extra.dmg'));
  rmSync(join(f.bundle, 'dmg', dmgName));
  symlinkSync(join(f.assets, dmgName), join(f.bundle, 'dmg', dmgName));
  assert.equal(run('inspect', f.bundle).status, 1);
});

test('rejects draft DMG filename not matching the checked local installer', (t) => {
  const f = fixture(t);
  renameSync(join(f.assets, dmgName), join(f.assets, 'Different.dmg'));
  assert.equal(run('bind', f.bundle, f.assets, f.localReceipt).status, 1);
});

test('rejects missing or extra downloaded assets and symlinks', (t) => {
  const f = fixture(t);
  writeFileSync(join(f.assets, 'extra.txt'), 'extra');
  assert.equal(run('match', f.assets, f.map).status, 1);
  rmSync(join(f.assets, 'extra.txt'));
  rmSync(join(f.assets, dmgName));
  assert.equal(run('match', f.assets, f.map).status, 1);
  symlinkSync(join(f.bundle, 'dmg', dmgName), join(f.assets, dmgName));
  assert.equal(run('match', f.assets, f.map).status, 1);
});

test('rejects unsafe or wrong draft names before download', (t) => {
  const f = fixture(t);
  for (const name of ['../escape.dmg', '*.dmg', '-flag.dmg', 'newline\ndmg.dmg', 'Other.dmg']) {
    const names = Object.keys(f.files).map((filename) => filename === dmgName ? name : filename);
    writeFileSync(f.draft, JSON.stringify({ assets: names.map((filename) => ({ name: filename })) }));
    assert.equal(run('check-draft', f.draft, f.map).status, 1, name);
  }
});

test('rejects missing, extra, wrong-name or malformed job output', (t) => {
  const f = fixture(t);
  const valid = JSON.parse(f.map);
  const missing = { ...valid }; delete missing[dmgName];
  const wrong = { ...missing, 'Another.dmg': valid[dmgName] };
  const invalid = [
    undefined, '', '{bad JSON', 'null', '[]', '{}', canonical(missing),
    canonical({ ...valid, 'extra.txt': valid[dmgName] }), canonical(wrong),
    canonical({ ...valid, [dmgName]: 'abc' }),
    canonical({ ...valid, [dmgName]: 'g'.repeat(64) }),
    canonical({ ...valid, [dmgName]: 'A'.repeat(64) }),
    canonical({ ...valid, [dmgName]: 'a'.repeat(64) + '\n' }),
    `${f.map.slice(0, -1)},"${dmgName}":"${valid[dmgName]}"}`,
  ];
  for (const map of invalid) {
    const result = map === undefined
      ? run('match', f.assets) : run('match', f.assets, map);
    assert.equal(result.status, 1, result.stderr);
  }
});
