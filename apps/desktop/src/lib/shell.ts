export async function openInBrowser(url: string): Promise<void> {
  const target = new URL(url);
  if (target.protocol !== 'https:' && target.protocol !== 'http:') {
    throw new Error('Only HTTP and HTTPS links can be opened in the browser.');
  }
  const { open } = await import('@tauri-apps/plugin-shell');
  await open(target.href);
}
