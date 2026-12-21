// Dependency-license gate for the pnpm workspace, run in CI after
// `pnpm install --frozen-lockfile`. Reads `pnpm licenses list --json`
// (production and dev dependencies) and fails on any package whose license
// is neither on the allowlist nor covered by a reviewed exception below.
// Rust dependencies have the same gate in apps/desktop/src-tauri/deny.toml.
import { execFileSync } from 'node:child_process';

const ALLOWED = new Set([
  'MIT',
  'Apache-2.0',
  'BSD-2-Clause',
  'BSD-3-Clause',
  '0BSD',
  'ISC',
  'Zlib',
]);

// Per-package exceptions, each reviewed 2026-08-10. A trailing `*` matches a
// package-name prefix (needed for platform-specific binary packages, which
// differ between macOS and the Linux CI runners). A new package arriving with
// one of these licenses still fails until it is reviewed and added here.
const EXCEPTIONS = [
  // Prebuilt libvips for Next.js image optimization (apps/web). LGPL applies
  // to the dynamically linked libvips binary, which we use unmodified.
  { package: '@img/sharp-libvips-*', allow: ['LGPL-3.0-or-later'] },
  // Accessibility rules engine, dev-only: via eslint-plugin-jsx-a11y, and a
  // pinned devDependency of the GlassDocx viewer and desktop a11y specs, which
  // inject its unmodified bundle into the page under test. Never shipped.
  // MPL-2.0 is file-level copyleft; we modify nothing.
  { package: 'axe-core', allow: ['MPL-2.0'] },
  // Browser-support data used by browserslist at build time; CC-BY covers
  // the data, not our code.
  { package: 'caniuse-lite', allow: ['CC-BY-4.0'] },
  // Bare legacy "BSD" tag (not a valid SPDX id); upstream ships a
  // BSD-2-Clause license file. Via mammoth -> lop in apps/cloud-api.
  { package: 'duck', allow: ['BSD'] },
  // PSF-style permissive license inherited from Python's argparse.
  { package: 'argparse', allow: ['Python-2.0'] },
  // IANA registry data; CC0 is a public-domain dedication.
  { package: 'language-subtag-registry', allow: ['CC0-1.0'] },
  // Public-domain dedication (OSI approved).
  { package: 'robust-predicates', allow: ['Unlicense'] },
  // Dev-only glob matcher via eslint-config-next. BlueOak 1.0 grants broad
  // copyright and patent permissions; minimatch is not shipped in the app.
  { package: 'minimatch', allow: ['BlueOak-1.0.0'] },
];

// Split an SPDX expression on a top-level operator, ignoring operators
// inside parentheses.
function splitTopLevel(expr, op) {
  const parts = [];
  let depth = 0;
  let current = '';
  for (const token of expr.split(/\s+/)) {
    if (depth === 0 && token === op) {
      parts.push(current.trim());
      current = '';
    } else {
      current += ` ${token}`;
    }
    for (const ch of token) {
      if (ch === '(') depth += 1;
      if (ch === ')') depth -= 1;
    }
  }
  parts.push(current.trim());
  return parts;
}

function stripOuterParens(expr) {
  let result = expr.trim();
  while (result.startsWith('(') && result.endsWith(')')) {
    let depth = 0;
    let enclosing = true;
    for (let i = 0; i < result.length - 1; i += 1) {
      if (result[i] === '(') depth += 1;
      if (result[i] === ')') depth -= 1;
      if (depth === 0) {
        enclosing = false;
        break;
      }
    }
    if (!enclosing) break;
    result = result.slice(1, -1).trim();
  }
  return result;
}

// True when the SPDX expression is satisfied by the allowlist plus the
// package's exception ids: any OR branch may satisfy, every AND part must.
function licenseAllowed(expr, extraIds) {
  const stripped = stripOuterParens(expr);
  const orParts = splitTopLevel(stripped, 'OR');
  if (orParts.length > 1) return orParts.some((part) => licenseAllowed(part, extraIds));
  const andParts = splitTopLevel(stripped, 'AND');
  if (andParts.length > 1) return andParts.every((part) => licenseAllowed(part, extraIds));
  return ALLOWED.has(stripped) || extraIds.has(stripped);
}

function exceptionIdsFor(packageName) {
  const ids = new Set();
  for (const exception of EXCEPTIONS) {
    const matches = exception.package.endsWith('*')
      ? packageName.startsWith(exception.package.slice(0, -1))
      : packageName === exception.package;
    if (matches) for (const id of exception.allow) ids.add(id);
  }
  return ids;
}

const output = execFileSync('pnpm', ['licenses', 'list', '--json'], {
  cwd: new URL('..', import.meta.url),
  encoding: 'utf8',
  maxBuffer: 64 * 1024 * 1024,
});

let byLicense;
try {
  byLicense = JSON.parse(output);
} catch {
  console.error('Could not parse `pnpm licenses list --json` output:');
  console.error(output.slice(0, 2000));
  process.exit(1);
}

let checked = 0;
const violations = [];
for (const [license, packages] of Object.entries(byLicense)) {
  for (const pkg of packages) {
    checked += 1;
    if (!licenseAllowed(license, exceptionIdsFor(pkg.name))) {
      violations.push(`- ${pkg.name} ${pkg.versions.join(', ')}: ${license}`);
    }
  }
}

// A broken install would list almost nothing and pass vacuously; the
// workspace has hundreds of dependencies, so treat a tiny result as failure.
if (checked < 100) {
  console.error(
    `Only ${checked} packages reported - node_modules looks incomplete. Run pnpm install first.`,
  );
  process.exit(1);
}

if (violations.length > 0) {
  console.error(`${violations.length} package(s) with unapproved licenses:`);
  for (const violation of violations.sort()) console.error(violation);
  console.error(
    '\nEither replace the dependency or, after review, add an exception in scripts/check-npm-licenses.mjs.',
  );
  process.exit(1);
}

console.log(`npm license gate passed: ${checked} packages checked.`);
