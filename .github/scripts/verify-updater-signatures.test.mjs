// node --test .github/scripts/verify-updater-signatures.test.mjs
//
// Signs files the way `tauri signer` does (minisign, prehashed) with a key
// made here, then runs the verifier as release.yml does.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./verify-updater-signatures.mjs', import.meta.url));
const b64 = (data) => Buffer.from(data).toString('base64');

function updaterKey() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const id = randomBytes(8);
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const text = `untrusted comment: minisign public key\n${b64(Buffer.concat([Buffer.from('Ed'), id, raw]))}\n`;
  return { id, privateKey, pubkey: b64(text) };
}

// The text of a .sig file, which latest.json also carries as `signature`.
function signature(key, bytes, name) {
  const signed = sign(null, createHash('blake2b512').update(bytes).digest(), key.privateKey);
  const comment = `timestamp:1790604263\tfile:${name}`;
  const global = sign(null, Buffer.concat([signed, Buffer.from(comment)]), key.privateKey);
  const line = b64(Buffer.concat([Buffer.from('ED'), key.id, signed]));
  return b64(`untrusted comment: signature from tauri secret key\n${line}\ntrusted comment: ${comment}\n${b64(global)}\n`);
}

function workspace(key) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'updater-sigs-'));
  const config = path.join(dir, 'tauri.conf.json');
  fs.writeFileSync(config, JSON.stringify({ plugins: { updater: { pubkey: key.pubkey } } }));
  return { dir, config };
}

function run(...args) {
  const result = spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' });
  return { status: result.status, output: result.stdout + result.stderr };
}

test('bundle mode accepts .sig files made by the shipped key and refuses a changed file', () => {
  const key = updaterKey();
  const { dir, config } = workspace(key);
  const bundle = path.join(dir, 'bundle');
  fs.mkdirSync(path.join(bundle, 'macos'), { recursive: true });
  const archive = path.join(bundle, 'macos', 'GlassWork.app.tar.gz');
  fs.writeFileSync(archive, 'first build');
  fs.writeFileSync(`${archive}.sig`, signature(key, Buffer.from('first build'), 'GlassWork.app.tar.gz'));
  assert.equal(run(config, bundle).status, 0);

  fs.writeFileSync(archive, 'second build');
  const result = run(config, bundle);
  assert.equal(result.status, 1);
  assert.match(result.output, /does not verify against its file/);
});

test('bundle mode refuses a .sig made by another key', () => {
  const { dir, config } = workspace(updaterKey());
  const other = updaterKey();
  fs.writeFileSync(path.join(dir, 'app.tar.gz'), 'build');
  fs.writeFileSync(path.join(dir, 'app.tar.gz.sig'), signature(other, Buffer.from('build'), 'app.tar.gz'));
  const result = run(config, dir);
  assert.equal(result.status, 1);
  assert.match(result.output, /but the app trusts only/);
});

test('bundle mode refuses a .sig whose trusted comment was changed', () => {
  const key = updaterKey();
  const { dir, config } = workspace(key);
  fs.writeFileSync(path.join(dir, 'app.tar.gz'), 'build');
  const text = Buffer.from(signature(key, Buffer.from('build'), 'app.tar.gz'), 'base64').toString();
  fs.writeFileSync(path.join(dir, 'app.tar.gz.sig'), b64(text.replace('file:app.tar.gz', 'file:other.tar.gz')));
  const result = run(config, dir);
  assert.equal(result.status, 1);
  assert.match(result.output, /has a trusted comment that does not verify/);
});

const prefix = 'https://github.com/GlassWork-Enterprises/glasswork/releases/download/v1.2.0/';

function release(key, platforms) {
  const { dir, config } = workspace(key);
  const assets = path.join(dir, 'assets');
  fs.mkdirSync(assets);
  for (const [name, bytes] of Object.entries(platforms.files)) fs.writeFileSync(path.join(assets, name), bytes);
  const manifest = path.join(dir, 'latest.json');
  fs.writeFileSync(manifest, JSON.stringify({ version: '1.2.0', platforms: platforms.entries }));
  return { config, manifest, assets };
}

test('manifest mode accepts entries whose signature matches the file their url names', () => {
  const key = updaterKey();
  const mac = 'GlassWork_universal.app.tar.gz';
  const win = 'GlassWork_1.2.0_x64-setup.exe';
  const { config, manifest, assets } = release(key, {
    files: { [mac]: 'mac build', [win]: 'windows build' },
    entries: {
      'darwin-aarch64': { url: prefix + mac, signature: signature(key, Buffer.from('mac build'), mac) },
      'darwin-x86_64-app': { url: prefix + mac, signature: signature(key, Buffer.from('mac build'), mac) },
      'windows-x86_64': { url: prefix + win, signature: signature(key, Buffer.from('windows build'), win) },
    },
  });
  const result = run('--manifest', config, manifest, assets, prefix);
  assert.equal(result.status, 0, result.output);
  assert.match(result.output, /3 latest\.json update\(s\) verify/);
});

