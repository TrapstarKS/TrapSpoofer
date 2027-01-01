import { beforeEach, describe, expect, it, vi } from 'vitest';

import { pushToStudio } from '../services/spoofer';
import type { SpooferAssetResult } from '../types/tauriEvents';
import { performStudioReplacement } from '../utils/studioReplacementTask';
import {
  applyReplacements,
  jobEventQueue,
  selectConfirmedUploads,
  useSpooferStore,
} from './spooferStore';
import { useStudioSessionsStore } from './studioSessionsStore';

vi.mock('../utils/tauriRuntime', () => ({
  isTauriRuntime: () => true,
}));

vi.mock('../utils/notifyError', () => ({
  notifyError: vi.fn(),
}));

vi.mock('../utils/studioReplacementTask', () => ({ performStudioReplacement: vi.fn() }));

describe('spooferStore', () => {
  beforeEach(() => {
    vi.clearAllMocks();

    const store = useSpooferStore.getState();
    store.setRootInstances([]);
    store.setLoadedFileName(null);
    store.setLoadedFilePath(null);
    store.setParsingFileName(null);
    store.setSelectedAssetIds(new Set());
    store.setSpoofingLogs([]);
    store.setIsSpoofing(false);
    store.setSpoofProgress(0);
    store.setSpoofStatusText('');
    store.setSpoofCurrentCount(0);
    store.setSpoofTotalCount(0);
    store.setSpoofStartTime(null);
    store.setLastReplacements({});
    store.setIsReplacing(false);
    store.setReplaceError(false);
    store.setActiveSpooferJobId(null);
    store.setIsJobPaused(false);
    store.setLastAssetResults([]);
    store.setShowAdvanced(false);
    store.setKeyframeWarningCount(0);
    store.setAssetMetadataMap({});
  });

  it('updates basic state fields', () => {
    const store = useSpooferStore.getState();
    store.setLoadedFileName('test.rbxlx');
    expect(useSpooferStore.getState().loadedFileName).toBe('test.rbxlx');

    store.setIsSpoofing(true);
    expect(useSpooferStore.getState().isSpoofing).toBe(true);

    store.setSpoofProgress(50);
    expect(useSpooferStore.getState().spoofProgress).toBe(50);
  });

  it('updates set state fields with callbacks', () => {
    const store = useSpooferStore.getState();
    store.setSpoofCurrentCount(5);
    store.setSpoofCurrentCount((prev) => prev + 10);
    expect(useSpooferStore.getState().spoofCurrentCount).toBe(15);
  });

  it('truncates spoofing logs at 500 entries', () => {
    const store = useSpooferStore.getState();
    const largeLogs = Array.from({ length: 600 }, (_, i) => `log ${i}`);
    store.setSpoofingLogs(largeLogs);
    expect(useSpooferStore.getState().spoofingLogs.length).toBe(500);
    expect(useSpooferStore.getState().spoofingLogs[499]).toBe('log 599');
  });

  it('applies a burst of job events with a single store update', () => {
    useSpooferStore.setState({
      isSpoofing: true,
      activeSpooferJobId: 'job',
      assetStatuses: { '101': { stage: 'queued' } },
      assetMetadataMap: { '101': { name: 'A', type: 'animation' } },
    });
    const listener = vi.fn();
    const unsubscribe = useSpooferStore.subscribe(listener);
    jobEventQueue.push({ kind: 'asset-status', jobId: 'job', id: '101', stage: 'downloading' });
    jobEventQueue.push({ kind: 'progress', payload: { jobId: 'job', current: 1, total: 1 } });
    jobEventQueue.push({ kind: 'log', jobId: 'job', line: '[10:00:00] [INFO] hi' });
    expect(listener).not.toHaveBeenCalled();
    jobEventQueue.flush();
    unsubscribe();
    expect(listener).toHaveBeenCalledTimes(1);
    const state = useSpooferStore.getState();
    expect(state.assetStatuses['101'].stage).toBe('downloading');
    expect(state.spoofProgress).toBe(100);
    expect(state.spoofingLogs).toEqual(['[10:00:00] [INFO] hi']);
  });

  it('counts fresh uploads in the active batch separately from processed assets', () => {
    const results: SpooferAssetResult[] = [
      { id: '1', success: true, newId: '100' },
      { id: '2', success: true, newId: '101', skipped: true },
      { id: '3', success: true, newId: '102', cacheHit: true },
      { id: '4', success: true, type: 'permission', newId: '103' },
      { id: '5', success: true, newId: '5' },
      { id: '6', success: true, status: 'downloaded' },
      { id: '7', success: false, newId: '104' },
      { id: '8', success: true, newId: '105', cancelled: true },
      { id: '9', success: true, newId: '106', moderation: 'rejected' },
      { id: '10', success: true },
      { id: '11', success: true, newAssetId: '107' },
      { id: '12', success: true, new_asset_id: '108' },
      { id: '13', success: true, status: 'cancelled', newId: '109' },
      { id: '14', success: true, newId: '0' },
      { id: '15', success: true, newId: '110', permission: { status: 'failed' } },
      { id: '/files/new.obj', success: true, meshId: '111' },
    ];
    useSpooferStore.setState({
      isSpoofing: true,
      activeSpooferJobId: 'retry',
      assetMetadataMap: Object.fromEntries(
        results.map(({ id }) => [id, { name: 'Asset', type: 'image' }]),
      ),
      lastAssetResults: [...results, { id: 'previous', success: true, newId: '109' }],
    });
    expect(selectConfirmedUploads(useSpooferStore.getState())).toBe(4);
    useSpooferStore.getState().setAssetMetadataMap({ '7': { name: 'Retry', type: 'image' } });
    expect(selectConfirmedUploads(useSpooferStore.getState())).toBe(0);
  });

  it('merges repeated results without double counting or changing older snapshots', () => {
    const result = { id: '1', success: true, newId: '100' };
    useSpooferStore.setState({
      isSpoofing: true,
      activeSpooferJobId: 'job',
      assetMetadataMap: {
        '1': { name: 'A', type: 'image' },
        '2': { name: 'B', type: 'image' },
      },
    });
    function recordAssetResult(result: SpooferAssetResult) {
      jobEventQueue.push({ kind: 'asset-result', jobId: 'job', result });
    }
    recordAssetResult({ ...result, moderation: 'approved' });
    jobEventQueue.flush();
    const first = useSpooferStore.getState();
    recordAssetResult({ id: '2', success: true, newId: '101' });
    recordAssetResult({ ...result, moderation: 'pending' });
    recordAssetResult({ ...result, id: 'unknown' });
    jobEventQueue.flush();
    expect(selectConfirmedUploads(useSpooferStore.getState())).toBe(2);
    expect(useSpooferStore.getState().lastAssetResults).toEqual([
      { ...result, moderation: 'approved' },
      { id: '2', success: true, newId: '101' },
    ]);
    expect(selectConfirmedUploads(first)).toBe(1);
    recordAssetResult({ ...result, moderation: 'rejected' });
    jobEventQueue.flush();
    expect(selectConfirmedUploads(useSpooferStore.getState())).toBe(1);
    useSpooferStore.getState().setLastAssetResults([]);
    expect(selectConfirmedUploads(useSpooferStore.getState())).toBe(0);
  });

  it('leaves the status map unchanged when transfer updates repeat', () => {
    const { setAssetStatus } = useSpooferStore.getState();
    setAssetStatus('1', { stage: 'uploading', message: 'Sending' });
    const first = useSpooferStore.getState();
    setAssetStatus('1', { stage: 'uploading', message: 'Sending' });
    expect(useSpooferStore.getState()).toBe(first);
    setAssetStatus('1', { stage: 'uploading', message: 'Waiting' });
    expect(useSpooferStore.getState().assetStatuses['1'].message).toBe('Waiting');
  });
});

