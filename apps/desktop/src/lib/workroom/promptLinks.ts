export interface PromptSourceUrl {
  url: string;
}

interface PromptSourceComparable {
  locator: string;
  title?: string | null;
  metadata?: {
    locatorCanonical?: string | null;
  } | null;
}

const URL_LIKE_PATTERN =
  /https?:\/\/[^\s<>"'`]+|www\.[^\s<>"'`]+|[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+(?:\/[^\s<>"'`]*)?/gi;
const COMMON_BARE_URL_TLDS = new Set([
  'ai',
  'app',
  'biz',
  'ca',
  'co',
  'com',
  'dev',
  'edu',
  'gov',
  'io',
  'me',
  'net',
  'org',
  'us',
  'uk',
]);

function trimUrlCandidate(candidate: string): string {
  let value = candidate.trim();
  let changed = true;

  while (changed) {
    const before = value;
    value = value.replace(/[.,;:!?]+$/g, '').replace(/[\]}]+$/g, '');
    while (value.endsWith(')') && parenBalance(value) < 0) {
      value = value.slice(0, -1);
    }
    changed = value !== before;
  }

  return value;
}

function parenBalance(value: string): number {
  let balance = 0;
  for (const char of value) {
    if (char === '(') balance += 1;
    if (char === ')') balance -= 1;
  }
  return balance;
}

function httpUrl(candidate: string): string | null {
  try {
    const parsed = new URL(candidate);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    parsed.hash = '';
    return parsed.toString();
  } catch {
    return null;
  }
}

function promptUrl(candidate: string): string | null {
  const trimmed = trimUrlCandidate(candidate);
  const hasScheme = /^https?:\/\//i.test(trimmed);
  const normalized = hasScheme ? trimmed : `https://${trimmed}`;
  try {
    const parsed = new URL(normalized);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    if (!hasScheme && !bareHostnameLooksLikeUrl(parsed.hostname)) return null;
    parsed.hash = '';
    return parsed.toString();
  } catch {
    return null;
  }
}

function bareHostnameLooksLikeUrl(hostname: string): boolean {
  const labels = hostname.toLowerCase().replace(/\.$/, '').split('.');
  if (labels.length < 2) return false;
  if (
    labels.some(
      (label) =>
        !label ||
        label.length > 63 ||
        label.startsWith('-') ||
        label.endsWith('-') ||
        !/^[a-z0-9-]+$/.test(label)
    )
  ) {
    return false;
  }
  return COMMON_BARE_URL_TLDS.has(labels[labels.length - 1]);
}

function hasBareUrlBoundary(input: string, index: number): boolean {
  if (index === 0) return true;
  return /[\s([<{:"']/.test(input[index - 1]);
}

export function canonicalSourceLocator(locator: string): string {
  const normalized = httpUrl(locator.trim());
  if (!normalized) return locator.trim();
  return normalized.endsWith('/') ? normalized.slice(0, -1) : normalized;
}

export function extractPromptSourceUrls(input: string): PromptSourceUrl[] {
  const seen = new Set<string>();
  const sources: PromptSourceUrl[] = [];

  for (const match of input.matchAll(URL_LIKE_PATTERN)) {
    const candidate = match[0];
    if (!/^https?:\/\//i.test(candidate) && !/^www\./i.test(candidate)) {
      const index = match.index ?? 0;
      if (!hasBareUrlBoundary(input, index)) continue;
    }
    const url = promptUrl(candidate);
    if (!url) continue;
    const key = canonicalSourceLocator(url);
    if (seen.has(key)) continue;
    seen.add(key);
    sources.push({ url });
  }

  return sources;
}

export function promptSourceAlreadyIndexed(
  sources: PromptSourceComparable[],
  promptSource: PromptSourceUrl
): boolean {
  const candidates = new Set([canonicalSourceLocator(promptSource.url)]);

  return sources.some((source) =>
    [source.locator, source.title, source.metadata?.locatorCanonical]
      .filter((value): value is string => Boolean(value))
      .some((value) => candidates.has(canonicalSourceLocator(value)))
  );
}
