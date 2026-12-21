import { useEffect, type RefObject } from 'react';

export interface ConversationComposerFocusOptions {
  textareaRef: RefObject<HTMLTextAreaElement | null>;
  requestKey: string | number;
  enabled?: boolean;
  shouldFocus?: () => boolean;
}

/** One focus policy hook used by popup, dock, and full-surface composers. */
export function useConversationComposerFocus({
  textareaRef,
  requestKey,
  enabled = true,
  shouldFocus,
}: ConversationComposerFocusOptions) {
  useEffect(() => {
    if (!enabled) return;
    const frame = window.requestAnimationFrame(() => {
      if (shouldFocus && !shouldFocus()) return;
      textareaRef.current?.focus({ preventScroll: true });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [enabled, requestKey, shouldFocus, textareaRef]);
}
