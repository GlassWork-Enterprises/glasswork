import { create } from 'zustand';
import { tauriListen } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import {
  voiceService,
  voiceError,
  type VoiceActivity,
  type VoiceModelProgressEvent,
  type VoiceStateEvent,
  type VoiceStatus,
  type VoiceTranscript,
} from './voiceService';
import { toSpeechChunks } from './voiceText';

interface SpeechQueue {
  requestId: string;
  text: string;
  chunks: string[];
  index: number;
  generation: number;
  backendRequestId: string;
  paused: boolean;
}

interface VoiceState {
  initialized: boolean;
  status: VoiceStatus | null;
  activity: VoiceActivity;
  activeOwnerId: string | null;
  activeSessionId: string | null;
  activeSpeechRequestId: string | null;
  pausedSpeechRequestId: string | null;
  speechQueue: SpeechQueue | null;
  modelProgress: VoiceModelProgressEvent | null;
  recordingLimitSessionId: string | null;
  deferredModelRevision: string | null;
  initialize: () => Promise<VoiceStatus>;
  refreshStatus: () => Promise<VoiceStatus>;
  installModel: () => Promise<void>;
  cancelModelInstall: () => Promise<void>;
  deferModelUpdate: (revision: string) => void;
  startRecording: (ownerId: string) => Promise<void>;
  stopRecording: (ownerId: string) => Promise<VoiceTranscript>;
  cancelRecording: (ownerId: string) => Promise<void>;
  speak: (requestId: string, text: string) => Promise<void>;
  stopSpeaking: (requestId?: string) => Promise<void>;
}

let initialization: Promise<VoiceStatus> | null = null;
let listenersInstalled = false;
let speechGeneration = 0;

function backendSpeechRequestId(requestId: string, generation: number, index: number): string {
  return `${requestId}:speech:${generation}:${index}`;
}

function clearSpeechState(): Pick<VoiceState, 'activity' | 'activeSpeechRequestId' | 'pausedSpeechRequestId' | 'speechQueue'> {
  return {
    activity: 'idle',
    activeSpeechRequestId: null,
    pausedSpeechRequestId: null,
    speechQueue: null,
  };
}

function finishSpeechChunk(backendRequestId: string): void {
  const current = useVoiceStore.getState();
  const queue = current.speechQueue;
  if (!queue || queue.backendRequestId !== backendRequestId || queue.paused) return;
  const nextIndex = queue.index + 1;
  if (nextIndex >= queue.chunks.length) {
    useVoiceStore.setState(clearSpeechState());
    return;
  }
  const nextQueue: SpeechQueue = {
    ...queue,
    index: nextIndex,
    backendRequestId: backendSpeechRequestId(queue.requestId, queue.generation, nextIndex),
  };
  useVoiceStore.setState({
    activity: 'speaking',
    activeSpeechRequestId: queue.requestId,
    pausedSpeechRequestId: null,
    speechQueue: nextQueue,
  });
  void voiceService.speak(nextQueue.backendRequestId, nextQueue.chunks[nextIndex]).catch((cause) => {
    if (useVoiceStore.getState().speechQueue?.backendRequestId !== nextQueue.backendRequestId) return;
    useVoiceStore.setState(clearSpeechState());
    showError(voiceError(cause), 'Read-aloud failed');
  });
}

function applyStateEvent(payload: VoiceStateEvent): void {
  if (payload.reason === 'recording_limit_failed') {
    showError(new Error('The microphone stopped unexpectedly.'), 'Voice input failed');
  }
  useVoiceStore.setState((current) => {
    if (payload.reason === 'recording_limit_reached' && payload.sessionId) {
      return { recordingLimitSessionId: payload.sessionId };
    }
    if (payload.activity === 'recording') {
      return {
        activity: 'recording',
        activeSessionId: payload.sessionId ?? current.activeSessionId,
        activeSpeechRequestId: null,
        pausedSpeechRequestId: null,
        speechQueue: null,
      };
    }
    if (payload.activity === 'transcribing') {
      return { activity: 'transcribing' };
    }
    if (payload.activity === 'speaking') {
      const queue = current.speechQueue;
      if (!queue || queue.backendRequestId !== payload.requestId || queue.paused) return {};
      return {
        activity: 'speaking',
        activeSpeechRequestId: queue.requestId,
        pausedSpeechRequestId: null,
      };
    }
    if (payload.requestId) {
      const queue = current.speechQueue;
      if (!queue || queue.backendRequestId !== payload.requestId) return {};
      if (payload.reason === 'completed') {
        window.queueMicrotask(() => finishSpeechChunk(payload.requestId!));
        return {};
      }
      if (queue.paused) return {};
      return clearSpeechState();
    }
    return {
      activity: 'idle',
      activeOwnerId: null,
      activeSessionId: null,
      recordingLimitSessionId: null,
    };
  });
}

async function installListeners(): Promise<void> {
  if (listenersInstalled) return;
  listenersInstalled = true;
  await Promise.all([
    tauriListen<VoiceStateEvent>('voice:state', applyStateEvent),
    tauriListen<VoiceModelProgressEvent>('voice:model-progress', (payload) => {
      useVoiceStore.setState({ modelProgress: payload });
    }),
  ]);
}

