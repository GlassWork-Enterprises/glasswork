let lastPlayedAt = 0;

export function playCompletionChime(): void {
  if (typeof window === 'undefined') return;
  const now = Date.now();
  if (now - lastPlayedAt < 700) return;
  lastPlayedAt = now;

  try {
    const AudioContextClass = window.AudioContext || window.webkitAudioContext;
    if (!AudioContextClass) return;
    const context = new AudioContextClass();
    const gain = context.createGain();
    gain.gain.setValueAtTime(0.0001, context.currentTime);
    gain.gain.exponentialRampToValueAtTime(0.045, context.currentTime + 0.02);
    gain.gain.exponentialRampToValueAtTime(0.0001, context.currentTime + 0.26);
    gain.connect(context.destination);

    const first = context.createOscillator();
    first.type = 'sine';
    first.frequency.setValueAtTime(740, context.currentTime);
    first.connect(gain);
    first.start(context.currentTime);
    first.stop(context.currentTime + 0.16);

    const second = context.createOscillator();
    second.type = 'sine';
    second.frequency.setValueAtTime(988, context.currentTime + 0.1);
    second.connect(gain);
    second.start(context.currentTime + 0.1);
    second.stop(context.currentTime + 0.26);

    window.setTimeout(() => {
      void context.close().catch(() => undefined);
    }, 500);
  } catch {
    // Sound feedback is nice-to-have; never interrupt the work result.
  }
}

declare global {
  interface Window {
    webkitAudioContext?: typeof AudioContext;
  }
}
