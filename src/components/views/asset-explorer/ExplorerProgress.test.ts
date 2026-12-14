import { describe, expect, it } from 'vitest';

import { formatEta } from './ExplorerProgress';

describe('formatEta', () => {
  const start = 1_000_000;

  it('waits for enough data', () => {
    expect(formatEta(null, 5, 10, start + 5000)).toBeNull();
    expect(formatEta(start, 0, 10, start + 5000)).toBeNull();
    expect(formatEta(start, 5, 10, start + 500)).toBeNull();
    expect(formatEta(start, 10, 10, start + 5000)).toBeNull();
  });

  it('projects the remaining time from the average rate', () => {
    expect(formatEta(start, 5, 10, start + 5000)).toBe('5s');
    expect(formatEta(start, 1, 100, start + 2000)).toBe('3m 18s');
    expect(formatEta(start, 1, 10_000, start + 1000)).toBe('2h 46m');
  });
});
