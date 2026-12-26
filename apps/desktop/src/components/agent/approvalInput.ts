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

type Clamp = (value: string, limit?: number) => string;

/** Keeps both ends of a long value: a preview of the start alone lets a
 *  harmless prefix hide what the command does last. */
const clampPreview: Clamp = (value, limit = APPROVAL_PREVIEW_LIMIT) => {
  const trimmed = value.trim();
  if (trimmed.length <= limit) return trimmed;
  const half = Math.floor(limit / 2);
  const hidden = trimmed.length - half * 2;
  return `${trimmed.slice(0, half)}\n… ${hidden} characters hidden …\n${trimmed.slice(-half)}`;
};

const keepFull: Clamp = (value) => value.trim();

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
  return describeInput(toolName, toolInput, clampPreview);
}

/** The same lines with nothing hidden, for the card's "Show full input". */
export function describeFullApprovalInput(
  toolName: string,
  toolInput: string | undefined
): string[] {
  return describeInput(toolName, toolInput, keepFull);
}

/**
 * What approving means beyond the action itself, in a sentence the card shows
 * as prose. A program the shell's `start` leaves running outlives the run, so
 * the user hears that before saying yes.
 */
export function approvalNote(toolName: string, toolInput: string | undefined): string | null {
  if (toolName !== 'shell') return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(toolInput ?? '');
  } catch {
    return null;
  }
  if (!isRecord(parsed) || parsed.action !== 'start') return null;
  const label = stringField(parsed, 'label');
  return `${label ? `Starts “${label.trim()}”. ` : ''}This keeps running until you stop it.`;
}

function describeInput(toolName: string, toolInput: string | undefined, clamp: Clamp): string[] {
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

/** Text worth a second look before approving. A hint for the reader, not a
 *  gate: Rust decides what asks and what is refused, and a command can still
 *  spell any of these another way. */
const RISKY_INPUT: Array<{ label: string; pattern: RegExp }> = [
  {
    label: 'Deletes files',
    pattern:
      /\brm\s+(?:-{1,2}[\w-]+\s+)*-{1,2}(?:[a-z]*[rf][a-z]*|recursive|force)\b[^\n;|&]*|\bfind\b[^\n;|]*\s-delete\b|\bRemove-Item\b[^\n;|]*|\bshutil\.rmtree\([^\n)]*\)?/i,
  },
  {
    label: 'Runs a downloaded script',
    pattern:
      /\b(?:curl|wget)\b[^\n;]*\|\s*(?:sudo\s+)?(?:\S*\/)?(?:env\s+)?(?:ba|z|da|k|fi)?sh\b|\b(?:curl|wget)\b[^\n;]*\|\s*(?:sudo\s+)?(?:\S*\/)?(?:python|perl|ruby|node)[\d.]*\b|\b(?:ba|z|da)?sh\s+(?:-c\s+)?["']?(?:<\(|\$\()\s*(?:curl|wget)\b[^\n;)]*|\b(?:iwr|irm|Invoke-WebRequest|Invoke-RestMethod)\b[^\n;]*\|\s*(?:iex|Invoke-Expression)\b/i,
  },
  {
    label: 'Overwrites a disk',
    pattern: /\bdd\b[^\n;|]*\bof=\S+|\bmkfs(?:\.\w+)?\s[^\n;|]*|>\s*\/dev\/(?:r?disk|sd|nvme)\S*/,
  },
  {
    label: 'Discards git work',
    pattern:
      /\bgit\b[^\n;|&]*\s(?:reset\s+[^\n;|&]*--hard|clean\s+[^\n;|&]*-\w*f|push\s+[^\n;|&]*(?:--force\b|\s-f\b))[^\n;|&]*/,
  },
  { label: 'Runs as administrator', pattern: /\b(?:sudo|doas)\s+[^\n;|&]*/ },
  {
    label: 'Names a credential location',
    // No open-ended prefix: one long token (base64 in an edit) would make it
    // quadratic.
    pattern:
      /\.(?:ssh|aws|gnupg|kube|netrc|glasswork)\b[^\s"'`)]*|\bid_(?:rsa|dsa|ecdsa|ed25519)\b|(?<![\w)\]])\.env\b(?!\.(?:example|sample|template))(?:\.\w+)?|[\w-]{1,80}\.(?:pem|p12|pfx)\b|\bsecurity\s+(?:find|dump|export)-\S*/i,
  },
];

/** Longest matched text a warning quotes. */
const WARNING_MATCH_LIMIT = 120;

export interface ApprovalWarning {
  label: string;
  match: string;
}

/** Every string inside the input, so a match never spans JSON escaping. */
function inputStrings(value: unknown): string[] {
  if (typeof value === 'string') return [value];
  if (Array.isArray(value)) return value.flatMap(inputStrings);
  return isRecord(value) ? Object.values(value).flatMap(inputStrings) : [];
}

/** Risky text anywhere in the full input, hidden middle included. */
export function approvalWarnings(toolInput: string | undefined): ApprovalWarning[] {
  const raw = (toolInput ?? '').trim();
  if (!raw) return [];
  let parsed: unknown = raw;
  try {
    parsed = JSON.parse(raw);
  } catch {
    // A bare string is scanned as it is.
  }
  const texts = inputStrings(parsed);
  return RISKY_INPUT.flatMap(({ label, pattern }) => {
    for (const text of texts) {
      const match = pattern.exec(text)?.[0].trim();
      if (match) {
        return [{
          label,
          match: match.length > WARNING_MATCH_LIMIT ? `${match.slice(0, WARNING_MATCH_LIMIT)}…` : match,
        }];
      }
    }
    return [];
  });
}
