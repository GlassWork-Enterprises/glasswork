import { useRef, type KeyboardEvent, type ReactNode } from 'react';
import { cn } from '@/lib/utils';

export interface WorkbenchRibbonTab<T extends string> {
  id: T;
  label: string;
}

export interface WorkbenchRibbonProps<T extends string> {
  /** Unique DOM namespace for this mounted ribbon's tab/panel relationships. */
  idPrefix: string;
  testIdPrefix?: string;
  ariaLabel: string;
  tabs: readonly WorkbenchRibbonTab<T>[];
  activeTab: T;
  onTabChange: (tab: T) => void;
  panels: Record<T, ReactNode>;
}

/** Shared command chrome. Each artifact owns its tabs, actions, and capabilities. */
export function WorkbenchRibbon<T extends string>({
  idPrefix,
  testIdPrefix = idPrefix,
  ariaLabel,
  tabs,
  activeTab,
  onTabChange,
  panels,
}: WorkbenchRibbonProps<T>) {
  const tabButtons = useRef(new Map<T, HTMLButtonElement>());
  const activeLabel = tabs.find((tab) => tab.id === activeTab)?.label ?? activeTab;

  const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    let nextIndex: number;
    switch (event.key) {
      case 'ArrowLeft': nextIndex = (index - 1 + tabs.length) % tabs.length; break;
      case 'ArrowRight': nextIndex = (index + 1) % tabs.length; break;
      case 'Home': nextIndex = 0; break;
      case 'End': nextIndex = tabs.length - 1; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    const nextTab = tabs[nextIndex];
    if (!nextTab) return;
    onTabChange(nextTab.id);
    tabButtons.current.get(nextTab.id)?.focus();
  };

  return (
    <div
      className="shrink-0 border-b border-border bg-solid-base"
      data-testid={testIdPrefix}
    >
      <div
        role="tablist"
        aria-label={ariaLabel}
        className="flex h-8 items-end gap-1 overflow-x-auto px-4 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
      >
        {tabs.map((tab, index) => (
          <button
            key={tab.id}
            ref={(button) => {
              if (button) tabButtons.current.set(tab.id, button);
              else tabButtons.current.delete(tab.id);
            }}
            id={`${idPrefix}-tab-${tab.id}`}
            type="button"
            role="tab"
            aria-selected={activeTab === tab.id}
            aria-controls={`${idPrefix}-panel-${tab.id}`}
            tabIndex={activeTab === tab.id ? 0 : -1}
            data-testid={`${testIdPrefix}-tab-${tab.id}`}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => onTabChange(tab.id)}
            onKeyDown={(event) => handleTabKeyDown(event, index)}
            className={cn(
              'relative h-8 shrink-0 px-2 text-xs font-medium text-foreground-secondary outline-none transition-colors',
              'hover:text-foreground focus-visible:ring-1 focus-visible:ring-primary',
              activeTab === tab.id && 'text-foreground after:absolute after:inset-x-1 after:bottom-0 after:h-0.5 after:bg-primary'
            )}
          >
            {tab.label}
          </button>
        ))}
      </div>
      <div
        id={`${idPrefix}-panel-${activeTab}`}
        role="tabpanel"
        aria-labelledby={`${idPrefix}-tab-${activeTab}`}
        aria-label={`${activeLabel} commands`}
        data-testid={`${testIdPrefix}-panel-${activeTab}`}
        className="flex h-[68px] min-w-0 items-stretch gap-1 overflow-x-auto px-4 py-1 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
      >
        {panels[activeTab]}
      </div>
    </div>
  );
}

export function WorkbenchRibbonGroup({
  label,
  children,
  className,
}: {
  label: string;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div
      role="group"
      aria-label={label}
      className={cn(
        'relative flex shrink-0 items-center gap-0.5 border-r border-border/70 px-2 pb-3 last:border-r-0',
        className
      )}
    >
      {children}
      <span className="pointer-events-none absolute inset-x-1 bottom-0 truncate text-center text-[9px] leading-3 text-foreground-muted">
        {label}
      </span>
    </div>
  );
}

export function WorkbenchRibbonButton({
  icon,
  label,
  title,
  pressed,
  disabled,
  onClick,
  testId,
  compact = false,
}: {
  icon: ReactNode;
  label: string;
  title?: string;
  pressed?: boolean;
  disabled?: boolean;
  onClick: () => void;
  testId?: string;
  compact?: boolean;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      aria-pressed={pressed}
      disabled={disabled}
      title={title ?? label}
      data-testid={testId}
      onMouseDown={(event) => event.preventDefault()}
      onClick={onClick}
      className={cn(
        'flex h-11 shrink-0 items-center justify-center rounded-md text-[10px] font-medium text-foreground-secondary outline-none',
        'hover:bg-background-hover hover:text-foreground focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed disabled:opacity-40',
        compact ? 'w-8' : 'min-w-12 flex-col gap-0.5 px-2',
        pressed && 'bg-background-hover text-primary'
      )}
    >
      {icon}
      {!compact && <span className="max-w-20 truncate">{label}</span>}
    </button>
  );
}

export function WorkbenchRibbonToggle({
  label,
  checked,
  onChange,
  testId,
  disabled,
  title,
}: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  testId?: string;
  /** A disabled toggle says why in `title`, as a disabled button does. */
  disabled?: boolean;
  title?: string;
}) {
  return (
    <label
      title={title}
      className={cn(
        'flex h-9 cursor-pointer items-center gap-2 rounded-md px-2 text-xs text-foreground-secondary hover:bg-background-hover hover:text-foreground',
        disabled && 'cursor-not-allowed opacity-40 hover:bg-transparent hover:text-foreground-secondary'
      )}
    >
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        data-testid={testId}
        className="h-3.5 w-3.5 accent-primary"
      />
      {label}
    </label>
  );
}
