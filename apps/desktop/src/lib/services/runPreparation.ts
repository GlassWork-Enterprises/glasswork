import { AgentRunError } from './threadRuntime';

/** Own cancellation while a visible run is preparing, before agent_start exists.
 * A token belongs to one launch. Finishing an older launch cannot release or
 * cancel a newer launch on the same runtime channel.
 */
const pending = new Map<string, AbortController>();

export function prepareRun(runtimeId: string) {
  const controller = new AbortController();
  pending.set(runtimeId, controller);
  return {
    check() {
      if (controller.signal.aborted) throw new AgentRunError('Run stopped by user', 'user_stop');
    },
    async wait<T>(operation: Promise<T>): Promise<T> {
      if (controller.signal.aborted) {
        void operation.catch(() => {});
        throw new AgentRunError('Run stopped by user', 'user_stop');
      }
      let stop!: () => void;
      const cancelled = new Promise<never>((_resolve, reject) => {
        stop = () => reject(new AgentRunError('Run stopped by user', 'user_stop'));
        controller.signal.addEventListener('abort', stop, { once: true });
      });
      try { return await Promise.race([operation, cancelled]); }
      finally { controller.signal.removeEventListener('abort', stop); }
    },
    release() {
      if (pending.get(runtimeId) === controller) pending.delete(runtimeId);
    },
  };
}

export function cancelRunPreparation(runtimeId: string): void {
  pending.get(runtimeId)?.abort();
}
