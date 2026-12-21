// Verifies updater signatures with the public key the app ships
// (`plugins.updater.pubkey` in tauri.conf.json), as the installed updater
// will. A TAURI_SIGNING_PRIVATE_KEY secret that does not match that key
// still signs every build, and every installed copy then refuses every
// update.
//
// Usage:
//   node verify-updater-signatures.mjs <tauri.conf.json> <bundle dir>
//     every *.sig under the bundle directory, against the file beside it
//   node verify-updater-signatures.mjs --manifest <tauri.conf.json> <latest.json> <asset dir> <url prefix>
//     every latest.json update, against the file its url names; each url
//     must start with the prefix (this release's download URL), and the
//     file must be in the asset directory under the url's last segment
//
// Formats (minisign, which `tauri signer` writes): the key and each
// signature are base64 of a text file whose second line is base64 of
//   key:       "Ed" | key id (8 bytes) | Ed25519 public key (32 bytes)
//   signature: "ED" | key id (8 bytes) | Ed25519 signature (64 bytes)
// "ED" signs the BLAKE2b-512 hash of the file; legacy "Ed" signs the file.
// The fourth line signs that signature followed by the third line's
// trusted comment. https://jedisct1.github.io/minisign/
import { createHash, createPublicKey, verify } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const manifestMode = args[0] === '--manifest';
const [configPath, ...rest] = manifestMode ? args.slice(1) : args;
if (!configPath || rest.length !== (manifestMode ? 3 : 1)) {
  console.error('usage: node verify-updater-signatures.mjs <tauri.conf.json> <bundle dir>');
  console.error('       node verify-updater-signatures.mjs --manifest <tauri.conf.json> <latest.json> <asset dir> <url prefix>');
  process.exit(2);
}

const lines = (base64) => Buffer.from(base64.trim(), 'base64').toString('utf8').split('\n');
const keyIdHex = (id) => Buffer.from(id).reverse().toString('hex').toUpperCase();
// DER prefix of an Ed25519 SubjectPublicKeyInfo (RFC 8410).
const ED25519_SPKI = Buffer.from('302a300506032b6570032100', 'hex');

const key = Buffer.from(lines(JSON.parse(fs.readFileSync(configPath, 'utf8')).plugins.updater.pubkey)[1] ?? '', 'base64');
if (key.length !== 42 || key.subarray(0, 2).toString() !== 'Ed') {
  throw new Error(`${configPath}: plugins.updater.pubkey is not a minisign public key`);
}
const keyId = key.subarray(2, 10);
const publicKey = createPublicKey({
  key: Buffer.concat([ED25519_SPKI, key.subarray(10)]),
  format: 'der',
  type: 'spki',
});

function signatureFiles(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) return signatureFiles(full);
    return entry.name.endsWith('.sig') ? [full] : [];
  });
}

// Why `signatureText` (a .sig file's content) does not verify `file`, or null.
function problem(signatureText, file) {
  const [, signatureLine, trustedLine, globalLine] = lines(signatureText);
  const signature = Buffer.from(signatureLine ?? '', 'base64');
  const algorithm = signature.subarray(0, 2).toString();
  if (signature.length !== 74 || !['ED', 'Ed'].includes(algorithm)) return 'is not a minisign signature';
  const signedBy = signature.subarray(2, 10);
  if (!signedBy.equals(keyId)) {
    return `was made by key ${keyIdHex(signedBy)}, but the app trusts only ${keyIdHex(keyId)}`;
  }
  const message = algorithm === 'ED' ? createHash('blake2b512').update(file).digest() : file;
  const bytes = signature.subarray(10);
  if (!verify(null, message, publicKey, bytes)) return 'does not verify against its file';
  const comment = trustedLine?.startsWith('trusted comment: ') ? trustedLine.slice('trusted comment: '.length) : null;
  const global = Buffer.from(globalLine ?? '', 'base64');
  if (comment === null || !verify(null, Buffer.concat([bytes, Buffer.from(comment)]), publicKey, global)) {
    return 'has a trusted comment that does not verify';
  }
  return null;
}

// [label, signature text, path of the file it must sign] for each check.
function bundleChecks(bundleDir) {
  return signatureFiles(bundleDir).map((sigPath) => [
    sigPath,
    fs.readFileSync(sigPath, 'utf8'),
    sigPath.slice(0, -'.sig'.length),
  ]);
}

function manifestChecks(manifestPath, assetDir, prefix) {
  const platforms = JSON.parse(fs.readFileSync(manifestPath, 'utf8')).platforms ?? {};
  return Object.entries(platforms).map(([platform, { url, signature }]) => {
    const name = typeof url === 'string' && url.startsWith(prefix) ? decodeURIComponent(url.slice(prefix.length)) : '';
    const local = name && !name.includes('/') ? path.join(assetDir, name) : null;
    return [`latest.json ${platform} (${url})`, String(signature ?? ''), local];
  });
}

const checks = manifestMode ? manifestChecks(...rest) : bundleChecks(rest[0]);
if (checks.length === 0) {
  console.log(`::error::${manifestMode ? `${rest[0]} lists no updates` : `No updater .sig files under ${rest[0]}`}.`);
  process.exit(1);
}
let failed = 0;
for (const [label, signatureText, filePath] of checks) {
  let failure;
  if (filePath === null) failure = 'is not a file of this release';
  else if (!fs.existsSync(filePath)) failure = `names ${filePath}, which is missing`;
  else failure = problem(signatureText, fs.readFileSync(filePath));
  if (failure) {
    failed += 1;
    console.log(`::error::${label} ${failure}.`);
  } else {
    console.log(`verified ${label}`);
  }
}
if (failed > 0) process.exit(1);
const what = manifestMode ? 'latest.json update(s)' : 'updater signature(s)';
console.log(`::notice::${checks.length} ${what} verify with key ${keyIdHex(keyId)}.`);
