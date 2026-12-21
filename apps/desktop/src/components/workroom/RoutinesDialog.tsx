/**
 * Routines: recurring agent runs on a schedule.
 *
 * Create a routine from a prompt (optionally prefilled from the
 * composer), pick a cadence, and GlassWork runs it in a normal Workroom
 * thread — with the usual approvals, traces, and outputs. The scheduler
 * only fires while the app is open; schedules missed while closed run
 * once at the next launch, labeled as catch-ups.
 *
 * The cadence picker generates 6-field cron expressions (sec min hour dom
 * mon dow); "Custom" exposes the raw expression for power users.
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { CalendarClock, Play, Plus, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Switch } from '@/components/ui/switch';
import { Textarea } from '@/components/ui/textarea';
import { api } from '@/lib/tauri';
import type { Routine, RoutineRun, RoutineRunMode } from '@/lib/tauri';
import { showError, showSuccess } from '@/lib/toast';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { cn } from '@/lib/utils';

interface RoutinesDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Composer text to seed a new routine's prompt with. */
  prefillPrompt?: string;
}

const WEEKDAYS = ['MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT', 'SUN'] as const;
const WEEKDAY_LABELS: Record<string, string> = {
  MON: 'Monday',
  TUE: 'Tuesday',
  WED: 'Wednesday',
  THU: 'Thursday',
  FRI: 'Friday',
  SAT: 'Saturday',
  SUN: 'Sunday',
};

type Cadence = 'daily' | 'weekly' | 'monthly' | 'custom';

/**
 * A routine runs in Work or Code — the two modes that make sense with
 * nobody watching. Labels match the composer's mode picker so the two
 * surfaces name the same thing the same way.
 */
const ROUTINE_MODE_LABELS: Record<RoutineRunMode, string> = {
  work: 'Work mode',
  code: 'Code mode',
};

/**
 * Code mode still stops for approval before it deletes a file or discards
 * uncommitted work, and a routine has nobody to answer. Say so where the
 * mode is chosen rather than letting a run stall unexplained.
 */
const CODE_MODE_UNATTENDED_NOTE =
  'Nobody answers approvals in a routine: a Code run that tries to delete a file or discard uncommitted work waits five minutes, then continues with that step denied.';

function buildCron(cadence: Cadence, time: string, weekday: string, monthday: number, custom: string): string {
  const [hourRaw, minuteRaw] = time.split(':');
  const hour = Number(hourRaw ?? 9);
  const minute = Number(minuteRaw ?? 0);
  switch (cadence) {
    case 'daily':
      return `0 ${minute} ${hour} * * *`;
    case 'weekly':
      return `0 ${minute} ${hour} * * ${weekday}`;
    case 'monthly':
      return `0 ${minute} ${hour} ${monthday} * *`;
    case 'custom':
      return custom.trim();
  }
}

/** Human label for the cron shapes this dialog generates; raw otherwise. */
function describeCron(cronExpr: string): string {
  const parts = cronExpr.trim().split(/\s+/);
  if (parts.length !== 6) return cronExpr;
  const [sec, minute, hour, dom, mon, dow] = parts;
  const numeric = /^\d+$/;
  if (sec !== '0' || mon !== '*' || !numeric.test(minute) || !numeric.test(hour)) {
    return cronExpr;
  }
  const time = `${hour.padStart(2, '0')}:${minute.padStart(2, '0')}`;
  if (dom === '*' && dow === '*') return `Daily at ${time}`;
  if (dom === '*' && WEEKDAY_LABELS[dow]) return `${WEEKDAY_LABELS[dow]}s at ${time}`;
  if (numeric.test(dom) && dow === '*') return `Monthly on day ${dom} at ${time}`;
  return cronExpr;
}

function relativeTime(epochSecs: number | null): string {
  if (!epochSecs) return '—';
  const deltaMins = Math.round((epochSecs * 1000 - Date.now()) / 60000);
  const abs = Math.abs(deltaMins);
  const span =
    abs < 60
      ? `${abs}m`
      : abs < 48 * 60
        ? `${Math.round(abs / 60)}h`
        : `${Math.round(abs / (24 * 60))}d`;
  return deltaMins >= 0 ? `in ${span}` : `${span} ago`;
}

const RUN_STATUS_TONE: Record<RoutineRun['status'], string> = {
  fired: 'text-yellow-300',
  started: 'text-cyan-300',
  completed: 'text-emerald-300',
  failed: 'text-red-300',
  skipped: 'text-muted-foreground',
};

export function RoutinesDialog({ open, onOpenChange, prefillPrompt }: RoutinesDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <CalendarClock className="h-4 w-4" />
            Routines
          </DialogTitle>
        </DialogHeader>
        {open && <RoutinesBody prefillPrompt={prefillPrompt} />}
      </DialogContent>
    </Dialog>
  );
}

