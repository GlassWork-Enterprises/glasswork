import { describe, expect, it } from 'vitest';
import { insertTranscript, toSpeakableText, toSpeechChunks } from './voiceText';

describe('insertTranscript', () => {
  it('inserts into an empty composer', () => {
    expect(insertTranscript('', 0, 0, 'Hello world.')).toEqual({
      value: 'Hello world.',
      caret: 12,
    });
  });

  it('replaces a selection and preserves surrounding spacing', () => {
    expect(insertTranscript('Ask old text please', 4, 12, 'the assistant')).toEqual({
      value: 'Ask the assistant please',
      caret: 17,
    });
  });

  it('adds spacing at a compact caret without separating punctuation', () => {
    expect(insertTranscript('Hello.world', 6, 6, 'there')).toEqual({
      value: 'Hello. there world',
      caret: 13,
    });
  });

  it('inserts into multiline content using the current caret', () => {
    expect(insertTranscript('First line\nThird line', 11, 11, 'Second line.')).toEqual({
      value: 'First line\nSecond line. Third line',
      caret: 24,
    });
  });
});

describe('toSpeakableText', () => {
  it('keeps prose while omitting fenced code, URLs, and citation markers', () => {
    expect(toSpeakableText([
      '## Result',
      'Read the [documentation](https://example.com) now. [2] [kc_source_3]',
      '```ts',
      'const secret = 1;',
      '```',
      'More at https://example.com/private',
    ].join('\n'))).toBe('Result Read the documentation now. More at');
  });
});

describe('toSpeechChunks', () => {
  it('keeps sentence punctuation and trailing prose', () => {
    expect(toSpeechChunks('First sentence. Second question? Final fragment')).toEqual([
      'First sentence.',
      'Second question?',
      'Final fragment',
    ]);
  });
});
