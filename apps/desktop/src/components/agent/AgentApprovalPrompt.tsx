import { useState } from 'react';
import { Check, ShieldAlert } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { ConversationCheckpoint } from '@/components/conversation/ConversationCheckpoint';
import { showError } from '@/lib/toast';
import { useAgentStore } from '@/stores/agentStore';
import { describeApprovalInput } from './approvalInput';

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

  const inputLines = describeApprovalInput(
    pendingApproval.toolName,
    pendingApproval.toolInput
  );

  return (
    <ConversationCheckpoint
      title={`Approval needed: ${pendingApproval.toolName}`}
      description={(
        <>
          {inputLines.length > 0 && (
            <pre
              className="mt-1 max-h-24 overflow-auto whitespace-pre-wrap break-words rounded border border-border/60 bg-background/60 px-1.5 py-1 font-mono text-[10px] leading-4 text-foreground"
              data-testid={`${testId}-input`}
            >
              {inputLines.join('\n')}
            </pre>
          )}
          <span className="mt-1 block" data-testid={`${testId}-reason`}>
            Why it asks: {pendingApproval.reason}
          </span>
        </>
      )}
      icon={<ShieldAlert className="h-4 w-4 shrink-0 text-amber-400" />}
      className={className}
      testId={testId}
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