export const useVoiceStore = create<VoiceState>((set, get) => ({
  initialized: false,
  status: null,
  activity: 'idle',
  activeOwnerId: null,
  activeSessionId: null,
  activeSpeechRequestId: null,
  pausedSpeechRequestId: null,
  speechQueue: null,
  modelProgress: null,
  recordingLimitSessionId: null,
  deferredModelRevision: null,

  initialize: async () => {
    if (!initialization) {
      initialization = (async () => {
        await installListeners();
        const status = await voiceService.status();
        set({
          initialized: true,
          status,
          activity: status.activity,
          activeSessionId: status.activeSessionId,
          activeSpeechRequestId: null,
        });
        if (status.model.state === 'missing') {
          void get().installModel().catch(() => undefined);
        }
        return status;
      })().catch((error) => {
        initialization = null;
        throw error;
      });
    }
    return initialization;
  },

  refreshStatus: async () => {
    await installListeners();
    const status = await voiceService.status();
    set({
      initialized: true,
      status,
      activity: status.activity,
      activeSessionId: status.activeSessionId,
      activeSpeechRequestId: null,
    });
    return status;
  },

  installModel: async () => {
    set((current) => ({
      modelProgress: current.modelProgress ?? {
        modelId: current.status?.model.id ?? 'voice-model',
        status: 'downloading',
        downloadedBytes: 0,
        totalBytes: current.status?.model.downloadBytes ?? 0,
        progress: 0,
        message: 'Starting local model download.',
      },
    }));
    try {
      await voiceService.installModel();
      await get().refreshStatus();
      set({ deferredModelRevision: null });
    } finally {
      set({ modelProgress: null });
    }
  },

  cancelModelInstall: async () => {
    await voiceService.cancelModelInstall();
  },

  deferModelUpdate: (revision) => {
    set({ deferredModelRevision: revision });
  },

  startRecording: async (ownerId) => {
    const current = get();
    if (current.activeOwnerId && current.activeOwnerId !== ownerId) {
      throw new Error('Voice input is already active in another composer.');
    }
    const response = await voiceService.startRecording();
    set({
      activity: 'recording',
      activeOwnerId: ownerId,
      activeSessionId: response.sessionId,
      activeSpeechRequestId: null,
      pausedSpeechRequestId: null,
      speechQueue: null,
      recordingLimitSessionId: null,
    });
  },

  stopRecording: async (ownerId) => {
    const { activeOwnerId, activeSessionId } = get();
    if (activeOwnerId !== ownerId || !activeSessionId) {
      throw new Error('This voice recording is no longer active.');
    }
    set({ activity: 'transcribing', recordingLimitSessionId: null });
    try {
      return await voiceService.stopRecording(activeSessionId);
    } catch (cause) {
      const error = voiceError(cause);
      if (error.code === 'model_corrupt' || error.code === 'model_missing') {
        await get().refreshStatus().catch(() => undefined);
      }
      throw error;
    } finally {
      if (get().activeOwnerId === ownerId) {
        set({
          activity: 'idle',
          activeOwnerId: null,
          activeSessionId: null,
          recordingLimitSessionId: null,
        });
      }
    }
  },

  cancelRecording: async (ownerId) => {
    const { activeOwnerId, activeSessionId } = get();
    if (activeOwnerId !== ownerId || !activeSessionId) return;
    try {
      await voiceService.cancelRecording(activeSessionId);
    } finally {
      if (get().activeOwnerId === ownerId) {
        set({
          activity: 'idle',
          activeOwnerId: null,
          activeSessionId: null,
          recordingLimitSessionId: null,
        });
      }
    }
  },

  speak: async (requestId, text) => {
    const current = get();
    const paused = current.speechQueue;
    const resuming = paused?.paused && paused.requestId === requestId && paused.text === text;
    const chunks = resuming ? paused.chunks : toSpeechChunks(text);
    if (chunks.length === 0) return;
    const generation = resuming ? paused.generation : ++speechGeneration;
    const index = resuming ? paused.index : 0;
    const queue: SpeechQueue = {
      requestId,
      text,
      chunks,
      index,
      generation,
      backendRequestId: backendSpeechRequestId(requestId, generation, index),
      paused: false,
    };
    set({
      activity: 'speaking',
      activeSpeechRequestId: requestId,
      pausedSpeechRequestId: null,
      speechQueue: queue,
    });
    try {
      await voiceService.speak(queue.backendRequestId, chunks[index]);
    } catch (cause) {
      if (get().speechQueue?.backendRequestId === queue.backendRequestId) {
        set(clearSpeechState());
      }
      throw cause;
    }
  },

  stopSpeaking: async (requestId) => {
    const queue = get().speechQueue;
    if (!queue || (requestId && queue.requestId !== requestId)) return;
    set({
      activity: 'idle',
      activeSpeechRequestId: null,
      pausedSpeechRequestId: queue.requestId,
      speechQueue: { ...queue, paused: true },
    });
    try {
      await voiceService.stopSpeaking(queue.backendRequestId);
    } catch (cause) {
      if (get().speechQueue?.backendRequestId === queue.backendRequestId) {
        set(clearSpeechState());
      }
      throw cause;
    }
  },
}));
