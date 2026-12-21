import type { RecentProjectTask } from '@/lib/ipc/agent';
import type { GrArtifactType } from '@/lib/ipc/research';
import {
  Bug,
  ClipboardList,
  FileInput,
  FileSearch,
  FileSpreadsheet,
  GitPullRequestArrow,
  History,
  Layers,
  Library,
  ListChecks,
  Network,
  PenLine,
  Route,
  ShieldCheck,
  SquareTerminal,
  Wrench,
} from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { api } from '@/lib/tauri';
import type { ArtifactContent } from '@/components/artifacts/types';
import { pathAttachment } from '@/lib/workroom/attachments';
import { parseStudyArtifact } from '@/lib/studyArtifacts';
import { showError } from '@/lib/toast';
import { useNavigationStore } from '@/stores/navigationStore';
import {
  outputProjectKey,
  outputTabId,
  useOutputTabsStore,
  type OutputTabInput,
} from '@/stores/outputTabsStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';

/**
 * Workroom empty state.
 *
 * Minimalism: one primary action (the composer below this gallery), four
 * example chips demonstrating the spreadsheet-first document flows the
 * product centers on, and recent runs. The former template
 * grid, starter-prompt grid, and model-access banner are gone; templates
 * remain in localStorage and resurface via the composer menu / command
 * palette; the free open-source model default removed the decision the
 * banner existed to force.
 */

interface ExampleChip {
  id: string;
  label: string;
  prompt: string;
  icon: ReactNode;
  /** When set, clicking the chip also opens the OS file picker with these
   *  options and attaches the chosen files to the composer. */
  attach?: { title: string; filters: { name: string; extensions: string[] }[] };
}

const SPREADSHEET_FILTERS = [
  { name: 'Spreadsheets', extensions: ['xlsx', 'xlsm', 'xls', 'csv', 'tsv'] },
  { name: 'All files', extensions: ['*'] },
];

const PDF_FILTERS = [
  { name: 'PDF documents', extensions: ['pdf'] },
  { name: 'All files', extensions: ['*'] },
];

interface GroundedResearchAction {
  id: string;
  label: string;
  query: string;
  artifactType: GrArtifactType;
  outputKind: ArtifactOutputKind;
  icon: ReactNode;
}

type ArtifactOutputKind = Extract<OutputTabInput, { artifact: ArtifactContent }>['kind'];

const WORKROOM_EXAMPLES: ExampleChip[] = [
  {
    id: 'build-spreadsheet',
    label: 'Build a spreadsheet',
    prompt:
      'Build a spreadsheet from scratch for what I describe below. Separate inputs, calculations, and outputs; drive every result with formulas rather than hard-coded values; label the assumptions; and verify the key totals before you finish.',
    icon: <FileSpreadsheet className="h-3.5 w-3.5" />,
  },
  {
    id: 'edit-spreadsheet',
    label: 'Edit a spreadsheet',
    prompt:
      'Open the attached spreadsheet and make the changes I describe below. Keep the formulas and formatting you are not asked to touch intact, prefer live formulas over pasted values, and finish with a list of every cell you changed and why.',
    icon: <PenLine className="h-3.5 w-3.5" />,
    attach: { title: 'Attach a spreadsheet', filters: SPREADSHEET_FILTERS },
  },
  {
    id: 'summarize-spreadsheet',
    label: 'Summarize a spreadsheet',
    prompt:
      'Read the attached spreadsheet and summarize it: what each sheet does, the key inputs and drivers, the headline outputs, and anything suspicious — hard-coded overrides, broken references, or numbers that do not reconcile.',
    icon: <FileSearch className="h-3.5 w-3.5" />,
    attach: { title: 'Attach a spreadsheet', filters: SPREADSHEET_FILTERS },
  },
  {
    id: 'pdf-to-spreadsheet',
    label: 'PDF → spreadsheet analysis',
    prompt:
      'Extract the tables from the attached PDF into a clean spreadsheet, then analyze the numbers: reconcile the totals, chart the headline trends, and flag anything that looks off or inconsistent.',
    icon: <FileInput className="h-3.5 w-3.5" />,
    attach: { title: 'Attach a PDF', filters: PDF_FILTERS },
  },
];

