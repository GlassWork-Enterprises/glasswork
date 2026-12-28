import type { ConversationCitation } from '@/lib/ipc/research';
import { decodeHtmlText } from '@/lib/htmlEntities';

export interface CitedAnswerToken {
  kind: 'text' | 'citation' | 'anchor';
  value: string;
  label?: string;
  citationId?: string;
  clickable?: boolean;
  anchorKind?: string;
  anchorRef?: string;
}

/** A reference may open with the workbook it means, as Excel writes it:
 * `[[val:[Budget.xlsx]Sheet1!B4]]`. The native resolver repeats this pattern
 * (`parse_answer_anchors`), locked by workbook_answer_anchors.json. */
const ANSWER_ANCHOR_SOURCE =
  String.raw`\[\[(cell|range|val|name|assumption|batch):((?:'?\[(?:[^\]\r\n]|\][^\]\r\n])+?\])?[^\]\r\n]+?)\]\]`;

/** A fresh global matcher: group 1 is the kind, group 2 the reference. */
export function answerAnchorPattern(): RegExp {
  return new RegExp(ANSWER_ANCHOR_SOURCE, 'gi');
}

export function tokenizeAnchoredAnswer(
  answer: string,
  availableCitationIds: Iterable<string>,
  knownAnchors: Iterable<{
    kind: string;
    reference: string;
    liveValueSnapshot?: string | null;
  }> = [],
): CitedAnswerToken[] {
  const citationIds = Array.from(availableCitationIds);
  const anchors = Array.from(knownAnchors);
  const pattern = answerAnchorPattern();
  const tokens: CitedAnswerToken[] = [];
  let cursor = 0;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(answer)) !== null) {
    if (match.index > cursor) {
      tokens.push(...tokenizeKnownAnchors(
        answer.slice(cursor, match.index),
        citationIds,
        anchors,
      ));
    }
    tokens.push({
      kind: 'anchor',
      value: match[0],
      anchorKind: match[1].toLowerCase(),
      anchorRef: match[2].trim(),
    });
    cursor = match.index + match[0].length;
  }
  if (cursor < answer.length) {
    tokens.push(...tokenizeKnownAnchors(answer.slice(cursor), citationIds, anchors));
  }
  return tokens.length ? tokens : [{ kind: 'text', value: answer }];
}

/**
 * Evidence-bounded fallback for models that print `cell B4` or its displayed
 * value instead of the required anchor syntax. Only references already
 * resolved by the host are eligible; ambiguity and code spans stay text.
 */
