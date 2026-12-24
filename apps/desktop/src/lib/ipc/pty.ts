export interface PtyReconnectRequest {
  sessionId: string;
  viewId: string;
  workingDirectory: string | null;
  cols: number;
  rows: number;
}

export type PtyReconnectResult = 'existing' | 'created';
