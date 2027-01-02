import { ChevronDown } from 'lucide-react';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { chosenEffort, EFFORT_LABELS, modelEfforts } from '@/lib/effortLevels';
import type { RouterEffortLevel } from '@/lib/glassrouterCatalog';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { useSettingsStore } from '@/stores/settingsStore';

const MODEL_DEFAULT = 'default';

/** Reasoning effort for the model beside it, remembered per model. Renders
 *  nothing for a model whose provider takes no level. */
export function EffortPicker({
  providerType,
  model,
  className,
}: {
  providerType: string;
  model: string;
  className?: string;
}) {
  const agent = useSettingsStore((state) => state.settings?.agent);
  const setReasoningEffort = useSettingsStore((state) => state.setReasoningEffort);
  const efforts = modelEfforts(providerType, model);
  if (!efforts) return null;

  const chosen = chosenEffort(agent, providerType, model);
  const label = chosen ? EFFORT_LABELS[chosen] : 'Default';
  const choose = (value: string) => {
    const level = value === MODEL_DEFAULT ? undefined : (value as RouterEffortLevel);
    void setReasoningEffort(providerType, model, level).catch((error) =>
      // The Workroom hides unforced toasts; this failed a direct click.
      showError(error, 'Could not save the effort level', { force: true })
    );
  };

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className={cn(
            'inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap border border-border text-xs',
            className
          )}
          title="How long this model thinks before it answers"
          aria-label={`Effort: ${label}`}
        >
          <span className="text-muted-foreground">Effort</span>
          <span>{label}</span>
          <ChevronDown className="h-3 w-3 opacity-60" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-64">
        <DropdownMenuLabel className="text-xs text-muted-foreground">Effort for this model</DropdownMenuLabel>
        <DropdownMenuRadioGroup value={chosen ?? MODEL_DEFAULT} onValueChange={choose}>
          <DropdownMenuRadioItem value={MODEL_DEFAULT}>
            Default
            {efforts.default && (
              <span className="ml-auto pl-2 text-xs text-muted-foreground">{EFFORT_LABELS[efforts.default]}</span>
            )}
          </DropdownMenuRadioItem>
          {efforts.supported.map((level) => (
            <DropdownMenuRadioItem key={level} value={level}>
              {EFFORT_LABELS[level]}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        <DropdownMenuSeparator />
        <p className="px-2 py-1 text-[11px] leading-4 text-muted-foreground">
          Higher effort is slower and costs more.
        </p>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
