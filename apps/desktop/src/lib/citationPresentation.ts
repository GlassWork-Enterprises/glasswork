import type {
  ConversationCitation,
  GrChunk,
  GrSource,
  GrWorkspaceSnapshot,
} from '@/lib/ipc/research';
import {
  inspectCitation,
  type ConversationCitationInspection,
} from '@/lib/services/conversationService';
import {
  canonicalCitationSourceUri,
  citationQuote,
  distinctCitationAnchorLabel,
  metadataBbox,
  metadataNumber,
  metadataString,
  normalizeForMatch,
} from '@/lib/citations';
export { citationQuote } from '@/lib/citations';
import { outputTabId, type OutputTabInput } from '@/stores/outputTabsStore';
import { decodeHtmlText } from '@/lib/htmlEntities';

export async function citationOutputTabForCitation(args: {
  citation: ConversationCitation;
  projectId?: string | null;
  snapshot?: GrWorkspaceSnapshot | null;
  /** Legacy fallback for citations that predate persisted claim metadata.
   * Durable claim and offset data always win when present. */
  claim?: string | null;
}): Promise<OutputTabInput> {
  try {
    const inspection = await inspectCitation(args.citation.id);
    return citationOutputTabFromInspection(inspection, args.projectId, args.snapshot, args.claim);
  } catch {
    return citationOutputTabFromCitation(args.citation, args.projectId, args.snapshot, args.claim);
  }
}

export function citationOutputTabFromInspection(
  inspection: ConversationCitationInspection,
  projectId?: string | null,
  snapshot?: GrWorkspaceSnapshot | null,
  claim?: string | null
): OutputTabInput {
  const citation = inspection.citation;
  const source = inspection.source;
  const metadata = source.metadata ?? {};
  const citationMetadata = citation.metadata ?? {};
  const sourceId = metadataString(metadata, 'sourceId') ?? metadataString(citationMetadata, 'sourceId');
  const snapshotSource = sourceId ? snapshot?.sources.find((entry) => entry.id === sourceId) : null;
  const quote = decodeHtmlText(inspection.excerpt || citationQuote(citation));
  const rawLegacyPassage = snapshotSource && sourceId
    ? passageForGrSource(quote, snapshotSource, snapshot?.chunks.filter((chunk) => chunk.sourceId === sourceId) ?? [])
    : metadataString(metadata, 'passageText') ?? metadataString(metadata, 'text') ?? quote ?? source.uri;
  const rawPassageText = inspection.passageText || rawLegacyPassage;
  const passageText = decodeHtmlText(rawPassageText);
  const persistedClaim = decodeOptionalHtmlText(
    inspection.claimText ?? metadataString(citationMetadata, 'claimText')
  );
  const offsetsRemainValid = passageText === rawPassageText;
  const target = citationOccurrenceTarget({
    occurrenceClaim: claim,
    persistedClaim,
    sourceOffsetStart: offsetsRemainValid ? citation.sourceOffsetStart : null,
    sourceOffsetEnd: offsetsRemainValid ? citation.sourceOffsetEnd : null,
  });
  const rawAnchorLabel = decodeOptionalHtmlText(
    inspection.anchorLabel ?? citation.locationLabel ?? metadataString(metadata, 'anchorLabel') ?? metadataString(citationMetadata, 'anchorLabel')
  );
  const sourceTitle = decodeHtmlText(source.title);
  const sourceUri = canonicalCitationSourceUri(decodeHtmlText(source.uri));

  return {
    id: outputTabId('source', citation.id),
    surfaceId: 'workroom',
    projectId: projectId ?? source.projectId ?? null,
    kind: 'source',
    title: sourceTitle,
    sourceTitle,
    sourceUri,
    sourceType: source.sourceType,
    citationId: citation.id,
    displayNumber: citation.displayNumber ?? null,
    passageText,
    excerpt: quote,
    sourceOffsetStart: target.sourceOffsetStart,
    sourceOffsetEnd: target.sourceOffsetEnd,
    claimText: target.claimText,
    anchorLabel: distinctCitationAnchorLabel(rawAnchorLabel, sourceUri),
    anchorKind: inspection.anchorKind ?? metadataString(metadata, 'anchorKind') ?? metadataString(citationMetadata, 'anchorKind'),
    pageNumber: inspection.pageNumber ?? metadataNumber(metadata, 'pageNumber') ?? metadataNumber(citationMetadata, 'pageNumber'),
    slideNumber: inspection.slideNumber ?? metadataNumber(metadata, 'slideNumber') ?? metadataNumber(citationMetadata, 'slideNumber'),
    timecodeStartSeconds: inspection.timecodeStartSeconds ?? metadataNumber(metadata, 'timecodeStartSeconds') ?? metadataNumber(citationMetadata, 'timecodeStartSeconds'),
    timecodeEndSeconds: inspection.timecodeEndSeconds ?? metadataNumber(metadata, 'timecodeEndSeconds') ?? metadataNumber(citationMetadata, 'timecodeEndSeconds'),
    bbox: inspection.bbox ?? metadataBbox(metadata) ?? metadataBbox(citationMetadata),
    modelId: metadataString(metadata, 'modelId') ?? metadataString(citationMetadata, 'modelId'),
    sheetName: metadataString(metadata, 'sheetName') ?? metadataString(citationMetadata, 'sheetName'),
    cellRef: metadataString(metadata, 'cellRef') ?? metadataString(citationMetadata, 'cellRef'),
  };
}

