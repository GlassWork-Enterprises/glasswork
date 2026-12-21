import type { ReactNode } from 'react';

/**
 * A transcript item is deliberately smaller than a persisted message. The
 * conversation module owns interaction and layout, while each surface owns
 * the projection from its durable model into renderable content.
 */
export interface ConversationTranscriptItem {
  id: string;
  content: ReactNode;
  /** A newly-added anchor becomes the reading origin (normally a user turn). */
  scrollAnchor?: boolean;
  className?: string;
}

export type ConversationDensity = 'compact' | 'comfortable' | 'spacious';

export type ConversationCheckpointTone = 'attention' | 'danger' | 'neutral';
