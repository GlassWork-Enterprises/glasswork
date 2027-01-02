// Grounded Research types
export type GrMode = 'ask' | 'analyze' | 'generate' | 'monitor' | 'deep_research';

export interface GrProjectDocumentSyncReport {
  discovered: number;
  indexed: number;
  unchanged: number;
  failed: number;
  errors: string[];
}

export type GrArtifactType =
  | 'memo'
  | 'briefing'
  | 'audio_briefing'
  | 'video_briefing'
  | 'study_guide'
  | 'faq'
  | 'timeline'
  | 'deck'
  | 'data_table'
  | 'infographic'
  | 'mind_map'
  | 'flashcards';

export interface GrSource {
  id: string;
  projectId: string;
  sourceType: string;
  title: string;
  locator: string;
  content: string;
  summary: string;
  status: string;
  metadata?: GrSourceMetadata | null;
  createdAt: string;
  updatedAt: string;
}

export interface GrSourceMetadata {
  sourceId: string;
  projectId: string;
  contentHash: string;
  locatorCanonical: string;
  provider?: string | null;
  externalItemId?: string | null;
  mimeType?: string | null;
  byteSize?: number | null;
  modifiedAt?: string | null;
  /** File in the project's sources folder holding this source's bytes
   *  (equals the locator for uploads/notes; a snapshot for web sources). */
  materializedPath?: string | null;
  importedAt: string;
  extractionBackend: string;
  extractionQuality: Record<string, unknown>;
  sourcePolicySnapshot: Record<string, unknown>;
  staticSnapshot: boolean;
}

export interface GrOpenSourceResponse {
  kind: 'file' | 'url';
}

export interface ConversationCitation {
  id: string;
  runId?: string | null;
  branchId?: string | null;
  assistantMessageId?: string | null;
  sourceRefId?: string | null;
  displayNumber?: number | null;
  quote?: string | null;
  locationLabel?: string | null;
  sourceOffsetStart?: number | null;
  sourceOffsetEnd?: number | null;
  metadata?: Record<string, unknown>;
  sourceId?: string | null;
  sourceTitle?: string | null;
  location?: string | null;
  anchorKind?: 'page' | 'slide' | 'timecode' | 'chunk' | string | null;
  anchorLabel?: string | null;
  pageNumber?: number | null;
  slideNumber?: number | null;
  timecodeStartSeconds?: number | null;
  timecodeEndSeconds?: number | null;
  /** Bounding box of the cited region on the source page in PDF points
   *  [x0, y0, x1, y1]. Present only when the extraction backend provides
   *  spatial data; enables click-to-highlight in the source viewer. */
  bbox?: [number, number, number, number] | null;
  passageText?: string | null;
  excerpt?: string | null;
  supportStrength?: string | null;
}

export interface GrRetrievalFilters {
  selectedSourceIds: string[];
}

export interface GrSubquery {
  id: string;
  query: string;
  purpose: 'primary' | 'entity' | 'opposing' | 'source_routing' | string;
  weight: number;
}

export interface GrQueryPlan {
  originalQuery: string;
  intent: 'direct_lookup' | 'synthesis' | 'compare_or_contradiction' | 'table_lookup' | 'deep_research' | string;
  subqueries: GrSubquery[];
  filters: GrRetrievalFilters;
  requiresContradictionSearch: boolean;
  requiresTableExtraction: boolean;
  contextBudgetTokens: number;
}

export interface GrRetrievalCandidate {
  chunkId: string;
  sourceId: string;
  retriever: string;
  subqueryId: string;
  rawScore: number;
  normalizedScore: number;
  rank: number;
  matchedTerms: string[];
  reason: string;
}

export interface GrEvidenceItem {
  citation: ConversationCitation;
  role:
    | 'direct_support'
    | 'context'
    | 'definition'
    | 'methodology'
    | 'counterevidence'
    | 'contradiction'
    | 'source_summary'
    | 'table_row'
    | string;
  relevanceScore: number;
  supportStrength: string;
  parentChunkId?: string | null;
  packedText?: string | null;
}

export interface GrEvidenceRejection {
  chunkId: string;
  sourceId: string;
  reason: string;
  score: number;
}

export interface GrCoverageAssessment {
  candidateCount: number;
  selectedCount: number;
  uniqueSourceCount: number;
  hasContradictions: boolean;
  missingEvidence: string[];
}

export interface GrEvidenceSet {
  id: string;
  projectId: string;
  query: string;
  candidates: GrRetrievalCandidate[];
  selected: GrEvidenceItem[];
  rejected: GrEvidenceRejection[];
  coverage: GrCoverageAssessment;
}

export interface GrContradiction {
  id: string;
  topic: string;
  summary: string;
  sourceAId: string;
  sourceATitle: string;
  citationAId: string;
  evidenceA: string;
  sourceBId: string;
  sourceBTitle: string;
  citationBId: string;
  evidenceB: string;
  confidence: number;
  status: string;
}

