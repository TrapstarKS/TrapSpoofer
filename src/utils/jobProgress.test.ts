import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  acceptsJobEvent,
  countJobResults,
  createJobEventQueue,
  groupFailureReasons,
  type JobEvent,
  type JobEventState,
  jobReplacements,
  mergeJobResults,
  normalizeJobResults,
  reduceJobEvents,
  transferStage,
} from './jobProgress';

function jobState(overrides: Partial<JobEventState> = {}): JobEventState {
  return {
    activeSpooferJobId: 'job',
    isSpoofing: true,
    assetStatuses: { '101': { stage: 'queued' }, '102': { stage: 'queued' } },
    assetMetadataMap: {
      '101': { name: 'A', type: 'animation' },
      '102': { name: 'B', type: 'audio' },
    },
    lastAssetResults: [],
    spoofingLogs: [],
    spoofStatusText: '',
    spoofCurrentCount: 0,
    spoofTotalCount: 2,
    spoofProgress: 0,
    ...overrides,
  };
}

describe('coalesced job events', () => {
  it('applies a burst in order with one copy of the statuses', () => {
    const state = jobState();
    const patch = reduceJobEvents(state, [
      { kind: 'transfer', id: 'job:dl:101', status: 'downloading:10' },
      { kind: 'asset-status', jobId: 'job', id: '101', stage: 'uploading' },
      { kind: 'transfer', id: 'job:dl:101', status: 'downloading:90' },
      { kind: 'asset-status', jobId: 'job', id: '102', stage: 'done', message: 'ok' },
      { kind: 'asset-status', jobId: 'job', id: '102', stage: 'uploading' },
      { kind: 'asset-status', jobId: 'job', id: '999', stage: 'uploading' },
    ]);
    expect(patch.assetStatuses).toEqual({
      '101': { stage: 'uploading', message: undefined },
      '102': { stage: 'done', message: 'ok' },
    });
    expect(state.assetStatuses['101']).toEqual({ stage: 'queued' });
    expect(patch.lastAssetResults).toBeUndefined();
  });

  it('ignores events from other jobs and returns an empty patch when nothing changes', () => {
    const events: JobEvent[] = [
      { kind: 'asset-status', jobId: 'old', id: '101', stage: 'uploading' },
      { kind: 'asset-result', jobId: 'old', result: { id: '101', success: true } },
      { kind: 'progress', payload: { jobId: 'old', current: 2, total: 2 } },
      { kind: 'log', jobId: 'old', line: '[INFO] stale' },
    ];
    expect(reduceJobEvents(jobState(), events)).toEqual({});
    expect(reduceJobEvents(jobState({ isSpoofing: false }), events)).toEqual({});
  });

  it('merges partial results only for assets of the current job', () => {
    const patch = reduceJobEvents(jobState(), [
      { kind: 'asset-result', jobId: 'job', result: { id: '101', success: true, newId: '201' } },
      { kind: 'asset-result', jobId: 'job', result: { id: 'other', success: true } },
      { kind: 'asset-result', jobId: 'job', result: { id: '101', success: true, newId: '202' } },
    ]);
    expect(patch.lastAssetResults).toEqual([{ id: '101', success: true, newId: '202' }]);
  });

  it('keeps the highest reported count and derives progress like single events', () => {
    const patch = reduceJobEvents(jobState(), [
      { kind: 'progress', payload: { jobId: 'job', current: 2, total: 4, message: 'two' } },
      { kind: 'progress', payload: { jobId: 'job', current: 1, total: 4 } },
      { kind: 'progress', payload: { jobId: 'job', message: '' } },
    ]);
    expect(patch).toEqual({
      spoofStatusText: 'two',
      spoofCurrentCount: 2,
      spoofTotalCount: 4,
      spoofProgress: 50,
    });
    expect(
      reduceJobEvents(jobState(), [{ kind: 'progress', payload: { jobId: 'job', progress: 30 } }]),
    ).toEqual({ spoofProgress: 30 });
  });

  it('discards stale counts, keeps progress monotonic, and caps counts at the job size', () => {
    const state = jobState({ spoofCurrentCount: 1, spoofProgress: 50 });
    expect(
      reduceJobEvents(state, [
        { kind: 'progress', payload: { jobId: 'job', current: 0, total: 9, message: 'stale' } },
        { kind: 'progress', payload: { jobId: 'job', progress: 25 } },
      ]),
    ).toEqual({});
    expect(
      reduceJobEvents(state, [
        { kind: 'progress', payload: { jobId: 'job', current: 3, progress: 150 } },
      ]),
    ).toEqual({ spoofCurrentCount: 2, spoofProgress: 100 });
  });

  it('skips duplicate status and local transfer events without dropping changed messages', () => {
    const state = jobState({
      assetStatuses: { '101': { stage: 'uploading', message: 'Sending' } },
    });
    expect(
      reduceJobEvents(state, [
        { kind: 'asset-status', jobId: 'job', id: '101', stage: 'uploading', message: 'Sending' },
        { kind: 'transfer', id: 'job:local:101', status: 'Sending' },
      ]),
    ).toEqual({});
    expect(
      reduceJobEvents(state, [{ kind: 'transfer', id: 'job:local:101', status: 'Waiting' }]),
    ).toEqual({ assetStatuses: { '101': { stage: 'uploading', message: 'Waiting' } } });
  });

  it('appends accepted log lines and keeps the store limit', () => {
    const state = jobState({ spoofingLogs: ['a', 'b', 'c'] });
    const patch = reduceJobEvents(
      state,
      [
        { kind: 'log', line: '[10:00:00] [INFO] global' },
        { kind: 'log', jobId: 'job', line: '[10:00:01] [INFO] mine' },
        { kind: 'log', jobId: 'other', line: '[10:00:02] [INFO] theirs' },
      ],
      4,
    );
    expect(patch.spoofingLogs).toEqual([
      'b',
      'c',
      '[10:00:00] [INFO] global',
      '[10:00:01] [INFO] mine',
    ]);
  });
});

