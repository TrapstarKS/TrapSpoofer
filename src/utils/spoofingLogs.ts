const MAX_LOG_LINES = 750;

const TIMESTAMP_RE = /^\[\d{2}:\d{2}:\d{2}\]/;

function currentTimestamp(): string {
  const d = new Date();
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  return `[${hh}:${mm}:${ss}]`;
}

/** Trims a chunk and prefixes the current time; `null` for blank chunks. */
export function stampLogLine(chunk: string): string | null {
  const stripped = chunk.trim();
  if (!stripped) return null;
  return TIMESTAMP_RE.test(stripped) ? stripped : `${currentTimestamp()} ${stripped}`;
}

/** Appends several chunks with a single copy of the log, keeping the newest lines. */
export function appendSpoofingLogs(prev: string[], chunks: readonly string[]): string[] {
  const stamped: string[] = [];
  for (const chunk of chunks) {
    const line = stampLogLine(chunk);
    if (line !== null) stamped.push(line);
  }
  if (stamped.length === 0) return prev;
  const keep = Math.max(0, MAX_LOG_LINES - stamped.length);
  const head = prev.length > keep ? prev.slice(prev.length - keep) : prev;
  const next = head.concat(stamped);
  return next.length > MAX_LOG_LINES ? next.slice(next.length - MAX_LOG_LINES) : next;
}

export function appendSpoofingLog(prev: string[], chunk: string): string[] {
  return appendSpoofingLogs(prev, [chunk]);
}
