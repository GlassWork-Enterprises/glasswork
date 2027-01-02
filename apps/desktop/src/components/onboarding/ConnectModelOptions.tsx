import type { ComponentType, ReactNode } from 'react';
import { ChevronRight, Cpu, KeyRound, type LucideIcon } from 'lucide-react';
import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { OpenRouterSignIn } from '@/components/openrouter/OpenRouterSignIn';

/**
 * The accounts a person can sign in with, in the order shown. To add one,
 * write its component and list it here. The component owns its button, its
 * waiting and failed states, and calls `onConnected` once it has a model to
 * run.
 */
const SIGN_INS: { id: string; SignIn: ComponentType<{ onConnected: () => void }> }[] = [
  { id: 'chatgpt', SignIn: ChatGptSignIn },
  { id: 'openrouter', SignIn: OpenRouterSignIn },
];

/** The Settings tab each other way in opens: Models at the top, or at its
 *  local models. */
export type ModelSettingsTab = 'models' | 'local-models';

/** Every way to connect a model, in the one wording the first-run screen and
 *  a send with no model share. */
export function ConnectModelOptions({ onConnected, onOpenSettings }: {
  onConnected: () => void;
  onOpenSettings: (tab: ModelSettingsTab) => void;
}) {
  return (
    <div>
      {/* Empty once every account here is connected. */}
      <div className="peer space-y-4">
        {SIGN_INS.map(({ id, SignIn }) => (
          <SignIn key={id} onConnected={onConnected} />
        ))}
      </div>
      <div className="my-4 flex items-center gap-3 text-xs text-foreground-muted peer-empty:hidden">
        <span className="h-px flex-1 bg-border" />
        or
        <span className="h-px flex-1 bg-border" />
      </div>
      <div className="space-y-2">
        <Choice icon={KeyRound} hint={<>Opens Settings &gt; Models</>} onClick={() => onOpenSettings('models')}>
          Use my own API keys
        </Choice>
        <Choice
          icon={Cpu}
          hint={<>Runs with Ollama. Opens Settings &gt; Models</>}
          onClick={() => onOpenSettings('local-models')}
        >
          Use a model on this computer
        </Choice>
      </div>
    </div>
  );
}

function Choice({ icon: Icon, hint, onClick, children }: {
  icon: LucideIcon;
  hint: ReactNode;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="flex w-full items-center gap-3 rounded-md border border-border px-3 py-2.5 text-left text-sm transition-colors hover:bg-background-hover focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      <Icon className="h-4 w-4 shrink-0 text-foreground-secondary" aria-hidden />
      <span className="min-w-0 flex-1">
        <span className="block font-medium">{children}</span>
        <span className="block text-xs text-foreground-muted">{hint}</span>
      </span>
      <ChevronRight className="h-4 w-4 shrink-0 text-foreground-muted" aria-hidden />
    </button>
  );
}
