/** Tauri serializes AppError as a JSON string containing both a message and debug details. */
export function errorText(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  try {
    const parsed = JSON.parse(text);
    return typeof parsed?.message === 'string' ? parsed.message : text;
  } catch {
    return text;
  }
}
