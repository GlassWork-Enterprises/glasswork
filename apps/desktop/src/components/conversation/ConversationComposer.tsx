import { ArrowUp, Square } from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  type ClipboardEventHandler,
  type DragEventHandler,
  type KeyboardEventHandler,
  type ReactNode,
  type RefObject,
} from 'react';
import { COMPOSER_FIELD_CLASSES } from '@/components/common/composerChrome';
import { Button } from '@/components/ui/button';
import { Textarea } from '@/components/ui/textarea';
import { VoiceRecordingBar } from '@/features/voice/VoiceRecordingBar';
import type { VoiceComposerController } from '@/features/voice/useVoiceComposer';
import { isQueueSubmitChord } from '@/lib/keyboard';
import { cn } from '@/lib/utils';
import { continueComposerNumberedList, type ComposerListEdit } from './composerNumberedList';

interface ComposerFocusMemory {
  active: boolean;
  start: number;
  end: number;
}

// Ephemeral UI state deliberately stays out of persisted conversation state.
// The key survives surface/tab unmounts for the life of the app window.
const composerFocusMemory = new Map<string, ComposerFocusMemory>();

export interface ComposerSubmitOptions {
  /**
   * The draft was sent with Alt/Option+Enter: hold it until the run finishes
   * instead of steering the run already in flight. Surfaces that cannot take
   * input mid-run ignore it.
   */
  deferred: boolean;
}

export interface ConversationComposerProps {
  value: string;
  onValueChange: (value: string) => void;
  onSubmit: (options: ComposerSubmitOptions) => void | Promise<void>;
  onStop?: () => void | Promise<void>;
  running?: boolean;
  /**
   * Most surfaces replace Send with Stop during a run. A surface that can
   * take a mid-run message only shows Stop for an empty draft.
   */
  runningSubmitBehavior?: 'stop' | 'submit-or-stop';
  submitting?: boolean;
  disabled?: boolean;
  placeholder: string;
  textareaRef?: RefObject<HTMLTextAreaElement | null>;
  voice?: VoiceComposerController;
  onTextareaKeyDown?: KeyboardEventHandler<HTMLTextAreaElement>;
  onPaste?: ClipboardEventHandler<HTMLTextAreaElement>;
  onDrop?: DragEventHandler<HTMLDivElement>;
  context?: ReactNode;
  toolbar?: ReactNode;
  actions?: ReactNode;
  error?: ReactNode;
  sendLabel?: string;
  stopLabel?: string;
  rows?: number;
  className?: string;
  fieldClassName?: string;
  textareaClassName?: string;
  toolbarClassName?: string;
  primaryActionClassName?: string;
  testId?: string;
  autoFocus?: boolean;
  autoResize?: boolean;
  /** Plain Enter continues Markdown numbered items; Shift+Enter stays literal. */
  numberedLists?: boolean;
  /** Preserve focus and selection while this scoped composer is unmounted. */
  focusMemoryKey?: string;
  /** A pointer press inside this region explicitly hands focus to the artifact. */
  deactivateFocusOnPointerDownSelector?: string;
}

/**
 * Shared input-group composer. It centralizes Enter/Shift+Enter/IME semantics,
 * send/stop state, field chrome, and action placement while leaving each
 * surface free to supply capabilities through named slots.
 */
