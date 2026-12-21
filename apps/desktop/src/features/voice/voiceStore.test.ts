import { beforeEach, describe, expect, it, vi } from 'vitest';
import { voiceService } from './voiceService';
import { useVoiceStore } from './voiceStore';

describe('voiceStore speech queue', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    useVoiceStore.setState({
      activity: 'idle',
      activeSpeechRequestId: null,
      pausedSpeechRequestId: null,
      speechQueue: null,
    });
  });

  it('resumes the interrupted sentence instead of restarting the response', async () => {
    const speak = vi.spyOn(voiceService, 'speak').mockResolvedValue(undefined);
    vi.spyOn(voiceService, 'stopSpeaking').mockResolvedValue(undefined);

    await useVoiceStore.getState().speak('response:1', 'First sentence. Second sentence.');
    await useVoiceStore.getState().stopSpeaking('response:1');
    await useVoiceStore.getState().speak('response:1', 'First sentence. Second sentence.');

    expect(speak).toHaveBeenCalledTimes(2);
    expect(speak.mock.calls.map((call) => call[1])).toEqual([
      'First sentence.',
      'First sentence.',
    ]);
    expect(useVoiceStore.getState()).toMatchObject({
      activity: 'speaking',
      activeSpeechRequestId: 'response:1',
      pausedSpeechRequestId: null,
    });
  });
});