function tokenizeKnownAnchors(
  text: string,
  citationIds: string[],
  anchors: Array<{
    kind: string;
    reference: string;
    liveValueSnapshot?: string | null;
  }>,
): CitedAnswerToken[] {
  type KnownAnchor = (typeof anchors)[number];
  const byCell = new Map<string, KnownAnchor | null>();
  for (const anchor of anchors) {
    if (anchor.kind !== 'cell') continue;
    const cell = anchor.reference.split('!').pop()?.toUpperCase();
    if (!cell || !/^[A-Z]{1,3}\d+$/.test(cell)) continue;
    if (!byCell.has(cell)) {
      byCell.set(cell, anchor);
      continue;
    }
    const existing = byCell.get(cell);
    byCell.set(
      cell,
      !existing || existing.reference.toUpperCase() !== anchor.reference.toUpperCase()
        ? null
        : anchor,
    );
  }

  const matches: Array<{
    start: number;
    end: number;
    anchor: KnownAnchor;
  }> = [];
  for (const [cell, anchor] of byCell) {
    if (!anchor) continue;
    // A bare token may be ordinary prose (Q2 2026, a model name, etc.). Only
    // explicit cell wording establishes a navigation target without a marker.
    // Text tokens render one at a time, so a `**` pair must never straddle
    // the chip: bold around the phrase (`**Cell Q2**`) becomes the whole
    // anchor, bold around the reference (`**Q2**`) stays with it, and an
    // unpaired `**` stays text.
    const pattern = new RegExp(`\\*\\*cell\\s+${cell}\\b\\*\\*|\\bcell\\s+(\\*\\*${cell}\\*\\*|${cell}\\b)`, 'gi');
    let match: RegExpExecArray | null;
    while ((match = pattern.exec(text)) !== null) {
      if (insideBacktickCode(text.slice(0, match.index))) continue;
      const start = match.index + match[0].length - (match[1] ?? match[0]).length;
      matches.push({
        start,
        end: match.index + match[0].length,
        anchor,
      });
    }
  }

  const byValue = new Map<string, KnownAnchor | null>();
  for (const anchor of anchors) {
    const value = anchor.kind === 'val' ? anchor.liveValueSnapshot : null;
    if (!value) continue;
    if (!byValue.has(value)) {
      byValue.set(value, anchor);
      continue;
    }
    const existing = byValue.get(value);
    byValue.set(
      value,
      !existing || existing.reference.toUpperCase() !== anchor.reference.toUpperCase()
        ? null
        : anchor,
    );
  }
  for (const [value, anchor] of byValue) {
    if (!anchor) continue;
    const escaped = value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    // Same span rule as the native resolver (spreadsheet_model_tools.rs):
    // bold around the value (`**$3,283.4**`) stays with it, and an unpaired
    // `**` stays text. A value inside a bold phrase (`**Total: $3,283.4**`)
    // stays text too: a chip there would split the pair across two text
    // tokens, and each renders alone.
    const pattern = new RegExp(`\\*\\*${escaped}\\*\\*|${escaped}`, 'g');
    let match: RegExpExecArray | null;
    while ((match = pattern.exec(text)) !== null) {
      const before = text[match.index - 1];
      const after = text[match.index + match[0].length];
      if (before && /[A-Za-z0-9_]/.test(before)) continue;
      if (after && /[A-Za-z0-9_]/.test(after)) continue;
      const prefix = text.slice(0, match.index);
      if (insideBacktickCode(prefix) || insideOpenBold(prefix)) continue;
      matches.push({
        start: match.index,
        end: match.index + match[0].length,
        anchor,
      });
    }
  }
  matches.sort((left, right) => left.start - right.start || right.end - left.end);

  const tokens: CitedAnswerToken[] = [];
  let cursor = 0;
  for (const match of matches) {
    if (match.start < cursor) continue;
    if (match.start > cursor) {
      tokens.push(...tokenizeCitedAnswer(text.slice(cursor, match.start), citationIds));
    }
    tokens.push({
      kind: 'anchor',
      value: text.slice(match.start, match.end),
      anchorKind: match.anchor.kind,
      anchorRef: match.anchor.reference,
    });
    cursor = match.end;
  }
  if (cursor < text.length) {
    tokens.push(...tokenizeCitedAnswer(text.slice(cursor), citationIds));
  }
  return tokens.length ? tokens : tokenizeCitedAnswer(text, citationIds);
}