const PLAN_EXAMPLES: ExampleChip[] = [
  {
    id: 'visual-plan',
    label: 'Visual plan',
    prompt:
      'Create a compact visual plan for this request. Include the goal, recommended path, tradeoffs, risks, and an approve-ready checklist. Do not make code changes.',
    icon: <ClipboardList className="h-3.5 w-3.5" />,
  },
  {
    id: 'implementation-sequence',
    label: 'Implementation sequence',
    prompt:
      'Inspect the relevant code and produce the smallest safe implementation sequence. Include likely files, dependencies, tests, rollback points, and open questions. Do not edit files.',
    icon: <Route className="h-3.5 w-3.5" />,
  },
  {
    id: 'compare-approaches',
    label: 'Compare approaches',
    prompt:
      'Compare two or three ways to solve this, recommend the most minimalist path, and call out what we should deliberately avoid building yet. Do not write code.',
    icon: <ShieldCheck className="h-3.5 w-3.5" />,
  },
  {
    id: 'launch-checklist',
    label: 'Launch checklist',
    prompt:
      'Draft a launch-ready plan with acceptance criteria, verification steps, migration or rollout notes, and clear approval gates. Keep it concise and reviewable.',
    icon: <ListChecks className="h-3.5 w-3.5" />,
  },
];

// Code mode's ceiling — owned by `tool_registry::policy_for` — is shell,
// inspect, search, text_edit and result_slice: read the repo, change it, run
// the checks. It ships no task-list tool on purpose.
// Without these chips a Code thread's empty state offered spreadsheet
// prompts it has no spreadsheet tool to answer.
const CODE_EXAMPLES: ExampleChip[] = [
  {
    id: 'code-understand',
    label: 'Understand this codebase',
    prompt:
      'Read this project and explain how it fits together: the entry points, the main modules and what each owns, how data flows between them, and where the tests live. Cite the files you read. Do not change anything yet.',
    icon: <FileSearch className="h-3.5 w-3.5" />,
  },
  {
    id: 'code-fix-failing',
    label: 'Fix a failing test',
    prompt:
      'Run the test suite, find the failing test, and fix the cause rather than the symptom. Show me the failing output first, explain the root cause, then make the smallest change that fixes it and re-run to prove it.',
    icon: <Bug className="h-3.5 w-3.5" />,
  },
  {
    id: 'code-implement',
    label: 'Implement a change',
    prompt:
      'Implement the change I describe below. Follow the conventions already in the surrounding files, keep the diff small, add or update the tests that cover it, and run the build and tests before you finish.',
    icon: <Wrench className="h-3.5 w-3.5" />,
  },
  {
    id: 'code-review-diff',
    label: 'Review the current diff',
    prompt:
      'Review the uncommitted changes in this project. Look for correctness bugs, missing test coverage, and anything that contradicts the conventions in the surrounding code. Report findings with file and line; do not fix anything without asking.',
    icon: <GitPullRequestArrow className="h-3.5 w-3.5" />,
  },
  {
    id: 'code-build-error',
    label: 'Diagnose a build error',
    prompt:
      'Reproduce the build or type error I describe below by running the command yourself, read the code it points at, and explain the real cause before proposing a fix.',
    icon: <SquareTerminal className="h-3.5 w-3.5" />,
  },
];

const GROUNDED_RESEARCH_ACTIONS: GroundedResearchAction[] = [
  {
    id: 'briefing',
    label: 'Briefing',
    query:
      'Create a cited research briefing from the indexed sources. Include the main claims, supporting citations, contradictions, open questions, and a concise recommendation.',
    artifactType: 'briefing',
    outputKind: 'notebook',
    icon: <Library className="h-3.5 w-3.5" />,
  },
  {
    id: 'study-guide',
    label: 'Study guide / FAQ / Timeline',
    query:
      'Create a source-grounded study guide, FAQ, and evidence timeline from the indexed sources. Keep every answer tied to citations.',
    artifactType: 'study_guide',
    outputKind: 'notebook',
    icon: <Library className="h-3.5 w-3.5" />,
  },
  {
    id: 'mind-map',
    label: 'Mind map',
    query:
      'Create a source-grounded mind map from the indexed sources. Keep every node attached to supporting citations.',
    artifactType: 'mind_map',
    outputKind: 'notebook',
    icon: <Network className="h-3.5 w-3.5" />,
  },
  {
    id: 'flashcards',
    label: 'Flashcards',
    query:
      'Create source-grounded flashcards from the indexed sources. Keep every card attached to supporting citations.',
    artifactType: 'flashcards',
    outputKind: 'notebook',
    icon: <Layers className="h-3.5 w-3.5" />,
  },
];

const RECENTS_LIMIT = 6;

