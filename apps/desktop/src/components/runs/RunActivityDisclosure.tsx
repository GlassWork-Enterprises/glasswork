import type { ToolCallRecord } from '@/lib/ipc/agent';
import { useEffect, useState } from 'react';
import { AlertTriangle, BookOpen, CheckCircle2, ChevronDown, Image, Loader2, Pencil, Terminal } from 'lucide-react';
import { ChatGptLimitActions } from '@/components/agent/ChatGptPlan';
import { MarkdownText } from '@/components/common/markdownText';
import { CHATGPT_LIMIT_CODE } from '@/lib/chatgptPlan';
import { listToolCalls } from '@/lib/services/conversationService';
import { runHeadline, unfinishedRunEnding } from '@/lib/runPresentation';
import {
  presentRunActivity,
  technicalPresentationForRow,
} from '@/lib/workroom/runActivityPresentation';
import type { RunTechnicalEvidence } from '@/lib/workroom/runTechnicalEvidence';
import { cn } from '@/lib/utils';
import type {
  WorkroomRunTechnicalDetail,
  WorkroomTurn,
} from '@/stores/surfaceSessionStore';

const ACTIVITY_ICONS = { edit: Pencil, command: Terminal, image: Image, read: BookOpen };

function RawTechnicalDetailList({ details }: { details: WorkroomRunTechnicalDetail[] }) {
  return (
    <div data-testid="run-raw-evidence" className="space-y-1.5 text-xs text-muted-foreground">
      {details.map((entry, index) => (
        <div
          key={`${entry.sourceEventId ?? 'row'}:${entry.kind}:${index}`}
          className="grid grid-cols-[5.5rem_minmax(0,1fr)] gap-2"
        >
          <span>{entry.label}</span>
          <span className="whitespace-pre-wrap break-words font-mono text-[11px]">
            {entry.value}
          </span>
        </div>
      ))}
    </div>
  );
}

