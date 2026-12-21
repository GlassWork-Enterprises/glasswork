// Validate distribution scope before publishing a universal Mac preview.
// Signature verification is a separate gate. Print the single archive to fetch.
import { readFileSync } from 'node:fs';

const [manifestPath, draftPath, version, prefix] = process.argv.slice(2);

try {
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const draft = JSON.parse(readFileSync(draftPath, 'utf8'));
  if (manifest.version !== version) throw new Error(`Expected manifest version ${version}`);

  const targets = ['darwin-aarch64', 'darwin-x86_64'];
  // Tauri's v0 action also emits package-specific `-app` aliases.
  const allowed = [...targets, ...targets.map((target) => `${target}-app`)];
  const platforms = manifest.platforms ?? {};
  const keys = Object.keys(platforms);
  if (targets.some((target) => !Object.hasOwn(platforms, target)) ||
      keys.some((key) => !allowed.includes(key))) {
    throw new Error('Expected Apple Silicon and Intel updater entries and only Mac app aliases');
  }

  const url = platforms[targets[0]]?.url;
  if (!prefix || typeof url !== 'string' || !url.startsWith(prefix) ||
      keys.some((key) => platforms[key]?.url !== url)) {
    throw new Error('Both Mac updater entries must use the same archive on this release');
  }
  const archive = url.slice(prefix.length);
  if (!/^[A-Za-z0-9_.-]+\.app\.tar\.gz$/.test(archive)) {
    throw new Error('Expected a Mac app archive filename');
  }

  const assets = draft.assets.map(({ name }) => name);
  const dmgs = assets.filter((name) => /^[A-Za-z0-9_.-]+\.dmg$/.test(name));
  const expected = ['latest.json', archive, `${archive}.sig`, ...dmgs];
  if (dmgs.length !== 1 || assets.length !== expected.length ||
      expected.some((name) => !assets.includes(name))) {
    throw new Error('Expected only latest.json, one universal DMG, and the referenced Mac archive and signature');
  }
  process.stdout.write(`${archive}\n`);
} catch (error) {
  console.error(`Mac preview verification failed: ${error.message}`);
  process.exitCode = 1;
}
