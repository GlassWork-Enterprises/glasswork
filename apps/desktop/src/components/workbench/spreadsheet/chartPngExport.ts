import { MAX_CHART_PNG_BYTES, type ChartExportPngRequest, type ChartExportPngResponse } from '@/lib/ipc/chartExport';

export async function exportChartPng(
  canvas: HTMLCanvasElement,
  title: string,
  save: (request: ChartExportPngRequest) => Promise<ChartExportPngResponse | null>
): Promise<ChartExportPngResponse | null> {
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/png'));
  if (!blob) throw new Error('PNG encoding failed');
  if (blob.size > MAX_CHART_PNG_BYTES) throw new Error('Chart PNG exceeds the 8 MiB export limit');
  if (blob.type !== 'image/png') throw new Error('PNG encoding failed');
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = '';
  for (let offset = 0; offset < bytes.length; offset += 32_768) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + 32_768));
  }
  // Never navigate to a blob URL: macOS WKWebView download policy can
  // deadlock the app's main thread. The host owns the native save panel.
  return save({ title, pngBase64: btoa(binary) });
}
