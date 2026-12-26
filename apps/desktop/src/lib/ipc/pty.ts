export interface PtyReconnectRequest {
  sessionId: string;
  viewId: string;
  workingDirectory: string | null;
  cols: number;
  rows: number;
  /** Lines of history to keep. The backend caps it at 10,000. */
  scrollbackLines: number;
}

export type PtyReconnectResult = 'existing' | 'created';