export function PromptGallery() {
  const prefill = useSurfaceSessionStore((s) => s.prefillPrompt);
  const addAttachment = useSurfaceSessionStore((s) => s.addAttachment);
  const runMode = useSurfaceSessionStore((s) => s.runMode);
  const activeProjectId = useNavigationStore((s) => s.activeProjectId.workroom);
  const openOutputTab = useOutputTabsStore((s) => s.openTab);
  const [recents, setRecents] = useState<RecentProjectTask[]>([]);
  const [generatingActionId, setGeneratingActionId] = useState<string | null>(null);
  const groundedResearchActive = runMode === 'grounded_research';
  const planningActive = runMode === 'plan';
  const codingActive = runMode === 'code';
  const examples = planningActive
    ? PLAN_EXAMPLES
    : codingActive
      ? CODE_EXAMPLES
      : WORKROOM_EXAMPLES;

  useEffect(() => {
    if (!activeProjectId) {
      setRecents([]);
      return;
    }
    let cancelled = false;
    // Read the tasks the agent loop actually records. This used to read
    // ExecutionTrace rows, and nothing has ever written one — no code
    // constructs a trace, emits agent:trace, or calls save_trace — so the
    // Recent list was permanently empty.
    api
      .projectMemoryRecentTasks(activeProjectId)
      .then((tasks) => {
        if (!cancelled) setRecents(tasks.slice(0, RECENTS_LIMIT));
      })
      .catch(() => {
        // Recents are decorative on the empty state; failure to load them
        // must never block the composer.
      });
    return () => {
      cancelled = true;
    };
  }, [activeProjectId]);

  // Prefill first so the prompt survives a cancelled or failed picker;
  // attachments land in the composer strip as they are chosen.
  async function activateChip(example: ExampleChip) {
    prefill(example.prompt);
    if (!example.attach) return;
    try {
      const { open } = await import('@tauri-apps/plugin-dialog');
      const selected = await open({ multiple: true, ...example.attach });
      if (!selected) return;
      for (const path of Array.isArray(selected) ? selected : [selected]) {
        addAttachment(pathAttachment(path));
      }
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not attach files');
    }
  }

  async function generateGroundedArtifact(action: GroundedResearchAction) {
    if (!activeProjectId) {
      prefill(action.query);
      return;
    }
    setGeneratingActionId(action.id);
    try {
      const draft = await api.grGenerateArtifact(
        activeProjectId,
        action.label,
        action.query,
        action.artifactType
      );
      const projectId = draft.projectId || activeProjectId;
      const title = draft.title || action.label;
      // Structured study artifacts (flashcards, mind maps) arrive as a
      // glasswork:study fence in the body; anything else — including a
      // malformed fence — stays a plain document.
      const artifact: ArtifactContent = parseStudyArtifact(draft.body) ?? {
        kind: 'document',
        title,
        body: draft.body,
      };
      openOutputTab(outputProjectKey('workroom', projectId), {
        id: outputTabId(action.outputKind, draft.id || action.id),
        surfaceId: 'workroom',
        projectId,
        kind: action.outputKind,
        title,
        artifact,
      });
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), `Could not create ${action.label}`);
    } finally {
      setGeneratingActionId(null);
    }
  }

  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col items-center gap-6 px-8 py-16">
      <h2 className="text-3xl font-semibold text-foreground">
        {groundedResearchActive
          ? 'What should we research?'
          : planningActive
            ? 'What should we plan?'
            : codingActive
              ? 'What should we build?'
              : 'What should we work on?'}
      </h2>

      <div className="flex flex-wrap items-center justify-center gap-2">
        {groundedResearchActive ? (
          GROUNDED_RESEARCH_ACTIONS.map((action) => (
            <button
              key={action.id}
              type="button"
              onClick={() => void generateGroundedArtifact(action)}
              disabled={generatingActionId !== null}
              className="inline-flex min-h-8 items-center gap-1.5 rounded-full border border-border bg-background-tertiary px-3 py-1.5 text-xs text-muted-foreground hover:border-accent hover:text-accent focus:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-wait disabled:opacity-60"
            >
              {action.icon}
              {action.label}
            </button>
          ))
        ) : (
          examples.map((example) => (
            <button
              key={example.id}
              type="button"
              onClick={() => void activateChip(example)}
              className="inline-flex items-center gap-1.5 rounded-full border border-border bg-background-tertiary px-3 py-1.5 text-xs text-muted-foreground hover:border-accent hover:text-accent focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              {example.icon}
              {example.label}
            </button>
          ))
        )}
      </div>

      {!groundedResearchActive && !planningActive && recents.length > 0 && (
        <div className="w-full">
          <div className="mb-2 flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-muted-foreground">
            <History className="h-3.5 w-3.5" />
            Recent
          </div>
          <ul className="flex flex-col">
            {recents.map((task, index) => (
              <li key={`${task.at}-${index}`}>
                <button
                  type="button"
                  onClick={() => prefill(task.request)}
                  title={task.request}
                  className="w-full truncate rounded-md px-2 py-1.5 text-left text-sm text-muted-foreground hover:bg-background-hover hover:text-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {task.request}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
