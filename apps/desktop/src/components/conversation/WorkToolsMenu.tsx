import { Plus } from 'lucide-react';
import type { FocusEventHandler, ReactNode, Ref } from 'react';

import { TrustedSourcesPopover } from '@/components/gr/TrustedSourcesPopover';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Switch } from '@/components/ui/switch';
import { cn } from '@/lib/utils';

export interface WorkToolsMenuProps {
  readOnly?: boolean;
  fullAccess: boolean;
  onFullAccessChange: (fullAccess: boolean) => void;
  /** Scopes the trusted-domain list; null shows the default list. */
  projectId: string | null | undefined;
  onAttachFiles: () => void;
  /** Omitted where the terminal is unavailable: the Workbench, and every
   *  Workroom mode except Code. */
  onOpenTerminal?: () => void;
  /** Extra switches under "Work permissions" — the Workroom's run-on-copy. */
  extraPermissions?: ReactNode;
  triggerRef?: Ref<HTMLButtonElement>;
  triggerClassName?: string;
  triggerTestId?: string;
  onTriggerFocus?: FocusEventHandler<HTMLButtonElement>;
  /** Extra attributes for the trigger (the Workroom's control-nav marker). */
  triggerProps?: Record<string, string>;
  /** Test id on the auto-apply switch. */
  autoApplyTestId?: string;
  /** Replaces the auto-apply description where a surface's run mode makes
   *  a narrower promise — the Workroom's Code mode asks before deletes. */
  autoApplyDescription?: string;
}

/**
 * The "+" menu beside a composer: work permissions, trusted domains, and
 * work tools. One component so the Workroom and the Workbench offer the
 * same controls in the same place; a surface adds what only it has.
 */
export function WorkToolsMenu({
  readOnly = false,
  fullAccess,
  onFullAccessChange,
  projectId,
  onAttachFiles,
  onOpenTerminal,
  extraPermissions,
  triggerRef,
  triggerClassName,
  triggerTestId,
  onTriggerFocus,
  triggerProps,
  autoApplyTestId,
  autoApplyDescription,
}: WorkToolsMenuProps) {
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          ref={triggerRef}
          type="button"
          className={cn(
            'inline-flex h-9 w-9 items-center justify-center rounded-md border border-border bg-control text-xs hover:bg-control-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50',
            triggerClassName
          )}
          title="Open work tools and capabilities"
          aria-label="Open work tools and capabilities"
          data-testid={triggerTestId}
          onFocus={onTriggerFocus}
          {...triggerProps}
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-72 border-border bg-[var(--gw-solid-base)] p-2 shadow-xl">
        {readOnly ? <p className="px-2 py-2 text-xs text-muted-foreground">Plan mode is read-only. Describe revisions in the conversation.</p> : <PopoverSection title="Work permissions">
          <PopoverSwitchItem
            label="Auto-apply changes"
            checked={fullAccess}
            onCheckedChange={onFullAccessChange}
            testId={autoApplyTestId}
            description={
              autoApplyDescription ??
              (fullAccess
                ? 'GlassWork asks before every shell command or Python script, and before a connector call that may send or change something; other tools follow Auto permissions, and workbook access outside the run scope can still ask. The run ledger shows every action. Edits made through the file editor are recorded and reviewable; changes a shell command makes are not.'
                : 'GlassWork asks before spreadsheet writes, connector calls, every shell command or Python script, and reads and edits outside the project folder; it does not ask before edits inside the project folder.')
            }
          />
          {extraPermissions}
        </PopoverSection>}
        <PopoverSection title="Trusted domains">
          <div className="px-2 py-1.5">
            <TrustedSourcesPopover projectId={projectId ?? undefined} />
          </div>
        </PopoverSection>
        <PopoverSection title="Work tools">
          <PopoverItem onClick={onAttachFiles}>Attach files</PopoverItem>
          {onOpenTerminal && <PopoverItem onClick={onOpenTerminal}>Open terminal</PopoverItem>}
        </PopoverSection>
      </PopoverContent>
    </Popover>
  );
}

export function PopoverItem({
  onClick,
  children,
  disabled,
}: {
  onClick?: () => void;
  children: ReactNode;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className={cn(
        'block w-full rounded-md px-2 py-1.5 text-left text-xs',
        disabled ? 'cursor-not-allowed text-muted-foreground' : 'hover:bg-background-hover'
      )}
    >
      {children}
    </button>
  );
}

export function PopoverSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="border-b border-border/60 py-1 last:border-b-0">
      <div className="px-2 py-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
        {title}
      </div>
      <div className="space-y-0.5">{children}</div>
    </div>
  );
}

export function PopoverSwitchItem({
  label,
  description,
  checked,
  disabled,
  onCheckedChange,
  testId,
}: {
  label: string;
  description?: string;
  checked: boolean;
  disabled?: boolean;
  onCheckedChange: (checked: boolean) => void;
  testId?: string;
}) {
  return (
    <div
      className={cn(
        'flex items-start justify-between gap-3 rounded-md px-2 py-1.5 text-xs',
        disabled ? 'text-muted-foreground' : 'text-foreground'
      )}
      title={description}
    >
      <span className="min-w-0">
        <span className="block font-medium">{label}</span>
        {description && (
          <span className="block text-[10px] leading-4 text-muted-foreground">{description}</span>
        )}
      </span>
      <Switch
        aria-label={label}
        checked={checked}
        disabled={disabled}
        data-testid={testId}
        onCheckedChange={(value) => onCheckedChange(Boolean(value))}
      />
    </div>
  );
}
