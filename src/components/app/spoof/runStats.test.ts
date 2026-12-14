import { describe, expect, it } from 'vitest';

import {
  bucketOf,
  estimateRate,
  estimateRemainingMs,
  formatPerMinute,
  groupRunRows,
  pushRateSample,
  type RateSample,
  roundEta,
} from './runStats';

describe('run rows', () => {
  it('groups rows by bucket in display order without reordering a bucket', () => {
    const groups = groupRunRows(
      {
        '11': { stage: 'done' },
        '12': { stage: 'uploading' },
        '13': { stage: 'error', message: 'Private' },
        '14': { stage: 'queued' },
        '15': { stage: 'downloading' },
      },
      {
        '11': { name: 'Walk', type: 'animation' },
        '12': { name: 'Run', type: 'animation' },
        '13': { name: 'Boom', type: 'audio' },
        '15': { name: 'Logo', type: 'image' },
      },
    );
    expect(groups.rows.map((row) => row.id)).toEqual(['12', '15', '13', '14', '11']);
    expect(groups.byBucket.active.map((row) => row.id)).toEqual(['12', '15']);
    expect(groups.byBucket.queued[0].name).toBe('Asset 14');
    expect(groups.byType).toEqual([
      { type: 'animation', total: 2, finished: 1, failed: 0 },
      { type: 'audio', total: 1, finished: 1, failed: 1 },
      { type: 'unknown', total: 1, finished: 0, failed: 0 },
      { type: 'image', total: 1, finished: 0, failed: 0 },
    ]);
  });

  it('treats recovery and discovery as active work', () => {
    expect(bucketOf('recovering')).toBe('active');
    expect(bucketOf('discovering_graph')).toBe('active');
    expect(bucketOf('idle')).toBe('queued');
    expect(bucketOf('cancelled')).toBe('cancelled');
  });
});

describe('run rate', () => {
  it('keeps one sample before the window as its starting point', () => {
    let samples: RateSample[] = [];
    for (let i = 0; i <= 10; i += 1) {
      samples = pushRateSample(samples, { at: i * 20_000, done: i }, 60_000);
    }
    expect(samples.map((sample) => sample.at)).toEqual([140_000, 160_000, 180_000, 200_000]);
  });

  it('ignores repeated counts and restarts when the count goes back', () => {
    const samples = [{ at: 0, done: 3 }];
    expect(pushRateSample(samples, { at: 10, done: 3 })).toBe(samples);
    expect(pushRateSample(samples, { at: 10, done: 0 })).toEqual([{ at: 10, done: 0 }]);
  });

  it('uses the whole-run average until the window is long enough', () => {
    expect(estimateRate([], 10_000, 0, 5)).toBeCloseTo(5 / 10_000);
    expect(estimateRate([{ at: 5_000, done: 2 }], 10_000, 0, 5)).toBeCloseTo(5 / 10_000);
    expect(estimateRate([], 10_000, null, 5)).toBeNull();
    expect(estimateRate([], 10_000, 0, 0)).toBeNull();
  });

  it('slows the estimate down when recent work stalls', () => {
    const steady = estimateRate([{ at: 30_000, done: 30 }], 60_000, 0, 60);
    const stalled = estimateRate([{ at: 30_000, done: 60 }], 60_000, 0, 60);
    expect(steady).toBeCloseTo(60 / 60_000);
    expect(stalled).not.toBeNull();
    expect(stalled ?? 0).toBeLessThan(steady ?? 0);
  });

  it('rounds the remaining time to stable steps', () => {
    expect(roundEta(1_000)).toBe(5_000);
    expect(roundEta(42_000)).toBe(45_000);
    expect(roundEta(61_000)).toBe(75_000);
    expect(roundEta(601_000)).toBe(660_000);
    expect(estimateRemainingMs(1 / 1_000, 10, 22)).toBe(15_000);
    expect(estimateRemainingMs(1 / 1_000, 20, 20)).toBeNull();
    expect(estimateRemainingMs(null, 1, 20)).toBeNull();
  });

  it('formats throughput per minute', () => {
    expect(formatPerMinute(null, 'en')).toBeNull();
    expect(formatPerMinute(2.5 / 60_000, 'en')).toBe('2.5');
    expect(formatPerMinute(1_234 / 60_000, 'en')).toBe('1,234');
  });
});
