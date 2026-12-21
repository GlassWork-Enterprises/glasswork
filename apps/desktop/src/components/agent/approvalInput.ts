/**
 * Describes the action awaiting approval, for the approval card.
 *
 * Lives beside the component rather than inside it because a module that
 * exports both a component and a helper defeats react-refresh, and because
 * this is the piece worth unit-testing on its own.
 */
/** Longest input preview the card renders. Approvals are read in a second;
 *  a wall of JSON is skimmed, and a skimmed approval is not an approval. */
const APPROVAL_PREVIEW_LIMIT = 400;

function clamp(value: string, limit = APPROVAL_PREVIEW_LIMIT): string {
  const trimmed = value.trim();
  return trimmed.length > limit ? `${trimmed.slice(0, limit - 1).trimEnd()}…` : trimmed;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function stringField(input: Record<string, unknown>, key: string): string | null {
  const field = input[key];
  return typeof field === 'string' && field.trim() ? field : null;
}

/**
 * The human-readable shape of the action awaiting approval.
 *
 * The card used to show only the tool name, which is not a decision the
 * user can actually make: "Approval needed: shell" says nothing about
 * whether the command deletes the repository. The store already holds the
 * input the backend sent, so render it — the command and its directory for
 * shell, the path and a short before/after for an edit, a capped JSON
 * preview for anything else.
 */
export function describeApprovalInput(
  toolName: string,
  toolInput: string | undefined
): string[] {
  const raw = (toolInput ?? '').trim();
  if (!raw) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    // A tool that sent a bare string (or malformed JSON) still deserves to
    // be shown, not swallowed.
    return [clamp(raw)];
  }
  if (!isRecord(parsed)) return [clamp(raw)];

  if (toolName === 'shell') {
    const command = stringField(parsed, 'command') ?? stringField(parsed, 'cmd');
    const cwd =
      stringField(parsed, 'cwd') ??
      stringField(parsed, 'workingDirectory') ??
      stringField(parsed, 'directory');
    const lines: string[] = [];
    if (command) lines.push(clamp(command));
    if (cwd) lines.push(`in ${clamp(cwd, 160)}`);
    if (lines.length > 0) return lines;
  }

  if (toolName === 'text_edit') {
    // The tool's real keys, pinned by a Rust-owned fixture
    // (src-tauri/fixtures/approval/text_edit_inputs.json): `path`, then
    // either `replace: {old_text, new_text, replace_all?}` or `content`. The
    // card reads every spelling the tool's parser takes (facades.rs
    // `TextEditTool::execute` owns them): `replacement` for `replace`, and
    // `find`/`replace`/`replaceAll` inside the edit. The first key present
    // wins, as there: the card must show whatever the tool will run.
    const pick = (record: Record<string, unknown>, key: string, alias: string) =>
      key in record ? record[key] : record[alias];
    const path = stringField(parsed, 'path');
    const replace = pick(parsed, 'replace', 'replacement');
    const lines: string[] = [];
    if (path) lines.push(clamp(path, 160));
    if (isRecord(replace)) {
      const oldText = pick(replace, 'old_text', 'find');
      const newText = pick(replace, 'new_text', 'replace');
      const everyOccurrence = pick(replace, 'replace_all', 'replaceAll') === true;
      if (typeof oldText === 'string' && oldText.trim()) {
        lines.push(`- ${clamp(oldText, 160)}${everyOccurrence ? '  (every occurrence)' : ''}`);
      }
      if (typeof newText === 'string' && newText.trim()) lines.push(`+ ${clamp(newText, 160)}`);
      // An edit in a shape the card does not know still shows, never vanishes.
      if (typeof oldText !== 'string' && typeof newText !== 'string') {
        lines.push(clamp(JSON.stringify(replace), 160));
      }
    } else if (replace != null) {
      lines.push(clamp(JSON.stringify(replace), 160));
    } else {
      const content = stringField(parsed, 'content');
      if (content) lines.push(`+ ${clamp(content, 160)}`);
    }
    if (lines.length > 0) return lines;
  }

  return [clamp(JSON.stringify(parsed))];
}
