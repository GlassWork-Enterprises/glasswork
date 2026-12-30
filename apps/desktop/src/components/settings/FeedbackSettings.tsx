import { useState } from 'react';
import { ChevronRight, ExternalLink } from 'lucide-react';
import { CrashReportsDialog } from '@/components/layout/CrashReportsDialog';
import { Button } from '@/components/ui/button';
import { openFeedbackIssue } from '@/lib/feedback';

export function FeedbackSettings() {
  const [reportsOpen, setReportsOpen] = useState(false);
  return (
    <div className="space-y-4">
      <h3 className="text-lg font-medium">Feedback</h3>
      <p className="text-sm text-foreground-secondary">
        Bug reports and change requests open a public GitHub issue form. Leave out private information.
      </p>
      <div className="space-y-2">
        {[
          { label: 'Report a bug', icon: ExternalLink, action: () => void openFeedbackIssue('bug') },
          { label: 'Request a change', icon: ExternalLink, action: () => void openFeedbackIssue('change') },
          { label: 'Crash reports', icon: ChevronRight, action: () => setReportsOpen(true) },
        ].map(({ label, icon: Icon, action }) => (
          <Button key={label} variant="ghost" className="w-full justify-between bg-background-secondary hover:bg-background-hover hover:text-foreground" onClick={action}>
            {label}
            <Icon className="h-4 w-4" />
          </Button>
        ))}
      </div>
      <CrashReportsDialog open={reportsOpen} onOpenChange={setReportsOpen} />
    </div>
  );
}