function insideBacktickCode(prefix: string): boolean {
  let delimiterLength = 0;
  for (const match of prefix.matchAll(/`+/g)) {
    const length = match[0].length;
    if (delimiterLength === 0) delimiterLength = length;
    else if (length === delimiterLength) delimiterLength = 0;
  }
  return delimiterLength > 0;
}

/** An odd number of `**` earlier on the line opens a bold span. */
function insideOpenBold(prefix: string): boolean {
  const line = prefix.slice(prefix.lastIndexOf('\n') + 1);
  return (line.match(/\*\*/g)?.length ?? 0) % 2 === 1;
}

interface ParsedCitationRef {
  value: string;
  candidateId?: string;
  canonicalId?: string;
  label?: string;
}

export interface ResolvedEvidenceCitation extends ConversationCitation {
  sourceType?: string | null;
  passageText?: string | null;
}

export function citationFromResolvedEvidence(
  evidence: ResolvedEvidenceCitation,
  displayNumber: number,
): ConversationCitation {
  return {
    ...evidence,
    displayNumber,
    metadata: {
      ...(evidence.metadata ?? {}),
      sourceType:
        evidence.sourceType ?? citationMetadataString(evidence, 'sourceType') ?? 'source',
      passageText:
        evidence.passageText ?? citationMetadataString(evidence, 'passageText') ?? '',
    },
  };
}

export function normalizeForMatch(value: string): string {
  return value.toLowerCase().replace(/\s+/g, ' ').trim();
}

/** Keep source anchors useful without repeating the source locator itself.
 * Applies to web URLs, connector URIs, document paths, and future locators. */
export function distinctCitationAnchorLabel(
  anchorLabel: string | null | undefined,
  sourceUri: string,
): string | null {
  const label = anchorLabel ? decodeHtmlText(anchorLabel).trim() : '';
  if (!label) return null;
  const normalizeLocation = (value: string) => value.trim().replace(/\/$/, '').toLowerCase();
  return normalizeLocation(label) === normalizeLocation(decodeHtmlText(sourceUri)) ? null : label;
}

export function metadataString(
  metadata: Record<string, unknown> | null | undefined,
  key: string,
): string | null {
  const value = metadata?.[key];
  return typeof value === 'string' && value.trim() ? value : null;
}

export function metadataNumber(
  metadata: Record<string, unknown> | null | undefined,
  key: string,
): number | null {
  const value = metadata?.[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

export function metadataBbox(
  metadata: Record<string, unknown> | null | undefined,
): [number, number, number, number] | null {
  const value = metadata?.bbox;
  if (!Array.isArray(value) || value.length !== 4) return null;
  const numbers = value.map((entry) => Number(entry));
  return numbers.every(Number.isFinite)
    ? numbers as [number, number, number, number]
    : null;
}

export function citationMetadataString(
  citation: ConversationCitation,
  key: string,
): string | null {
  return metadataString(citation.metadata, key);
}

export function isSpreadsheetCitationRecord(citation: ConversationCitation): boolean {
  const directSourceType = (citation as ConversationCitation & { sourceType?: unknown }).sourceType;
  const sourceType = typeof directSourceType === 'string'
    ? directSourceType
    : citationMetadataString(citation, 'sourceType');
  return sourceType?.trim().toLowerCase() === 'spreadsheet';
}

export function citationSourceTitle(citation: ConversationCitation): string {
  return decodeHtmlText(
    citation.sourceTitle ??
    citationMetadataString(citation, 'sourceTitle') ??
    citationMetadataString(citation, 'title') ??
    'Source'
  );
}

export function citationQuote(citation: ConversationCitation): string {
  return decodeHtmlText(
    citation.excerpt ??
    citation.quote ??
    citationMetadataString(citation, 'excerpt') ??
    citationMetadataString(citation, 'snippet') ??
    ''
  );
}

/** Strip retrieval-only anchors from a citation location before presenting or
 * opening it as the underlying source. Chunk/page/timecode identity remains
 * on the citation's structured anchor fields. */
export function canonicalCitationSourceUri(uri: string): string {
  return uri
    .replace(/\s+chunk\s+\d+\s*$/i, '')
    .replace(/\s+(?:page|slide)\s+\d+\s*$/i, '')
    .replace(/\s+timecode\s+[\d:.\-–]+\s*$/i, '')
    .trim();
}

export function citationSourceUrl(citation: ConversationCitation): string | null {
  const uri = canonicalCitationSourceUri(decodeHtmlText(
    citationMetadataString(citation, 'uri') ??
    citationMetadataString(citation, 'url') ??
    citation.location ??
    citation.locationLabel ??
    ''
  ));
  if (!uri || !/^https?:\/\//i.test(uri)) return null;
  try {
    return new URL(uri).toString();
  } catch {
    return null;
  }
}

export function citationAnchorLabel(citation: ConversationCitation): string {
  if (citation.anchorLabel) return decodeHtmlText(citation.anchorLabel);
  if (citation.locationLabel) return decodeHtmlText(citation.locationLabel);
  if (citation.pageNumber) return `Page ${citation.pageNumber}`;
  if (citation.slideNumber) return `Slide ${citation.slideNumber}`;
  if (citation.timecodeStartSeconds != null) {
    const start = formatTimecode(citation.timecodeStartSeconds);
    return citation.timecodeEndSeconds != null
      ? `${start}-${formatTimecode(citation.timecodeEndSeconds)}`
      : start;
  }
  return decodeHtmlText(citation.location ?? '');
}

export function visibleCitationAnchorLabel(
  citation: ConversationCitation,
): string | null {
  const label = citationAnchorLabel(citation).trim();
  if (!label) return null;
  if (citation.anchorKind === 'chunk' || /^chunk\b/i.test(label)) return null;
  return label;
}

export function citationAnchorMeta(citation: ConversationCitation): string {
  const label = citationAnchorLabel(citation);
  if (citation.anchorKind === 'page') {
    return citation.bbox ? `Page anchor · ${label} · region` : `Page anchor · ${label}`;
  }
  if (citation.anchorKind === 'slide') return `Slide anchor · ${label}`;
  if (citation.anchorKind === 'timecode') return `Timecode anchor · ${label}`;
  return `Chunk anchor · ${label}`;
}

export function formatTimecode(seconds: number): string {
  const wholeSeconds = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(wholeSeconds / 3600);
  const minutes = Math.floor((wholeSeconds % 3600) / 60);
  const remainingSeconds = wholeSeconds % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, '0')}:${String(remainingSeconds).padStart(2, '0')}`;
  }
  return `${minutes}:${String(remainingSeconds).padStart(2, '0')}`;
}

export function tokenizeCitedAnswer(
  answer: string,
  availableCitationIds: Iterable<string>,
): CitedAnswerToken[] {
  const orderedCitationIds = Array.from(citationNumberMap(availableCitationIds).keys());
  const resolveCitationId = citationIdResolver(orderedCitationIds);
  const fallbackByToken = new Map<string, string>();
  const usedCitationIds = new Set<string>();
  const displayNumbers = new Map<string, number>();
  // Some providers wrap their normal [1] markers in CJK book-title
  // brackets (【[1]】). Treat the whole wrapper as one citation marker so
  // the decorative brackets never leak into the rendered answer.
  const citationPattern = /(?:【\s*)?\[((?:[^\]]*kc[^\]]*)|(?:\s*\d+(?:\s*[,;]\s*\d+)*\s*))\](?:\s*】)?/gi;
  const tokens: CitedAnswerToken[] = [];
  let cursor = 0;
  let match: RegExpExecArray | null;

  while ((match = citationPattern.exec(answer)) !== null) {
    const [rawToken, bracketContent] = match;
    const providerWrapped = /^\s*【/.test(rawToken);
    if (!providerWrapped && !isStandaloneCitationMarker(answer, match.index, match.index + rawToken.length)) {
      continue;
    }
    const citationRefs = citationRefsFromBracket(bracketContent, orderedCitationIds);
    if (citationRefs.length === 0) continue;
    if (match.index > cursor) {
      tokens.push({ kind: 'text', value: answer.slice(cursor, match.index) });
    }
    for (const citationRef of citationRefs) {
      const canonicalCitationId =
        citationRef.canonicalId ??
        (citationRef.candidateId ? resolveCitationId(citationRef.candidateId) : null) ??
        (citationRef.candidateId
          ? fallbackCitationId(
              citationRef.candidateId,
              orderedCitationIds,
              fallbackByToken,
              usedCitationIds,
            )
          : null);
      if (!canonicalCitationId) {
        // A detached numeric/kc marker is evidence syntax. If no durable
        // citation record backs it, omit it instead of showing a dead,
        // unexplained `[n]`. Identifier-attached notation such as `items[2]`
        // never enters this branch and remains ordinary text.
        trimTrailingTokenWhitespace(tokens);
        continue;
      }
      usedCitationIds.add(canonicalCitationId);
      tokens.push({
        kind: 'citation',
        value: citationRef.value,
        label:
          citationRef.label ??
          String(citationDisplayNumber(canonicalCitationId, displayNumbers)),
        citationId: canonicalCitationId,
        clickable: true,
      });
    }
    cursor = match.index + rawToken.length;
  }

  if (cursor < answer.length) {
    tokens.push({ kind: 'text', value: answer.slice(cursor) });
  }
  return tokens.length > 0
    ? tokens
    : [{ kind: 'text', value: cursor > 0 ? '' : answer }];
}

