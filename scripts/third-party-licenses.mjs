// Writes THIRD_PARTY_LICENSES.md, which every installer bundles: the
// third-party software compiled or bundled into the GlassWork desktop app,
// with the license and notice texts those licenses require to travel with
// it. `--check` writes nothing and fails when the committed file is stale;
// CI runs it. Regenerate after changing Cargo.lock, pnpm-lock.yaml, NOTICE or
// a vendor script's pin:
//
//   node scripts/third-party-licenses.mjs
//
// Sources:
// - NOTICE, verbatim: native libraries, vendored forks, fonts and runtime
//   downloads are described there by hand.
// - Rust: `cargo metadata` for apps/desktop/src-tauri, the normal and build
//   dependencies of the release targets. Dev-dependencies never ship.
//   First-party path crates are skipped; a path crate under a vendor/
//   directory is a third-party fork and is listed.
// - npm: `pnpm licenses list --prod` for @glasswork/desktop and the
//   workspace packages it depends on.
// - Native libraries: the prebuilt PDFium and llama.cpp builds the
//   installers carry, at the releases their vendor scripts pin, with license
//   texts committed under scripts/license-texts/.
// - Fonts: the license texts that ship beside the embedded font files.
//
// The license gates (deny.toml, check-npm-licenses.mjs) decide what may
// ship; this script only reproduces what does.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const OUTPUT = path.join(ROOT, 'THIRD_PARTY_LICENSES.md');
const STANDARD_TEXTS = path.join(ROOT, 'scripts/license-texts');

// Every target the project packages an installer for. The v0.0.1 preview
// release ships macOS alone, but CI still packages Windows and Linux, so the
// list keeps their crates and stays valid when those installers return. The
// targets .github/workflows/release.yml vendors PDFium for (its
// `for pair in asset=triple ...; do` loop) are the ones it ships, and each
// must be named here.
const PACKAGED_TARGETS = [
  'aarch64-apple-darwin',
  'x86_64-apple-darwin',
  'x86_64-unknown-linux-gnu',
  'x86_64-pc-windows-msvc',
];

function releaseTargets() {
  const workflow = fs.readFileSync(path.join(ROOT, '.github/workflows/release.yml'), 'utf8');
  const shipped = [...workflow.matchAll(/^\s+for pair in ((?:[\w-]+=[\w-]+ ?)+); do$/gm)].flatMap(
    ([, pairs]) => pairs.split(' ').map((pair) => pair.split('=')[1]),
  );
  if (shipped.length === 0) throw new Error('release.yml names no pdfium targets: update releaseTargets()');
  const unlisted = shipped.filter((target) => !PACKAGED_TARGETS.includes(target));
  if (unlisted.length > 0) throw new Error(`release.yml ships targets missing from PACKAGED_TARGETS: ${unlisted.join(', ')}`);
  return PACKAGED_TARGETS;
}

const LICENSE_FILE = /^(licen[cs]e|copying|notice|unlicense|copyright)/i;

// Crates that compile another project's source keep that project's license
// below the crate root, where the root scan does not look.
const BUNDLED_SOURCE_LICENSES = {
  'chrono-tz': ['tz/LICENSE'],
  'regex-syntax': ['src/unicode_tables/LICENSE-UNICODE'],
  ring: [
    'third_party/fiat/LICENSE',
    'src/polyfill/once_cell/LICENSE-APACHE',
    'src/polyfill/once_cell/LICENSE-MIT',
  ],
  'tracing-core': ['src/spin/LICENSE'],
  'whisper-rs-sys': ['whisper.cpp/LICENSE'],
  'zstd-sys': ['zstd/LICENSE'],
};