function citationOutputTabFromCitation(
  citation: ConversationCitation,
  projectId?: string | null,
  snapshot?: GrWorkspaceSnapshot | null,
  claim?: string | null
): OutputTabInput {
  const sourceId = citation.sourceId ?? metadataString(citation.metadata, 'sourceId') ?? citation.sourceRefId ?? citation.id;
  const snapshotSource = snapshot?.sources.find((entry) => entry.id === sourceId);
  const quote = citationQuote(citation);
  const sourceTitle = decodeHtmlText(
    citation.sourceTitle ?? metadataString(citation.metadata, 'sourceTitle') ?? snapshotSource?.title ?? 'Source'
  );
  const sourceUri = canonicalCitationSourceUri(decodeHtmlText(
    metadataString(citation.metadata, 'uri') ??
    metadataString(citation.metadata, 'url') ??
    citation.location ??
    citation.locationLabel ??
    snapshotSource?.locator ??
    sourceId
  ));
  const rawPassageText = snapshotSource
    ? passageForGrSource(quote, snapshotSource, snapshot?.chunks.filter((chunk) => chunk.sourceId === sourceId) ?? [])
    : metadataString(citation.metadata, 'passageText') ?? metadataString(citation.metadata, 'text') ?? quote ?? sourceUri;
  const passageText = decodeHtmlText(rawPassageText);
  const persistedClaim = decodeOptionalHtmlText(metadataString(citation.metadata, 'claimText'));
  const offsetsRemainValid = passageText === rawPassageText;
  const target = citationOccurrenceTarget({
    occurrenceClaim: claim,
    persistedClaim,
    sourceOffsetStart: offsetsRemainValid ? citation.sourceOffsetStart : null,
    sourceOffsetEnd: offsetsRemainValid ? citation.sourceOffsetEnd : null,
  });

  return {
    id: outputTabId('source', citation.id),
    surfaceId: 'workroom',
    projectId: projectId ?? null,
    kind: 'source',
    title: sourceTitle,
    sourceTitle,
    sourceUri,
    sourceType: metadataString(citation.metadata, 'sourceType') ?? 'source',
    citationId: citation.id,
    displayNumber: citation.displayNumber ?? null,
    passageText,
    excerpt: quote,
    sourceOffsetStart: target.sourceOffsetStart,
    sourceOffsetEnd: target.sourceOffsetEnd,
    claimText: target.claimText,
    anchorLabel: distinctCitationAnchorLabel(
      decodeOptionalHtmlText(citation.anchorLabel ?? citation.locationLabel),
      sourceUri
    ),
    anchorKind: citation.anchorKind ?? null,
    pageNumber: citation.pageNumber ?? null,
    slideNumber: citation.slideNumber ?? null,
    timecodeStartSeconds: citation.timecodeStartSeconds ?? null,
    timecodeEndSeconds: citation.timecodeEndSeconds ?? null,
    bbox: citation.bbox ?? metadataBbox(citation.metadata),
    modelId: metadataString(citation.metadata, 'modelId'),
    sheetName: metadataString(citation.metadata, 'sheetName'),
    cellRef: metadataString(citation.metadata, 'cellRef'),
  };
}

function decodeOptionalHtmlText(value: string | null | undefined): string | null {
  return value ? decodeHtmlText(value) : null;
}

function citationOccurrenceTarget(args: {
  occurrenceClaim?: string | null;
  persistedClaim?: string | null;
  sourceOffsetStart?: number | null;
  sourceOffsetEnd?: number | null;
}) {
  const occurrenceClaim = args.occurrenceClaim?.trim() || null;
  const persistedClaim = args.persistedClaim?.trim() || null;
  // A displayed citation number is a durable evidence-anchor identity.
  // Never let the click location reinterpret it. New runs split different
  // claim anchors into different numbers before persistence; legacy repeated
  // numbers therefore remain stable instead of changing passage per click.
  return {
    claimText: persistedClaim ?? occurrenceClaim,
    sourceOffsetStart: args.sourceOffsetStart ?? null,
    sourceOffsetEnd: args.sourceOffsetEnd ?? null,
  };
}

function passageForGrSource(quote: string, source: GrSource, chunks: GrChunk[]): string {
  const excerpt = normalizeForMatch(quote);
  const orderedChunks = [...chunks].sort((left, right) => left.chunkIndex - right.chunkIndex);
  const matched = orderedChunks.find((chunk) => {
    const content = normalizeForMatch(chunk.content);
    return Boolean(content && excerpt && (content.includes(excerpt) || excerpt.includes(content.slice(0, Math.min(content.length, 180)))));
  }) ?? orderedChunks[0];
  return matched?.content ?? source.content ?? source.summary ?? quote;
}
