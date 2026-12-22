import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./verify-mac-preview.mjs', import.meta.url));
const prefix = 'https://github.com/example/glasswork/releases/download/v0.0.1/';
const archive = 'GlassWork_universal.app.tar.gz';
const entry = () => ({ url: prefix + archive, signature: 'fixture' });

function check(t, change = () => {}, version = '0.0.1') {
  const dir = mkdtempSync(join(tmpdir(), 'glasswork-mac-preview-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const manifest = {
    version: '0.0.1',
    platforms: Object.fromEntries(
      ['darwin-aarch64', 'darwin-x86_64', 'darwin-aarch64-app', 'darwin-x86_64-app']
        .map((key) => [key, entry()]),
    ),
  };
  const assets = ['latest.json', archive, `${archive}.sig`, 'GlassWork_0.0.1_universal.dmg']
    .map((name) => ({ name }));
  change(manifest, assets);
  const manifestPath = join(dir, 'latest.json');
  const draftPath = join(dir, 'draft.json');
  writeFileSync(manifestPath, JSON.stringify(manifest));
  writeFileSync(draftPath, JSON.stringify({ assets }));
  return spawnSync(process.execPath, [script, manifestPath, draftPath, version, prefix], {
    encoding: 'utf8',
  });
}

test('rejects a beta tag whose app still carries the final version', (t) => {
  assert.equal(check(t, () => {}, '0.0.1-beta.2').status, 1);
  const stamped = check(t, (m) => { m.version = '0.0.2-beta.1'; }, '0.0.2-beta.1');
  assert.equal(stamped.status, 0, stamped.stderr);
});

test('accepts the Tauri universal manifest and Mac-only draft', (t) => {
  const result = check(t);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, `${archive}\n`);
});

for (const target of ['darwin-aarch64', 'darwin-x86_64']) {
  test(`rejects missing ${target}`, (t) => {
    assert.equal(check(t, (m) => { delete m.platforms[target]; }).status, 1);
  });
}

for (const [description, mutate] of [
  ['wrong version', (m) => { m.version = '1.1.14'; }],
  ['Windows entry', (m) => { m.platforms['windows-x86_64'] = entry(); }],
  ['Linux entry', (m) => { m.platforms['linux-x86_64'] = entry(); }],
  ['alias to another archive', (m) => { m.platforms['darwin-x86_64-app'].url = prefix + 'Old.app.tar.gz'; }],
  ['links to a different release', (m) => {
    for (const entry of Object.values(m.platforms)) entry.url = entry.url.replace('/v0.0.1/', '/v1.1.14/');
  }],
  ['unreferenced Windows installer', (_, assets) => { assets.push({ name: 'GlassWork-setup.exe' }); }],
  ['unreferenced Linux installer', (_, assets) => { assets.push({ name: 'GlassWork.AppImage' }); }],
  ['extra DMG', (_, assets) => { assets.push({ name: 'Old.dmg' }); }],
  ['missing archive signature', (_, assets) => { assets.splice(2, 1); }],
]) {
  test(`rejects ${description}`, (t) => {
    const result = check(t, mutate);
    assert.equal(result.status, 1, result.stderr);
    assert.equal(result.stdout, '');
  });
}
