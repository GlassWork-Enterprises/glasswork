/**
 * What a browser would fetch on its own when it renders some HTML: the
 * POL-11 trap's stand-in for a network monitor. It reads the markup the
 * way an HTML tokenizer does (unquoted values, `<tag/attr=…>`), lists the
 * requests the elements start without a click, and judges each against
 * the Content Security Policies in force.
 *
 * Deliberately small. Not modelled: script execution, CSS beyond `url()`
 * and `@import`, and `<base>` rewriting. Modelled because both WebKit and
 * Chromium do it: a hash source admits an external script whose
 * `integrity` names that hash, and the script's request goes out before
 * its integrity check fails.
 */

export interface Tag {
  name: string;
  attrs: Map<string, string>;
}

type Token = { tag: Tag } | { rawText: { name: string; text: string } };

const RAW_TEXT = new Set(['script', 'style', 'textarea', 'title', 'xmp']);

function decodeEntities(value: string): string {
  return value
    .replace(/&quot;/g, '"')
    .replace(/&#x27;|&#39;|&apos;/g, "'")
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&#x([0-9a-f]+);/gi, (_, hex: string) => String.fromCodePoint(parseInt(hex, 16)))
    .replace(/&#(\d+);/g, (_, dec: string) => String.fromCodePoint(Number(dec)))
    .replace(/&amp;/g, '&');
}

function* tokens(html: string): Generator<Token> {
  let i = 0;
  while (i < html.length) {
    const open = html.indexOf('<', i);
    if (open < 0) return;
    if (html.startsWith('<!--', open)) {
      const end = html.indexOf('-->', open + 4);
      i = end < 0 ? html.length : end + 3;
      continue;
    }
    if (!/[a-zA-Z]/.test(html[open + 1] ?? '')) {
      // An end tag, a doctype or a stray `<`.
      const end = html.indexOf('>', open + 1);
      i = end < 0 ? html.length : end + 1;
      continue;
    }
    let j = open + 1;
    while (j < html.length && !/[\s/>]/.test(html[j])) j += 1;
    const name = html.slice(open + 1, j).toLowerCase();
    const attrs = new Map<string, string>();
    while (j < html.length && html[j] !== '>') {
      if (/[\s/]/.test(html[j])) {
        j += 1;
        continue;
      }
      let k = j;
      while (k < html.length && !/[\s/>=]/.test(html[k])) k += 1;
      const attr = html.slice(j, k).toLowerCase();
      j = k;
      while (j < html.length && /\s/.test(html[j])) j += 1;
      let value = '';
      if (html[j] === '=') {
        j += 1;
        while (j < html.length && /\s/.test(html[j])) j += 1;
        const quote = html[j];
        if (quote === '"' || quote === "'") {
          const end = html.indexOf(quote, j + 1);
          value = html.slice(j + 1, end < 0 ? html.length : end);
          j = end < 0 ? html.length : end + 1;
        } else {
          k = j;
          while (k < html.length && !/[\s>]/.test(html[k])) k += 1;
          value = html.slice(j, k);
          j = k;
        }
      }
      if (attr && !attrs.has(attr)) attrs.set(attr, decodeEntities(value));
    }
    i = j + 1;
    yield { tag: { name, attrs } };
    if (RAW_TEXT.has(name)) {
      const close = html.toLowerCase().indexOf(`</${name}`, i);
      const end = close < 0 ? html.length : close;
      yield { rawText: { name, text: html.slice(i, end) } };
      i = end;
    }
  }
}

/** A request an element starts on its own: a fetch governed by a CSP
 *  directive, or a navigation of the document itself. */
export type Request =
  | { kind: 'fetch'; directive: string; url: string; policies: string[]; integrity: string[] }
  | { kind: 'navigate'; url: string };

function cssUrls(css: string): { directive: string; url: string }[] {
  const found: { directive: string; url: string }[] = [];
  for (const match of css.matchAll(/@import\s+(?:url\()?\s*["']?([^"')\s;]+)/gi)) {
    found.push({ directive: 'style-src', url: match[1] });
  }
  for (const match of css.matchAll(/url\(\s*["']?([^"')\s]+)["']?\s*\)/gi)) {
    found.push({ directive: 'img-src', url: match[1] });
  }
  return found;
}

function srcsetUrls(srcset: string): string[] {
  return srcset
    .split(',')
    .map((candidate) => candidate.trim().split(/\s+/)[0])
    .filter(Boolean);
}

type Fetch = { directive: string; url: string; integrity: string[] };

function fetchesOf(tag: Tag): Fetch[] {
  const a = tag.attrs;
  const out: Fetch[] = [];
  const add = (directive: string, url: string | undefined, integrity: string[] = []) => {
    if (url?.trim()) out.push({ directive, url: url.trim(), integrity });
  };
  switch (tag.name) {
    case 'img':
      add('img-src', a.get('src'));
      srcsetUrls(a.get('srcset') ?? '').forEach((url) => add('img-src', url));
      break;
    case 'image':
      add('img-src', a.get('href') ?? a.get('xlink:href'));
      break;
    case 'input':
      if (a.get('type')?.toLowerCase() === 'image') add('img-src', a.get('src'));
      break;
    case 'video':
      add('media-src', a.get('src'));
      add('img-src', a.get('poster'));
      break;
    case 'audio':
    case 'track':
      add('media-src', a.get('src'));
      break;
    case 'source':
      add('media-src', a.get('src'));
      srcsetUrls(a.get('srcset') ?? '').forEach((url) => add('img-src', url));
      break;
    case 'iframe':
    case 'frame':
      add('frame-src', a.get('src'));
      break;
    case 'embed':
      add('object-src', a.get('src'));
      break;
    case 'object':
      add('object-src', a.get('data'));
      break;
    case 'script':
      add('script-src', a.get('src'), (a.get('integrity') ?? '').split(/\s+/).filter(Boolean));
      break;
    case 'link': {
      const rel = (a.get('rel') ?? '').toLowerCase().split(/\s+/);
      if (rel.includes('stylesheet')) add('style-src', a.get('href'));
      // DNS prefetch and preconnect are outside CSP altogether.
      else if (rel.some((r) => r === 'dns-prefetch' || r === 'preconnect')) add('ungoverned', a.get('href'));
      else if (rel.some((r) => ['icon', 'preload', 'prefetch', 'modulepreload'].includes(r))) {
        add('default-src', a.get('href'));
      }
      break;
    }
  }
  add('img-src', a.get('background'));
  cssUrls(a.get('style') ?? '').forEach((f) => out.push({ ...f, integrity: [] }));
  return out;
}

function refreshUrl(tag: Tag): string | null {
  if (tag.name !== 'meta' || tag.attrs.get('http-equiv')?.toLowerCase() !== 'refresh') return null;
  const match = /url\s*=\s*['"]?([^'"\s;]+)/i.exec(tag.attrs.get('content') ?? '');
  return match ? match[1] : null;
}

/**
 * The requests rendering `html` starts on its own. `inherited` are the
 * policies already in force (a srcdoc frame inherits its parent's); a
 * `<meta http-equiv="Content-Security-Policy">` adds its policy for the
 * elements after it.
 */
export function requestsOf(html: string, inherited: string[]): Request[] {
  const policies = [...inherited];
  const requests: Request[] = [];
  for (const token of tokens(html)) {
    if ('rawText' in token) {
      if (token.rawText.name === 'style') {
        for (const f of cssUrls(token.rawText.text)) {
          requests.push({ kind: 'fetch', ...f, integrity: [], policies: [...policies] });
        }
      }
      continue;
    }
    const { tag } = token;
    if (tag.name === 'meta' && tag.attrs.get('http-equiv')?.toLowerCase() === 'content-security-policy') {
      policies.push(tag.attrs.get('content') ?? '');
      continue;
    }
    const refresh = refreshUrl(tag);
    if (refresh) requests.push({ kind: 'navigate', url: refresh });
    for (const f of fetchesOf(tag)) requests.push({ kind: 'fetch', ...f, policies: [...policies] });
  }
  return requests;
}

// ── Content Security Policy ───────────────────────────────────────────

const FALLBACK: Record<string, string[]> = {
  'frame-src': ['frame-src', 'child-src', 'default-src'],
};

function directives(policy: string): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const part of policy.split(';')) {
    const [name, ...sources] = part.trim().split(/\s+/);
    if (name && !map.has(name.toLowerCase())) map.set(name.toLowerCase(), sources);
  }
  return map;
}

function sourceMatches(source: string, url: URL, self: URL): boolean {
  const s = source.toLowerCase();
  if (s === "'self'") return url.origin === self.origin && url.origin !== 'null';
  if (s.startsWith("'")) return false;
  if (s === '*') return !['data:', 'blob:', 'filesystem:'].includes(url.protocol);
  if (/^[a-z][a-z0-9+.-]*:$/.test(s)) {
    return url.protocol === s || (s === 'http:' && url.protocol === 'https:') || (s === 'ws:' && url.protocol === 'wss:');
  }
  const m = /^(?:([a-z][a-z0-9+.-]*):\/\/)?(\*\.)?([^/:]+)(?::(\d+|\*))?(\/.*)?$/.exec(s);
  if (!m) return false;
  const [, scheme, wildcard, host, port, path] = m;
  if (scheme && url.protocol !== `${scheme}:` && !(scheme === 'http' && url.protocol === 'https:')) return false;
  if (!scheme && !['http:', 'https:'].includes(url.protocol)) return false;
  const hostname = url.hostname.toLowerCase();
  if (wildcard ? !hostname.endsWith(`.${host}`) : host !== '*' && hostname !== host) return false;
  if (port && port !== '*') {
    const actual = url.port || (url.protocol === 'https:' ? '443' : '80');
    if (actual !== port) return false;
  } else if (!port && url.port && url.port !== (url.protocol === 'https:' ? '443' : '80')) {
    return false;
  }
  return !path || path.endsWith('/') ? url.pathname.startsWith(path ?? '/') : url.pathname === path;
}

/**
 * Whether `policy` lets a document at `self` fetch `url` under `directive`.
 * `integrity` is a script element's integrity metadata: when every item
 * names a hash source of the list, the script is admitted wherever it is.
 */
export function cspAllows(
  policy: string,
  directive: string,
  url: string,
  { self = 'tauri://localhost', integrity = [] as string[] } = {}
): boolean {
  if (directive === 'ungoverned') return true;
  const map = directives(policy);
  const chain = FALLBACK[directive] ?? [directive, 'default-src'];
  const name = chain.find((d) => map.has(d));
  if (!name) return true;
  const list = map.get(name) ?? [];
  if (directive === 'script-src' && integrity.length > 0) {
    const hashes = list.filter((s) => /^'sha(256|384|512)-/i.test(s)).map((s) => s.slice(1, -1));
    if (integrity.every((item) => hashes.includes(item.split('?')[0]))) return true;
  }
  let parsed: URL;
  try {
    parsed = new URL(url, self);
  } catch {
    return false;
  }
  return list.some((source) => sourceMatches(source, parsed, new URL(self)));
}
