import { tauriInvoke } from '@/lib/tauri';

export type VoiceActivity = 'idle' | 'recording' | 'transcribing' | 'speaking';
export type VoiceModelState = 'missing' | 'ready' | 'update_available' | 'downloading';

export interface VoiceModelStatus {
  id: string;
  revision: string;
  engine: 'whisper_cpp';
  capability: 'speech_recognition';
  displayName: string;
  language: string;
  downloadBytes: number;
  licenseName: string;
  licenseUrl: string;
  state: VoiceModelState;
}

export interface VoiceStatus {
  model: VoiceModelStatus;
  activity: VoiceActivity;
  activeSessionId: string | null;
  activeSpeechRequestId: string | null;
  synthesisAvailable: boolean;
}

export interface VoiceModelProgressEvent {
  modelId: string;
  status: 'downloading' | 'verifying' | 'completed' | 'cancelled' | 'failed';
  downloadedBytes: number;
  totalBytes: number;
  progress: number;
  message: string;
}

export interface VoiceStateEvent {
  activity: VoiceActivity;
  sessionId: string | null;
  requestId: string | null;
  reason: string | null;
}

export interface VoiceRecordStartResponse {
  sessionId: string;
  maxDurationSeconds: number;
}

export interface VoiceTranscript {
  text: string;
  durationMs: number;
  modelId: string;
  modelRevision: string;
}

export interface VoiceModelInstallResponse {
  modelId: string;
  revision: string;
  installed: boolean;
}

export const voiceService = {
  status: () => tauriInvoke<VoiceStatus>('voice_status'),
  installModel: () => tauriInvoke<VoiceModelInstallResponse>('voice_model_install'),
  cancelModelInstall: () => tauriInvoke<void>('voice_model_install_cancel'),
  startRecording: () => tauriInvoke<VoiceRecordStartResponse>('voice_record_start'),
  stopRecording: (sessionId: string) =>
    tauriInvoke<VoiceTranscript>('voice_record_stop', { request: { sessionId } }),
  cancelRecording: (sessionId: string) =>
    tauriInvoke<void>('voice_record_cancel', { request: { sessionId } }),
  speak: (requestId: string, text: string) =>
    tauriInvoke<void>('voice_speak', { request: { requestId, text } }),
  stopSpeaking: (requestId?: string) =>
    tauriInvoke<void>('voice_speak_stop', { request: { requestId: requestId ?? null } }),
};

export class VoiceClientError extends Error {
  constructor(message: string, public readonly code?: string) {
    super(message);
    this.name = 'VoiceClientError';
  }
}

export function voiceError(value: unknown): VoiceClientError {
  if (value instanceof VoiceClientError) return value;
  if (value instanceof Error) return new VoiceClientError(value.message);
  if (value && typeof value === 'object' && 'message' in value) {
    const code = 'code' in value && typeof value.code === 'string' ? value.code : undefined;
    return new VoiceClientError(String(value.message), code);
  }
  return new VoiceClientError(
    typeof value === 'string' ? value : 'Voice mode could not complete the request.',
  );
}
