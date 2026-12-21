/** Existing bare-host convenience; validation never rewrites the user's draft. */
export function normalizeSourceUrl(value: string): string {
  const trimmed = value.trim();
  if (!trimmed) return '';
  if (/^[a-z][a-z\d+\-.]*:\/\//i.test(trimmed)) return trimmed;
  return `https://${trimmed}`;
}

/** Syntax only: network/source policies remain authoritative after this check. */
export function sourceUrlInputError(value: string): string | null {
  try {
    const parsed = new URL(normalizeSourceUrl(value));
    if ((parsed.protocol === 'https:' || parsed.protocol === 'http:') && parsed.hostname) return null;
  } catch {
    // Parser diagnostics may echo entered data; show fixed guidance instead.
  }
  return 'Enter a valid http:// or https:// URL with a website address, such as https://example.com.';
}
