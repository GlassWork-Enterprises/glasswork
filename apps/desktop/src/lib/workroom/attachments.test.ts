import { describe, expect, it } from 'vitest';

import { MAX_INLINE_IMAGE_BYTES, SHRUNK_IMAGE_MAX_EDGE, inlineImageFile, fitWithin } from './attachments';

describe('fitWithin', () => {
  it('scales the longer side to the edge and keeps the aspect ratio', () => {
    // A full-screen Retina screenshot on a 1512x982-point display.
    expect(fitWithin(3024, 1964, SHRUNK_IMAGE_MAX_EDGE)).toEqual({ width: 2048, height: 1330 });
    expect(fitWithin(1964, 3024, SHRUNK_IMAGE_MAX_EDGE)).toEqual({ width: 1330, height: 2048 });
  });

  it('never enlarges and never reaches zero', () => {
    expect(fitWithin(800, 600, SHRUNK_IMAGE_MAX_EDGE)).toEqual({ width: 800, height: 600 });
    expect(fitWithin(100_000, 1, SHRUNK_IMAGE_MAX_EDGE)).toEqual({ width: 2048, height: 1 });
  });
});

describe('inlineImageFile', () => {
  it('returns an image within the limit unchanged', async () => {
    const file = new File([new Uint8Array(MAX_INLINE_IMAGE_BYTES)], 'shot.png', { type: 'image/png' });
    expect(await inlineImageFile(file)).toBe(file);
  });
});
