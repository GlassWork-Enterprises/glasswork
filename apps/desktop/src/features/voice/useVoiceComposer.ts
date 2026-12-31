import { useCallback, useEffect, useId, useRef, useState, type KeyboardEventHandler, type RefObject } from 'react';
import { showError } from '@/lib/toast';
import { insertTranscript } from './voiceText';
import { useVoiceStore } from './voiceStore';
import { useHoldToTalk } from './useHoldToTalk';
import { voiceError } from './voiceService';

export interface VoiceComposerController {
  ownerId: string;
  isRecording: boolean;
  isTranscribing: boolean;
  isOwnedElsewhere: boolean;
  onKeyDown: KeyboardEventHandler<HTMLTextAreaElement>;
  heldSessionId: string | null;
  cancelHold: () => void;
  setup: 'hold' | 'click' | null;
  closeSetup: () => void;
  focusComposer: () => void;
  toggleRecording: () => Promise<void>;
  cancelRecording: () => Promise<void>;
}

export function useVoiceComposer({
  ownerKey,
  value,
  onChange,
  textareaRef,
  enabled = true,
}: {
  ownerKey: string;
  value: string;
  onChange: (value: string) => void;
  textareaRef: RefObject<HTMLTextAreaElement | null>;
  enabled?: boolean;
}): VoiceComposerController {
  const instanceId = useId();
  const ownerId = `${ownerKey}:${instanceId}`;
  const valueRef = useRef(value);
  const [setup, setSetup] = useState<VoiceComposerController['setup']>(null);
  const currentOwner = useRef<string | null>(ownerId);
  valueRef.current = value;

  const activity = useVoiceStore((state) => state.activity);
  const activeOwnerId = useVoiceStore((state) => state.activeOwnerId);
  const activeSessionId = useVoiceStore((state) => state.activeSessionId);
  const recordingLimitSessionId = useVoiceStore((state) => state.recordingLimitSessionId);
  const startRecording = useVoiceStore((state) => state.startRecording);
  const stopRecording = useVoiceStore((state) => state.stopRecording);
  const cancelOwnerRecording = useVoiceStore((state) => state.cancelRecording);

  const insert = useCallback((text: string) => {
    if (currentOwner.current !== ownerId) return;
    const textarea = textareaRef.current;
    const start = textarea?.selectionStart ?? valueRef.current.length;
    const end = textarea?.selectionEnd ?? start;
    const next = insertTranscript(valueRef.current, start, end, text);
    valueRef.current = next.value;
    onChange(next.value);
    window.requestAnimationFrame(() => {
      if (currentOwner.current !== ownerId) return;
      textarea?.focus();
      textarea?.setSelectionRange(next.caret, next.caret);
    });
  }, [onChange, ownerId, textareaRef]);

  const finish = useCallback(async () => {
    try {
      const state = useVoiceStore.getState();
      if (state.activeOwnerId !== ownerId || state.activity !== 'recording') return;
      const transcript = await stopRecording(ownerId);
      insert(transcript.text);
    } catch (cause) {
      const error = voiceError(cause);
      if (error.code !== 'no_speech' && !/cancel/i.test(error.message)) {
        showError(error, 'Voice input failed', { force: true });
      }
    }
  }, [insert, ownerId, stopRecording]);

  const cancelRecording = useCallback(async () => {
    try {
      await cancelOwnerRecording(ownerId);
    } catch (cause) {
      const error = voiceError(cause);
      if (!/no longer active/i.test(error.message)) showError(error, 'Could not stop voice input', { force: true });
    }
  }, [cancelOwnerRecording, ownerId]);

  const start = async (signal?: AbortSignal) => {
    try {
      const store = useVoiceStore.getState();
      const { model } = store.status ?? await store.refreshStatus();
      if (signal?.aborted || currentOwner.current !== ownerId) return false;
      if (model.state !== 'ready' && !(
        model.state === 'update_available' && store.deferredModelRevision === model.revision
      )) {
        setSetup(signal ? 'hold' : 'click');
        return false;
      }
      await startRecording(ownerId);
      // A native permission prompt can outlive the keypress or the composer.
      if (currentOwner.current !== ownerId || signal?.aborted) {
        await cancelRecording();
        return false;
      }
      return true;
    } catch (cause) {
      const error = voiceError(cause);
      const message = error.code === 'microphone_denied'
        ? new Error('Allow GlassWork to use the microphone in your system privacy settings.')
        : error;
      showError(message, 'Voice input could not start', { force: true });
      return false;
    }
  };

  const { onKeyDown, holding, cancelHold } = useHoldToTalk({
    available: enabled && !activeOwnerId && activity !== 'recording' && activity !== 'transcribing',
    onChange,
    start,
    finish,
    cancel: cancelRecording,
  });

  const toggleRecording = async () => {
    if (activeOwnerId === ownerId && activity === 'recording') await finish();
    else await start();
  };

  useEffect(() => {
    currentOwner.current = enabled ? ownerId : null;
    setSetup(null);
    return () => {
      currentOwner.current = null;
      if (!cancelHold()) void cancelRecording();
    };
  }, [cancelHold, cancelRecording, enabled, ownerId]);

  useEffect(() => {
    if (
      activeOwnerId === ownerId &&
      activeSessionId &&
      recordingLimitSessionId === activeSessionId &&
      activity === 'recording'
    ) {
      void finish();
    }
  }, [activeOwnerId, activeSessionId, activity, finish, ownerId, recordingLimitSessionId]);

  return {
    ownerId,
    isRecording: activeOwnerId === ownerId && activity === 'recording',
    isTranscribing: activeOwnerId === ownerId && activity === 'transcribing',
    isOwnedElsewhere: Boolean(activeOwnerId && activeOwnerId !== ownerId),
    onKeyDown,
    heldSessionId: holding && activeOwnerId === ownerId && activity === 'recording' ? activeSessionId : null,
    cancelHold,
    setup,
    closeSetup: () => setSetup(null),
    focusComposer: () => textareaRef.current?.focus({ preventScroll: true }),
    toggleRecording,
    cancelRecording,
  };
}