describe('applyReplacements', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    useSpooferStore.setState({
      spoofingLogs: [],
      isReplacing: false,
      replaceError: false,
      targetPathsMap: {},
      lastJobTarget: null,
      lastAssetResults: [],
    });
    useStudioSessionsStore.setState({
      selectedSessionId: 'one',
      sessions: [
        {
          sessionId: 'one',
          synced: true,
          studioPlaceId: '123',
          studioPlaceName: 'First',
          scanStatus: null,
        },
      ],
    });
  });

  it('does not create a replacement job for an empty selection', async () => {
    await applyReplacements({});
    expect(useSpooferStore.getState().isReplacing).toBe(false);
    expect(performStudioReplacement).not.toHaveBeenCalled();
  });

  it('stays busy until Studio confirms the specific operation', async () => {
    let complete: (value: { succeeded: number; failed: number; total: number }) => void = () => {};
    vi.mocked(performStudioReplacement).mockReturnValue(
      new Promise((resolve) => {
        complete = resolve;
      }),
    );
    const pending = applyReplacements({ '123': '456' }, false, 'one', 'clip_parent');
    expect(useSpooferStore.getState().isReplacing).toBe(true);
    expect(performStudioReplacement).toHaveBeenCalledWith(
      { '123': '456' },
      {},
      {
        sessionId: 'one',
        operationId: expect.any(String),
        animationMode: 'clip_parent',
      },
    );
    await expect(applyReplacements({ '777': '888' })).rejects.toThrow(/already in progress/);
    complete({ succeeded: 3, failed: 0, total: 3 });
    await pending;
    expect(useSpooferStore.getState().isReplacing).toBe(false);
    expect(useSpooferStore.getState().replaceCurrentCount).toBe(3);
    expect(useSpooferStore.getState().lastReplacements).toEqual({ '123': '456' });
  });

  it('reports partial failure and clears the busy state', async () => {
    vi.mocked(performStudioReplacement).mockResolvedValue({ succeeded: 2, failed: 1, total: 3 });
    await expect(applyReplacements({ '123': '456' })).rejects.toThrow(/1 failed/);
    expect(useSpooferStore.getState().replaceError).toBe(true);
    expect(useSpooferStore.getState().isReplacing).toBe(false);
  });

  it('rejects a disconnected captured target before queueing', async () => {
    await expect(applyReplacements({ '123': '456' }, true, 'missing')).rejects.toThrow(
      /disconnected/,
    );
    expect(performStudioReplacement).not.toHaveBeenCalled();
  });

  it('pushes implicit last-job mappings to the captured window and mode', async () => {
    useStudioSessionsStore.setState({
      selectedSessionId: 'one',
      sessions: [
        {
          sessionId: 'one',
          synced: true,
          studioPlaceId: '123',
          studioPlaceName: 'First',
          scanStatus: null,
        },
        {
          sessionId: 'captured',
          synced: true,
          studioPlaceId: '123',
          studioPlaceName: 'Second',
          scanStatus: null,
        },
      ],
    });
    useSpooferStore.setState({
      lastJobTarget: { studioSessionId: 'captured', animationMode: 'clip_replace' },
      lastAssetResults: [
        { id: '123', name: 'Animation', type: 'animation', success: true, newId: '456' },
      ],
    });
    vi.mocked(performStudioReplacement).mockResolvedValue({ succeeded: 1, failed: 0, total: 1 });

    await expect(pushToStudio()).resolves.toBe(1);
    expect(performStudioReplacement).toHaveBeenCalledWith(
      { '123': '456' },
      {},
      {
        sessionId: 'captured',
        operationId: expect.any(String),
        animationMode: 'clip_replace',
      },
    );
  });

  it('does not redirect implicit last-job mappings when the captured window disconnects', async () => {
    useSpooferStore.setState({
      lastJobTarget: { studioSessionId: 'captured', animationMode: 'clip_parent' },
      lastAssetResults: [
        { id: '123', name: 'Animation', type: 'animation', success: true, newId: '456' },
      ],
    });

    await expect(pushToStudio()).rejects.toThrow(/disconnected/);
    expect(performStudioReplacement).not.toHaveBeenCalled();
  });

  it('uses the selected window for explicit mappings and clears the old captured target', async () => {
    useSpooferStore.setState({
      lastJobTarget: { studioSessionId: 'captured', animationMode: 'clip_parent' },
    });
    vi.mocked(performStudioReplacement).mockResolvedValue({ succeeded: 1, failed: 0, total: 1 });

    await expect(pushToStudio({ '777': '888' })).resolves.toBe(1);
    expect(useSpooferStore.getState().lastJobTarget).toBeNull();
    expect(performStudioReplacement).toHaveBeenCalledWith(
      { '777': '888' },
      {},
      {
        sessionId: 'one',
        operationId: expect.any(String),
        animationMode: expect.any(String),
      },
    );
  });
});