describe('job event queue', () => {
  afterEach(() => vi.useRealTimers());

  it('delivers queued events once, in order, after the delay', () => {
    vi.useFakeTimers();
    const apply = vi.fn();
    const queue = createJobEventQueue(apply, 100);
    queue.push({ kind: 'log', line: 'a' });
    queue.push({ kind: 'log', line: 'b' });
    vi.advanceTimersByTime(99);
    expect(apply).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(apply).toHaveBeenCalledExactlyOnceWith([
      { kind: 'log', line: 'a' },
      { kind: 'log', line: 'b' },
    ]);
  });

  it('flushes synchronously and drops events on clear', () => {
    vi.useFakeTimers();
    const apply = vi.fn();
    const queue = createJobEventQueue(apply, 100);
    queue.push({ kind: 'log', line: 'a' });
    queue.flush();
    expect(apply).toHaveBeenCalledTimes(1);
    queue.flush();
    expect(apply).toHaveBeenCalledTimes(1);
    queue.push({ kind: 'log', line: 'b' });
    queue.clear();
    vi.advanceTimersByTime(500);
    expect(apply).toHaveBeenCalledTimes(1);
  });
});

describe('failure summary', () => {
  it('groups reasons that only differ by asset id and sorts by size', () => {
    const groups = groupFailureReasons(
      [
        { id: '1', errorReason: 'Asset 123456 is private' },
        { id: '2', errorReason: 'Asset 654321 is private' },
        { id: '3', reason: 'Quota exceeded' },
        { id: '4' },
      ],
      'Unknown error',
    );
    expect(groups).toEqual([
      { reason: 'Asset 123456 is private', count: 2, ids: ['1', '2'] },
      { reason: 'Quota exceeded', count: 1, ids: ['3'] },
      { reason: 'Unknown error', count: 1, ids: ['4'] },
    ]);
  });
});

