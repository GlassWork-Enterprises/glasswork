export type NativeEmbeddingState =
  | 'unsupported_platform'
  | 'runtime_missing'
  | 'not_installed'
  | 'installing'
  | 'ready'
  | 'corrupt';

export interface NativeEmbeddingStatus {
  modelId: string;
  state: NativeEmbeddingState;
  installed: boolean;
  supported: boolean;
  engineAvailable: boolean;
  downloadedBytes: number;
  totalBytes: number;
  message: string;
}

export interface NativeEmbeddingModelRequest {
  modelId: string;
}

export interface NativeEmbeddingProgress {
  modelId: string;
  status: 'downloading' | 'verifying' | 'completed' | 'cancelled' | 'failed';
  downloadedBytes: number;
  totalBytes: number;
  progress: number;
  message: string;
}

export interface NativeEmbeddingError {
  code: string;
  message: string;
}