function isStandaloneCitationMarker(answer: string, start: number, end: number): boolean {
  const attached = (character: string | undefined) => Boolean(character && /[A-Za-z0-9_]/.test(character));
  return !attached(answer[start - 1]) && !attached(answer[end]);
}

function trimTrailingTokenWhitespace(tokens: CitedAnswerToken[]): void {
  const previous = tokens[tokens.length - 1];
  if (previous?.kind !== 'text') return;
  previous.value = previous.value.replace(/\s+$/, '');
  if (!previous.value) tokens.pop();
}

export function citationNumbersFromTokens(
  tokens: CitedAnswerToken[],
  citationIds: Iterable<string>,
): Map<string, number> {
  const orderedCitationIds = Array.from(citationIds);
  const knownCitationIds = new Set(orderedCitationIds);
  const numbers = new Map<string, number>();
  let largestKnownNumber = 0;

  tokens.forEach((token) => {
    if (token.kind !== 'citation' || !token.clickable || !token.citationId || !token.label) {
      return;
    }
    if (!knownCitationIds.has(token.citationId) || numbers.has(token.citationId)) return;
    const numericLabel = Number(token.label);
    if (!Number.isFinite(numericLabel)) return;
    numbers.set(token.citationId, numericLabel);
    largestKnownNumber = Math.max(largestKnownNumber, numericLabel);
  });

  for (const citationId of orderedCitationIds) {
    if (numbers.has(citationId)) continue;
    largestKnownNumber += 1;
    numbers.set(citationId, largestKnownNumber);
  }
  return numbers;
}

