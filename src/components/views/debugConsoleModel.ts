import type { LogEntry } from '../../utils/debugLogger';

export type GroupedLog = LogEntry & { count: number };

export interface LogFilter {
  source: string;
  levels: readonly string[];
  query: string;
}

export function filterLogs(logs: readonly LogEntry[], filter: LogFilter): LogEntry[] {
  const query = filter.query.trim().toLowerCase();
  const levels = new Set(filter.levels);
  return logs.filter(
    (log) =>
      (filter.source === 'all' || log.source === filter.source) &&
      levels.has(log.level) &&
      (!query || log.message.toLowerCase().includes(query)),
  );
}

/** Collapses consecutive identical entries into one row with a repeat count. */
export function groupLogs(logs: readonly LogEntry[]): GroupedLog[] {
  const grouped: GroupedLog[] = [];
  for (const log of logs) {
    const last = grouped[grouped.length - 1];
    if (
      last &&
      last.message === log.message &&
      last.source === log.source &&
      last.level === log.level
    ) {
      last.count += 1;
      last.timestamp = log.timestamp;
    } else {
      grouped.push({ ...log, count: 1 });
    }
  }
  return grouped;
}

export function formatLogLines(logs: readonly LogEntry[]): string {
  return logs
    .map(
      (log) =>
        `[${log.timestamp}] [${log.source.toUpperCase()}] ${log.level.toUpperCase()}: ${log.message}`,
    )
    .join('\n');
}

/** Entries that arrived after `last` (logs are ordered by id). */
export function countNewer(logs: readonly LogEntry[], last: LogEntry | undefined): number {
  if (!last) return logs.length;
  let count = 0;
  for (let i = logs.length - 1; i >= 0 && logs[i].id > last.id; i -= 1) count += 1;
  return count;
}
