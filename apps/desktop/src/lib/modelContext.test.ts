import { describe, expect, it } from 'vitest';
import {
  conversationContextTokenBudget,
  MAX_CONVERSATION_CONTEXT_TOKENS,
  MIN_CONVERSATION_CONTEXT_TOKENS,
} from './modelContext';

describe('conversationContextTokenBudget', () => {
  it('scales to five percent of the model window', () => {
    expect(conversationContextTokenBudget(128_000)).toBe(6_400);
  });

  it('stays safe for small and very large windows', () => {
    expect(conversationContextTokenBudget(8_000)).toBe(MIN_CONVERSATION_CONTEXT_TOKENS);
    expect(conversationContextTokenBudget(1_000_000)).toBe(MAX_CONVERSATION_CONTEXT_TOKENS);
  });
});
