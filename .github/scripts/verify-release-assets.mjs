// Bind the checked local binaries to exactly the four downloaded draft assets.
// A filename or a valid signature alone does not identify the tested build.
import { createHash } from 'node:crypto';
import { createReadStream, lstatSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

function safeName(name, suffix) {
  // No leading dot/dash, glob metacharacters, separators or control
  // characters. endsWith also rejects a final newline.
  if (typeof name !== 'string' || !name.endsWith(suffix) ||
      !/^[A-Za-z0-9][A-Za-z0-9_.-]{0,254}$/.test(name)) {
    throw new Error(`Expected a safe ${suffix} basename`);
  }
  return name;
}

function uniqueName(names, suffix) {
  const matches = names.filter((name) => typeof name === 'string' &&
    name.toLowerCase().endsWith(suffix));
  if (matches.length !== 1) throw new Error(`Expected exactly one ${suffix} asset`);
  return safeName(matches[0], suffix);
}

function releaseNames(names) {
  if (names.length !== 4 || new Set(names).size !== 4 || !names.includes('latest.json')) {
    throw new Error('Expected exactly four canonical Mac release assets');
  }
  const dmg = uniqueName(names, '.dmg');
  const archive = uniqueName(names, '.app.tar.gz');
  const signature = uniqueName(names, '.app.tar.gz.sig');
  if (signature !== `${archive}.sig`) throw new Error('Expected the archive signature');
  return { dmg, archive, signature, manifest: 'latest.json' };
}

async function fingerprint(directory, name) {
  const file = join(directory, name);
  if (!lstatSync(file).isFile()) throw new Error('Expected a regular release asset');
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return { name, sha256: hash.digest('hex') };
}

async function inspectLocal(bundleDir) {
  const dmgDir = join(bundleDir, 'dmg');
  const macDir = join(bundleDir, 'macos');
  const dmg = uniqueName(readdirSync(dmgDir), '.dmg');
  const macNames = readdirSync(macDir);
  const archive = uniqueName(macNames, '.app.tar.gz');
  const signature = uniqueName(macNames, '.app.tar.gz.sig');
  if (signature !== `${archive}.sig`) throw new Error('Expected the local archive signature');
  return {
    dmg: await fingerprint(dmgDir, dmg),
    archive: await fingerprint(macDir, archive),
    signature: await fingerprint(macDir, signature),
  };
}

async function inspectDownload(directory) {
  const names = releaseNames(readdirSync(directory));
  const assets = {};
  for (const name of Object.values(names)) {
    assets[name] = (await fingerprint(directory, name)).sha256;
  }
  return { names, assets };
}

function canonicalMap(assets) {
  return JSON.stringify(Object.fromEntries(Object.keys(assets).sort().map((name) => [name, assets[name]])));
}

function expectedMap(receipt) {
  const assets = JSON.parse(receipt);
  if (!assets || typeof assets !== 'object' || Array.isArray(assets)) {
    throw new Error('Expected a release asset digest map');
  }
  releaseNames(Object.keys(assets));
  if (Object.values(assets).some((digest) => typeof digest !== 'string' ||
      digest.length !== 64 || !/^[a-f0-9]+$/.test(digest))) {
    throw new Error('Expected 64-character lowercase SHA-256 digests');
  }
  // Require the exact compact representation (also rejects duplicate JSON keys).
  if (canonicalMap(assets) !== receipt) throw new Error('Expected the canonical digest map');
  return assets;
}

function draftNames(file) {
  const draft = JSON.parse(readFileSync(file, 'utf8'));
  if (!Array.isArray(draft.assets) ||
      draft.assets.some((asset) => typeof asset?.name !== 'string')) {
    throw new Error('Expected draft asset names');
  }
  return Object.values(releaseNames(draft.assets.map((asset) => asset.name)));
}

try {
  const [mode, ...args] = process.argv.slice(2);
  if (mode === 'inspect' && args.length === 1) {
    const local = await inspectLocal(args[0]);
    // Safe names and digest hex only: one-line values for GITHUB_OUTPUT.
    process.stdout.write(`dmg_name=${local.dmg.name}\nreceipt=${JSON.stringify(local)}\n`);
  } else if (mode === 'draft' && args.length === 1) {
    draftNames(args[0]);
  } else if (mode === 'bind' && args.length === 3) {
    const [bundleDir, downloadDir, localReceipt] = args;
    const local = await inspectLocal(bundleDir);
    if (JSON.stringify(local) !== localReceipt) throw new Error('Checked local assets changed');
    const { names, assets } = await inspectDownload(downloadDir);
    if (local.dmg.name !== names.dmg) throw new Error('Draft DMG name differs from the checked installer');
    // Tauri's uploader may add an architecture suffix to the archive and
    // signature names. Compare their bytes by role, then bind remote names.
    for (const role of ['dmg', 'archive', 'signature']) {
      if (assets[names[role]] !== local[role].sha256) {
        throw new Error(`Draft ${role} differs from the checked local file`);
      }
    }
    // The caller verifies latest.json's scope and signature before binding it.
    process.stdout.write(`${canonicalMap(assets)}\n`);
  } else if (mode === 'check-draft' && args.length === 2) {
    const assets = expectedMap(args[1]);
    const names = draftNames(args[0]);
    if (names.some((name) => !Object.hasOwn(assets, name))) {
      throw new Error('Draft names differ from the checked assets');
    }
  } else if (mode === 'match' && args.length === 2) {
    const assets = expectedMap(args[1]);
    const actual = await inspectDownload(args[0]);
    if (canonicalMap(actual.assets) !== canonicalMap(assets)) {
      throw new Error('Downloaded release assets differ from the checked draft');
    }
  } else {
    throw new Error('Expected inspect, draft, bind, check-draft or match with the corresponding paths and receipt');
  }
} catch (error) {
  console.error(`Release asset verification failed: ${error.message}`);
  process.exitCode = 1;
}
