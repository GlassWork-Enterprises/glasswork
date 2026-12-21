import { useState } from 'react';
import { MessageSquarePlus } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { openFeedbackIssue } from '@/lib/feedback';
import { CrashReportsDialog } from './CrashReportsDialog';

export function FeedbackButton() {
  const [crashReportsOpen, setCrashReportsOpen] = useState(false);
  return (
    <>
      <DropdownMenu>
        <TooltipProvider>
          <Tooltip>
            <TooltipTrigger asChild>
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  data-no-window-drag="true"
                  data-testid="feedback-button"
                  aria-label="Send feedback"
                  className="h-8 w-8 p-0 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
                >
                  <MessageSquarePlus className="h-4 w-4" />
                </Button>
              </DropdownMenuTrigger>
            </TooltipTrigger>
            <TooltipContent side="bottom">Send feedback</TooltipContent>
          </Tooltip>
        </TooltipProvider>
        {/* Portaled to <body>, so it escapes the title bar's tauri drag region. */}
        <DropdownMenuContent align="end" data-no-window-drag="true">
          <DropdownMenuItem onSelect={() => void openFeedbackIssue('bug')}>
            Report a bug
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => void openFeedbackIssue('change')}>
            Request a change
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => setCrashReportsOpen(true)}>
            Crash reports…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <CrashReportsDialog open={crashReportsOpen} onOpenChange={setCrashReportsOpen} />
    </>
  );
}
