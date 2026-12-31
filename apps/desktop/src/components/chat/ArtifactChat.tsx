import { useState, type ReactNode } from 'react';
import { Maximize2, Minimize2, Minus } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { CENTERED_PANEL_POSITION } from '@/lib/floatingPanel';
import { FloatingChatPanel } from './FloatingChatPanel';

/** Keep the composer mounted across history toggles, including its draft,
 * attachment tray, pending approvals and active run controls. */
export function ArtifactChat({
  heading, history, children, onMinimize, testId,
}: {
  heading: ReactNode;
  history: ReactNode;
  children: ReactNode;
  onMinimize: () => void;
  testId: string;
}) {
  const [expanded, setExpanded] = useState(false);
  const [position, setPosition] = useState({ x: 0.5, y: 1 });
  const [size, setSize] = useState({ width: 608, height: 544 });
  const toggleLabel = expanded ? 'Hide conversation history' : 'Show conversation history';
  return (
    <FloatingChatPanel
      role="region"
      label="Artifact conversation"
      testId={testId}
      position={position}
      size={size}
      compact={!expanded}
      onMove={setPosition}
      onResize={(next, dimensions) => {
        setPosition(next);
        setSize(dimensions);
      }}
      onCenter={() => setPosition(CENTERED_PANEL_POSITION)}
      heading={heading}
      actions={(
        <>
          <Button type="button" variant="ghost" size="icon" className="h-7 w-7"
            aria-expanded={expanded} aria-label={toggleLabel} title={toggleLabel}
            onClick={() => setExpanded((show) => !show)}>
            {expanded ? <Minimize2 className="h-4 w-4" /> : <Maximize2 className="h-4 w-4" />}
          </Button>
          <Button type="button" variant="ghost" size="icon" className="h-7 w-7"
            aria-label="Minimize conversation" title="Minimize conversation" onClick={onMinimize}>
            <Minus className="h-4 w-4" />
          </Button>
        </>
      )}
    >
      {expanded && (
        <div className="flex min-h-0 flex-1 flex-col px-3">
          {history ?? <div className="m-auto text-xs text-muted-foreground">No messages yet</div>}
        </div>
      )}
      <div className="min-h-0 shrink-0 overflow-y-auto max-h-[min(70vh,calc(100%_-_2.75rem))]">
        {children}
      </div>
    </FloatingChatPanel>
  );
}
