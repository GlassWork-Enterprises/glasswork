import { useMemo, useState } from 'react';
import { Check, ShieldAlert, TriangleAlert } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { ConversationCheckpoint } from '@/components/conversation/ConversationCheckpoint';
import { showError } from '@/lib/toast';
import { useAgentStore } from '@/stores/agentStore';
import { approvalNote, approvalWarnings, describeApprovalInput, describeFullApprovalInput } from './approvalInput';

interface AgentApprovalPromptProps {
  sessionId: string | null | undefined;
  className?: string;
  testId?: string;
}


/** Shared approval boundary for any surface backed by an agent session. */
export function AgentApprovalPrompt({
  sessionId,
  className,
  testId = 'agent-approval-prompt',
}: AgentApprovalPromptProps) {
  const pendingApproval = useAgentStore((state) =>
    sessionId ? state.sessions[sessionId]?.pendingApproval ?? null : null
  );
  const approveAction = useAgentStore((state) => state.approveAction);
  const [busy, setBusy] = useState(false);
  // The request whose full input is open, so the next card starts collapsed.
  const [expandedRequestId, setExpandedRequestId] = useState<string | null>(null);
  const toolName = pendingApproval?.toolName ?? '';
  const toolInput = pendingApproval?.toolInput;
  const { preview, full, warnings, note } = useMemo(() => ({
    preview: describeApprovalInput(toolName, toolInput).join('\n'),
    full: describeFullApprovalInput(toolName, toolInput).join('\n'),
    warnings: approvalWarnings(toolInput),
    note: approvalNote(toolName, toolInput),
  }), [toolName, toolInput]);

  if (!sessionId || !pendingApproval) return null;

  const resolve = async (approved: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      await approveAction(sessionId, approved, null);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not send approval');
    } finally {
      setBusy(false);
    }
  };

  const { requestId } = pendingApproval;
  const expanded = expandedRequestId === requestId;

  return (
    <ConversationCheckpoint
      title={`Approval needed: ${toolName}`}
      description={(
        <>
          {preview && (
            <pre
              id={`${testId}-input`}
              tabIndex={0}
              aria-label="Action awaiting approval"
              className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded border border-border/60 bg-background/60 px-1.5 py-1 font-mono text-xs text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              data-testid={`${testId}-input`}
            >
              {expanded ? full : preview}
            </pre>
          )}
          {full !== preview && (
            <button
              type="button"
              className="mt-1 text-xs text-primary underline underline-offset-2"
              aria-expanded={expanded}
              aria-controls={`${testId}-input`}
              onClick={() => setExpandedRequestId(expanded ? null : requestId)}
            >
              {expanded ? 'Show less' : `Show full input (${full.length.toLocaleString()} characters)`}
            </button>
          )}
          {note && (
            <span className="mt-1 block text-xs text-foreground" data-testid={`${testId}-note`}>
              {note}
            </span>
          )}
          {warnings.length > 0 && (
            <ul className="mt-1 space-y-0.5 text-xs text-destructive" data-testid={`${testId}-warnings`}>
              {warnings.map(({ label, match }) => (
                <li key={label} className="flex items-start gap-1">
                  <TriangleAlert aria-hidden className="mt-0.5 h-3 w-3 shrink-0" />
                  <span className="min-w-0 break-words">
                    {label}: <code className="font-mono">{match}</code>
                  </span>
                </li>
              ))}
            </ul>
          )}
          <span className="mt-1 block text-xs" data-testid={`${testId}-reason`}>
            Why it asks: {pendingApproval.reason}
          </span>
        </>
      )}
      icon={<ShieldAlert className="h-4 w-4 shrink-0 text-amber-400" />}
      className={className}
      testId={testId}
      // The Workbench root forwards keydowns to the spreadsheet grid, which
      // took Enter and Space from the card's buttons and edited a cell.
      onKeyDown={(event) => {
        if (!event.metaKey && !event.ctrlKey) event.stopPropagation();
      }}
      actions={(
        <>
        <Button
          type="button"
          variant="secondary"
          size="sm"
          className="h-7 px-2 text-xs"
          onClick={() => void resolve(true)}
          disabled={busy}
          title="Approve pending action"
        >
          <Check className="mr-1 h-3.5 w-3.5" />
          Approve
        </Button>
        <Button
          type="button"
          variant="destructive"
          size="sm"
          className="h-7 px-2 text-xs"
          onClick={() => void resolve(false)}
          disabled={busy}
          title="Deny pending action"
        >
          Deny
        </Button>
        </>
      )}
    />
  );
}
