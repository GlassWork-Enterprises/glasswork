import { describe, expect, it, vi } from 'vitest';
import { MAX_CHART_PNG_BYTES } from '@/lib/ipc/chartExport';
import { exportChartPng } from './chartPngExport';

function canvas(blob: Blob | null): HTMLCanvasElement {
  return { toBlob: (callback: BlobCallback) => callback(blob) } as HTMLCanvasElement;
}

describe('native chart PNG export', () => {
  it('passes encoded bytes to native save and returns its explicit path without browser navigation', async () => {
    const save = vi.fn().mockResolvedValue({ path: '/chosen/chart.png', sizeBytes: 3 });
    const result = await exportChartPng(canvas(new Blob([new Uint8Array([1, 2, 3])], { type: 'image/png' })), 'META chart', save);
    expect(save).toHaveBeenCalledWith({ title: 'META chart', pngBase64: 'AQID' });
    expect(result).toEqual({ path: '/chosen/chart.png', sizeBytes: 3 });
  });

  it('preserves native user cancellation', async () => {
    const save = vi.fn().mockResolvedValue(null);
    expect(await exportChartPng(canvas(new Blob(['png'], { type: 'image/png' })), 'Chart', save)).toBeNull();
  });

  it('refuses failed or oversized encoding before native IPC', async () => {
    const save = vi.fn();
    await expect(exportChartPng(canvas(null), 'Chart', save)).rejects.toThrow('PNG encoding failed');
    const oversized = new Blob([new Uint8Array(MAX_CHART_PNG_BYTES + 1)], { type: 'image/png' });
    await expect(exportChartPng(canvas(oversized), 'Chart', save)).rejects.toThrow('8 MiB');
    expect(save).not.toHaveBeenCalled();
  });

  it('propagates native save failures instead of reporting a download', async () => {
    const save = vi.fn().mockRejectedValue(new Error('Disk full'));
    await expect(exportChartPng(canvas(new Blob(['png'], { type: 'image/png' })), 'Chart', save)).rejects.toThrow('Disk full');
  });
});
