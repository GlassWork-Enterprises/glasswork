import { lazy, Suspense, type ReactNode } from 'react';
import {
  BookOpen,
  ClipboardList,
  FileSpreadsheet,
  FileText,
  Image,
  MapPin,
  Presentation,
  SearchCheck,
  TerminalSquare,
} from 'lucide-react';
import { ArtifactDisplay } from '@/components/artifacts/ArtifactDisplay';
import { PlanCard } from '@/components/agent/PlanCard';
import { VisualPlanPreview } from '@/components/output/VisualPlanPreview';
import { SourceCitationView } from '@/components/output/SourceCitationView';
import { DocxDraftRecoveryCard } from '@/components/output/DocxDraftRecoveryCard';
import { WorkbookRecoveryCard } from '@/components/output/WorkbookRecoveryCard';
import { TerminalViewLazy } from '@/components/dev/TerminalViewLazy';
import { TextFilePreview } from './TextFilePreview';
import type { ArtifactContent } from '@/components/artifacts/types';
import type { OutputTab, OutputTabKind } from '@/stores/outputTabsStore';

export type ArtifactOutputTabKind = Extract<
  OutputTabKind,
  'document' | 'pdf' | 'notebook' | 'deck' | 'infographic'
>;

export interface OutputTabRenderContext {
  projectKey: string;
  closeTab: (tabId: string) => void;
}

export interface OutputTabRenderer {
  label: string;
  icon: ReactNode;
  render: (tab: OutputTab, context: OutputTabRenderContext) => ReactNode;
}

function artifactRenderer(label: string, icon: ReactNode): OutputTabRenderer {
  return {
    label,
    icon,
    render: (tab) =>
      'artifact' in tab ? (
        <ArtifactDisplay content={tab.artifact} className="border-0 bg-transparent" />
      ) : (
        renderOutputPlaceholder(label)
      ),
  };
}

// Keep the document renderers off Workroom's initial load path.
const NativeFilePreview = lazy(() => import('./NativeFilePreview'));

