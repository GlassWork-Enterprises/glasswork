import { useEffect } from 'react';
import { Square, Volume2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { voiceError } from './voiceService';
import { useVoiceStore } from './voiceStore';
import { toSpeakableText } from './voiceText';

export function SpeakResponseButton({
  responseId,
  text,
  className,
}: {
  responseId: string;
  text: string;
  className?: string;
}) {
  const requestId = `response:${responseId}`;
  const status = useVoiceStore((state) => state.status);
  const activity = useVoiceStore((state) => state.activity);
  const activeRequestId = useVoiceStore((state) => state.activeSpeechRequestId);
  const pausedRequestId = useVoiceStore((state) => state.pausedSpeechRequestId);
  const initialize = useVoiceStore((state) => state.initialize);
  const speak = useVoiceStore((state) => state.speak);
  const stopSpeaking = useVoiceStore((state) => state.stopSpeaking);
  const speechText = toSpeakableText(text);
  const active = activeRequestId === requestId;
  const paused = pausedRequestId === requestId;

  useEffect(() => {
    void initialize().catch(() => undefined);
  }, [initialize]);

  if (!status?.synthesisAvailable || !speechText) return null;
  const blocked = activity === 'recording' || activity === 'transcribing';
  const label = active ? 'Stop speaking' : paused ? 'Resume response aloud' : 'Read response aloud';

  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className={cn('h-7 w-7 text-muted-foreground hover:text-foreground', className)}
            disabled={blocked}
            onClick={() => {
              const action = active ? stopSpeaking(requestId) : speak(requestId, speechText);
              void action.catch((cause) => showError(voiceError(cause), 'Read-aloud failed'));
            }}
            aria-label={label}
            title={label}
          >
            {active ? (
              <Square className="h-3 w-3 fill-current" />
            ) : (
              <Volume2 className="h-3.5 w-3.5" />
            )}
          </Button>
        </TooltipTrigger>
        <TooltipContent>{label}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}
