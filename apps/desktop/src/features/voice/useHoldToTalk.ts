import { useCallback, useRef, useState, type KeyboardEventHandler } from 'react';

const HOLD_MS = 350;

export function useHoldToTalk({
  available, onChange, start, finish, cancel,
}: {
  available: boolean;
  onChange: (value: string) => void;
  start: (signal: AbortSignal) => Promise<boolean>;
  finish: () => Promise<void>;
  cancel: () => Promise<void>;
}) {
  const hold = useRef<AbortController | null>(null);
  const [holding, setHolding] = useState(false);
  const cancelHold = useCallback(() => {
    if (!hold.current) return false;
    hold.current.abort();
    return true;
  }, []);

  const onKeyDown: KeyboardEventHandler<HTMLTextAreaElement> = (event) => {
    const plainSpace = event.code === 'Space' && event.key === ' ' &&
      !event.nativeEvent.isComposing && !event.ctrlKey && !event.metaKey &&
      !event.altKey && !event.shiftKey;
    // Escape can cancel a take before Space comes up. Ignore remaining repeats.
    if (plainSpace && event.repeat) {
      event.preventDefault();
      return;
    }
    if (hold.current) {
      if (holding && event.key !== 'Escape') {
        event.preventDefault();
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
      }
      hold.current.abort();
    }
    if (!plainSpace || !available || event.defaultPrevented) return;

    const field = event.currentTarget;
    const { value, selectionStart: from, selectionEnd: to, selectionDirection } = field;
    const gesture = new AbortController();
    const { signal } = gesture;
    hold.current = gesture;
    let recording = false;
    const abort = () => gesture.abort();

    // Let a tap go through native text editing, including undo and fast typing.
    // Only retract that exact edit if the same field and selection are still ours.
    const timer = window.setTimeout(async () => {
      if (
        document.activeElement !== field || field.disabled || field.readOnly ||
        field.selectionStart !== from + 1 || field.selectionEnd !== from + 1 ||
        field.value !== value.slice(0, from) + ' ' + value.slice(to)
      ) {
        abort();
        return;
      }
      field.setRangeText(value.slice(from, to), from, from + 1);
      field.setSelectionRange(from, to, selectionDirection);
      onChange(value);
      recording = await start(signal);
      if (recording && !signal.aborted) setHolding(true);
    }, HOLD_MS);

    signal.addEventListener('abort', () => {
      window.clearTimeout(timer);
      hold.current = null;
      setHolding(false);
      if (recording) void cancel();
    }, { once: true });
    field.addEventListener('blur', abort, { signal });
    field.addEventListener('pointerdown', abort, { signal });
    field.addEventListener('compositionstart', abort, { signal });
    window.addEventListener('blur', abort, { signal });
    document.addEventListener('visibilitychange', abort, { signal });
    window.addEventListener('keyup', (key) => {
      if (key.code !== 'Space') return;
      if (recording) {
        recording = false;
        void finish();
      }
      abort();
    }, { capture: true, signal });
  };

  return { holding, onKeyDown, cancelHold };
}