// Crates that build in another project's code without its license files.
// libduckdb-sys compiles the third_party/ sources of the DuckDB release it
// bundles: these are DuckDB's own copies, fetched at the commit its sources
// report (v1.5.6, 069cc9f9b5). webview2-com-sys statically links
// Microsoft's WebView2 loader (WebView2LoaderStatic.lib) from WebView2 SDK
// 1.0.3800.47 (its CHANGELOG); the text is that NuGet package's license
// (https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47/License).
// Upgrading either crate must replace its directory.
const UPSTREAM_LICENSE_DIRS = {
  'libduckdb-sys 1.10506.1': 'scripts/license-texts/duckdb-v1.5.6',
  'webview2-com-sys 0.39.1': 'scripts/license-texts/webview2-sdk-1.0.3800.47',
};

// Prebuilt native libraries the installers bundle beside the app. The
// version comes from the vendor script that pins it, and the texts live in
// scripts/license-texts/<dir>/, so a pin bump without new texts fails here.
// PDFium's text is its LICENSE at the chromium/<build> branch; pdfium-binaries'
// is its LICENSE at the same tag; llama.cpp's is its LICENSE at the pinned
// commit. Each installer also carries the texts of the components the library
// links, beside it (vendor-pdfium.sh and vendor-llama.sh copy and check them).
const NATIVE_LIBRARIES = [
  {
    name: 'PDFium',
    pin: ['scripts/vendor-pdfium.sh', 'PDFIUM_RELEASE'],
    license: 'BSD-3-Clause, Apache-2.0',
    url: (version) => `https://pdfium.googlesource.com/pdfium/+/refs/heads/${version}`,
    texts: (version) => [`pdfium-${version.replace('/', '-')}/PDFium-LICENSE`],
  },
  {
    name: 'pdfium-binaries (the PDFium build)',
    pin: ['scripts/vendor-pdfium.sh', 'PDFIUM_RELEASE'],
    license: 'MIT',
    url: (version) => `https://github.com/bblanchon/pdfium-binaries/releases/tag/${encodeURIComponent(version)}`,
    texts: (version) => [`pdfium-${version.replace('/', '-')}/pdfium-binaries-LICENSE`],
  },
  {
    name: 'llama.cpp llama-server (macOS, Apple Silicon)',
    pin: ['scripts/vendor-llama.sh', 'LLAMA_RELEASE'],
    license: 'MIT',
    url: (version) => `https://github.com/ggml-org/llama.cpp/releases/tag/${version}`,
    texts: (version) => [`llama.cpp-${version}/LICENSE`],
  },
];

// A package that ships no license file gets the standard text of the first
// license it offers in this order (scripts/license-texts/<id>.txt).
const STANDARD_TEXT_PREFERENCE = ['MIT', 'BSD-3-Clause', 'Unlicense', 'MPL-2.0'];

// Every font file the repository tracks must match one entry's file pattern.
const FONTS = [
  ['JetBrains Mono', 'OFL-1.1', 'https://github.com/JetBrains/JetBrainsMono', 'apps/desktop/src-tauri/assets/fonts/OFL.txt', /^JetBrainsMono-/],
  ['Inter', 'OFL-1.1', 'https://github.com/rsms/inter', 'apps/desktop/src-tauri/assets/fonts/Inter-OFL.txt', /^Inter-/],
  ['Carlito', 'OFL-1.1', 'https://github.com/googlefonts/carlito', 'packages/glassslides/crates/glassslides-core/assets/fonts/Carlito-OFL.txt', /^Carlito-/],
  ['Liberation Sans, Serif and Mono', 'OFL-1.1', 'https://github.com/liberationfonts/liberation-fonts', 'packages/glassslides/crates/glassslides-core/assets/fonts/Liberation-OFL.txt', /^Liberation(Sans|Serif|Mono)-/],
  ['Caladea', 'Apache-2.0', 'https://github.com/huertatipografica/Caladea', 'packages/glassslides/crates/glassslides-core/assets/fonts/Caladea-LICENSE.txt', /^Caladea-/],
];

function run(command, args, cwd) {
  return execFileSync(command, args, { cwd, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 });
}