const OUTPUT_TAB_RENDERERS: Record<OutputTabKind, OutputTabRenderer> = {
  text_file: {
    label: 'Document',
    icon: <FileText className="h-3.5 w-3.5" />,
    render: (tab) => tab.kind === 'text_file'
      ? <TextFilePreview key={`${tab.id}:${tab.updatedAt}`} tab={tab} />
      : null,
  },
  file: {
    label: 'File preview',
    icon: <FileText className="h-3.5 w-3.5" />,
    render: (tab) => tab.kind === 'file'
      ? (
        <Suspense fallback={<span className="m-auto text-xs text-muted-foreground">Loading preview…</span>}>
          <NativeFilePreview key={`${tab.id}:${tab.updatedAt}`} tab={tab} />
        </Suspense>
      )
      : null,
  },
  source: {
    label: 'Source',
    icon: <MapPin className="h-3.5 w-3.5" />,
    render: (tab) =>
      tab.kind === 'source' ? (
        <SourceCitationView tab={tab} />
      ) : (
        renderOutputPlaceholder('Source')
      ),
  },
  document: artifactRenderer('Document', <FileText className="h-3.5 w-3.5" />),
  pdf: artifactRenderer('PDF', <FileText className="h-3.5 w-3.5" />),
  notebook: artifactRenderer('Notebook', <BookOpen className="h-3.5 w-3.5" />),
  deck: artifactRenderer('Deck', <Presentation className="h-3.5 w-3.5" />),
  infographic: artifactRenderer('Infographic', <Image className="h-3.5 w-3.5" />),
  plan: {
    label: 'Plan',
    icon: <ClipboardList className="h-3.5 w-3.5" />,
    render: (tab) =>
      tab.kind === 'plan' ? (
        <PlanCard
          plan={tab.plan}
          goal={tab.goal}
          decision={tab.decision}
          prologue={tab.prologue}
          reviewerNotes={tab.reviewerNotes ?? null}
          className="border-0 bg-transparent p-0"
        />
      ) : (
        renderOutputPlaceholder('Plan')
      ),
  },
  terminal: {
    label: 'Terminal',
    icon: <TerminalSquare className="h-3.5 w-3.5" />,
    render: (tab) =>
      tab.kind === 'terminal' ? (
        <div className="h-full min-h-[28rem] overflow-hidden rounded-md border border-border bg-background-secondary">
          <TerminalViewLazy sessionId={tab.sessionId} showBadge={false} />
        </div>
      ) : (
        renderOutputPlaceholder('Terminal')
      ),
  },
  visual_plan: {
    label: 'Visual plan',
    icon: <ClipboardList className="h-3.5 w-3.5" />,
    render: (tab, context) =>
      tab.kind === 'visual_plan' ? (
        <VisualPlanPreview tab={tab} projectKey={context.projectKey} />
      ) : (
        renderOutputPlaceholder('Visual plan')
      ),
  },
  grounded_answer: {
    label: 'Grounded answer',
    icon: <SearchCheck className="h-3.5 w-3.5" />,
    render: (tab) =>
      tab.kind === 'grounded_answer' ? (
        <div className="h-full min-h-[18rem] overflow-y-auto rounded-md border border-border bg-background-secondary p-4">
          <div className="mb-3 flex items-center gap-2 text-xs text-muted-foreground">
            <span className="rounded-sm border border-border bg-background-tertiary px-2 py-1">
              {tab.citationCount} citation{tab.citationCount === 1 ? '' : 's'}
            </span>
            {tab.unsupported && (
              <span className="rounded-sm border border-destructive/35 bg-destructive/10 px-2 py-1 text-destructive">
                Unsupported
              </span>
            )}
          </div>
          <div className="whitespace-pre-wrap text-sm leading-6 text-foreground-secondary">
            {tab.answer}
          </div>
        </div>
      ) : (
        renderOutputPlaceholder('Grounded answer')
      ),
  },
  docx_draft: { label: 'Recovery draft', icon: <FileText className="h-3.5 w-3.5" />, render: (tab) => tab.kind === 'docx_draft' ? <DocxDraftRecoveryCard tab={tab} /> : renderOutputPlaceholder('Recovery draft') },
  workbook: {
    label: 'Workbook',
    icon: <FileSpreadsheet className="h-3.5 w-3.5" />,
    render: (tab) =>
      tab.kind === 'workbook' ? (
        <WorkbookRecoveryCard tab={tab} />
      ) : (
        renderOutputPlaceholder('Workbook')
      ),
  },
};

// Persisted tabs of removed kinds hydrate from localStorage with no renderer
// here, and this guard hides them: 'artifact_versions' (checkpoint files now
// open from transcript FileChips) and 'browser' (an iframe on an agent-written
// URL).
export function hasOutputTabRenderer(kind: string): kind is OutputTabKind {
  if (kind === 'grounded_answer') return false;
  return Object.prototype.hasOwnProperty.call(OUTPUT_TAB_RENDERERS, kind);
}

export function getOutputTabRenderer(kind: OutputTabKind): OutputTabRenderer {
  return OUTPUT_TAB_RENDERERS[kind];
}

export function artifactToOutputKind(artifact: ArtifactContent): ArtifactOutputTabKind {
  if (artifact.kind === 'chart') return 'infographic';
  if (artifact.kind === 'spreadsheet' || artifact.kind === 'flashcards' || artifact.kind === 'mind_map') {
    return 'notebook';
  }
  if (artifact.kind === 'slides') return 'deck';
  return 'document';
}

function renderOutputPlaceholder(title: string) {
  return (
    <div className="flex h-full min-h-[18rem] items-center justify-center rounded-md border border-dashed border-border bg-background-secondary text-sm text-muted-foreground">
      {title} output is unavailable for this tab.
    </div>
  );
}