export function ConversationComposer({
  value,
  onValueChange,
  onSubmit,
  onStop,
  running = false,
  runningSubmitBehavior = 'stop',
  submitting = false,
  disabled = false,
  placeholder,
  textareaRef,
  voice,
  onTextareaKeyDown,
  onPaste,
  onDrop,
  context,
  toolbar,
  actions,
  error,
  sendLabel = 'Send message',
  stopLabel = 'Stop response',
  rows = 3,
  className,
  fieldClassName,
  textareaClassName,
  toolbarClassName,
  primaryActionClassName,
  testId,
  autoFocus,
  autoResize = true,
  numberedLists = false,
  focusMemoryKey,
  deactivateFocusOnPointerDownSelector,
}: ConversationComposerProps) {
  const busy = submitting || disabled || Boolean(voice?.isTranscribing);
  const submitEnabled = value.trim().length > 0 && !busy;
  const canSubmitDuringRun = runningSubmitBehavior === 'submit-or-stop';
  const stopEnabled = running && Boolean(onStop) && (!canSubmitDuringRun || !value.trim());
  const localTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const pendingListEdit = useRef<ComposerListEdit | null>(null);
  useLayoutEffect(() => {
    const edit = pendingListEdit.current;
    if (!edit) return;
    pendingListEdit.current = null;
    if (edit.value === value) localTextareaRef.current?.setSelectionRange(edit.caret, edit.caret);
  }, [value]);
  const rememberSelection = useCallback((active = true) => {
    if (!focusMemoryKey) return;
    const textarea = localTextareaRef.current;
    const previous = composerFocusMemory.get(focusMemoryKey);
    composerFocusMemory.set(focusMemoryKey, {
      active,
      start: textarea?.selectionStart ?? previous?.start ?? 0,
      end: textarea?.selectionEnd ?? previous?.end ?? 0,
    });
  }, [focusMemoryKey]);

  useEffect(() => {
    if (!focusMemoryKey) return;
    const remembered = composerFocusMemory.get(focusMemoryKey);
    if (!remembered?.active) return;
    const frame = window.requestAnimationFrame(() => {
      const textarea = localTextareaRef.current;
      if (!textarea) return;
      textarea.focus({ preventScroll: true });
      const end = Math.min(remembered.end, textarea.value.length);
      textarea.setSelectionRange(Math.min(remembered.start, end), end);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [focusMemoryKey]);

  useEffect(() => {
    if (!focusMemoryKey || !deactivateFocusOnPointerDownSelector) return;
    const onPointerDown = (event: globalThis.PointerEvent) => {
      const target = event.target as Element | null;
      if (target?.closest(deactivateFocusOnPointerDownSelector)) rememberSelection(false);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => document.removeEventListener('pointerdown', onPointerDown, true);
  }, [deactivateFocusOnPointerDownSelector, focusMemoryKey, rememberSelection]);

  useEffect(() => {
    const textarea = textareaRef?.current;
    if (!autoResize || !textarea) return;
    textarea.style.height = 'auto';
    textarea.style.height = `${Math.min(textarea.scrollHeight, 400)}px`;
  }, [autoResize, textareaRef, value]);

  const handleKeyDown = useCallback<KeyboardEventHandler<HTMLTextAreaElement>>((event) => {
    voice?.onKeyDown(event);
    if (!event.defaultPrevented) onTextareaKeyDown?.(event);
    if (event.defaultPrevented) return;
    if (
      event.key !== 'Enter' ||
      event.shiftKey ||
      event.nativeEvent.isComposing ||
      submitting ||
      disabled
    ) return;
    if (voice?.isTranscribing) {
      event.preventDefault();
      return;
    }
    if (numberedLists && !event.altKey && !event.metaKey && !event.ctrlKey) {
      const edit = continueComposerNumberedList(
        value, event.currentTarget.selectionStart, event.currentTarget.selectionEnd,
      );
      if (edit) {
        event.preventDefault();
        pendingListEdit.current = edit;
        onValueChange(edit.value);
        return;
      }
    }
    event.preventDefault();
    if ((!running || canSubmitDuringRun) && value.trim()) {
      void onSubmit({ deferred: isQueueSubmitChord(event) });
    }
  }, [canSubmitDuringRun, disabled, numberedLists, onSubmit, onTextareaKeyDown, onValueChange, running, submitting, value, voice]);

  return (
    <div className={cn('min-w-0', className)} data-testid={testId}>
      {error}
      {context}
      <div
        className={cn(
          'flex min-w-0 flex-col p-2',
          COMPOSER_FIELD_CLASSES,
          fieldClassName,
          voice?.heldSessionId && 'rounded-full border-destructive/80 bg-destructive/10 focus-within:border-destructive/80 focus-within:ring-destructive/20'
        )}
        onDragOver={onDrop ? (event) => event.preventDefault() : undefined}
        onDrop={onDrop}
      >
        <Textarea
          ref={(node) => {
            localTextareaRef.current = node;
            if (textareaRef) {
              (textareaRef as { current: HTMLTextAreaElement | null }).current = node;
            }
          }}
          value={value}
          onChange={(event) => onValueChange(event.target.value)}
          onKeyDown={handleKeyDown}
          onFocus={() => rememberSelection(true)}
          onSelect={() => rememberSelection(true)}
          onBlur={() => {
            const remainsActive = focusMemoryKey
              ? composerFocusMemory.get(focusMemoryKey)?.active ?? true
              : true;
            rememberSelection(remainsActive);
          }}
          onPaste={onPaste}
          placeholder={voice ? `${placeholder} · Hold Space to talk` : placeholder}
          rows={rows}
          disabled={disabled || submitting}
          autoFocus={autoFocus}
          // Prompts carry commands and code: smart dashes, quotes and
          // autocorrect rewrite `--flag`, `->` and "x" before send (a typed
          // `cargo --version` arrived as an em dash). macOS WebKit runs its
          // quote, dash and text-replacement substitutions only where
          // spellcheck is on, so spellCheck={false} is what turns them off.
          spellCheck={false}
          autoCorrect="off"
          autoCapitalize="off"
          className={cn(
            'min-h-16 max-h-[400px] flex-1 resize-none border-0 bg-transparent px-1 py-1 text-sm shadow-none focus-visible:ring-0 focus-visible:ring-offset-0',
            textareaClassName,
            voice?.heldSessionId && 'sr-only',
          )}
        />
        {voice?.heldSessionId && (
          <VoiceRecordingBar sessionId={voice.heldSessionId} onCancel={voice.cancelHold} />
        )}
        <div className={cn(
          'mt-1 flex min-h-9 min-w-0 items-center gap-2',
          toolbarClassName,
          voice?.heldSessionId && 'hidden',
        )}>
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1">{toolbar}</div>
          <div className="flex shrink-0 items-center gap-1">
            {actions}
            <Button
              type="button"
              size="icon"
              variant={stopEnabled ? 'secondary' : 'default'}
              className={cn('h-8 w-8 shrink-0 rounded-full', primaryActionClassName)}
              onClick={
                stopEnabled
                  ? () => void onStop?.()
                  : () => void onSubmit({ deferred: false })
              }
              disabled={stopEnabled ? false : !submitEnabled || (running && !canSubmitDuringRun)}
              title={stopEnabled ? stopLabel : sendLabel}
              aria-label={stopEnabled ? stopLabel : sendLabel}
            >
              {stopEnabled ? (
                <Square className="h-3.5 w-3.5 fill-current" />
              ) : (
                <ArrowUp className="h-4 w-4" />
              )}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