function normalize(text) {
  return text
    .replace(/^\uFEFF/, '')
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) => line.trimEnd())
    .join('\n')
    .trim();
}

function licenseFiles(dir) {
  return fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && LICENSE_FILE.test(entry.name))
    .map((entry) => entry.name)
    .sort();
}

function readTexts(dir, files) {
  return files.map((file) => ({ title: file, text: fs.readFileSync(path.join(dir, file), 'utf8') }));
}

// The standard text of the license a package without license files offers,
// with the copyright holder taken from the package metadata.
function standardText(pkg) {
  // "A OR B" and the legacy "A/B" offer a choice; "A AND B" needs both texts.
  const offered = pkg.license.split(/[^A-Za-z0-9.+-]+/);
  const id = STANDARD_TEXT_PREFERENCE.find((candidate) => offered.includes(candidate));
  if (!id || offered.includes('AND')) {
    throw new Error(
      `${pkg.name} ${pkg.version} ships no license file and offers "${pkg.license}": ` +
        `add its standard text to scripts/license-texts/ and STANDARD_TEXT_PREFERENCE`,
    );
  }
  const holders = pkg.holders || `the ${pkg.name} authors`;
  const body = fs
    .readFileSync(path.join(STANDARD_TEXTS, `${id}.txt`), 'utf8')
    .replace('{{copyright}}', `Copyright (c) ${holders}`);
  const note =
    `${pkg.name} ships no license file; this is the standard ${id} text, ` +
    `with the copyright holder taken from its package metadata.`;
  return { title: `${id} (standard text)`, text: `${note}\n\n${body}` };
}

// Texts bundled below the root do not cover the package's own license.
function withStandardText(pkg, shipsOwnLicense) {
  if (!shipsOwnLicense) pkg.texts.unshift(standardText(pkg));
  return pkg;
}

function rustCrates() {
  const tauriDir = path.join(ROOT, 'apps/desktop/src-tauri');
  const filters = releaseTargets().flatMap((target) => ['--filter-platform', target]);
  const metadata = JSON.parse(
    run('cargo', ['metadata', '--format-version', '1', '--locked', ...filters], tauriDir),
  );
  const packages = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
  const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
  const reached = new Set();
  const pending = [metadata.resolve.root];
  while (pending.length > 0) {
    const id = pending.pop();
    if (reached.has(id)) continue;
    reached.add(id);
    for (const dep of nodes.get(id).deps) {
      if (dep.dep_kinds.some((kind) => kind.kind !== 'dev')) pending.push(dep.pkg);
    }
  }

  const crates = [];
  for (const id of reached) {
    const pkg = packages.get(id);
    const dir = path.dirname(pkg.manifest_path);
    const vendored = !pkg.source && dir.split(path.sep).includes('vendor');
    if (!pkg.source && !vendored) continue;
    const own = licenseFiles(dir);
    if (pkg.license_file && !own.includes(pkg.license_file)) own.push(pkg.license_file);
    const bundled = BUNDLED_SOURCE_LICENSES[pkg.name] ?? [];
    for (const file of bundled) {
      if (!fs.existsSync(path.join(dir, file))) {
        throw new Error(`${pkg.name} ${pkg.version} no longer has ${file}: update BUNDLED_SOURCE_LICENSES`);
      }
    }
    const texts = readTexts(dir, [...own, ...bundled]);
    const upstream = UPSTREAM_LICENSE_DIRS[`${pkg.name} ${pkg.version}`];
    for (const file of upstream ? fs.readdirSync(path.join(ROOT, upstream)).sort() : []) {
      const title = `${path.basename(upstream)}/${file}`;
      texts.push({ title, text: fs.readFileSync(path.join(ROOT, upstream, file), 'utf8') });
    }
    const crate = {
      name: pkg.name,
      version: pkg.version,
      license: pkg.license ?? `see ${pkg.license_file}`,
      url: vendored
        ? `${pkg.repository ?? 'upstream'} (modified fork at ${path.relative(ROOT, dir).split(path.sep).join('/')})`
        : `https://crates.io/crates/${pkg.name}/${pkg.version}`,
      holders: pkg.authors.join(', '),
      texts,
    };
    crates.push(withStandardText(crate, own.length > 0));
  }
  const shipped = new Set(crates.flatMap((c) => [c.name, `${c.name} ${c.version}`]));
  const stale = [...Object.keys(BUNDLED_SOURCE_LICENSES), ...Object.keys(UPSTREAM_LICENSE_DIRS)].filter(
    (key) => !shipped.has(key),
  );
  if (stale.length > 0) {
    throw new Error(`License overrides name crates that no longer ship: ${stale.join(', ')}`);
  }
  return crates;
}