// tauri-action keeps a universal macOS entry latest.json already has, but
// replaces the file it names: a second build into the same draft leaves the
// first build's signature on the second build's archive.
test('manifest mode refuses an entry that still carries an earlier build signature', () => {
  const key = updaterKey();
  const mac = 'GlassWork_universal.app.tar.gz';
  const stale = signature(key, Buffer.from('first build'), mac);
  const { config, manifest, assets } = release(key, {
    files: { [mac]: 'second build' },
    entries: {
      'darwin-aarch64': { url: prefix + mac, signature: stale },
      'darwin-x86_64': { url: prefix + mac, signature: stale },
    },
  });
  const result = run('--manifest', config, manifest, assets, prefix);
  assert.equal(result.status, 1);
  assert.match(result.output, /darwin-aarch64 .*does not verify against its file/);
  assert.match(result.output, /darwin-x86_64 .*does not verify against its file/);
});

test('manifest mode refuses an entry that points outside this release', () => {
  const key = updaterKey();
  const mac = 'GlassWork_universal.app.tar.gz';
  const { config, manifest, assets } = release(key, {
    files: { [mac]: 'build' },
    entries: {
      'darwin-aarch64': {
        url: `https://github.com/GlassWork-Enterprises/glasswork/releases/download/v1.1.13/${mac}`,
        signature: signature(key, Buffer.from('build'), mac),
      },
    },
  });
  const result = run('--manifest', config, manifest, assets, prefix);
  assert.equal(result.status, 1);
  assert.match(result.output, /darwin-aarch64 .*not a file of this release/);
});

test('manifest mode refuses a manifest with no updates', () => {
  const key = updaterKey();
  const { config, manifest, assets } = release(key, { files: {}, entries: {} });
  const result = run('--manifest', config, manifest, assets, prefix);
  assert.equal(result.status, 1);
  assert.match(result.output, /no updates/);
});

// An earlier or later build signed by the same key is still a different
// installer. A valid signature cannot substitute for the checked asset map.
test('a different, validly signed same-name archive cannot inherit draft approval', (t) => {
  const key = updaterKey();
  const { dir, config } = workspace(key);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const local = path.join(dir, 'bundle');
  fs.mkdirSync(path.join(local, 'macos'), { recursive: true });
  fs.mkdirSync(path.join(local, 'dmg'), { recursive: true });
  const localArchive = 'GlassWork.app.tar.gz';
  const archive = 'GlassWork_universal.app.tar.gz';
  const dmg = 'GlassWork_1.2.0_universal.dmg';
  const first = Buffer.from('first signed build');
  const firstSig = signature(key, first, localArchive);
  fs.writeFileSync(path.join(local, 'macos', localArchive), first);
  fs.writeFileSync(path.join(local, 'macos', `${localArchive}.sig`), firstSig);
  fs.writeFileSync(path.join(local, 'dmg', dmg), 'checked DMG');

  const assets = path.join(dir, 'assets');
  fs.mkdirSync(assets);
  fs.writeFileSync(path.join(assets, dmg), 'checked DMG');
  const manifest = path.join(assets, 'latest.json');
  function replaceArchive(bytes, sig) {
    fs.writeFileSync(path.join(assets, archive), bytes);
    fs.writeFileSync(path.join(assets, `${archive}.sig`), sig);
    const entry = { url: prefix + archive, signature: sig };
    fs.writeFileSync(manifest, JSON.stringify({
      version: '1.2.0',
      platforms: { 'darwin-aarch64': entry, 'darwin-x86_64': entry },
    }));
  }
  replaceArchive(first, firstSig);
  assert.equal(run(config, local).status, 0);
  assert.equal(run('--manifest', config, manifest, assets, prefix).status, 0);

  const binding = fileURLToPath(new URL('./verify-release-assets.mjs', import.meta.url));
  const check = (...args) => spawnSync(process.execPath, [binding, ...args], { encoding: 'utf8' });
  const inspected = check('inspect', local);
  assert.equal(inspected.status, 0, inspected.stderr);
  const receipt = inspected.stdout.split('\n').find((line) => line.startsWith('receipt=')).slice(8);
  const bound = check('bind', local, assets, receipt);
  assert.equal(bound.status, 0, bound.stderr);
  const digests = bound.stdout.trim();
  assert.equal(check('match', assets, digests).status, 0);

  const second = Buffer.from('second signed build with identical asset names');
  replaceArchive(second, signature(key, second, localArchive));
  // The shipped public key verifies the changed archive and its new manifest.
  assert.equal(run('--manifest', config, manifest, assets, prefix).status, 0);
  // The validated receipt still rejects all changes to the checked draft.
  const mismatch = check('match', assets, digests);
  assert.equal(mismatch.status, 1);
  assert.match(mismatch.stderr, /Downloaded release assets differ/);
});