export function citationNumberMap(citationIds: Iterable<string>): Map<string, number> {
  const numbers = new Map<string, number>();
  for (const citationId of citationIds) {
    if (!numbers.has(citationId)) numbers.set(citationId, numbers.size + 1);
  }
  return numbers;
}

function citationRefsFromBracket(
  value: string,
  orderedCitationIds: string[],
): ParsedCitationRef[] {
  const numericRefs = numericCitationRefsFromBracket(value, orderedCitationIds);
  if (numericRefs.length > 0 && !/\bkc_/i.test(value)) return numericRefs;

  const refs: ParsedCitationRef[] = [];
  const pattern = /kc[^\]\s,;]+/gi;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(value)) !== null) {
    const citationId = normalizeCitationId(match[0]);
    if (citationId) refs.push({ value: `[${citationId}]`, candidateId: citationId });
  }
  return refs;
}

function numericCitationRefsFromBracket(
  value: string,
  orderedCitationIds: string[],
): ParsedCitationRef[] {
  const refs: ParsedCitationRef[] = [];
  const pattern = /\d+/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(value)) !== null) {
    const number = Number(match[0]);
    if (!Number.isFinite(number) || number <= 0) continue;
    refs.push({
      value: `[${number}]`,
      canonicalId: orderedCitationIds[number - 1],
      label: String(number),
    });
  }
  return refs;
}

function citationDisplayNumber(
  citationId: string,
  displayNumbers: Map<string, number>,
): number {
  const key = normalizeCitationId(citationId).toLowerCase();
  const existing = displayNumbers.get(key);
  if (existing) return existing;
  const next = displayNumbers.size + 1;
  displayNumbers.set(key, next);
  return next;
}

function citationIdResolver(citationIds: Iterable<string>): (candidate: string) => string | null {
  const ids = Array.from(citationIds);
  const normalized = new Map(ids.map((id) => [normalizeCitationId(id), id]));
  const byOrdinal = new Map<string, string[]>();
  ids.forEach((id) => {
    const ordinal = citationOrdinal(id);
    if (!ordinal) return;
    byOrdinal.set(ordinal, [...(byOrdinal.get(ordinal) ?? []), id]);
  });

  return (candidate) => {
    const cleaned = normalizeCitationId(candidate);
    const exact = normalized.get(cleaned);
    if (exact) return exact;
    const ordinal = citationOrdinal(cleaned);
    if (!ordinal) return null;
    const ordinalMatches = byOrdinal.get(ordinal) ?? [];
    return ordinalMatches.length === 1 ? ordinalMatches[0] : null;
  };
}

function fallbackCitationId(
  candidate: string,
  orderedCitationIds: string[],
  fallbackByToken: Map<string, string>,
  usedCitationIds: Set<string>,
): string | null {
  const tokenKey = normalizeCitationId(candidate).toLowerCase();
  const existing = fallbackByToken.get(tokenKey);
  if (existing) return existing;
  const next = orderedCitationIds.find((citationId) => !usedCitationIds.has(citationId));
  if (!next) return null;
  fallbackByToken.set(tokenKey, next);
  return next;
}

function normalizeCitationId(value: string): string {
  return value
    .trim()
    .replace(/^\[/, '')
    .replace(/\]$/, '')
    .replace(/[.,;:]+$/, '');
}

function citationOrdinal(value: string): string | null {
  return normalizeCitationId(value).match(/_(\d+)$/)?.[1] ?? null;
}