function npmPackages() {
  const byLicense = JSON.parse(
    run('pnpm', ['--filter', '@glasswork/desktop...', 'licenses', 'list', '--prod', '--json'], ROOT),
  );
  const packages = [];
  for (const [license, entries] of Object.entries(byLicense)) {
    for (const entry of entries) {
      for (const dir of entry.paths) {
        const { version } = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
        const texts = readTexts(dir, licenseFiles(dir));
        const pkg = {
          name: entry.name,
          version,
          license,
          url: `https://www.npmjs.com/package/${entry.name}/v/${version}`,
          holders: entry.author ?? '',
          texts,
        };
        packages.push(withStandardText(pkg, texts.length > 0));
      }
    }
  }
  return packages;
}

function nativeLibraries() {
  return NATIVE_LIBRARIES.map(({ name, pin: [script, variable], license, url, texts }) => {
    const pinned = fs.readFileSync(path.join(ROOT, script), 'utf8').match(new RegExp(`^${variable}="([^"]+)"$`, 'm'));
    if (!pinned) throw new Error(`${script} no longer sets ${variable}: update NATIVE_LIBRARIES`);
    const version = pinned[1];
    const files = texts(version);
    for (const file of files) {
      if (!fs.existsSync(path.join(STANDARD_TEXTS, file))) {
        throw new Error(`${script} pins ${name} ${version}: add its license text at scripts/license-texts/${file}`);
      }
    }
    return { name, version, license, url: url(version), texts: readTexts(STANDARD_TEXTS, files) };
  });
}

function fonts() {
  const tracked = run('git', ['ls-files', '*.ttf', '*.otf', '*.woff', '*.woff2'], ROOT).split('\n').filter(Boolean);
  const unlisted = tracked.filter((file) => !FONTS.some(([, , , , files]) => files.test(path.basename(file))));
  if (unlisted.length > 0) throw new Error(`Font files with no FONTS entry: ${unlisted.join(', ')}`);
  return FONTS.map(([name, license, url, file]) => ({
    name,
    version: 'embedded',
    license,
    url,
    texts: readTexts(ROOT, [file]),
  }));
}

// Code-point order, so the output does not depend on the ICU build.
function byNameThenVersion(a, b) {
  const key = (pkg) => `${pkg.name} ${pkg.version}`;
  return key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0;
}

