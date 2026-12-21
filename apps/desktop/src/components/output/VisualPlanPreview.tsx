import { useMemo } from 'react';
import { MarkdownText } from '@/components/common/markdownText';
import { visualPlanToHtml, VISUAL_PLAN_FRAME_SANDBOX } from '@/lib/visualPlan';
import type { OutputTab } from '@/stores/outputTabsStore';

type VisualPlanTab = Extract<OutputTab, { kind: 'visual_plan' }>;

/** Read-only compatibility viewer for saved HTML plans. Actions live on the task. */
export function VisualPlanPreview({ tab }: { tab: VisualPlanTab; projectKey?: string }) {
  const html = /^\s*</.test(tab.mdx);
  const srcDoc = useMemo(() => html ? visualPlanToHtml(tab.mdx) : '', [html, tab.mdx]);
  return html ? (
    <iframe title="Saved plan" srcDoc={srcDoc} sandbox={VISUAL_PLAN_FRAME_SANDBOX}
      referrerPolicy="no-referrer" className="min-h-[24rem] w-full border-0" />
  ) : <MarkdownText content={tab.mdx} className="text-sm" />;
}
