import { AlertTriangle, Wallet } from 'lucide-react';

const CONTEXT_WARNING_TOKEN_THRESHOLD = 12000;

interface AgentRunWarningsProps {
  promptText: string;
  budgetCap?: number;
  contextLabel: string;
}

export function AgentRunWarnings({ promptText, budgetCap, contextLabel }: AgentRunWarningsProps) {
  const promptTokenEstimate = Math.ceil(promptText.length / 4);
  const showContextWarning = promptTokenEstimate >= CONTEXT_WARNING_TOKEN_THRESHOLD;
  const showBudgetHint = budgetCap !== undefined && budgetCap > 0;

  if (!showContextWarning && !showBudgetHint) return null;

  return (
    <div className="mb-2 flex flex-wrap items-center gap-1.5 text-[11px]">
      {showContextWarning && (
        <span className="inline-flex items-center gap-1 rounded border border-amber-500/30 bg-amber-950/20 px-2 py-1 text-amber-200">
          <AlertTriangle className="h-3 w-3" />
          ~{promptTokenEstimate.toLocaleString()} prompt tokens {contextLabel}
        </span>
      )}
      {showBudgetHint && (
        <span className="inline-flex items-center gap-1 rounded border border-cyan-500/30 bg-cyan-950/20 px-2 py-1 text-cyan-200">
          <Wallet className="h-3 w-3" />
          Conversation allowance ${budgetCap.toFixed(2)}
        </span>
      )}
    </div>
  );
}
