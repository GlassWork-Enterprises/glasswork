import type {
  ConversationCitation,
  GrArtifactType,
  GrClaim,
  GrContradiction,
  GrMode,
  GrSourcePolicy,
} from '@/lib/ipc/research';
import { citationAnchorLabel } from '@/lib/citations';

export {
  citationAnchorLabel,
  citationAnchorMeta,
  citationNumberMap,
  citationNumbersFromTokens,
  normalizeForMatch,
  tokenizeCitedAnswer,
  visibleCitationAnchorLabel,
} from '@/lib/citations';
export type { CitedAnswerToken } from '@/lib/citations';

export const modes: { id: GrMode; label: string }[] = [
  { id: 'ask', label: 'Ask' },
  { id: 'analyze', label: 'Analyze' },
  { id: 'deep_research', label: 'Deep Research' },
  { id: 'generate', label: 'Generate' },
  { id: 'monitor', label: 'Monitor' },
];

export const artifactTypes: { id: GrArtifactType; label: string; title: string }[] = [
  { id: 'briefing', label: 'Briefing', title: 'Briefing document' },
  { id: 'audio_briefing', label: 'Audio Brief', title: 'Audio briefing script' },
  { id: 'video_briefing', label: 'Video Brief', title: 'Video briefing outline' },
  { id: 'study_guide', label: 'Study Guide', title: 'Study guide' },
  { id: 'faq', label: 'FAQ', title: 'FAQ' },
  { id: 'timeline', label: 'Timeline', title: 'Timeline' },
  // File-producing studio cards — these instruct the agent to ship a real
  // artifact through the office/spreadsheet tools, citations attached.
  { id: 'deck', label: 'Deck → .pptx', title: 'Slide deck' },
  { id: 'data_table', label: 'Data table → .xlsx', title: 'Data table' },
  { id: 'infographic', label: 'Infographic', title: 'Infographic poster' },
  { id: 'mind_map', label: 'Mind map', title: 'Mind map' },
  { id: 'flashcards', label: 'Flashcards', title: 'Flashcards' },
];

export function defaultPolicy(projectId: string): GrSourcePolicy {
  return {
    projectId,
    webAccess: 'any_domain',
    connectorAccess: 'connected',
    allowLocalFiles: true,
    allowPastedText: true,
    allowWebSearch: false,
    includeDefaultTrusted: true,
    selectedSourceIds: [],
    allowedDomains: [],
    blockedDomains: [],
    updatedAt: new Date().toISOString(),
  };
}

/**
 * Host of a web locator, normalized to match the trusted-sites allowlist
 * (lowercased, `www.` stripped). Returns null for local/non-URL locators.
 */
export function hostFromLocator(locator: string): string | null {
  try {
    return new URL(locator).hostname.replace(/^www\./, '').toLowerCase();
  } catch {
    return null;
  }
}

export function confidenceLabel(claim: GrClaim) {
  if (claim.missingEvidence.length > 0) return 'Needs evidence';
  if (claim.confidence >= 0.8) return 'Strong support';
  if (claim.confidence >= 0.6) return 'Partial support';
  return 'Needs review';
}

export function confidenceTone(claim: GrClaim) {
  if (claim.missingEvidence.length > 0 || claim.confidence < 0.6) return 'text-destructive';
  if (claim.confidence >= 0.8) return 'text-primary';
  return 'text-muted-foreground';
}

export function supportTone(citation: ConversationCitation) {
  if (citation.supportStrength === 'strong') return 'text-primary';
  if (citation.supportStrength === 'medium') return 'text-muted-foreground';
  return 'text-destructive';
}

export function contradictionEvidenceMarkdownTable(
  contradictions: GrContradiction[],
  citations: ConversationCitation[]
) {
  if (contradictions.length === 0) return 'No cross-source contradictions detected.';
  const citationById = new Map(citations.map((citation) => [citation.id, citation]));
  const rows = contradictions.map((item) => {
    const citationA = citationById.get(item.citationAId);
    const citationB = citationById.get(item.citationBId);
    return [
      item.topic,
      item.status,
      `${Math.round(item.confidence * 100)}%`,
      item.sourceATitle,
      citationA ? citationAnchorLabel(citationA) : 'Source A',
      item.evidenceA,
      item.sourceBTitle,
      citationB ? citationAnchorLabel(citationB) : 'Source B',
      item.evidenceB,
    ].map(markdownTableCell);
  });
  return [
    '| Topic | Status | Confidence | Source A | Anchor A | Evidence A | Source B | Anchor B | Evidence B |',
    '| --- | --- | ---: | --- | --- | --- | --- | --- | --- |',
    ...rows.map((row) => `| ${row.join(' | ')} |`),
  ].join('\n');
}

function markdownTableCell(value: string | number | null | undefined) {
  return String(value ?? '')
    .replace(/\|/g, '\\|')
    .replace(/\s+/g, ' ')
    .trim();
}

export function formatCharCount(count: number) {
  if (count >= 1_000_000) return `${(count / 1_000_000).toFixed(1)}M chars`;
  if (count >= 1_000) return `${Math.round(count / 1_000)}k chars`;
  return `${count} chars`;
}

/**
 * Deterministic run ID for Grounded Research execution traces — stable across
 * re-runs of the same (project, mode, query, answer).
 */
export function stableGrRunId(
  projectId: string,
  mode: GrMode,
  query: string,
  answer: string
) {
  let hash = 0;
  const input = `${projectId}:${mode}:${query}:${answer}`;
  for (let index = 0; index < input.length; index += 1) {
    hash = ((hash << 5) - hash + input.charCodeAt(index)) | 0;
  }
  return `gr:${projectId}:${mode}:${Math.abs(hash)}`;
}

export function topTermsFromChunks(chunks: Array<{ tokenTerms: string[] }>) {
  const stop = new Set([
    'about', 'after', 'again', 'also', 'because', 'before', 'between', 'could', 'from', 'have',
    'into', 'more', 'other', 'over', 'should', 'than', 'that', 'their', 'there', 'these', 'this',
    'through', 'under', 'where', 'which', 'while', 'with', 'would',
  ]);
  const counts = new Map<string, number>();
  chunks.forEach((chunk) => {
    chunk.tokenTerms.forEach((term) => {
      if (term.length < 4 || stop.has(term)) return;
      counts.set(term, (counts.get(term) ?? 0) + 1);
    });
  });
  return Array.from(counts.entries())
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .slice(0, 8)
    .map(([term]) => term);
}
