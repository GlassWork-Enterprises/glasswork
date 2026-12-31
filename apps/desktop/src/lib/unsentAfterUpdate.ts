import { draftWithReturnedText } from '@/components/conversation/returnedText';
import { api } from '@/lib/tauri';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';

/** What the user typed and had not sent, as saved across an update. */
interface Unsent {
  /** Message box text, by draft key. */
  drafts: Record<string, string>;
  /** Messages queued for a run that the restart ends, by thread key. */
  queued: Record<string, string[]>;
}

/** Save it just before the restart. Rejects when it could not be saved. */
export async function saveUnsent(): Promise<void> {
  const runtime = useWorkroomRuntimeStore.getState();
  const unsent: Unsent = {
    drafts: Object.fromEntries(
      Object.entries(useSurfaceSessionStore.getState().composerDrafts).filter(([, text]) => text.trim())
    ),
    queued: {},
  };
  // Those of an earlier update that are still waiting come along.
  for (const threads of [runtime.savedMessages, runtime.queuedMessages]) {
    for (const [threadKey, messages] of Object.entries(threads)) {
      if (messages.length === 0) continue;
      unsent.queued[threadKey] = [
        ...(unsent.queued[threadKey] ?? []),
        ...messages.map((message) => message.text),
      ];
    }
  }
  if (Object.keys(unsent.drafts).length + Object.keys(unsent.queued).length === 0) return;
  await api.unsentSave(JSON.stringify(unsent));
}

/**
 * Put it back after the restart: drafts in their message boxes, queued
 * messages above them. Nothing is sent until the user sends it.
 */
export async function restoreUnsent(): Promise<void> {
  const content = await api.unsentTake();
  if (!content) return;
  const unsent = JSON.parse(content) as Unsent;
  const surface = useSurfaceSessionStore.getState();
  for (const [key, text] of Object.entries(unsent.drafts)) {
    // The user may already be typing.
    surface.setComposerDraft(key, draftWithReturnedText([text], surface.composerDrafts[key] ?? ''));
  }
  const runtime = useWorkroomRuntimeStore.getState();
  for (const [threadKey, texts] of Object.entries(unsent.queued)) {
    runtime.addSavedMessages(threadKey, texts);
  }
}