describe('job progress', () => {
  it('keeps confirmed moderation when a late pending result arrives for the same upload', () => {
    const confirmed = { id: '1', newId: '2', success: true, moderation: 'rejected' as const };
    const result = mergeJobResults([confirmed], [{ ...confirmed, moderation: 'pending' }]);
    expect(result[0].moderation).toBe('rejected');
    expect(countJobResults(result)).toMatchObject({ completed: 0, errors: 1 });
    expect(jobReplacements(result)).toEqual({});
    expect(
      mergeJobResults([confirmed], [{ ...confirmed, newId: '3', moderation: 'pending' }])[0]
        .moderation,
    ).toBe('pending');
  });
  it('never substitutes older upload IDs for failed or cancelled results', () => {
    expect(
      jobReplacements(
        [
          { id: '1', success: false },
          { id: '2', success: true, cancelled: true, newId: '22' },
          { id: '3', success: true, skipped: true, newId: '33' },
          { id: '4', success: true, skipped: true },
          { id: '5', success: true, new_asset_id: '55' },
        ],
        { '1': '11', '4': '44', '6': '66' },
        ['1', '4', '6'],
      ),
    ).toEqual({ '3': '33', '5': '55' });
  });

  it('limits restored history to the assets currently loaded', () => {
    expect(jobReplacements([], { '1': '11', '2': '22', '3': 'invalid' }, ['1', '3'])).toEqual({
      '1': '11',
    });
  });
  it('ignores delayed events from a finished or different job', () => {
    expect(acceptsJobEvent('new', true, 'old')).toBe(false);
    expect(acceptsJobEvent('new', false, 'new')).toBe(false);
    expect(acceptsJobEvent('new', true, 'new')).toBe(true);
  });

  it('does not complete an asset when only its download finished', () => {
    expect(transferStage('downloading', 'job:dl:123', 'completed', 'job')).toBeNull();
    expect(transferStage('uploading', 'job:dl:123', 'downloading:90', 'job')).toBeNull();
    expect(transferStage('done', 'job:up:123', 'processing', 'job')).toBeNull();
    expect(transferStage('downloading', 'old:up:123', 'processing', 'job')).toBeNull();
  });

  it('shows recovery during download discovery and allows the recovered download to proceed', () => {
    expect(transferStage('downloading', 'job:dl:123', 'recovering', 'job')).toBe('recovering');
    expect(transferStage('discovering_graph', 'job:dl:123', 'recovering', 'job')).toBe(
      'recovering',
    );
    expect(transferStage('recovering', 'job:dl:123', 'downloading:1/4', 'job')).toBe('downloading');
    expect(transferStage('recovering', 'job:up:123', 'processing', 'job')).toBe('uploading');
  });

  it('ignores recovery events from another job or after an asset has finished', () => {
    expect(transferStage('downloading', 'job-other:dl:123', 'recovering', 'job')).toBeNull();
    expect(transferStage('downloading', 'older-job:dl:123', 'recovering', 'job')).toBeNull();
    expect(transferStage('uploading', 'job:dl:123', 'recovering', 'job')).toBeNull();
    for (const stage of ['done', 'error', 'cancelled', 'skipped'] as const) {
      expect(transferStage(stage, 'job:dl:123', 'recovering', 'job')).toBeNull();
    }
  });

  it('keeps skipped, cancelled, completed and failed counts disjoint', () => {
    const assets = Object.fromEntries(
      ['1', '2', '3', '4'].map((id) => [id, { name: id, type: 'animation' }]),
    );
    const results = normalizeJobResults(
      [
        { id: '1', success: true },
        { id: '1', success: true },
        { id: '2', success: true, skipped: true },
        { id: '3', success: false },
        { id: 'other', success: true },
      ],
      assets,
      'Job cancelled',
      true,
    );
    expect(countJobResults(results)).toEqual({
      completed: 1,
      errors: 1,
      skipped: 1,
      cancelled: 1,
      total: 4,
    });
  });
});