function fenced(text) {
  const longestRun = Math.max(0, ...(text.match(/`+/g) ?? []).map((run) => run.length));
  const fence = '`'.repeat(Math.max(3, longestRun + 1));
  return `${fence}text\n${text}\n${fence}`;
}

function render(sections, notice) {
  // Number each distinct text once, in order of first use.
  const texts = new Map();
  const textNumbers = (pkg) =>
    pkg.texts.map(({ title, text }) => {
      const normalized = normalize(text);
      const key = createHash('sha256').update(normalized).digest('hex');
      if (!texts.has(key)) texts.set(key, { number: texts.size + 1, title, text: normalized, users: [] });
      const entry = texts.get(key);
      entry.users.push(`${pkg.name} ${pkg.version}`);
      return entry.number;
    });

  const tables = sections.map(({ heading, intro, column, items }) => {
    const rows = items.map((pkg) => {
      const numbers = [...new Set(textNumbers(pkg))]
        .sort((a, b) => a - b)
        .map((n) => `[${n}](#text-${n})`)
        .join(', ');
      return `| ${pkg.name} | ${pkg.version} | ${pkg.license} | ${pkg.url} | ${numbers} |`;
    });
    return [
      `## ${heading} (${items.length})`,
      '',
      intro,
      '',
      `| ${column} | Version | License | Source | Texts |`,
      '|---|---|---|---|---|',
      ...rows,
    ].join('\n');
  });

  const textBlocks = [...texts.values()].map(({ number, title, text, users }) =>
    [
      `### Text ${number}: ${title}`,
      `<a id="text-${number}"></a>`,
      '',
      `Used by ${users.length === 1 ? users[0] : `${users.length} packages`}.`,
      '',
      fenced(text),
    ].join('\n'),
  );

  return [
    '# Third-party licenses',
    '',
    '<!-- Generated by scripts/third-party-licenses.mjs. Do not edit by hand. -->',
    '',
    'GlassWork is Copyright (c) 2026 GlassWork Enterprises Inc. and GlassWork contributors,',
    'licensed under the Apache License, Version 2.0. GlassWork includes the third-party',
    'software listed below. Each table row names the license texts that apply to it; each',
    'distinct text is reproduced once, at the end of this file.',
    '',
    '## GlassWork NOTICE',
    '',
    fenced(normalize(notice)),
    '',
    ...tables.flatMap((table) => [table, '']),
    `## License texts (${texts.size})`,
    '',
    ...textBlocks.flatMap((block) => [block, '']),
  ].join('\n');
}

const check = process.argv.includes('--check');
const markdown = render(
  [
    {
      heading: 'Rust crates',
      intro:
        'Compiled into the desktop app for macOS, Windows and Linux: normal and build ' +
        'dependencies of apps/desktop/src-tauri, including the GlassPDF, GlassDocx and ' +
        'GlassSlides crates.',
      column: 'Crate',
      items: rustCrates().sort(byNameThenVersion),
    },
    {
      heading: 'npm packages',
      intro: 'Production dependencies of the desktop frontend and the workspace packages it bundles.',
      column: 'Package',
      items: npmPackages().sort(byNameThenVersion),
    },
    {
      heading: 'Native libraries',
      intro:
        'Prebuilt libraries the installers ship beside the app, at the releases ' +
        '`scripts/vendor-pdfium.sh` and `scripts/vendor-llama.sh` pin (llama.cpp ships in ' +
        'macOS builds only). The license texts of the code each one links ship beside ' +
        'it, in `resources/pdfium/<target-triple>/licenses/` and ' +
        '`resources/llama/aarch64-apple-darwin/licenses/`; NOTICE above names those components.',
      column: 'Library',
      items: nativeLibraries(),
    },
    {
      heading: 'Fonts',
      intro: 'Font files embedded in the desktop app; NOTICE describes where each is used.',
      column: 'Font',
      items: fonts(),
    },
  ],
  fs.readFileSync(path.join(ROOT, 'NOTICE'), 'utf8'),
) + '\n';

if (check) {
  const committed = fs.existsSync(OUTPUT) ? fs.readFileSync(OUTPUT, 'utf8').replace(/\r\n/g, '\n') : '';
  if (committed !== markdown) {
    console.error('THIRD_PARTY_LICENSES.md is stale. Run: node scripts/third-party-licenses.mjs');
    process.exit(1);
  }
  console.log('THIRD_PARTY_LICENSES.md is current.');
} else {
  fs.writeFileSync(OUTPUT, markdown);
  console.log(`Wrote ${path.relative(ROOT, OUTPUT)} (${Math.round(markdown.length / 1024)} KB).`);
}
