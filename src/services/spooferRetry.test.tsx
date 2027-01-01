import { invoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import { act, cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ConfigProvider } from '../contexts/ConfigContext';
import { DEFAULT_APP_CONFIG, useConfigStore } from '../stores/configStore';
import { useSessionStore } from '../stores/sessionStore';
import { jobEventQueue, useSpooferStore } from '../stores/spooferStore';
import { useStudioSessionsStore } from '../stores/studioSessionsStore';
import { useUpdaterStore } from '../stores/updaterStore';
import type { SpooferAssetResult, SpooferResultPayload } from '../types/tauriEvents';
import { getStudioPlaceIdFallback } from '../utils/apiClient';
import { countJobResults } from '../utils/jobProgress';
import { performStudioReplacement } from '../utils/studioReplacementTask';
import type { SpoofAsset } from './assets';
import {
  jobSnapshot,
  pushToStudio,
  recoverFailed,
  retryFailed,
  runAssetAction,
  runSpoof,
  writeSpoofedFile,
} from './spoofer';

vi.mock('../utils/tauriRuntime', () => ({ isTauriRuntime: () => true }));
vi.mock('../utils/apiClient', () => ({ getStudioPlaceIdFallback: vi.fn() }));
vi.mock('../utils/robloxProfiles', async (original) => ({
  ...(await original<typeof import('../utils/robloxProfiles')>()),
  logIsm: vi.fn(),
}));
vi.mock('../utils/studioReplacementTask', () => ({ performStudioReplacement: vi.fn() }));

const ids = ['12345001', '12345002', '12345003', '12345004', '12345005'];
const assets: SpoofAsset[] = ids.map((id) => ({
  id,
  name: `Animation ${id}`,
  type: 'animation',
  usages: [],
  fromScript: false,
}));
const firstResults: SpooferAssetResult[] = [
  { id: ids[0], success: true, newId: '22345001' },
  { id: ids[1], success: false, errorReason: 'Download failed' },
  { id: ids[2], success: false, cancelled: true },
  { id: ids[3], success: true, skipped: true },
  { id: ids[4], success: false, errorReason: 'Upload failed' },
];

interface JobInput {
  jobId: string;
  assets: string;
  enableArchiveRecovery: boolean;
  placeName: string;
}

let launchError: Error | null = null;

function lastJobInput(): JobInput {
  const call = vi
    .mocked(invoke)
    .mock.calls.filter(([name]) => name === 'run_spoofer_action')
    .at(-1);
  expect(call).toBeDefined();
  return (call![1] as { data: JobInput }).data;
}

async function finishJob(results: SpooferAssetResult[], extra: Partial<SpooferResultPayload> = {}) {
  await act(async () => {
    await emit('spoofer-result', {
      jobId: useSpooferStore.getState().activeSpooferJobId,
      assetResults: results,
      replacements: {},
      ...extra,
    });
  });
}

async function startFileJob(extension = 'rbxm') {
  useSessionStore.getState().setSource(
    {
      kind: 'file',
      label: `fixture.${extension}`,
      filePath: `/fixtures/fixture.${extension}`,
      scannedAt: 1,
    },
    assets,
  );
  await act(async () => {
    await expect(runSpoof()).resolves.toMatchObject({ ok: true, count: 5 });
  });
  await finishJob(firstResults, { replacements: { [ids[0]]: '22345001' } });
}

async function expectFileMappings(extension: string, mappings: Record<string, string>) {
  await act(async () => {
    await writeSpoofedFile({ outputPath: `/copies/fixture.${extension}` });
  });
  expect(invoke).toHaveBeenLastCalledWith('write_spoofed_place_file', {
    path: `/fixtures/fixture.${extension}`,
    outputPath: `/copies/fixture.${extension}`,
    mappings,
    animationMode: 'animation',
    cookie: null,
    placeId: null,
  });
}

beforeEach(async () => {
  vi.clearAllMocks();
  launchError = null;
  localStorage.clear();
  const config = structuredClone(DEFAULT_APP_CONFIG);
  config.general.autoApplyResults = false;
  config.spoofing.selectedUser = '111';
  config.spoofing.cookie = 's'.repeat(60);
  config.accounts = [
    { id: '111', name: 'Fixture', isDownloader: true, isUploader: false, cookieValidated: true },
  ];
  useConfigStore.setState({
    config,
    accountSecrets: { '111': { cookie: config.spoofing.cookie } },
    secretsLoaded: true,
    loadSecrets: vi.fn().mockResolvedValue(undefined),
  });
  useSessionStore.setState(useSessionStore.getInitialState());
  useSpooferStore.setState({
    ...useSpooferStore.getInitialState(),
    lastReplacements: {},
    assetForcePlaceIds: {},
    showToast: vi.fn(),
  });
  useStudioSessionsStore.setState({ selectedSessionId: null, sessions: [] });
  useUpdaterStore.setState({ status: 'idle' });
  vi.mocked(getStudioPlaceIdFallback).mockResolvedValue('');
  vi.mocked(performStudioReplacement).mockResolvedValue({ succeeded: 1, failed: 0, total: 1 });
  vi.mocked(invoke).mockImplementation(async (command, input) => {
    if (command === 'get_authenticated_user_id') return '111';
    if (command === 'run_spoofer_action' && launchError) throw launchError;
    if (command === 'write_spoofed_place_file') {
      const args = input as { outputPath: string; mappings: Record<string, string> };
      return {
        outputPath: args.outputPath,
        patchesApplied: Object.keys(args.mappings).length,
        patchesFailed: 0,
        warnings: [],
      };
    }
    return null;
  });
  render(<ConfigProvider>{null}</ConfigProvider>);
  await waitFor(() => expect(listen).toHaveBeenCalledWith('spoofer-result', expect.any(Function)));
});

afterEach(() => {
  cleanup();
});

describe('retrying a completed file job', () => {
  it('honors a switch to a session-only profile before retry without reusing the previous key', async () => {
    const cookie = 'b'.repeat(60);
    act(() => {
      useConfigStore.setState(({ config }) => ({
        config: {
          ...config,
          accounts: [
            ...config.accounts,
            { ...config.accounts[0], id: '222', name: 'Other', uploadAuthMode: 'session' },
          ],
        },
        accountSecrets: {
          '111': { cookie: config.spoofing.cookie, apiKey: 'original-key' },
          '222': { cookie, groupApiKey: 'saved-group-key' },
        },
      }));
    });
    vi.mocked(invoke).mockResolvedValueOnce('111').mockResolvedValueOnce({ ok: true });
    await startFileJob();
    expect(lastJobInput()).toMatchObject({ apiKey: 'original-key' });
    vi.mocked(invoke).mockClear().mockResolvedValueOnce('222');
    await act(async () => {
      useConfigStore.setState(({ config }) => ({
        config: {
          ...config,
          spoofing: { ...config.spoofing, selectedUser: '222', selectedGroup: '333', cookie },
        },
      }));
      await expect(retryFailed()).resolves.toMatchObject({ ok: true });
    });
    expect(lastJobInput()).toMatchObject({
      cookie,
      groupId: '333',
      apiKey: '',
      account: { id: '222' },
    });
    expect(invoke).not.toHaveBeenCalledWith('detect_opencloud_api_key_owner', expect.anything());
  });

  it('retries only failed transfers and clears their stale errors while queued', async () => {
    await act(async () => {
      await runSpoof({ assetIds: ids });
    });
    await finishJob([
      { id: ids[0], success: true, newId: '22345001', permission: { status: 'failed' } },
      { id: ids[1], success: false, moderation: 'rejected' },
      { id: ids[2], success: false, type: 'permission' },
      { id: ids[3], success: false, newId: '22345004' },
      { id: ids[4], success: false, errorReason: 'Download failed' },
    ]);
    await act(async () => {
      await expect(retryFailed()).resolves.toMatchObject({ ok: true, count: 1 });
    });
    expect(JSON.parse(lastJobInput().assets)).toEqual([expect.objectContaining({ id: ids[4] })]);
    expect(jobSnapshot().assets).toEqual([
      expect.objectContaining({ id: ids[4], stage: 'queued' }),
    ]);
    expect(useSpooferStore.getState().jobTarget?.previousResults).toHaveLength(5);
    await finishJob([{ id: ids[4], success: true, newId: '22345005' }]);
    await expect(recoverFailed()).resolves.toMatchObject({ ok: false, reason: 'no_assets' });
    expect(useSpooferStore.getState().lastAssetResults).toHaveLength(5);
  });

  it('never turns a failed download or permission launch into an upload on retry', async () => {
    launchError = new Error('Could not start');
    await act(async () => {
      await expect(runSpoof({ assetIds: ids, downloadOnly: true })).resolves.toMatchObject({
        ok: false,
      });
      await expect(retryFailed()).resolves.toMatchObject({ ok: false });
      await expect(
        runAssetAction({
          assetIds: ids,
          grantPermissions: { enabled: true, subjectType: 'Universe', ids: ['98765'] },
        }),
      ).rejects.toThrow('Could not start');
      await expect(recoverFailed()).resolves.toMatchObject({ ok: false });
    });
    expect(
      vi.mocked(invoke).mock.calls.filter(([name]) => name === 'run_spoofer_action'),
    ).toHaveLength(2);
  });

  it.each(['rbxm', 'rbxl', 'rbxmx', 'rbxlx'])(
    'keeps the animation mode for %s exports and retries after preferences change',
    async (extension) => {
      await act(async () => {
        useConfigStore.getState().updateConfig('spoofing', 'animationMode', 'clip_parent_id');
      });
      await startFileJob(extension);
      await act(async () => {
        useConfigStore.getState().updateConfig('spoofing', 'animationMode', 'animation');
        await writeSpoofedFile({ outputPath: `/copies/fixture.${extension}` });
      });
      expect(invoke).toHaveBeenLastCalledWith('write_spoofed_place_file', {
        path: `/fixtures/fixture.${extension}`,
        outputPath: `/copies/fixture.${extension}`,
        mappings: { [ids[0]]: '22345001' },
        animationMode: 'clip_parent_id',
        cookie: 's'.repeat(60),
        placeId: null,
      });
      await act(async () => {
        await retryFailed();
      });
      expect(useSpooferStore.getState().jobTarget).toMatchObject({
        studioSessionId: null,
        animationMode: 'clip_parent_id',
      });
      await finishJob([{ id: ids[1], success: true, newId: '22345002' }]);
      await act(async () => {
        await writeSpoofedFile({ outputPath: `/copies/fixture.${extension}` });
      });
      expect(invoke).toHaveBeenLastCalledWith(
        'write_spoofed_place_file',
        expect.objectContaining({
          animationMode: 'clip_parent_id',
          mappings: { [ids[0]]: '22345001', [ids[1]]: '22345002' },
        }),
      );
      await expect(pushToStudio()).rejects.toThrow(/target is no longer available/);
      expect(performStudioReplacement).not.toHaveBeenCalled();
    },
  );

  it.each(['rbxm', 'rbxl', 'rbxmx', 'rbxlx'])(
    'keeps the %s copy downloadable when retry fails, then adds recovered replacements',
    async (extension) => {
      await startFileJob(extension);
      await expectFileMappings(extension, { [ids[0]]: '22345001' });

      await act(async () => {
        await expect(retryFailed()).resolves.toMatchObject({ ok: true, count: 2 });
      });
      const retry = lastJobInput();
      expect(JSON.parse(retry.assets).map((asset: { id: string }) => asset.id)).toEqual([
        ids[1],
        ids[4],
      ]);
      expect(retry.enableArchiveRecovery).toBe(false);
      expect(useSessionStore.getState().lastFileWrite).toBeNull();
      await act(async () => {
        await emit('spoofer-started', { jobId: retry.jobId });
        await emit('spoofer-queued', {
          jobId: retry.jobId,
          total: 2,
          assets: JSON.parse(retry.assets),
        });
      });
      await finishJob([
        { id: ids[1], success: false },
        { id: ids[4], success: false },
      ]);
      expect(countJobResults(useSpooferStore.getState().lastAssetResults)).toEqual({
        completed: 1,
        errors: 2,
        skipped: 1,
        cancelled: 1,
        total: 5,
      });
      await expectFileMappings(extension, { [ids[0]]: '22345001' });

      await act(async () => {
        await expect(recoverFailed()).resolves.toMatchObject({ ok: true, count: 2 });
      });
      expect(lastJobInput().enableArchiveRecovery).toBe(true);
      expect(useSpooferStore.getState().spoofTotalCount).toBe(2);
      await finishJob(
        [
          { id: ids[1], success: true, newId: '22345002' },
          { id: ids[4], success: false },
        ],
        { replacements: { [ids[1]]: '22345002' } },
      );
      await expectFileMappings(extension, { [ids[0]]: '22345001', [ids[1]]: '22345002' });

      await act(async () => {
        await expect(retryFailed()).resolves.toMatchObject({ ok: true, count: 1 });
      });
      expect(JSON.parse(lastJobInput().assets)).toEqual([
        expect.objectContaining({ id: ids[4], type: 'animation' }),
      ]);
      await finishJob([{ id: ids[4], success: true, newId: '22345005' }]);
      await expectFileMappings(extension, {
        [ids[0]]: '22345001',
        [ids[1]]: '22345002',
        [ids[4]]: '22345005',
      });
      expect(countJobResults(useSpooferStore.getState().lastAssetResults)).toEqual({
        completed: 3,
        errors: 0,
        skipped: 1,
        cancelled: 1,
        total: 5,
      });
      const launches = vi
        .mocked(invoke)
        .mock.calls.filter(([name]) => name === 'run_spoofer_action');
      await expect(recoverFailed()).resolves.toMatchObject({ ok: false, reason: 'no_assets' });
      expect(
        vi.mocked(invoke).mock.calls.filter(([name]) => name === 'run_spoofer_action'),
      ).toHaveLength(launches.length);
    },
  );

  it('preserves successes and the source when a retry cannot launch', async () => {
    await startFileJob();
    launchError = new Error('Backend could not start');
    await act(async () => {
      await expect(retryFailed()).resolves.toMatchObject({ ok: false, reason: 'launch_failed' });
    });
    expect(useSpooferStore.getState().isSpoofing).toBe(false);
    expect(useSpooferStore.getState().lastAssetResults).toHaveLength(5);
    expect(useSpooferStore.getState().lastAssetResults[1]?.errorReason).toBe(launchError.message);
    await expectFileMappings('rbxm', { [ids[0]]: '22345001' });
  });

  it('keeps earlier mappings when recovery stops without results and ignores old job events', async () => {
    await startFileJob();
    const oldJobId = lastJobInput().jobId;
    await act(async () => {
      await recoverFailed();
      await emit('spoofer-result', {
        jobId: oldJobId,
        assetResults: [{ id: ids[0], success: true, newId: '99999001' }],
      });
    });
    expect(useSpooferStore.getState().isSpoofing).toBe(true);
    await finishJob([], { error: 'Recovery interrupted' });
    expect(useSpooferStore.getState().lastAssetResults).toHaveLength(5);
    await expectFileMappings('rbxm', { [ids[0]]: '22345001' });
  });

  it('retains the original file when the current source changes before retry', async () => {
    await startFileJob('rbxl');
    useSessionStore
      .getState()
      .setSource(
        { kind: 'file', label: 'other.rbxm', filePath: '/fixtures/other.rbxm', scannedAt: 2 },
        [],
      );
    await act(async () => {
      await retryFailed();
    });
    expect(lastJobInput().placeName).toBe('fixture.rbxl');
    await finishJob([{ id: ids[1], success: true, newId: '22345002' }]);
    await expectFileMappings('rbxl', { [ids[0]]: '22345001', [ids[1]]: '22345002' });
  });

  it('starts a fresh result set for a new job without reviving cached mappings for its failures', async () => {
    await startFileJob();
    await act(async () => {
      await runSpoof({ assetIds: [ids[0]] });
    });
    expect(useSpooferStore.getState().lastAssetResults).toEqual([]);
    await finishJob([{ id: ids[0], success: false }]);
    expect(useSpooferStore.getState().lastAssetResults).toHaveLength(1);
    await expect(writeSpoofedFile({})).rejects.toThrow();
    expect(vi.mocked(invoke).mock.calls.some(([name]) => name === 'write_spoofed_place_file')).toBe(
      false,
    );
  });

  it('honors configured recovery while keeping retry and explicit recovery separate', async () => {
    act(() => {
      useConfigStore.getState().updateConfig('advanced', 'enableArchiveRecovery', true);
    });
    await startFileJob();
    expect(lastJobInput().enableArchiveRecovery).toBe(true);
    await act(async () => {
      await retryFailed();
    });
    expect(lastJobInput().enableArchiveRecovery).toBe(false);
    await finishJob([]);
    await act(async () => {
      await recoverFailed();
    });
    expect(lastJobInput().enableArchiveRecovery).toBe(true);
    expect(useConfigStore.getState().config.advanced.enableArchiveRecovery).toBe(true);
    await finishJob([]);
    await act(async () => {
      await runSpoof({ assetIds: [ids[0]] });
    });
    expect(lastJobInput().enableArchiveRecovery).toBe(true);
  });

  it('rejects a second retry while the first is preparing without losing the previous results', async () => {
    await startFileJob();
    const previous = useSpooferStore.getState().lastAssetResults;
    let validate!: (id: string) => void;
    vi.mocked(invoke).mockReturnValueOnce(
      new Promise((resolve) => {
        validate = resolve;
      }),
    );
    await act(async () => {
      const retry = retryFailed();
      await expect(recoverFailed()).resolves.toMatchObject({ ok: false, reason: 'busy' });
      expect(useSpooferStore.getState().lastAssetResults).toBe(previous);
      validate('111');
      await expect(retry).resolves.toMatchObject({ ok: true });
    });
    expect(lastJobInput().enableArchiveRecovery).toBe(false);
  });
});

describe('retry Studio target isolation', () => {
  it('keeps the original manual job window and animation mode after selection changes', async () => {
    useSessionStore.getState().setSource({ kind: 'manual', label: 'IDs', scannedAt: 1 }, assets);
    useStudioSessionsStore.setState({
      selectedSessionId: 'window-a',
      sessions: ['window-a', 'window-b'].map((sessionId) => ({
        sessionId,
        synced: true,
        studioPlaceId: '77777777',
        studioPlaceName: sessionId,
        scanStatus: null,
      })),
    });
    await act(async () => {
      useConfigStore.getState().updateConfig('spoofing', 'animationMode', 'clip_parent');
      await runSpoof();
    });
    await finishJob(firstResults);
    useStudioSessionsStore.setState({ selectedSessionId: 'window-b' });
    vi.mocked(getStudioPlaceIdFallback).mockClear();
    await act(async () => {
      useConfigStore.getState().updateConfig('spoofing', 'animationMode', 'animation');
      await recoverFailed();
    });
    expect(getStudioPlaceIdFallback).toHaveBeenCalledWith('window-a');
    expect(useSpooferStore.getState().jobTarget).toMatchObject({
      studioSessionId: 'window-a',
      animationMode: 'clip_parent',
    });
    await finishJob([{ id: ids[1], success: true, newId: '22345002' }]);
    await pushToStudio();
    expect(performStudioReplacement).toHaveBeenCalledWith(
      { [ids[0]]: '22345001', [ids[1]]: '22345002' },
      expect.any(Object),
      expect.objectContaining({ sessionId: 'window-a', animationMode: 'clip_parent' }),
    );
    vi.mocked(performStudioReplacement).mockClear();
    useStudioSessionsStore.setState((state) => ({
      sessions: state.sessions.filter((session) => session.sessionId !== 'window-a'),
    }));
    await expect(pushToStudio()).rejects.toThrow(/disconnected/);
    expect(performStudioReplacement).not.toHaveBeenCalled();
  });
});

describe('job lifecycle and partial results', () => {
  it('uses the shared publish limit and retains per-node results even with out-of-order completion', async () => {
    const publishRateLimit = { concurrency: 7, requestsPerMinute: 90 };
    const bundleMeshes = { maxMeshes: 20, maxMB: 16 };
    const files = [{ path: '/one.mesh' }, { path: '/model.glb' }];
    await act(async () => {
      useConfigStore.getState().updateConfig('advanced', 'publishRateLimit', publishRateLimit);
      await runAssetAction({ files, bundleMeshes });
    });
    expect(lastJobInput()).toMatchObject({ publishRateLimit, bundleMeshes });
    const model = {
      id: files[1].path,
      path: files[1].path,
      assetId: '901',
      success: true,
      meshes: [
        { name: 'base', meshId: '17', textureId: null },
        { name: 'top', meshId: '19', textureId: '22' },
      ],
    };
    await act(async () => {
      await emit('spoofer-asset-result', { jobId: lastJobInput().jobId, result: model });
    });
    expect(jobSnapshot().assets[1]).toMatchObject(model);
    const single = { id: files[0].path, path: files[0].path, meshId: '33', success: true };
    await finishJob([model, single]);
    expect(jobSnapshot()).toMatchObject({
      assets: [single, model],
      pathMappings: { '/one.mesh': 'rbxassetid://33' },
    });
    expect(jobSnapshot().pathMappings).not.toHaveProperty('/model.glb');
  });

  it('keeps confirmed uploads when a retry stops without a final asset list', async () => {
    await startFileJob();
    const uploaded = { id: ids[1], success: true, newId: '22345002' };
    await act(async () => {
      await retryFailed();
      const { jobId } = lastJobInput();
      await emit('spoofer-asset-result', { jobId, result: uploaded });
      await emit('spoofer-result', { jobId, success: false, error: 'Job interrupted' });
    });
    expect(jobSnapshot()).toMatchObject({
      status: 'failed',
      assets: [uploaded, { id: ids[4], success: false, errorReason: 'Job interrupted' }],
      lastResult: { succeeded: 1, failed: [{ id: ids[4], reason: 'Job interrupted' }] },
    });
    expect(useSpooferStore.getState().assetStatuses).toMatchObject({
      [ids[1]]: { stage: 'done' },
      [ids[4]]: { stage: 'error' },
    });
    await expectFileMappings('rbxm', { [ids[0]]: '22345001', [ids[1]]: '22345002' });
    await act(async () => {
      await expect(retryFailed()).resolves.toMatchObject({ ok: true, count: 1 });
    });
    expect(JSON.parse(lastJobInput().assets)).toEqual([expect.objectContaining({ id: ids[4] })]);
  });

  it('publishes all final statuses together and cancels only unreported assets', async () => {
    const files = ['/a.obj', '/b.obj', '/c.obj'].map((path) => ({ path }));
    const uploaded = { id: '/a.obj', newId: '12345', success: true };
    await act(async () => {
      const { jobId } = await runAssetAction({ files });
      await emit('spoofer-asset-result', { jobId, result: uploaded });
      await emit('spoofer-asset-result', {
        jobId,
        result: { id: '/b.obj', newId: '67890', success: true },
      });
    });
    const snapshots: string[][] = [];
    const unsubscribe = useSpooferStore.subscribe((state, previous) => {
      if (state.assetStatuses !== previous.assetStatuses)
        snapshots.push(Object.values(state.assetStatuses).map((asset) => asset.stage));
    });
    await finishJob([{ id: '/b.obj', success: false, errorReason: 'Upload failed' }], {
      cancelled: true,
    });
    unsubscribe();
    expect(snapshots).toEqual([['done', 'error', 'cancelled']]);
    expect(jobSnapshot()).toMatchObject({
      assets: [uploaded, { id: '/b.obj', success: false }, { id: '/c.obj', cancelled: true }],
      lastResult: { succeeded: 1, cancelled: 1, failed: [{ id: '/b.obj' }] },
    });
  });

  it('tracks local upload waits by the full Windows path and excludes cache hits from the final rate', async () => {
    const path = 'C:\\files\\a.png';
    const cached = 'C:\\files\\b.png';
    await act(async () => {
      const { jobId } = await runAssetAction({ files: [{ path }, { path: cached }] });
      await emit('spoofer-started', { jobId });
      await emit('transfer-update', {
        id: `${jobId}:local:${path}`,
        status: 'rate_limited',
        error: 'Rate limit',
      });
      jobEventQueue.flush();
    });
    expect(useSpooferStore.getState().assetStatuses[path]).toMatchObject({
      stage: 'uploading',
      message: 'Rate limit',
    });
    const clock = vi
      .spyOn(Date, 'now')
      .mockReturnValue(useSpooferStore.getState().spoofStartTime! + 2000);
    try {
      await finishJob([
        { id: path, success: true, newId: '12345' },
        { id: cached, success: true, newId: '23456', cacheHit: true },
      ]);
      expect(useSpooferStore.getState().spoofStatusText).toContain('0.50 confirmed uploads/s');
      expect(useSpooferStore.getState().lastJobStats).toEqual({ durationMs: 2000, assets: 2 });
    } finally {
      clock.mockRestore();
    }
  });

  it('ignores delayed starts and progress without resetting live or completed jobs', async () => {
    await act(async () => {
      const { jobId } = await runAssetAction({ files: [{ path: '/a.obj' }, { path: '/b.obj' }] });
      await emit('spoofer-started', { jobId });
      await emit('spoofer-asset-status', { jobId, id: '/a.obj', stage: 'done' });
      await emit('spoofer-progress', { jobId, current: 1, total: 2, progress: 50 });
      await emit('spoofer-started', { jobId });
      await emit('spoofer-queued', {
        jobId,
        total: 2,
        assets: ['/a.obj', '/b.obj'].map((id) => ({ id, type: 'mesh' })),
      });
      await emit('spoofer-progress', { jobId, current: 0, total: 2, progress: 0 });
    });
    expect(jobSnapshot()).toMatchObject({ current: 1, progress: 50, status: 'running' });
    expect(useSpooferStore.getState().assetStatuses['/a.obj'].stage).toBe('done');
    await finishJob([
      { id: '/a.obj', success: true },
      { id: '/b.obj', success: true },
    ]);
    const finished = jobSnapshot();
    await act(async () => {
      await emit('spoofer-started', { jobId: finished.jobId });
      await emit('spoofer-result', { jobId: finished.jobId, error: 'Duplicate final report' });
    });
    expect(jobSnapshot()).toEqual(finished);
  });

  it('accepts only one final report while Studio is applying replacements', async () => {
    useStudioSessionsStore.getState().updateSessions([
      {
        sessionId: 'window-a',
        synced: true,
        studioPlaceId: '77777777',
        studioPlaceName: 'Example',
        scanStatus: null,
      },
    ]);
    const path = '/part.obj';
    const result = { id: path, success: true, newId: '12345' };
    await act(async () => {
      const { jobId } = await runAssetAction({
        files: [{ path }],
        pushToStudio: true,
        studioPathMap: { [path]: 'part.obj' },
      });
      await Promise.all([
        emit('spoofer-result', {
          jobId,
          assetResults: [result],
          replacements: { [path]: '12345' },
        }),
        emit('spoofer-result', { jobId, error: 'Duplicate final report' }),
      ]);
    });
    expect(performStudioReplacement).toHaveBeenCalledTimes(1);
    expect(useSpooferStore.getState().spoofCompletionVersion).toBe(1);
    expect(jobSnapshot()).toMatchObject({ done: true, status: 'finished', assets: [result] });
  });

  it('exposes completed assets while running and rejects unrelated partial events', async () => {
    useSessionStore.getState().setSource({ kind: 'manual', label: 'IDs', scannedAt: 1 }, assets);
    await act(async () => {
      await runSpoof();
    });
    const jobId = useSpooferStore.getState().activeSpooferJobId;
    expect(jobSnapshot()).toMatchObject({ status: 'queued', done: false });
    await act(async () => {
      await emit('spoofer-started', { jobId });
      await emit('spoofer-asset-result', { jobId, result: firstResults[0] });
      await emit('spoofer-asset-result', {
        jobId: 'unrelated',
        result: { id: ids[1], success: true, newId: 'wrong' },
      });
      await emit('spoofer-asset-result', { jobId, result: { id: 'other-asset', success: true } });
    });
    expect(jobSnapshot()).toMatchObject({
      status: 'running',
      done: false,
      assets: [firstResults[0], { id: ids[1] }, { id: ids[2] }, { id: ids[3] }, { id: ids[4] }],
    });
    expect(useSpooferStore.getState().lastAssetResults).toEqual([firstResults[0]]);
    await finishJob(firstResults);
    expect(jobSnapshot()).toMatchObject({ status: 'failed', done: true, running: false });
    expect(useSpooferStore.getState().spoofStatusText).toContain('Job finished');
  });

  it('marks fatal empty jobs and launch failures failed', async () => {
    await act(async () => {
      await runAssetAction({ files: [{ path: '/part.obj' }], normalizeCenter: true });
    });
    expect(lastJobInput()).toMatchObject({ normalizeCenter: true });
    await finishJob([], { success: false, output: 'Startup denied' });
    expect(jobSnapshot()).toMatchObject({ status: 'failed', done: true });
    expect(useSpooferStore.getState().spoofStatusText).toContain('Startup denied');
    launchError = new Error('Could not start');
    await act(async () => {
      await expect(runAssetAction({ files: [{ path: '/part.obj' }] })).rejects.toThrow(
        'Could not start',
      );
    });
    expect(jobSnapshot()).toMatchObject({
      status: 'failed',
      running: false,
      assets: [{ id: '/part.obj', errorReason: 'Error: Could not start' }],
    });
  });
});
