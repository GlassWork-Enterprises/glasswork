import { useEffect } from 'react';
import { Loader2, Mic, Square } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { voiceError } from './voiceService';
import { useVoiceStore } from './voiceStore';
import type { VoiceComposerController } from './useVoiceComposer';

export function VoiceInputButton({
  controller,
  disabled = false,
  className,
}: {
  controller: VoiceComposerController;
  disabled?: boolean;
  className?: string;
}) {
  const holdSetup = controller.setup === 'hold';
  const status = useVoiceStore((state) => state.status);
  const progress = useVoiceStore((state) => state.modelProgress);
  const initialize = useVoiceStore((state) => state.initialize);
  const installModel = useVoiceStore((state) => state.installModel);
  const cancelModelInstall = useVoiceStore((state) => state.cancelModelInstall);
  const deferModelUpdate = useVoiceStore((state) => state.deferModelUpdate);

  useEffect(() => {
    void initialize().catch(() => undefined);
  }, [initialize]);

  const installing = progress?.status === 'downloading' || progress?.status === 'verifying';
  const updateAvailable = status?.model.state === 'update_available';
  const installLabel = updateAvailable ? 'Update' : 'Download';
  const modelSize = status
    ? `~${Math.round(status.model.downloadBytes / 1_000_000)} MB`
    : '';
  const unavailable = disabled || controller.isOwnedElsewhere || controller.isTranscribing;
  const title = controller.isRecording
    ? 'Stop and transcribe'
    : controller.isTranscribing
      ? 'Transcribing'
      : controller.isOwnedElsewhere
        ? 'Voice input is active in another composer'
        : 'Dictate';

  return (
    <>
      <TooltipProvider>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              type="button"
              size="icon"
              variant="ghost"
              className={cn(
                'h-9 w-9 shrink-0 text-muted-foreground hover:text-foreground',
                controller.isRecording && 'bg-destructive/15 text-destructive hover:text-destructive',
                className,
              )}
              onClick={() => void controller.toggleRecording()}
              disabled={unavailable}
              aria-label={title}
              aria-pressed={controller.isRecording}
            >
              {controller.isTranscribing ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : controller.isRecording ? (
                <Square className="h-3.5 w-3.5 fill-current" />
              ) : (
                <Mic className="h-4 w-4" />
              )}
            </Button>
          </TooltipTrigger>
          <TooltipContent>{title === 'Dictate' ? 'Dictate · Hold Space to talk' : title}</TooltipContent>
        </Tooltip>
      </TooltipProvider>

      <Dialog
        open={controller.setup !== null}
        onOpenChange={(open) => { if (!open && !installing) controller.closeSetup(); }}
      >
        <DialogContent
          className="max-w-md"
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            controller.focusComposer();
          }}
        >
          <DialogHeader>
            <DialogTitle>
              {updateAvailable ? 'Local voice update available' : 'Enable local voice input'}
            </DialogTitle>
            <DialogDescription>
              GlassWork processes microphone audio on this computer. Transcribed text is sent only
              when you submit it through the current composer.
              {holdSetup && ' Once ready, hold Space again to talk.'}
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-2 text-sm text-foreground-secondary">
            <div className="flex items-center justify-between gap-4">
              <span>{status?.model.displayName ?? 'Local voice model'}</span>
              <span className="shrink-0 text-muted-foreground">{modelSize}</span>
            </div>
            {status && (
              <button
                type="button"
                className="text-xs text-muted-foreground hover:text-foreground hover:underline"
                onClick={() =>
                  void openInBrowser(status.model.licenseUrl).catch((cause) =>
                    showError(cause, 'Could not open the license', { force: true })
                  )
                }
              >
                License: {status.model.licenseName}
              </button>
            )}
            {installing && (
              <div className="space-y-1.5">
                <div className="h-1.5 overflow-hidden rounded-full bg-background-tertiary">
                  <div
                    className="h-full bg-primary transition-[width]"
                    style={{ width: `${Math.max(2, (progress?.progress ?? 0) * 100)}%` }}
                  />
                </div>
                <div className="text-xs text-muted-foreground">{progress?.message}</div>
              </div>
            )}
          </div>
          <DialogFooter>
            {installing ? (
              <Button type="button" variant="outline" onClick={() => void cancelModelInstall()}>
                Cancel
              </Button>
            ) : (
              <>
                <Button
                  type="button"
                  variant="ghost"
                  onClick={() => {
                    controller.closeSetup();
                    if (updateAvailable && status) {
                      deferModelUpdate(status.model.revision);
                      if (!holdSetup) void controller.toggleRecording();
                    }
                  }}
                >
                  {updateAvailable ? 'Use current model' : 'Not now'}
                </Button>
                <Button
                  type="button"
                  onClick={() => {
                    void installModel()
                      .then(async () => {
                        controller.closeSetup();
                        if (!holdSetup) await controller.toggleRecording();
                      })
                      .catch((cause) => {
                        const error = voiceError(cause);
                        if (error.code !== 'cancelled') {
                          showError(error, 'Voice model download failed', { force: true });
                        }
                      });
                  }}
                >
                  {holdSetup ? installLabel : `${installLabel} and record`}
                </Button>
              </>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
