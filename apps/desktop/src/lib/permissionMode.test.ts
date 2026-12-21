import { describe, expect, it } from 'vitest';
import { permissionModeForRun } from './permissionMode';

describe('permissionModeForRun', () => {
  it('maps the auto position to auto mode, not bypass', () => {
    expect(permissionModeForRun(undefined, true)).toBe('auto');
  });

  it('keeps plan read-only when full access is also selected', () => {
    expect(permissionModeForRun('plan', true)).toBe('plan');
  });

  it('preserves the requested mode without full access', () => {
    expect(permissionModeForRun('dont_ask', false)).toBe('dont_ask');
  });

  it('grants Code mode accept_edits when Auto-apply is on', () => {
    expect(permissionModeForRun('accept_edits', true)).toBe('accept_edits');
  });

  it('leaves the mode unset for Code when Auto-apply is off', () => {
    // Unset means the backend `default` posture (Ask-first), where an edit
    // inside the project folder does not ask.
    expect(permissionModeForRun('accept_edits', false)).toBeUndefined();
  });

  it('never widens an accept_edits request into auto', () => {
    // The caller folds a project's `full_access` permissionLevel into the
    // fullAccess argument, so this covers the full-access project too: it
    // may reach accept_edits, never the promptless auto posture.
    for (const fullAccess of [true, false]) {
      expect(permissionModeForRun('accept_edits', fullAccess)).not.toBe('auto');
      expect(permissionModeForRun('accept_edits', fullAccess)).not.toBe('bypass');
    }
  });
});
