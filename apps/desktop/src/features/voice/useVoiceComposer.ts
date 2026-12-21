import { useCallback, useEffect, useId, useRef, type RefObject } from 'react';
import { showError } from '@/lib/toast';
import { insertTranscript } from './voiceText';
import { useVoiceStore } from './voiceStore';
import { voiceError } from './voiceService';

export interface VoiceComposerController {
  ownerId: string;
  isRecording: boolean;
  isTranscribing: boolean;
  isOwnedElsewhere: boolean;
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
  const mountedRef = useRef(true);
  valueRef.current = value;

  const activity = useVoiceStore((state) => state.activity);
  const activeOwnerId = useVoiceStore((state) => state.activeOwnerId);
  const activeSessionId = useVoiceStore((state) => state.activeSessionId);
  const recordingLimitSessionId = useVoiceStore((state) => state.recordingLimitSessionId);
  const startRecording = useVoiceStore((state) => state.startRecording);
  const stopRecording = useVoiceStore((state) => state.stopRecording);
  const cancelOwnerRecording = useVoiceStore((state) => state.cancelRecording);

  const insert = useCallback((text: string) => {
    if (!mountedRef.current) return;
    const textarea = textareaRef.current;
    const start = textarea?.selectionStart ?? valueRef.current.length;
    const end = textarea?.selectionEnd ?? start;
    const next = insertTranscript(valueRef.current, start, end, text);
    valueRef.current = next.value;
    onChange(next.value);
    window.requestAnimationFrame(() => {
      if (!mountedRef.current) return;
      textarea?.focus();
      textarea?.setSelectionRange(next.caret, next.caret);
    });
  }, [onChange, textareaRef]);

  const finish = useCallback(async () => {
    try {
      const transcript = await stopRecording(ownerId);
      insert(transcript.text);
    } catch (cause) {
      const error = voiceError(cause);
      if (error.code !== 'no_speech' && !/cancel/i.test(error.message)) {
        showError(error, 'Voice input failed');
      }
    }
  }, [insert, ownerId, stopRecording]);

  const cancelRecording = useCallback(async () => {
    try {
      await cancelOwnerRecording(ownerId);
    } catch (cause) {
      const error = voiceError(cause);
      if (!/no longer active/i.test(error.message)) showError(error, 'Could not stop voice input');
    }
  }, [cancelOwnerRecording, ownerId]);

  const toggleRecording = useCallback(async () => {
    if (activeOwnerId === ownerId && activity === 'recording') {
      await finish();
      return;
    }
    try {
      await startRecording(ownerId);
    } catch (cause) {
      showError(voiceError(cause), 'Voice input could not start');
    }
  }, [activeOwnerId, activity, finish, ownerId, startRecording]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      void useVoiceStore.getState().cancelRecording(ownerId);
    };
  }, [ownerId]);

  useEffect(() => {
    if (!enabled && activeOwnerId === ownerId) void cancelRecording();
  }, [activeOwnerId, cancelRecording, enabled, ownerId]);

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
    toggleRecording,
    cancelRecording,
  };
}
