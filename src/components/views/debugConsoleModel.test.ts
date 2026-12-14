import { describe, expect, it } from 'vitest';

import type { LogEntry } from '../../utils/debugLogger';
import { countNewer, filterLogs, formatLogLines, groupLogs } from './debugConsoleModel';

const entry = (
  id: number,
  level: LogEntry['level'],
  message: string,
  source: LogEntry['source'] = 'ism',
): LogEntry => ({ id, level, source, message, timestamp: `12:00:0${id % 10}` });

const logs = [
  entry(1, 'info', 'Scan started'),
  entry(2, 'error', 'Upload failed: 403', 'console'),
  entry(3, 'warn', 'Retrying upload'),
  entry(4, 'warn', 'Retrying upload'),
  entry(5, 'success', 'Done'),
];

describe('filterLogs', () => {
  it('filters by source, level and case-insensitive text', () => {
    const all = ['info', 'success', 'warn', 'error'];
    expect(filterLogs(logs, { source: 'all', levels: all, query: '' })).toHaveLength(5);
    expect(
      filterLogs(logs, { source: 'console', levels: all, query: '' }).map((l) => l.id),
    ).toEqual([2]);
    expect(filterLogs(logs, { source: 'all', levels: ['warn'], query: '' })).toHaveLength(2);
    expect(
      filterLogs(logs, { source: 'all', levels: all, query: '  UPLOAD ' }).map((l) => l.id),
    ).toEqual([2, 3, 4]);
  });
});

describe('groupLogs', () => {
  it('collapses consecutive repeats and keeps the latest timestamp', () => {
    const grouped = groupLogs(logs);
    expect(grouped).toHaveLength(4);
    expect(grouped[2]).toMatchObject({ id: 3, count: 2, timestamp: '12:00:04' });
    expect(logs[2].timestamp).toBe('12:00:03');
  });
});

describe('formatLogLines', () => {
  it('renders one plain-text line per entry', () => {
    expect(formatLogLines(logs.slice(0, 2))).toBe(
      '[12:00:01] [ISM] INFO: Scan started\n[12:00:02] [CONSOLE] ERROR: Upload failed: 403',
    );
  });
});

describe('countNewer', () => {
  it('counts entries that arrived after the given one', () => {
    expect(countNewer(logs, logs[2])).toBe(2);
    expect(countNewer(logs, logs[4])).toBe(0);
    expect(countNewer(logs, undefined)).toBe(5);
  });
});
