import { useEffect, useState } from 'react';
import { tauriListen } from '@/lib/tauri';

interface VoiceLevel {
  sessionId: string;
  level: number;
}

export function VoiceRecordingBar({ sessionId, onCancel }: {
  sessionId: string;
  onCancel: () => void;
}) {
  const [levels, setLevels] = useState<number[]>(() => Array(160).fill(0));

  useEffect(() => {
    const listener = tauriListen<VoiceLevel>('voice:level', (event) => {
      if (event.sessionId !== sessionId) return;
      setLevels((previous) => [...previous.slice(1), Math.sqrt(event.level)]);
    }).catch(() => undefined);
    return () => { void listener.then((unlisten) => unlisten?.()); };
  }, [sessionId]);

  return (
    <div className="flex h-9 min-w-0 items-center gap-3 px-1">
      <button
        type="button"
        className="flex shrink-0 items-center gap-2 rounded-md px-2 py-1 text-sm text-foreground hover:bg-control-hover"
        onMouseDown={(event) => event.preventDefault()}
        onClick={onCancel}
      >
        <kbd className="rounded border border-foreground/30 px-1 text-xs">Esc</kbd>
        Cancel
      </button>
      <span role="status" className="sr-only">Recording. Release Space to transcribe.</span>
      <div data-testid="voice-waveform" aria-hidden="true" className="flex min-w-0 flex-1 items-center justify-end gap-0.5 overflow-hidden">
        {levels.map((level, index) => (
          <span
            key={index}
            className="w-1 shrink-0 rounded-full bg-foreground"
            style={{ height: 3 + Math.round(27 * level) }}
          />
        ))}
      </div>
    </div>
  );
}