function EvidenceValues({
  values,
}: {
  values: Array<[label: string, value: string | number | undefined]>;
}) {
  const visible = values.filter((entry): entry is [string, string | number] => entry[1] != null);
  if (visible.length === 0) return null;
  return (
    <dl className="grid grid-cols-[7.5rem_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
      {visible.map(([label, value]) => (
        <div key={label} className="contents">
          <dt className="text-muted-foreground">{label}</dt>
          <dd className="min-w-0 break-words text-foreground-secondary">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

function EvidenceSection({ evidence }: { evidence: RunTechnicalEvidence }) {
  const heading = (
    <h5 className="text-xs font-medium text-foreground-secondary">{evidence.title}</h5>
  );

  switch (evidence.kind) {
    case 'spreadsheet_inspection':
      return (
        <section data-testid="run-technical-evidence" className="space-y-2">
          {heading}
          <EvidenceValues values={[
            ['Workbook', evidence.workbook],
            ['Sheet', evidence.sheet],
            ['Range', evidence.range],
            ['Request', evidence.request],
            ['Rows returned', evidence.rowCount],
            ['Findings', evidence.findingCount],
            ['Complete', evidence.complete == null ? undefined : evidence.complete ? 'Yes' : 'No'],
          ]} />
          {evidence.sheets.length > 0 && (
            <div className="overflow-x-auto">
              <table className="w-full min-w-[30rem] text-left text-[11px] text-muted-foreground">
                <thead className="border-b border-border/60 text-foreground-secondary">
                  <tr>
                    <th className="py-1 pr-3 font-medium">Sheet</th>
                    <th className="py-1 pr-3 font-medium">Range</th>
                    <th className="py-1 pr-3 font-medium">Size</th>
                    <th className="py-1 pr-3 font-medium">Populated</th>
                    <th className="py-1 pr-3 font-medium">Formulas</th>
                    <th className="py-1 font-medium">Errors</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border/40">
                  {evidence.sheets.map((sheet, index) => (
                    <tr key={`${sheet.name}:${index}`}>
                      <td className="py-1 pr-3 text-foreground-secondary">{sheet.name}</td>
                      <td className="py-1 pr-3">{sheet.range ?? '—'}</td>
                      <td className="py-1 pr-3">
                        {sheet.rows != null && sheet.columns != null
                          ? `${sheet.rows} × ${sheet.columns}`
                          : '—'}
                      </td>
                      <td className="py-1 pr-3">{sheet.populatedCells ?? '—'}</td>
                      <td className="py-1 pr-3">{sheet.formulaCells ?? '—'}</td>
                      <td className={cn('py-1', sheet.formulaErrors && 'text-destructive')}>
                        {sheet.formulaErrors ?? '—'}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      );
    case 'spreadsheet_changes':
      return (
        <section data-testid="run-technical-evidence" className="space-y-2">
          {heading}
          <EvidenceValues values={[
            ['Workbook', evidence.workbook],
            ['Operations', evidence.operationCount],
            ['Changed cells', evidence.changedCellCount],
            ['Sheets', evidence.sheets.length > 0 ? evidence.sheets.join(', ') : undefined],
          ]} />
          {evidence.operations.length > 0 && (
            <ul className="space-y-1 text-xs text-muted-foreground">
              {evidence.operations.map((operation, index) => (
                <li key={`${operation.type}:${operation.sheet ?? ''}:${index}`}>
                  <span className="text-foreground-secondary">{operation.type}</span>
                  {operation.sheet ? ` · ${operation.sheet}` : ''}
                  {operation.scope ? ` · ${operation.scope}` : ''}
                </li>
              ))}
            </ul>
          )}
          {evidence.changedSheets.length > 0 && (
            <div className="overflow-x-auto">
              <table className="w-full min-w-[26rem] text-left text-[11px] text-muted-foreground">
                <thead className="border-b border-border/60 text-foreground-secondary">
                  <tr>
                    <th className="py-1 pr-3 font-medium">Sheet</th>
                    <th className="py-1 pr-3 font-medium">Changed range</th>
                    <th className="py-1 pr-3 font-medium">Cells</th>
                    <th className="py-1 font-medium">Formulas</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border/40">
                  {evidence.changedSheets.map((sheet, index) => (
                    <tr key={`${sheet.name}:${index}`}>
                      <td className="py-1 pr-3 text-foreground-secondary">{sheet.name}</td>
                      <td className="py-1 pr-3 font-mono">{sheet.range ?? '—'}</td>
                      <td className="py-1 pr-3">{sheet.changedCells ?? '—'}</td>
                      <td className="py-1">{sheet.formulaCells ?? '—'}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {evidence.warnings.length > 0 && (
            <ul className="space-y-1 text-xs text-status-yellow">
              {evidence.warnings.map((warning, index) => (
                <li key={`${warning}:${index}`}>{warning}</li>
              ))}
            </ul>
          )}
        </section>
      );
    case 'verification_report':
      return (
        <section data-testid="run-technical-evidence" className="space-y-2">
          <div className="flex items-center gap-2">
            {heading}
            <span className={cn(
              'text-[11px]',
              evidence.passed ? 'text-status-green' : 'text-destructive',
            )}>
              {evidence.passed ? 'Passed' : 'Needs attention'}
            </span>
          </div>
          <EvidenceValues values={[
            ['Artifact', evidence.artifact],
            ['Format', evidence.format],
            ...evidence.metrics.map((metric): [string, string] => [metric.label, metric.value]),
          ]} />
          {evidence.checks.length > 0 && (
            <ul className="space-y-1.5 text-xs">
              {evidence.checks.map((check, index) => (
                <li key={`${check.label}:${index}`} className="flex items-start gap-2">
                  <span className={cn(
                    'mt-px shrink-0',
                    check.status === 'passed' && 'text-status-green',
                    check.status === 'failed' && 'text-destructive',
                    check.status === 'warning' && 'text-status-yellow',
                    check.status === 'info' && 'text-muted-foreground',
                  )}>
                    {check.status === 'passed' ? '✓' : check.status === 'failed' ? '×' : '•'}
                  </span>
                  <span className="min-w-0 break-words text-foreground-secondary">
                    {check.label}{check.detail ? ` — ${check.detail}` : ''}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>
      );
    case 'document_inspection':
      return (
        <section data-testid="run-technical-evidence" className="space-y-2">
          {heading}
          <EvidenceValues values={[
            ['Document', evidence.document],
            ['Pages', evidence.pageCount],
            ['Pages attempted', evidence.pagesAttempted],
            ['Text extracted', evidence.extractedCharacterCount == null
              ? undefined
              : `${evidence.extractedCharacterCount.toLocaleString()} characters`],
            ['Reader available', evidence.readerAvailable == null
              ? undefined
              : evidence.readerAvailable ? 'Yes' : 'No'],
            ['Encrypted', evidence.encrypted == null ? undefined : evidence.encrypted ? 'Yes' : 'No'],
            ['Form fields', evidence.hasForm == null ? undefined : evidence.hasForm ? 'Present' : 'None'],
          ]} />
        </section>
      );
    case 'command_result':
      return (
        <section data-testid="run-technical-evidence" className="space-y-2 rounded-md border border-border/60 bg-background p-3">
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words font-mono text-xs text-foreground-secondary">
            {`$ ${evidence.command}`}
          </pre>
          <EvidenceValues values={[
            ['Working directory', evidence.cwd],
            ['Exit code', evidence.exitCode],
            ['Status', evidence.running ? 'Running' : evidence.failed ? 'Failed' : 'Completed'],
          ]} />
          {evidence.stdout && (
            <div className="space-y-1">
              <span className="text-[11px] text-muted-foreground">Output</span>
              <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words font-mono text-[11px] text-foreground-secondary">
                {evidence.stdout}
              </pre>
            </div>
          )}
          {evidence.stderr && (
            <div className="space-y-1">
              <span className="text-[11px] text-destructive">Error output</span>
              <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words font-mono text-[11px] text-destructive">
                {evidence.stderr}
              </pre>
            </div>
          )}
        </section>
      );
    case 'file_activity':
      return (
        <section data-testid="run-technical-evidence" className="space-y-2">
          {heading}
          <EvidenceValues values={[
            ['Action', evidence.failed
              ? evidence.action === 'read' ? 'Read failed' : 'Write failed'
              : evidence.action === 'read' ? 'Read' : 'Changed'],
            ['Scope', evidence.scope],
          ]} />
          {evidence.files.length > 0 && (
            <ul className="space-y-1 font-mono text-[11px] text-foreground-secondary">
              {evidence.files.map((file) => <li key={file} className="break-all">{file}</li>)}
            </ul>
          )}
        </section>
      );
  }
}

function TechnicalDetails({
  evidence,
  rawDetails,
  rawOpen,
  onRawToggle,
}: {
  evidence: RunTechnicalEvidence[];
  rawDetails: WorkroomRunTechnicalDetail[];
  rawOpen: boolean;
  onRawToggle: () => void;
}) {
  return (
    <div
      data-testid="run-technical-details"
      className="space-y-3 border-l border-border/60 pl-3"
    >
      {evidence.map((entry, index) => (
        <EvidenceSection key={`${entry.sourceEventId ?? 'row'}:${entry.kind}:${index}`} evidence={entry} />
      ))}
      {evidence.length === 0 ? (
        <RawTechnicalDetailList details={rawDetails} />
      ) : rawDetails.length > 0 ? (
        <div className="space-y-2">
          <button
            type="button"
            data-testid="run-raw-evidence-toggle"
            className="flex items-center gap-1 text-xs text-muted-foreground transition hover:text-foreground"
            onClick={onRawToggle}
            aria-expanded={rawOpen}
          >
            Raw evidence ({rawDetails.length})
            <ChevronDown className={cn(
              'h-3 w-3 transition-transform',
              rawOpen && 'rotate-180',
            )} />
          </button>
          {rawOpen && <RawTechnicalDetailList details={rawDetails} />}
        </div>
      ) : null}
    </div>
  );
}

/** Surface-neutral run disclosure backed by the conversation ledger. */
export function RunActivityDisclosure({ turn }: { turn: WorkroomTurn }) {
  const [open, setOpen] = useState(turn.status === 'running');
  const [userToggled, setUserToggled] = useState(false);
  const [openEvents, setOpenEvents] = useState<Record<string, boolean>>({});
  const [toolCalls, setToolCalls] = useState<ToolCallRecord[] | null>(null);
  const [now, setNow] = useState(Date.now());
  const log = turn.runLog;

  useEffect(() => {
    if (turn.status !== 'running') return;
    setNow(Date.now());
    const interval = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(interval);
  }, [turn.status]);

  useEffect(() => {
    if (userToggled) return;
    setOpen(turn.status === 'running');
  }, [turn.status, userToggled]);

  if (!log) return null;

  const running = turn.status === 'running';
  const presentation = presentRunActivity(log.events, {
    running,
    currentStatus: turn.content,
    toolCalls,
  });
  const ending = unfinishedRunEnding(turn);
  const stopped = ending === 'stopped';
  const interrupted = ending === 'interrupted';
  const paused = ending === 'paused';
  const needsVerification = presentation.verificationWarnings.length > 0;
  // "Run finished" is not "answer verified": without the trace we cannot
  // know whether the run recorded verification warnings.
  const verificationUnknown = !running && log.traceUnavailable === true && !needsVerification;
  const cautioned = needsVerification || verificationUnknown;
  const Icon = running ? Loader2 : ending || cautioned ? AlertTriangle : CheckCircle2;
  const elapsed = Math.max(0, (log.completedAt ?? now) - log.startedAt);
  const summary = runHeadline({
    status: log.status,
    elapsedMs: elapsed,
    toolUseCount: log.toolUseCount ?? 0,
    providerType: log.providerType,
    model: log.model,
    effort: log.effort,
    stopped,
    interrupted,
    stopReason: log.stopReason,
    events: log.events,
    runMode: log.runMode,
  });
  const ensureToolCallsLoaded = () => {
    if (toolCalls !== null || !turn.runId) return;
    listToolCalls(turn.runId)
      .then(setToolCalls)
      .catch(() => setToolCalls([]));
  };

  return (
    <div className="self-start w-full max-w-4xl text-sm text-foreground-secondary">
      <button
        type="button"
        className="group flex w-full min-w-0 items-start gap-2 py-1 text-left text-foreground-secondary transition hover:text-foreground"
        onClick={() => {
          setUserToggled(true);
          setOpen((value) => !value);
        }}
        aria-expanded={open}
        title={running ? 'Show current activity' : 'Show activity'}
      >
        <Icon
          className={cn(
            'h-3.5 w-3.5 shrink-0',
            running && 'animate-spin text-primary',
            turn.status === 'done' && !interrupted && !stopped && !cautioned && 'text-status-green',
            (interrupted || stopped || paused || cautioned) && 'text-status-yellow',
            turn.status === 'failed' && !paused && 'text-destructive',
          )}
        />
        <span className="min-w-0 flex-1 whitespace-normal break-words font-medium">{summary}</span>
        <ChevronDown
          className={cn(
            'h-3.5 w-3.5 shrink-0 opacity-70 transition-transform group-hover:opacity-100',
            open && 'rotate-180',
          )}
        />
      </button>
      {log.stopReason === CHATGPT_LIMIT_CODE && <ChatGptLimitActions />}
      {needsVerification && (
        <div role="status" data-testid="run-verification-warning" className="my-2 space-y-1 border-l-2 border-status-yellow pl-3 text-status-yellow">
          <p className="font-medium">Answer needs verification</p>
          <ul className="list-disc space-y-1 pl-4 text-xs">
            {presentation.verificationWarnings.map((reason) => <li key={reason}>{reason}</li>)}
          </ul>
        </div>
      )}
      {verificationUnknown && (
        <div role="status" data-testid="run-trace-unavailable" className="my-2 space-y-1 border-l-2 border-status-yellow pl-3 text-status-yellow">
          <p className="font-medium">Run details didn’t load</p>
          <p className="text-xs">The run finished, but its verification status is unknown. Reopen the conversation to try again.</p>
        </div>
      )}
      {open && (
        <ol className="mt-2 space-y-3 border-l border-border/70 pl-4">
          {presentation.rows.map((event) => {
            const technical = technicalPresentationForRow(event, toolCalls);
            const technicalKey = `${event.id}:technical`;
            const rawKey = `${event.id}:raw`;
            const technicalOpen = Boolean(openEvents[technicalKey]);
            const rawOpen = Boolean(openEvents[rawKey]);
            const hasTechnicalDetails = technical.evidence.length > 0
              || technical.rawDetails.length > 0;
            if (event.kind === 'reasoning' && event.thinkingText) {
              const expanded = Boolean(openEvents[event.id]);
              return (
                <li key={event.id} className="space-y-1">
                  <button
                    type="button"
                    data-testid="run-thinking-toggle"
                    className="group/thinking flex w-full min-w-0 items-center gap-2 text-left text-muted-foreground transition hover:text-foreground"
                    onClick={() =>
                      setOpenEvents((current) => ({
                        ...current,
                        [event.id]: !current[event.id],
                      }))
                    }
                    aria-expanded={expanded}
                    aria-label={expanded ? 'Hide full thinking' : 'Show full thinking'}
                  >
                    <span className="shrink-0 text-foreground">{event.label}</span>
                    {!expanded && event.summary ? (
                      <span className="min-w-0 flex-1 truncate italic text-muted-foreground">
                        {event.summary}
                      </span>
                    ) : (
                      <span className="min-w-0 flex-1" />
                    )}
                    <ChevronDown
                      className={cn(
                        'h-3.5 w-3.5 shrink-0 opacity-70 transition-transform group-hover/thinking:opacity-100',
                        expanded && 'rotate-180',
                      )}
                    />
                  </button>
                  {expanded && (
                    <div className="space-y-2 pl-1">
                      <MarkdownText
                        content={event.thinkingText}
                        className="whitespace-normal break-words text-xs italic text-muted-foreground"
                      />
                      {hasTechnicalDetails && (
                        <>
                          <button
                            type="button"
                            data-testid="run-technical-toggle"
                            className="flex items-center gap-1 text-xs text-muted-foreground transition hover:text-foreground"
                            onClick={() => {
                              ensureToolCallsLoaded();
                              setOpenEvents((current) => ({
                                ...current,
                                [technicalKey]: !current[technicalKey],
                              }));
                            }}
                            aria-expanded={technicalOpen}
                          >
                            Technical details
                            <ChevronDown className={cn(
                              'h-3 w-3 transition-transform',
                              technicalOpen && 'rotate-180',
                            )} />
                          </button>
                          {technicalOpen && (
                            <TechnicalDetails
                              evidence={technical.evidence}
                              rawDetails={technical.rawDetails}
                              rawOpen={rawOpen}
                              onRawToggle={() => setOpenEvents((current) => ({
                                ...current,
                                [rawKey]: !current[rawKey],
                              }))}
                            />
                          )}
                        </>
                      )}
                    </div>
                  )}
                </li>
              );
            }
            const hasNarrativeDetails = event.details.length > 0;
            const ActivityIcon = event.icon ? ACTIVITY_ICONS[event.icon] : undefined;
            const commandRow = technical.evidence.some((entry) => entry.kind === 'command_result')
              || event.technicalDetails.some((entry) => entry.kind === 'tool' && /^(shell|bash)$/.test(entry.value));
            const commandStartedAt = log.events.find((entry) => entry.id === event.id)?.timestamp;
            const commandSeconds = commandRow && running && event.state === 'active' && commandStartedAt != null
              ? Math.max(0, Math.floor((now - commandStartedAt) / 1_000)) : null;
            const hasDetails = hasNarrativeDetails || hasTechnicalDetails;
            const expanded = Boolean(hasDetails && openEvents[event.id]);
            return (
              <li key={event.id} className="space-y-1">
                <button
                  type="button"
                  className={cn(
                    'flex w-full min-w-0 items-center gap-2 text-left text-muted-foreground transition',
                    hasDetails && 'hover:text-foreground',
                    !hasDetails && 'cursor-default',
                  )}
                  disabled={!hasDetails}
                  onClick={() => {
                    if (!hasDetails) return;
                    if (commandRow) ensureToolCallsLoaded();
                    setOpenEvents((current) => ({
                      ...current,
                      [event.id]: !current[event.id],
                    }));
                  }}
                  aria-expanded={expanded}
                  aria-label={hasDetails ? `Details for ${event.label}` : undefined}
                >
                  {ActivityIcon && (event.state === 'active'
                    ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-primary" aria-hidden />
                    : <ActivityIcon data-testid={`run-activity-icon-${event.icon}`} className="h-3.5 w-3.5 shrink-0" aria-hidden />)}
                  <span className="min-w-0 flex-1">
                    <span
                      className={cn(
                        'block',
                        commandRow ? 'truncate' : 'whitespace-normal break-words',
                        !commandRow && event.state === 'success' && 'text-status-green',
                        event.state === 'warning' && 'text-status-yellow',
                        event.state === 'error' && 'text-destructive',
                      )}
                    >
                      {event.label}
                    </span>
                    {commandSeconds != null && (
                      <span data-testid="run-command-elapsed" className="mt-0.5 block text-xs tabular-nums text-foreground-secondary">
                        {commandSeconds >= 60 ? `${Math.floor(commandSeconds / 60)}m ${commandSeconds % 60}s` : `${commandSeconds}s`} elapsed
                        {commandSeconds >= 15 && ' · Output appears when the command finishes'}
                      </span>
                    )}
                    {event.summary && (
                      <span className="mt-0.5 block text-xs text-muted-foreground">
                        {event.summary}
                      </span>
                    )}
                    {event.nextStep && (
                      <span className="mt-0.5 block text-xs text-foreground-secondary">
                        {event.nextStep}
                      </span>
                    )}
                  </span>
                  {hasDetails && (
                    <ChevronDown
                      className={cn(
                        'h-3.5 w-3.5 shrink-0 transition-transform',
                        expanded && 'rotate-180',
                      )}
                    />
                  )}
                </button>
                {expanded && (
                  <div className="space-y-2 pl-1">
                    {commandRow ? (
                      <TechnicalDetails
                        evidence={technical.evidence}
                        rawDetails={technical.rawDetails}
                        rawOpen={rawOpen}
                        onRawToggle={() => setOpenEvents((current) => ({
                          ...current,
                          [rawKey]: !current[rawKey],
                        }))}
                      />
                    ) : <>
                    {event.details.map((detail, index) => (
                      <p
                        key={`${detail.kind}:${index}`}
                        data-testid="run-activity-detail"
                        className="whitespace-pre-wrap break-words text-xs leading-relaxed text-muted-foreground"
                      >
                        {detail.text}
                      </p>
                    ))}
                    {hasTechnicalDetails && (
                      <>
                        <button
                          type="button"
                          data-testid="run-technical-toggle"
                          className="flex items-center gap-1 text-xs text-muted-foreground transition hover:text-foreground"
                          onClick={() => {
                            ensureToolCallsLoaded();
                            setOpenEvents((current) => ({
                              ...current,
                              [technicalKey]: !current[technicalKey],
                            }));
                          }}
                          aria-expanded={technicalOpen}
                        >
                          Technical details
                          <ChevronDown className={cn(
                            'h-3 w-3 transition-transform',
                            technicalOpen && 'rotate-180',
                          )} />
                        </button>
                        {technicalOpen && (
                          <TechnicalDetails
                            evidence={technical.evidence}
                            rawDetails={technical.rawDetails}
                            rawOpen={rawOpen}
                            onRawToggle={() => setOpenEvents((current) => ({
                              ...current,
                              [rawKey]: !current[rawKey],
                            }))}
                          />
                        )}
                      </>
                    )}
                    </>}
                  </div>
                )}
              </li>
            );
          })}
          {presentation.current && (
            <li
              data-testid="run-current-activity"
              className="flex min-w-0 items-center gap-2 text-muted-foreground"
              aria-live="polite"
            >
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-primary" />
              <span className="min-w-0 whitespace-normal break-words">
                {presentation.current.label}
              </span>
            </li>
          )}
        </ol>
      )}
      {!running && <div className="mt-2 border-b border-border/60" aria-hidden />}
    </div>
  );
}
