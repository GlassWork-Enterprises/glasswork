import { tauriInvoke } from '@/lib/tauri';
import type {
  NativeEmbeddingError,
  NativeEmbeddingModelRequest,
  NativeEmbeddingStatus,
} from '@/lib/ipc/nativeEmbeddings';

export const nativeEmbeddings = {
  status: () => tauriInvoke<NativeEmbeddingStatus[]>('native_embedding_status'),
  install: (request: NativeEmbeddingModelRequest) =>
    tauriInvoke<NativeEmbeddingStatus>('native_embedding_install', { request }),
  cancel: (request: NativeEmbeddingModelRequest) =>
    tauriInvoke<void>('native_embedding_install_cancel', { request }),
};

export function nativeEmbeddingError(error: unknown): NativeEmbeddingError {
  if (typeof error === 'object' && error !== null && 'message' in error && typeof error.message === 'string') {
    return {
      code: 'code' in error && typeof error.code === 'string' ? error.code : 'unknown',
      message: error.message,
    };
  }
  return { code: 'unknown', message: typeof error === 'string' ? error : 'Could not prepare the local embedder.' };
}
