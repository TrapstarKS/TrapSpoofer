import { isTauriRuntime } from '../utils/tauriRuntime';

/**
 * Asks where to save `text` and writes it. Resolves to false when the user
 * cancels the save dialog; throws when writing fails.
 */
export async function saveTextFile(
  defaultName: string,
  text: string,
  filter: { name: string; extensions: string[] },
): Promise<boolean> {
  if (isTauriRuntime()) {
    const { save } = await import('@tauri-apps/plugin-dialog');
    const path = await save({ defaultPath: defaultName, filters: [filter] });
    if (!path) return false;
    const { writeTextFile } = await import('@tauri-apps/plugin-fs');
    await writeTextFile(path, text);
    return true;
  }
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = defaultName;
  link.click();
  URL.revokeObjectURL(url);
  return true;
}

/** `name-2026-12-14-1530.ext`, safe for every file system. */
export function timestampedFileName(prefix: string, extension: string, date = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, '0');
  const stamp = `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}-${pad(
    date.getHours(),
  )}${pad(date.getMinutes())}`;
  return `${prefix}-${stamp}.${extension}`;
}
