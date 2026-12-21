import { useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import type { SparklineDialogValue } from '@/lib/sparklineAuthoring';

const POINT_OPTIONS: Array<{
  key: 'highPoint' | 'lowPoint' | 'firstPoint' | 'lastPoint' | 'negativePoints';
  label: string;
}> = [
  { key: 'highPoint', label: 'High point' },
  { key: 'lowPoint', label: 'Low point' },
  { key: 'firstPoint', label: 'First point' },
  { key: 'lastPoint', label: 'Last point' },
  { key: 'negativePoints', label: 'Negative points' },
];

export function SparklineDialog({
  mode,
  initialValue,
  busy,
  error,
  onClose,
  onSubmit,
}: {
  mode: 'create' | 'edit';
  initialValue: SparklineDialogValue;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onSubmit: (value: SparklineDialogValue) => void;
}) {
  const [value, setValue] = useState(initialValue);
  const colorValid = /^#[0-9A-F]{6}$/i.test(value.color.trim());
  const canSubmit =
    !busy &&
    value.dataRange.trim().length > 0 &&
    value.locationRange.trim().length > 0 &&
    colorValid;
  const update = <Key extends keyof SparklineDialogValue>(
    key: Key,
    next: SparklineDialogValue[Key]
  ) => setValue((current) => ({ ...current, [key]: next }));

  return (
    <Dialog open onOpenChange={(next) => !next && onClose()}>
      <DialogContent
        className="border-border bg-[var(--gw-solid-base)] sm:max-w-lg"
        data-testid="spreadsheet-sparkline-dialog"
      >
        <DialogHeader>
          <DialogTitle>{mode === 'create' ? 'Create Sparklines' : 'Edit Sparkline'}</DialogTitle>
          <DialogDescription>
            {mode === 'create'
              ? 'Choose the source data and the cells that will contain the sparklines.'
              : 'Change the source, destination, type, or point emphasis for this sparkline.'}
          </DialogDescription>
        </DialogHeader>

        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (canSubmit) onSubmit({ ...value, color: value.color.toUpperCase() });
          }}
        >
          <div className="space-y-3 rounded-md border border-border p-3">
            <label className="block space-y-1 text-xs font-medium text-foreground">
              <span>Data range</span>
              <Input
                autoFocus
                value={value.dataRange}
                onChange={(event) => update('dataRange', event.target.value)}
                placeholder="B2:M2"
                aria-label="Sparkline data range"
                data-testid="spreadsheet-sparkline-data-range"
              />
            </label>
            <label className="block space-y-1 text-xs font-medium text-foreground">
              <span>Location range</span>
              <Input
                value={value.locationRange}
                onChange={(event) => update('locationRange', event.target.value)}
                placeholder="N2"
                aria-label="Sparkline location range"
                data-testid="spreadsheet-sparkline-location-range"
              />
            </label>
          </div>

          <div className="grid gap-4 sm:grid-cols-[1fr_8rem]">
            <fieldset className="space-y-2">
              <legend className="text-xs font-semibold text-foreground">Type</legend>
              <div className="grid grid-cols-3 gap-1">
                {([
                  ['line', 'Line'],
                  ['column', 'Column'],
                  ['win_loss', 'Win/Loss'],
                ] as const).map(([kind, label]) => (
                  <label
                    key={kind}
                    className="flex h-9 items-center justify-center gap-1 rounded-md border border-border px-2 text-xs text-foreground-secondary hover:bg-background-hover"
                  >
                    <input
                      type="radio"
                      name="sparkline-kind"
                      checked={value.kind === kind}
                      onChange={() => update('kind', kind)}
                      className="accent-primary"
                    />
                    {label}
                  </label>
                ))}
              </div>
            </fieldset>
            <label className="space-y-2 text-xs font-semibold text-foreground">
              <span className="block">Color</span>
              <span className="flex h-9 items-center gap-2 rounded-md border border-border px-2">
                <input
                  type="color"
                  value={colorValid ? value.color : '#1F4E79'}
                  onChange={(event) => update('color', event.target.value)}
                  aria-label="Sparkline color"
                  className="h-6 w-7 cursor-pointer border-0 bg-transparent p-0"
                />
                <input
                  value={value.color}
                  onChange={(event) => update('color', event.target.value)}
                  aria-label="Sparkline color hex"
                  className="min-w-0 flex-1 bg-transparent font-mono text-[10px] font-normal outline-none"
                />
              </span>
            </label>
          </div>

          <fieldset className="space-y-2 border-t border-border pt-3">
            <legend className="text-xs font-semibold text-foreground">Point emphasis</legend>
            <div className="grid grid-cols-2 gap-1 sm:grid-cols-3">
              <SparklineCheckbox
                label="Markers"
                checked={value.markers}
                disabled={value.kind !== 'line'}
                onChange={(checked) => update('markers', checked)}
              />
              {POINT_OPTIONS.map(({ key, label }) => (
                <SparklineCheckbox
                  key={key}
                  label={label}
                  checked={value[key]}
                  onChange={(checked) => update(key, checked)}
                />
              ))}
              <SparklineCheckbox
                label="Zero axis"
                checked={value.axis}
                onChange={(checked) => update('axis', checked)}
              />
            </div>
          </fieldset>

          {!colorValid && (
            <p className="text-xs text-destructive">Color must be a six-digit hex value such as #1F4E79.</p>
          )}
          {error && <p className="text-xs text-destructive" role="alert">{error}</p>}

          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose} disabled={busy}>Cancel</Button>
            <Button type="submit" disabled={!canSubmit} data-testid="spreadsheet-sparkline-apply">
              {busy ? 'Applying…' : mode === 'create' ? 'Create' : 'Save'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function SparklineCheckbox({
  label,
  checked,
  disabled = false,
  onChange,
}: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="flex h-8 items-center gap-2 rounded px-2 text-xs text-foreground-secondary hover:bg-background-hover has-[:disabled]:opacity-45">
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        className="accent-primary"
      />
      {label}
    </label>
  );
}