export interface GrChunk {
  id: string;
  projectId: string;
  sourceId: string;
  chunkIndex: number;
  title: string;
  locator: string;
  content: string;
  bbox?: [number, number, number, number] | null;
  parentChunkId?: string | null;
  chunkKind: string;
  tokenCount: number;
  charStart?: number | null;
  charEnd?: number | null;
  anchor: Record<string, unknown>;
  headingPath: string[];
  sourceVersionHash?: string | null;
  extractionConfidence?: number | null;
  tokenTerms: string[];
  createdAt: string;
  updatedAt: string;
}

export interface GrClaim {
  id: string;
  title: string;
  text: string;
  citationIds: string[];
  confidence: number;
  missingEvidence: string[];
  agreeingCitationIds?: string[];
  disagreeingCitationIds?: string[];
}

export interface GrPage {
  id: string;
  projectId: string;
  title: string;
  body: string;
  status: string;
  sourceIds: string[];
  claimIds: string[];
  updatedAt: string;
}

export interface GrMemoDraft {
  id: string;
  projectId: string;
  title: string;
  body: string;
  artifactType: string;
  citationIds: string[];
  sourceIds: string[];
  metadata: Record<string, unknown> | null;
  updatedAt: string;
}

export interface GrSourcePolicy {
  projectId: string;
  webAccess: 'off' | 'approved_domains' | 'any_domain';
  connectorAccess: 'off' | 'connected';
  allowLocalFiles: boolean;
  allowPastedText: boolean;
  allowWebSearch: boolean;
  includeDefaultTrusted: boolean;
  selectedSourceIds: string[];
  allowedDomains: string[];
  blockedDomains: string[];
  updatedAt: string;
}

export interface GrWorkspaceSnapshot {
  projectId: string;
  sources: GrSource[];
  chunks: GrChunk[];
  sourcePolicy: GrSourcePolicy;
  citations: ConversationCitation[];
  claims: GrClaim[];
  pages: GrPage[];
}

export interface ContextLedgerEvent {
  id: string;
  sessionId: string;
  projectId?: string | null;
  surface: string;
  eventType: string;
  summary: string;
  payload: unknown;
  createdAt: number;
}

/** `gr_analyze`'s request: a rescued answer for a Grounded Research run,
 *  answered on that run's provider. */
export interface GrAnalyzeRequest {
  sessionId: string;
  projectId: string;
  originNodeId?: string | null;
  query: string;
  mode: GrMode;
  provider: { providerType: string; model: string; baseUrl?: string };
}

export interface GrAnalysis {
  query: string;
  mode: GrMode;
  answer: string;
  citations: ConversationCitation[];
  claims: GrClaim[];
  contradictions: GrContradiction[];
  queryPlan?: GrQueryPlan;
  evidenceSet?: GrEvidenceSet;
  unsupported: boolean;
  projectDocumentSync?: GrProjectDocumentSyncReport;
  /** The provider/model that actually produced this answer. */
  answeredBy?: string;
  /**
   * Set when the configured model was unavailable and a different one
   * answered. Holds the model the user asked for, not the one that ran.
   */
  modelSubstitutedFor?: string;
  /** The check on a written answer returned no verdict; `answer` holds source passages instead. */
  answerCheckFailed?: boolean;
}

export interface GrIngestRequest {
  /** Retained on retry; bounded tasks cannot start unpriced cloud indexing. */
  localEmbeddingsOnly?: boolean;
  projectId: string;
  kind: 'text' | 'url' | 'file' | 'folder';
  title?: string | null;
  text?: string | null;
  url?: string | null;
  path?: string | null;
  folderPath?: string | null;
  fileLimit?: number | null;
  accountId?: string | null;
  itemId?: string | null;
  mimeType?: string | null;
}

// Emitted by the post-ingest embedding refresh (`gr/embed.rs`). `status` is
// 'running' | 'completed' | 'skipped' | 'failed'; a failure means the chosen
// embedder could not be used and retrieval fell back to hash vectors, which
// the user has to be told about rather than left to infer.
export interface GrEmbeddingEvent {
  projectId: string;
  status: string;
  message: string;
  model: string;
  embeddedChunks: number;
  totalChunks: number;
  refreshedChunks: number;
}

export interface GrIngestEvent {
  jobId: string;
  projectId: string;
  status: 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';
  progress: number;
  message: string;
  sourceId?: string | null;
  source?: GrSource | null;
  stage?: string | null;
  totalItems?: number | null;
  processedItems?: number | null;
  sourceTitle?: string | null;
  errorCode?: string | null;
  canRetry?: boolean;
  retryRequest?: GrIngestRequest | null;
}

export interface GrIngestionJobRecord {
  jobId: string;
  projectId: string;
  status: string;
  progress: number;
  message: string;
  event: GrIngestEvent;
  createdAt: number;
  updatedAt: number;
}
