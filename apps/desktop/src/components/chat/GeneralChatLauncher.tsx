import { MessageCirclePlus } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { cn } from '@/lib/utils';
import { useGeneralChatStore } from '@/stores/generalChatStore';

export function GeneralChatLauncher({
  iconOnly = false,
  className,
}: {
  iconOnly?: boolean;
  className?: string;
}) {
  const open = useGeneralChatStore((state) => state.open);
  const openChat = useGeneralChatStore((state) => state.openChat);

  const launcher = (
    <Button
      type="button"
      variant="ghost"
      size={iconOnly ? 'icon' : 'sm'}
      className={cn(
        iconOnly ? 'h-7 w-7' : 'w-full justify-start gap-2 px-2',
        open && 'bg-background-hover text-foreground',
        className,
      )}
      onClick={openChat}
      aria-label="Open project-independent Chat"
      aria-pressed={open}
      data-no-window-drag="true"
      data-testid="general-chat-launcher"
    >
      <MessageCirclePlus className="h-4 w-4 shrink-0" />
      {!iconOnly && <span>Chat</span>}
    </Button>
  );

  if (!iconOnly) return launcher;

  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger asChild>{launcher}</TooltipTrigger>
        <TooltipContent side="bottom">Chat</TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}
