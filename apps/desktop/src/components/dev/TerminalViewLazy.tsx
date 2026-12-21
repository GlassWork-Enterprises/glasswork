import { Suspense, lazy, type ComponentProps } from 'react';

// The lazy boundary that keeps xterm.js (vendor-terminal, ~420 KB) out of
// the initial bundle: the chunk loads the first time a terminal renders.
// Import this instead of TerminalView from any eagerly-loaded module.
const TerminalView = lazy(() =>
  import('./TerminalView').then((m) => ({ default: m.TerminalView }))
);

export function TerminalViewLazy(props: ComponentProps<typeof TerminalView>) {
  return (
    <Suspense fallback={null}>
      <TerminalView {...props} />
    </Suspense>
  );
}
