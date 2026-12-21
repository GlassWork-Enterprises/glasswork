/**
 * Claim-span highlighting: find the passage window that best supports a
 * cited claim, scored by weighted content-word overlap. Pure text logic —
 * kept out of the view so it can be unit tested.
 */

function contentWords(value: string): Set<string> {
  return new Set(
    value
      .toLowerCase()
      .split(/[^a-z0-9']+/)
      .filter((word) => word.length > 3)
  );
}

function machineMetadataLike(value: string): boolean {
  const lower = value.toLowerCase();
  return [
    'site_attribute',
    'wiki_topics=',
    'contentmeta.',
    'normalizedtags.',
    'admeta.',
    'contenti13n.',
    'ctopid=',
    'spaceid:',
    'hashtag=',
  ].some((marker) => lower.includes(marker));
}

/**
 * The citing statement that precedes a citation marker: the trailing
 * bullet/paragraph of `text`, cleaned of markers and markdown chrome.
 * Paragraph-scoped on purpose — a bullet often packs several facts before
 * one marker group, and the claim must carry all of them so each cited
 * chunk can match the part it supports.
 */
export function claimFromPrecedingText(text: string): string | null {
  const paragraph = text.slice(text.lastIndexOf('\n') + 1);
  const cleaned = paragraph
    .replace(/\[[\d\s,;]+\]/g, ' ')
    .replace(/^[\s\-*•]+|^\d+\.\s+/g, ' ')
    .replace(/[#*_`>|]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  if (cleaned.length < 12) return null;
  if (cleaned.length <= 300) return cleaned;
  // Keep the trailing 300 chars — nearest the marker — cut at a word.
  const tail = cleaned.slice(-300);
  const firstSpace = tail.indexOf(' ');
  return firstSpace > 0 ? tail.slice(firstSpace + 1) : tail;
}

// Numbers (years, quantities) are the discriminative tokens in factual
// claims — a sentence sharing "1877" with the claim is far stronger
// evidence than one sharing "championships".
function wordWeight(word: string, sentenceFrequency: number, sentenceCount: number): number {
  const base = /^\d+$/.test(word) ? 2.0 : 1.0;
  // Words that appear across much of the passage (the page's own topic
  // words) separate nothing — down-weight them.
  if (sentenceCount >= 4 && sentenceFrequency / sentenceCount > 0.4) {
    return base * 0.35;
  }
  return base;
}

/**
 * The passage window (one sentence, extended to its neighbour when that
 * also matches) that best supports the cited claim. Null when nothing
 * scores convincingly — the caller falls back to excerpt matching.
 */
export function bestClaimWindow(
  passage: string,
  claim: string
): { index: number; length: number } | null {
  const claimWords = contentWords(claim);
  if (claimWords.size < 3) return null;
  const sentences: { index: number; length: number; words: Set<string> }[] = [];
  const pattern = /[^.!?\n]+[.!?]*/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(passage)) !== null) {
    sentences.push({ index: match.index, length: match[0].length, words: contentWords(match[0]) });
  }
  if (sentences.length === 0) return null;

  const sentenceFrequency = new Map<string, number>();
  for (const word of claimWords) {
    sentenceFrequency.set(
      word,
      sentences.filter((sentence) => sentence.words.has(word)).length
    );
  }
  let totalWeight = 0;
  const weights = new Map<string, number>();
  for (const word of claimWords) {
    const weight = wordWeight(word, sentenceFrequency.get(word) ?? 0, sentences.length);
    weights.set(word, weight);
    totalWeight += weight;
  }
  if (totalWeight === 0) return null;

  const scored = sentences.map((sentence) => {
    let hitWeight = 0;
    let hits = 0;
    let discriminativeHit = false;
    for (const word of claimWords) {
      if (!sentence.words.has(word)) continue;
      hits += 1;
      const weight = weights.get(word) ?? 1;
      hitWeight += weight;
      if (weight >= 1) discriminativeHit = true;
    }
    const score = machineMetadataLike(passage.slice(sentence.index, sentence.index + sentence.length))
      ? -1
      : hitWeight / totalWeight;
    return { ...sentence, score, hits, discriminativeHit };
  });

  let best = 0;
  scored.forEach((sentence, index) => {
    if (sentence.score > scored[best].score) best = index;
  });
  // Accept a clear winner, or a weaker one that still shares at least two
  // claim words including something discriminative — better than falling
  // back to the chunk's opening text.
  const winner = scored[best];
  const accepted =
    winner.score >= 0.3 || (winner.hits >= 2 && winner.discriminativeHit && winner.score >= 0.15);
  if (!accepted) return null;

  const start = winner.index;
  let end = winner.index + winner.length;
  const next = scored[best + 1];
  if (next && next.score >= Math.max(0.2, winner.score / 2) && end - start < 400) {
    end = next.index + next.length;
  }
  return { index: start, length: end - start };
}

/** Durable offsets have already been validated by the citation-inspection
 * boundary and therefore win. Claim localization is only a legacy fallback
 * when no exact persisted range is available. */
export function citationWindowForClaim(
  passage: string,
  claim: string | null | undefined,
  exact: { index: number; length: number } | null,
): { index: number; length: number } | null {
  if (exact) return exact;
  return claim ? bestClaimWindow(passage, claim) : null;
}
