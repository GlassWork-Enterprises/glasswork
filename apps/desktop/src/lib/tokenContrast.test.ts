import { describe, expect, it } from 'vitest';
import { accent, ink, status, surface } from '@glasswork/design-system/tokens';

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((start) => {
    const channel = parseInt(hex.slice(start, start + 2), 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

// axe cannot judge text over translucent glass, so the token pairs are
// checked here against the opaque color each one is painted on.
describe('token contrast meets WCAG AA for text (4.5:1)', () => {
  it.each([
    ['accent fill', accent.foreground, accent.blue],
    ['accent fill, hover', accent.foreground, accent.blueHover],
    ['destructive fill', accent.foreground, status.red],
    ['primary ink', ink.primary, surface.base],
    ['secondary ink', ink.secondary, surface.base],
    ['muted ink', ink.muted, surface.base],
    ['muted ink on a popover', ink.muted, surface.popover],
  ])('%s', (_name, text, background) => {
    expect(contrast(text, background)).toBeGreaterThanOrEqual(4.5);
  });
});
