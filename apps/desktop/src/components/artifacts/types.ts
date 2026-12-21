/**
 * Surface-agnostic artifact content — the data an artifact card renders.
 * Any surface (Workroom or Grounded Research) can build one of these and
 * render it via <ArtifactBody> (body only) or <ArtifactDisplay> (read-only
 * card).
 */
export type ArtifactKind =
  | 'email'
  | 'calendar'
  | 'document'
  | 'spreadsheet'
  | 'word'
  | 'slides'
  | 'message'
  | 'chart'
  | 'flashcards'
  | 'mind_map';

export interface EmailArtifactContent {
  kind: 'email';
  title: string;
  from?: string;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  body: string;
}

export interface CalendarArtifactContent {
  kind: 'calendar';
  title: string;
  start?: string;
  end?: string;
  location?: string;
  attendees: string[];
  description?: string;
}

export interface DocumentArtifactContent {
  kind: 'document';
  title: string;
  target?: string;
  body: string;
}

export interface SpreadsheetArtifactContent {
  kind: 'spreadsheet';
  title: string;
  path?: string;
  sheets?: string;
  rows?: string;
  description?: string;
  /** Footer hint shown under spreadsheet artifacts; omitted when empty. */
  hint?: string;
}

export interface WordArtifactContent {
  kind: 'word';
  title: string;
  path?: string;
  body?: string;
  trackChanges?: boolean;
  description?: string;
}

export interface SlidesArtifactContent {
  kind: 'slides';
  title: string;
  path?: string;
  slideCount?: string;
  description?: string;
}

export interface MessageArtifactContent {
  kind: 'message';
  title: string;
  /** Header label, e.g. "Slack message". */
  connectorLabel: string;
  channel?: string;
  body: string;
}

export interface ChartArtifactContent {
  kind: 'chart';
  title: string;
  /** Path to the rendered chart image (PNG/SVG), e.g. from
   *  glasswork_stdlib.save_chart's `GLASSWORK_CHART:` marker or the
   *  artifacts/charts manifest. */
  path: string;
  description?: string;
  /** Provenance hint — which data produced this chart. */
  sourceHint?: string;
}

/** One entry of a study artifact's numbered-citation legend, keyed by the
 *  [n] marker that appears inline in card/node text. */
export interface StudyArtifactSource {
  marker: number;
  title: string;
  anchor?: string;
}

export interface Flashcard {
  front: string;
  back: string;
  /** [n] markers backing this card; the markers also stay inline in `back`. */
  citations: number[];
}

export interface FlashcardsArtifactContent {
  kind: 'flashcards';
  title: string;
  cards: Flashcard[];
  sources?: StudyArtifactSource[];
}

export interface MindMapNode {
  id: string;
  label: string;
  citations?: number[];
}

export interface MindMapEdge {
  from: string;
  to: string;
}

export interface MindMapArtifactContent {
  kind: 'mind_map';
  title: string;
  nodes: MindMapNode[];
  edges: MindMapEdge[];
  rootId?: string;
  sources?: StudyArtifactSource[];
}

export type ArtifactContent =
  | EmailArtifactContent
  | CalendarArtifactContent
  | DocumentArtifactContent
  | SpreadsheetArtifactContent
  | WordArtifactContent
  | SlidesArtifactContent
  | MessageArtifactContent
  | ChartArtifactContent
  | FlashcardsArtifactContent
  | MindMapArtifactContent;
