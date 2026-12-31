import {
  CalendarClock,
  BarChart3,
  FileSpreadsheet,
  FileText,
  Layers,
  Mail,
  MessageSquare,
  Network,
  Presentation,
} from 'lucide-react';
import { cn } from '@/lib/utils';
import { ArtifactBody } from './ArtifactBody';
import type { ArtifactContent } from './types';
import { isDeliverableDocumentOutputPath } from '@/lib/workroom/outputClassification';
import { fileTypeLabel } from '@/lib/fileOpen';

/** Header icon + label for an artifact kind. */
function artifactMeta(content: ArtifactContent): { icon: React.ReactNode; kindLabel: string } {
  switch (content.kind) {
    case 'email':
      return { icon: <Mail className="h-4 w-4" />, kindLabel: 'Email' };
    case 'calendar':
      return { icon: <CalendarClock className="h-4 w-4" />, kindLabel: 'Calendar event' };
    case 'document':
      return { icon: <FileText className="h-4 w-4" />, kindLabel: 'Document' };
    case 'spreadsheet':
      return { icon: <FileSpreadsheet className="h-4 w-4" />, kindLabel: 'Spreadsheet' };
    case 'word':
      return { icon: <FileText className="h-4 w-4" />, kindLabel: 'Word' };
    case 'slides':
      return { icon: <Presentation className="h-4 w-4" />, kindLabel: 'Slides' };
    case 'message':
      return { icon: <MessageSquare className="h-4 w-4" />, kindLabel: content.connectorLabel };
    case 'chart':
      return { icon: <BarChart3 className="h-4 w-4" />, kindLabel: 'Chart' };
    case 'flashcards':
      return { icon: <Layers className="h-4 w-4" />, kindLabel: 'Flashcards' };
    case 'mind_map':
      return { icon: <Network className="h-4 w-4" />, kindLabel: 'Mind map' };
  }
}

/**
 * Read-only artifact card — header (icon + kind + title) plus the shared
 * <ArtifactBody>, without any approval/staging controls. This is the
 * surface-agnostic way to show a produced artifact (a generated memo, a
 * drafted email, a diff) on Workroom or Grounded Research flows. The Workroom
 * approval queue wraps the same <ArtifactBody> in <CardShell> to add the
 * approve/execute controls.
 */
export function ArtifactDisplay({
  content,
  className,
}: {
  content: ArtifactContent;
  className?: string;
}) {
  // A saved source/config file is a text preview, not an authored document
  // to convert to Word. Keep its exact whitespace and omit export controls.
  if (content.kind === 'document' && content.target
    && !isDeliverableDocumentOutputPath(content.target)) {
    return <div className={cn('rounded-md border border-border bg-card', className)}>
      <div className="border-b border-border/70 px-3 py-2">
        <div className="text-[10px] font-semibold uppercase text-muted-foreground">{fileTypeLabel(content.target)} file</div>
        <div className="truncate text-sm font-medium">{content.title}</div>
      </div>
      <pre className="overflow-auto whitespace-pre px-3 py-2 text-xs">{content.body}</pre>
    </div>;
  }
  const { icon, kindLabel } = artifactMeta(content);
  return (
    <div className={cn('rounded-md border border-border bg-card', className)}>
      <div className="flex items-center gap-2 border-b border-border/70 px-3 py-2">
        <span className="text-muted-foreground">{icon}</span>
        <div className="min-w-0">
          <div className="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
            {kindLabel}
          </div>
          <div className="mt-0.5 truncate text-sm font-medium">{content.title}</div>
        </div>
      </div>
      <div className="px-3 py-2 text-xs">
        <ArtifactBody key={content.kind === 'document' ? content.target ?? content.title : undefined} content={content} />
      </div>
    </div>
  );
}
