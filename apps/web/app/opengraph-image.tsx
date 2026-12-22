import { accent, ink, surface } from '@glasswork/design-system/tokens';
import { ImageResponse } from 'next/og';

export const alt = 'GlassWork: your AI-native workspace.';
export const size = { width: 1200, height: 630 };
export const contentType = 'image/png';

export default function OpenGraphImage() {
  return new ImageResponse(
    (
      <div
        style={{
          width: '100%',
          height: '100%',
          display: 'flex',
          flexDirection: 'column',
          alignItems: 'center',
          justifyContent: 'center',
          background: surface.base,
        }}
      >
        <div style={{ fontSize: 144, color: accent.blue }}>GlassWork</div>
        <div style={{ marginTop: 24, fontSize: 52, color: ink.primary }}>
          Your AI-native workspace.
        </div>
      </div>
    ),
    size,
  );
}