function RoutinesBody({ prefillPrompt }: { prefillPrompt?: string }) {
  const projects = useProjectStore((s) => s.projects);
  const [routines, setRoutines] = useState<Routine[]>([]);
  const [runs, setRuns] = useState<RoutineRun[]>([]);
  const [creating, setCreating] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const [list, history] = await Promise.all([api.routinesList(), api.routineRunsList(undefined, 10)]);
      setRoutines(list);
      setRuns(history);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Routines');
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // A prefilled prompt means the user clicked "schedule this" in the
  // composer — drop them straight into the create form.
  useEffect(() => {
    if (prefillPrompt?.trim()) setCreating(true);
  }, [prefillPrompt]);

  const projectName = (id: string | null) =>
    projects.find((p) => p.id === id)?.name ?? (id ? 'Missing project' : 'No project');

  const act = async (action: () => Promise<unknown>) => {
    try {
      await action();
      await refresh();
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Routine');
    }
  };

  return (
    <div className="space-y-4">
      <p className="text-xs leading-5 text-muted-foreground">
        Routines run the prompt in a normal Workroom thread on a schedule, with the usual
        approvals and traces. They fire while GlassWork is open; a schedule missed while the
        app was closed runs once at the next launch.
      </p>

      {routines.length === 0 && !creating ? (
        <div className="rounded-md border border-dashed border-border p-4 text-xs text-muted-foreground">
          No routines yet. Try one like &ldquo;Summarize this folder&apos;s changes and draft a
          weekly report.&rdquo;
        </div>
      ) : (
        <div className="space-y-2">
          {routines.map((routine) => (
            <div key={routine.id} className="rounded-md border border-border bg-background-secondary p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2">
                  <Switch
                    checked={routine.enabled}
                    onCheckedChange={(enabled) =>
                      act(() =>
                        api.routineUpsert({
                          id: routine.id,
                          name: routine.name,
                          prompt: routine.prompt,
                          mode: routine.mode,
                          projectId: routine.projectId,
                          cronExpr: routine.cronExpr,
                          enabled,
                        })
                      )
                    }
                    aria-label={`Enable ${routine.name}`}
                  />
                  <span className="truncate text-sm font-medium">{routine.name}</span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="outline"
                    className="h-7 gap-1 text-xs"
                    onClick={() =>
                      act(async () => {
                        await api.routineRunNow(routine.id);
                        showSuccess('Routine started', `"${routine.name}" is running now.`);
                      })
                    }
                  >
                    <Play className="h-3 w-3" />
                    Run now
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-7 w-7 p-0 text-muted-foreground hover:text-red-300"
                    onClick={() => act(() => api.routineDelete(routine.id))}
                    aria-label={`Delete ${routine.name}`}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </Button>
                </div>
              </div>
              <div className="mt-1 flex flex-wrap gap-x-3 text-[11px] text-muted-foreground">
                <span>{describeCron(routine.cronExpr)}</span>
                <span>· {projectName(routine.projectId)}</span>
                <span className={cn(routine.mode === 'code' && 'text-accent')}>
                  · {ROUTINE_MODE_LABELS[routine.mode]}
                </span>
                {routine.enabled && <span>· next {relativeTime(routine.nextRunAt)}</span>}
              </div>
            </div>
          ))}
        </div>
      )}

      {creating ? (
        <CreateRoutineForm
          prefillPrompt={prefillPrompt}
          onDone={async (saved) => {
            setCreating(false);
            if (saved) await refresh();
          }}
        />
      ) : (
        <Button size="sm" variant="outline" className="h-8 gap-1.5 text-xs" onClick={() => setCreating(true)}>
          <Plus className="h-3.5 w-3.5" />
          New routine
        </Button>
      )}

      {runs.length > 0 && (
        <div>
          <div className="mb-1 text-xs font-medium text-muted-foreground">Recent runs</div>
          <div className="space-y-1">
            {runs.map((run) => {
              const routine = routines.find((r) => r.id === run.routineId);
              return (
                <div key={run.id} className="flex items-center gap-2 text-[11px] text-muted-foreground">
                  <span className={cn('font-medium', RUN_STATUS_TONE[run.status])}>{run.status}</span>
                  <span className="truncate">{routine?.name ?? run.routineId}</span>
                  <span>· {relativeTime(run.firedAt)}</span>
                  {run.catchUp && <span className="rounded border border-border px-1">catch-up</span>}
                  {run.detail && (
                    <span className="truncate" title={run.detail}>
                      · {run.detail}
                    </span>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}

function CreateRoutineForm({
  prefillPrompt,
  onDone,
}: {
  prefillPrompt?: string;
  onDone: (saved: boolean) => void;
}) {
  const projects = useProjectStore((s) => s.projects);
  const activeProjectId = useNavigationStore((s) => s.activeProjectId.workroom);
  const [name, setName] = useState('');
  const [prompt, setPrompt] = useState(prefillPrompt ?? '');
  const [projectId, setProjectId] = useState<string>(activeProjectId ?? projects[0]?.id ?? '');
  // Work is the default because it is what every routine did before modes
  // existed; Code is opt-in.
  const [mode, setMode] = useState<RoutineRunMode>('work');
  const [cadence, setCadence] = useState<Cadence>('weekly');
  const [time, setTime] = useState('09:00');
  const [weekday, setWeekday] = useState<string>('MON');
  const [monthday, setMonthday] = useState(1);
  const [custom, setCustom] = useState('0 0 9 * * MON');
  const [saving, setSaving] = useState(false);

  const cronExpr = useMemo(
    () => buildCron(cadence, time, weekday, monthday, custom),
    [cadence, time, weekday, monthday, custom]
  );

  const save = async () => {
    setSaving(true);
    try {
      await api.routineUpsert({
        name,
        prompt,
        mode,
        projectId: projectId || null,
        cronExpr,
        enabled: true,
      });
      showSuccess('Routine saved', describeCron(cronExpr));
      onDone(true);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Save routine');
      setSaving(false);
    }
  };

  return (
    <div className="space-y-2 rounded-md border border-border bg-background-secondary p-3">
      <Input
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder="Name (e.g. Weekly report)"
        className="h-8 text-sm"
      />
      <Textarea
        value={prompt}
        onChange={(e) => setPrompt(e.target.value)}
        placeholder="What should the agent do each time?"
        className="min-h-[72px] resize-none text-sm"
      />
      <div className="grid grid-cols-3 gap-2">
        <Select value={projectId} onValueChange={setProjectId}>
          <SelectTrigger className="h-8 text-xs" aria-label="Project">
            <SelectValue placeholder="Project" />
          </SelectTrigger>
          <SelectContent>
            {projects.map((project) => (
              <SelectItem key={project.id} value={project.id}>
                {project.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={mode} onValueChange={(v) => setMode(v as RoutineRunMode)}>
          <SelectTrigger className="h-8 text-xs" aria-label="Agent mode">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="work">{ROUTINE_MODE_LABELS.work}</SelectItem>
            <SelectItem value="code">{ROUTINE_MODE_LABELS.code}</SelectItem>
          </SelectContent>
        </Select>
        <Select value={cadence} onValueChange={(v) => setCadence(v as Cadence)}>
          <SelectTrigger className="h-8 text-xs" aria-label="Cadence">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="daily">Every day</SelectItem>
            <SelectItem value="weekly">Every week</SelectItem>
            <SelectItem value="monthly">Every month</SelectItem>
            <SelectItem value="custom">Custom (cron)</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {mode === 'code' && (
        <p className="text-[11px] leading-4 text-muted-foreground">{CODE_MODE_UNATTENDED_NOTE}</p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {cadence === 'weekly' && (
          <Select value={weekday} onValueChange={setWeekday}>
            <SelectTrigger className="h-8 w-36 text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {WEEKDAYS.map((day) => (
                <SelectItem key={day} value={day}>
                  {WEEKDAY_LABELS[day]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
        {cadence === 'monthly' && (
          <Input
            type="number"
            min={1}
            max={28}
            value={monthday}
            onChange={(e) => setMonthday(Math.min(28, Math.max(1, Number(e.target.value) || 1)))}
            className="h-8 w-20 text-xs"
            aria-label="Day of month"
          />
        )}
        {cadence === 'custom' ? (
          <Input
            value={custom}
            onChange={(e) => setCustom(e.target.value)}
            placeholder="sec min hour day month weekday"
            className="h-8 flex-1 font-mono text-xs"
          />
        ) : (
          <Input
            type="time"
            value={time}
            onChange={(e) => setTime(e.target.value)}
            className="h-8 w-28 text-xs"
            aria-label="Time of day"
          />
        )}
        <span className="text-[11px] text-muted-foreground">{describeCron(cronExpr)}</span>
      </div>
      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" className="h-8 text-xs" disabled={saving} onClick={() => onDone(false)}>
          Cancel
        </Button>
        <Button
          size="sm"
          className="h-8 text-xs"
          disabled={saving || !name.trim() || !prompt.trim()}
          onClick={save}
        >
          Save routine
        </Button>
      </div>
    </div>
  );
}
