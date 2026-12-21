/** Human-triggered chart image export through the native save panel. */
export const MAX_CHART_PNG_BYTES = 8 * 1024 * 1024;

export interface ChartExportPngRequest {
  title: string;
  pngBase64: string;
}

export interface ChartExportPngResponse {
  path: string;
  sizeBytes: number;
}
