import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import * as spoofer from '../services/spoofer';
import * as studioAccounts from '../services/studioAccounts';
import { DEFAULT_APP_CONFIG, useConfigStore } from '../stores/configStore';
import { useSessionStore } from '../stores/sessionStore';
import { useSpooferStore } from '../stores/spooferStore';
import { type StudioSession, useStudioSessionsStore } from '../stores/studioSessionsStore';
import * as tauriRuntime from '../utils/tauriRuntime';
import { classifyError, compact } from './errors';
import { handlers } from './handlers';
import { sanitizeMcp } from './sanitize';
import { getSettings } from './settings';

beforeEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  useConfigStore.setState({ config: structuredClone(DEFAULT_APP_CONFIG), accountSecrets: {} });
  useSpooferStore.setState({ isSpoofing: false, isPreparingJob: false, isReplacing: false });
  useSessionStore.setState({ assets: [], owners: {} });
});

describe('MCP shared configuration and previews', () => {
  it('downloads unique string IDs with an explicit session and never enables publication', async () => {
    useStudioSessionsStore.setState({ selectedSessionId: 'other-window' });
    vi.mocked(invoke).mockResolvedValue({ sessionId: 'chosen-window', synced: true });
    const launch = vi
      .spyOn(spoofer, 'runSpoof')
      .mockResolvedValue({ ok: true, count: 1, warnings: [] });
    const result = await handlers.download_assets({
      assetIds: ['9007199254740993', '9007199254740993'],
      outputDir: '/tmp/originals',
      sessionId: 'chosen-window',
    });
    expect(result).toMatchObject({ started: true, requestedCount: 2, uniqueCount: 1 });
    expect(launch).toHaveBeenCalledExactlyOnceWith({
      assetIds: ['9007199254740993'],
      downloadOnly: true,
      studioSessionId: 'chosen-window',
      downloadPath: '/tmp/originals',
      overwriteDownloads: false,
      openDownloadFolder: false,
    });
    expect(invoke).toHaveBeenCalledExactlyOnceWith('get_studio_health_status', {
      sessionId: 'chosen-window',
    });
    expect(useStudioSessionsStore.getState().selectedSessionId).toBe('other-window');
  });

  it('rejects absent sessions, relative paths and numeric IDs before download', async () => {
    const launch = vi.spyOn(spoofer, 'runSpoof');
    for (const args of [
      { assetIds: ['12345'], outputDir: '/tmp/assets' },
      { assetIds: [12345], outputDir: '/tmp/assets', sessionId: 'one' },
      { assetIds: ['12345'], outputDir: '../assets', sessionId: 'one' },
    ])
      await expect(handlers.download_assets(args)).rejects.toThrow();
    vi.mocked(invoke).mockResolvedValue({ synced: false });
    await expect(
      handlers.download_assets({
        assetIds: ['12345'],
        outputDir: '/tmp/assets',
        sessionId: 'gone',
      }),
    ).rejects.toThrow('not connected');
    expect(launch).not.toHaveBeenCalled();
  });

  it('patches shared UI settings atomically and keeps omitted fields', async () => {
    await handlers.update_settings({
      grantPermissions: { enabled: true, subjectType: 'Group', ids: ['764544807'] },
    });
    await handlers.update_settings({ skipOwned: true });
    expect(getSettings()).toMatchObject({
      skipOwned: true,
      keepNameAndDescription: true,
      grantPermissions: { enabled: true, subjectType: 'Group', ids: ['764544807'] },
    });
    expect(useConfigStore.getState().config.permissions).toEqual({
      enabled: true,
      subjectType: 'group',
      subjectIds: '764544807',
      action: 'Use',
    });
    const before = getSettings();
    await expect(
      handlers.update_settings({ skipOwned: false, grantPermissions: { ids: ['invalid'] } }),
    ).rejects.toThrow();
    expect(getSettings()).toEqual(before);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('persists partial updates to the shared upload budget and rejects invalid limits', async () => {
    await expect(handlers.get_settings({})).resolves.toMatchObject({
      publishRateLimit: { concurrency: 8, requestsPerMinute: 100 },
    });
    await handlers.update_settings({ publishRateLimit: { concurrency: 4 } });
    const publishRateLimit = { concurrency: 4, requestsPerMinute: 80 };
    await expect(
      handlers.update_settings({ publishRateLimit: { requestsPerMinute: 80 } }),
    ).resolves.toMatchObject({ publishRateLimit });
    expect(
      JSON.parse(localStorage.getItem('TrapSpoofer_Config')!).advanced.publishRateLimit,
    ).toEqual(publishRateLimit);
    for (const invalid of [
      { concurrency: 0 },
      { concurrency: 33 },
      { requestsPerMinute: 121 },
      { requestsPerMinute: 1.5 },
      { rate: 8 },
    ]) {
      await expect(
        handlers.update_settings({ skipOwned: true, publishRateLimit: invalid }),
      ).rejects.toThrow();
    }
    expect(getSettings()).toMatchObject({ publishRateLimit, skipOwned: false });
  });

  it('enables mesh bundling only when requested and validates it before listing a folder', async () => {
    const files = [{ path: '/a.mesh' }, { path: '/b.mesh' }];
    const run = vi.spyOn(spoofer, 'runAssetAction').mockResolvedValue({ jobId: 'job', assets: 2 });
    for (const bundleMeshes of [{ maxMB: 21 }, { maxMeshes: 0 }, { maxMb: 2 }, true]) {
      await expect(handlers.publish_folder({ dir: '/', bundleMeshes })).rejects.toThrow();
    }
    await expect(
      handlers.publish_assets({ files, publishRateLimit: { concurrency: 1 } }),
    ).rejects.toThrow();
    expect(invoke).not.toHaveBeenCalled();
    expect(run).not.toHaveBeenCalled();
    await handlers.publish_assets({ files });
    expect(run.mock.calls[0][0]).not.toHaveProperty('bundleMeshes');
    await handlers.publish_assets({ files, bundleMeshes: {} });
    expect(run.mock.calls[1][0]).toMatchObject({ bundleMeshes: { maxMeshes: 25, maxMB: 18 } });
    vi.mocked(invoke).mockResolvedValueOnce(files);
    await handlers.publish_folder({ dir: '/', bundleMeshes: { maxMB: 12 } });
    expect(run.mock.calls[2][0]).toMatchObject({
      files,
      bundleMeshes: { maxMeshes: 25, maxMB: 12 },
    });
  });

  it('keeps autoPush local to the requested upload even when launch fails', async () => {
    const launch = vi
      .spyOn(spoofer, 'runSpoof')
      .mockResolvedValueOnce({ ok: false, reason: 'busy', message: 'busy' })
      .mockResolvedValueOnce({ ok: true, count: 1, warnings: [] });
    const input = { assetIds: ['12345678'] };
    await expect(handlers.spoof_assets({ ...input, autoPush: true })).rejects.toThrow('busy');
    await handlers.spoof_assets(input);
    expect(launch.mock.calls[0][0]?.autoApply).toBe(true);
    expect(launch.mock.calls[1][0]?.autoApply).toBeUndefined();
  });

  it('spoof and permission dry runs never invoke the backend or mutate job state', async () => {
    await expect(
      handlers.spoof_assets({ assetIds: ['12345678'], autoPush: true, dry_run: true }),
    ).resolves.toMatchObject({ dry_run: true, count: 1, quotaEstimate: { uploads: 1 } });
    await expect(
      handlers.grant_permissions({
        assetIds: ['12345678'],
        subjectType: 'Group',
        ids: ['764544807'],
        dry_run: true,
      }),
    ).resolves.toMatchObject({ dry_run: true, count: 1, quotaEstimate: { uploads: 0 } });
    expect(invoke).not.toHaveBeenCalled();
    expect(useSpooferStore.getState().isSpoofing).toBe(false);
  });

  it('publish dry run only inspects files and reports cache quota savings', async () => {
    const files = [
      { path: '/a.png', type: 'Image', cacheHit: true },
      {
        path: '/b.mesh',
        type: 'Mesh',
        cacheHit: false,
        meshVersion: '4.01',
        axisConversion: 'Converted to GLB',
        warnings: ['Static geometry', 'Local bounds only'],
      },
      { path: '/bad.mesh', type: 'Mesh', cacheHit: false, error: 'Invalid mesh header' },
    ];
    vi.mocked(invoke).mockResolvedValueOnce(files);
    const preview = await handlers.publish_assets({
      files: files.map(({ path }) => ({ path })),
      pushToStudio: true,
      dry_run: true,
    });
    expect(compact(preview)).toMatchObject({
      dry_run: true,
      byType: { Image: 1, Mesh: 2 },
      byMeshVersion: { '4.01': 1 },
      meshesWithWarnings: 1,
      errors: 1,
      quotaEstimate: { uploads: 1 },
      files,
      meshGuidance: expect.stringMatching(/meshId.*assetId.*Studio.*clones/),
    });
    expect(invoke).toHaveBeenCalledExactlyOnceWith('inspect_publish_files', expect.any(Object));
    expect(useSpooferStore.getState().isSpoofing).toBe(false);
  });

  it('counts exact mesh versions across cached and new folder entries', async () => {
    const files = ['2.00', '3.01', '4.00', '4.01', '4.01'].map((meshVersion, i) => ({
      path: `/models/${i}.mesh`,
      type: 'Mesh',
      meshVersion,
      cacheHit: i === 4,
    }));
    vi.mocked(invoke)
      .mockResolvedValueOnce(files.map(({ path }) => ({ path })))
      .mockResolvedValueOnce(files);
    const preview = await handlers.publish_folder({ dir: '/models', dry_run: true });
    expect(preview).toMatchObject({
      count: 5,
      byMeshVersion: { '2.00': 1, '3.01': 1, '4.00': 1, '4.01': 2 },
      quotaEstimate: { uploads: 4 },
      files,
    });
    expect(invoke).toHaveBeenCalledTimes(2);
  });

  it('keeps mesh diagnostics in job history and maps only successful paths to geometry IDs', async () => {
    const jobId = '68c62c9c-d841-4cb5-91ae-1cef9d51f507';
    const mesh = {
      id: '/a.mesh',
      path: '/a.mesh',
      type: 'mesh',
      assetId: '11111',
      meshId: '22222',
      meshVersion: '4.01',
      axisConversion: 'Converted to GLB',
      warnings: ['Static geometry'],
      success: true,
    };
    const failed = {
      id: '/b.mesh',
      path: '/b.mesh',
      type: 'mesh',
      assetId: '33333',
      meshId: '44444',
      meshVersion: '2.00',
      meshMetadataError: 'Still processing',
      success: false,
    };
    const files = [{ path: mesh.path }, { path: failed.path }];
    vi.mocked(invoke).mockResolvedValue([{ id: jobId, assetResults: [mesh, failed] }]);
    vi.spyOn(spoofer, 'runAssetAction').mockResolvedValue({ jobId, assets: files.length });
    await expect(handlers.publish_assets({ files })).resolves.toMatchObject({
      jobId,
      meshGuidance: expect.stringContaining('meshId'),
    });
    expect(invoke).not.toHaveBeenCalled();
    const summary = await handlers.get_job({ jobId, summary: true });
    expect(summary).toMatchObject({
      byMeshVersion: { '4.01': 1, '2.00': 1 },
      meshesWithWarnings: 1,
    });
    expect(summary).not.toHaveProperty('assets');
    const job = compact(await handlers.get_job({ jobId, includeMappings: true }));
    expect(job).toMatchObject({ assets: [mesh, failed] });
    expect(job).toHaveProperty('pathMappings', { '/a.mesh': 'rbxassetid://22222' });
    expect(job).toHaveProperty('mappings', { '/a.mesh': '22222' });
  });

  it('previews an animation folder with its type filter, counts and destination', async () => {
    const path = '/idles/Goku_Idle_R15.rbxm';
    vi.mocked(invoke)
      .mockResolvedValueOnce([{ path, type: null, name: null, description: null }])
      .mockResolvedValueOnce([
        {
          path,
          type: 'Animation',
          cacheHit: false,
          animation: { className: 'KeyframeSequence', loop: true, priority: 'Idle' },
        },
      ]);
    const preview = await handlers.publish_folder({
      dir: '/idles',
      glob: '*_Idle_R15.rbxm',
      assetType: 'Animation',
      grantPermissions: { enabled: true, subjectType: 'Group', ids: ['764544807'] },
      dry_run: true,
    });
    expect(preview).toMatchObject({
      dry_run: true,
      count: 1,
      assetType: 'Animation',
      byType: { Animation: 1 },
      errors: 0,
      quotaEstimate: { uploads: 1 },
      grantPermissions: { subjectType: 'Group', ids: ['764544807'] },
    });
    expect(preview).not.toHaveProperty('meshGuidance');
    expect(invoke).toHaveBeenNthCalledWith(1, 'list_publish_folder', {
      directory: '/idles',
      recursive: false,
      glob: '*_Idle_R15.rbxm',
      assetType: 'Animation',
    });
    expect(invoke).toHaveBeenNthCalledWith(
      2,
      'inspect_publish_files',
      expect.objectContaining({ files: [expect.objectContaining({ path, type: 'Animation' })] }),
    );
    expect(useSpooferStore.getState().isSpoofing).toBe(false);
  });

  it('publishes named animations through the shared job pipeline', async () => {
    vi.mocked(invoke).mockResolvedValue([{ path: '/idles/Goku.rbxm', type: 'Animation' }]);
    const run = vi.spyOn(spoofer, 'runAssetAction').mockResolvedValue({ jobId: 'job', assets: 1 });
    await handlers.publish_assets({
      files: [
        { path: '/idles/Goku.rbxm', name: 'Goku Idle R15' },
        { path: '/idles/Vegeta.rbxmx', type: 'Animation' },
      ],
      assetType: 'Animation',
    });
    const options = run.mock.calls[0][0];
    expect(options.files).toEqual([
      { path: '/idles/Goku.rbxm', name: 'Goku Idle R15', type: 'Animation' },
      { path: '/idles/Vegeta.rbxmx', type: 'Animation' },
    ]);
    expect(options).not.toHaveProperty('assetType');
    await expect(
      handlers.publish_assets({ files: [{ path: '/a.rbxm' }], assetType: 'Video' }),
    ).rejects.toThrow();
  });

  it('publishes files and folders without a second file inspection', async () => {
    const files = [{ path: '/assets/model.obj' }, { path: '/assets/audio.mp3' }];
    const run = vi.spyOn(spoofer, 'runAssetAction').mockResolvedValue({ jobId: 'job', assets: 2 });
    await handlers.publish_assets({ files, normalizeCenter: true });
    expect(invoke).not.toHaveBeenCalled();
    expect(run).toHaveBeenCalledWith(expect.objectContaining({ files, normalizeCenter: true }));

    vi.mocked(invoke).mockResolvedValueOnce(files);
    await handlers.publish_folder({ dir: '/assets', recursive: true });
    expect(invoke).toHaveBeenCalledExactlyOnceWith('list_publish_folder', {
      directory: '/assets',
      assetType: null,
      glob: null,
      recursive: true,
    });
    expect(run).toHaveBeenCalledTimes(2);
    expect(run).toHaveBeenLastCalledWith(expect.objectContaining({ files }));
  });

  it('keeps the session-only creator selected when folder listing started', async () => {
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.accounts = [
      { id: '111', name: 'A', isDownloader: true, isUploader: false, uploadAuthMode: 'session' },
      { id: '222', name: 'B', isDownloader: true, isUploader: true },
    ];
    config.spoofing.selectedUser = '111';
    config.spoofing.selectedGroup = '333';
    const cookie = 's'.repeat(60);
    useConfigStore.setState({
      config,
      accountSecrets: {
        '111': { cookie, groupApiKey: 'saved-key' },
        '222': { cookie: 'b'.repeat(60), apiKey: 'other-key' },
      },
    });
    vi.mocked(invoke).mockImplementationOnce(async () => {
      useConfigStore
        .getState()
        .updateCategory('spoofing', { selectedUser: '222', selectedGroup: 'none' });
      return [{ path: '/assets/file.png' }];
    });
    await expect(handlers.publish_folder({ dir: '/assets' })).resolves.toMatchObject({
      destination: { profile: '111', groupId: '333' },
    });
    expect(invoke).toHaveBeenLastCalledWith('run_spoofer_action', {
      data: expect.objectContaining({
        cookie,
        apiKey: '',
        groupId: '333',
        account: expect.objectContaining({ id: '111' }),
      }),
    });
    expect(useConfigStore.getState().config.spoofing.selectedUser).toBe('222');
  });

  it('filters known owned assets consistently before quota checks for scanned and explicit IDs', async () => {
    useConfigStore.getState().updateConfig('spoofing', 'selectedGroup', '123');
    useSessionStore.setState({
      assets: ['1', '2'].map((id) => ({
        id,
        name: id,
        type: 'audio',
        fromScript: false,
        usages: [],
      })),
      owners: { '1': { creatorType: 'Group', creatorId: '123' } },
    });
    const launch = vi
      .spyOn(spoofer, 'runSpoof')
      .mockResolvedValue({ ok: true, count: 1, warnings: [] });
    await expect(handlers.spoof_assets({ skipOwned: true, dry_run: true })).resolves.toMatchObject({
      assetIds: ['2'],
      skippedOwned: 1,
      quotaEstimate: { audioUploads: 1 },
    });
    await handlers.spoof_assets({ assetIds: ['1', '2', '2'], skipOwned: true });
    expect(launch).toHaveBeenCalledWith(
      expect.objectContaining({ assetIds: ['2'], skipOwned: true }),
    );
  });

  it('rejects unrecognized or malformed inputs before writes', async () => {
    const run = vi.spyOn(spoofer, 'runAssetAction');
    await expect(handlers.spoof_assets({ dry_run: 'false' })).rejects.toThrow();
    await expect(
      handlers.publish_assets({ files: [{ path: '/a.png' }], cookie: 'secret' }),
    ).rejects.toThrow();
    await expect(
      handlers.publish_assets({ files: Array(1001).fill({ path: '/a.png' }) }),
    ).rejects.toThrow();
    await expect(
      handlers.publish_assets({
        files: [{ path: '/a.png' }],
        grantPermissions: { enabled: true, subjectType: 'Group', ids: [] },
      }),
    ).rejects.toThrow();
    await expect(
      handlers.grant_permissions({ assetIds: ['bad'], subjectType: 'Group', ids: ['3'] }),
    ).rejects.toThrow();
    expect(run).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });
});

it('removes nested credential fields and exact secret values from errors, keys and logs', () => {
  const cookie = 'synthetic-cookie-value';
  const key = 'synthetic-api-key-value';
  const value = sanitizeMcp(
    {
      hasCookie: true,
      hasApiKey: true,
      cookie,
      nested: { apiKey: key },
      logs: [`failed: ${cookie}`, `x-api-key=${key}`, `.ROBLOSECURITY=${cookie}`],
      [key]: 'a',
    },
    [cookie, key],
  );
  const encoded = JSON.stringify(value);
  expect(encoded).not.toContain(cookie);
  expect(encoded).not.toContain(key);
  expect(value).toMatchObject({ hasCookie: true, hasApiKey: true, nested: {} });
});

it('retries a published asset permission by ID even if its source file has changed', async () => {
  const jobId = '68c62c9c-d841-4cb5-91ae-1cef9d51f507';
  const grantPermissions = { enabled: true, subjectType: 'Group', ids: ['764544807'] };
  vi.mocked(invoke).mockResolvedValueOnce([
    {
      id: jobId,
      account: { id: '291416696' },
      config: {
        kind: 'publish',
        publishFiles: [{ path: '/changed.png' }],
        grantPermissions,
        groupId: null,
      },
      assetResults: [
        {
          id: '/changed.png',
          path: '/changed.png',
          imageId: '133133921355706',
          newId: '133133921355706',
          success: false,
          permission: { status: 'failed', reason: 'rate limited' },
        },
      ],
    },
  ]);
  const run = vi.spyOn(spoofer, 'runAssetAction').mockResolvedValue({ jobId: 'retry', assets: 1 });
  await expect(handlers.retry_failed({ jobId })).resolves.toMatchObject({ started: true });
  expect(run).toHaveBeenCalledWith({
    files: [],
    assetIds: ['133133921355706'],
    profile: '291416696',
    groupId: null,
    grantPermissions,
  });
});

describe('MCP account switching', () => {
  const account = (id: string, name: string, cookieValidated: boolean) => ({
    id,
    name,
    avatarUrl: '',
    isDownloader: true,
    isUploader: true,
    cookieValidated,
  });
  beforeEach(() => {
    localStorage.clear();
    localStorage.setItem(
      'TrapSpoofer_DetectedUsers',
      JSON.stringify([{ id: 222, name: 'alt_user', displayName: 'Alt' }]),
    );
    localStorage.setItem(
      'TrapSpoofer_DetectedGroups_111',
      JSON.stringify([{ id: 900, name: 'Main Group' }]),
    );
    localStorage.setItem(
      'TrapSpoofer_DetectedGroups_222',
      JSON.stringify([{ id: 777, name: 'Alt Group' }]),
    );
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.accounts = [account('111', 'Main', true), account('222', 'Alt', false)];
    config.spoofing = { ...config.spoofing, selectedUser: '111', selectedGroup: '900' };
    useConfigStore.setState({
      config,
      accountSecrets: { '111': { cookie: 'a'.repeat(60) }, '222': { cookie: 'b'.repeat(60) } },
    });
  });

  it('a per-call profile uploads as that user instead of inheriting the active group', async () => {
    vi.mocked(invoke).mockResolvedValue([{ path: '/a.png', type: 'Image', cacheHit: false }]);
    const files = [{ path: '/a.png' }];
    await expect(
      handlers.publish_assets({ files, profile: 'alt', dry_run: true }),
    ).resolves.toMatchObject({ destination: { profile: '222', groupId: null } });
    await expect(
      handlers.publish_assets({ files, profile: 'MAIN', dry_run: true }),
    ).resolves.toMatchObject({ destination: { profile: '111', groupId: '900' } });
    expect(useConfigStore.getState().config.spoofing.selectedUser).toBe('111');
  });

  it('switches by @username and group name, and reports an unusable session', async () => {
    const result = await handlers.select_profile({ profile: '@ALT_USER', groupId: 'alt group' });
    expect(result).toMatchObject({
      profileId: '222',
      groupId: '777',
      uploadTarget: 'Alt Group',
      session: 'expired',
    });
    expect(String((result as { warnings: string[] }).warnings)).toContain('import_studio_accounts');
    expect(useConfigStore.getState().config.spoofing).toMatchObject({
      selectedUser: '222',
      selectedGroup: '777',
    });
    await expect(handlers.list_profiles({})).resolves.toEqual([
      expect.objectContaining({ id: '111', active: false, session: 'ok' }),
      expect.objectContaining({
        id: '222',
        username: 'alt_user',
        active: true,
        groupId: '777',
        groups: [{ id: '777', name: 'Alt Group' }],
      }),
    ]);
  });

  it('rejects unknown groups and profiles with the valid choices, without switching', async () => {
    const group = await handlers.select_profile({ profile: '222', groupId: '900' }).catch((e) => e);
    expect(classifyError(group)).toMatchObject({
      code: 'NOT_FOUND',
      availableGroups: [{ id: '777', name: 'Alt Group' }],
    });
    const missing = classifyError(
      await handlers.select_profile({ profile: 'ghost' }).catch((e) => e),
    );
    expect(missing).toMatchObject({ code: 'NOT_FOUND' });
    expect(missing.message).toContain('Main (111)');
    expect(missing.action).toContain('import_studio_accounts');
    useConfigStore
      .getState()
      .updateAccountsList([
        ...useConfigStore.getState().config.accounts,
        account('333', 'Alt', true),
      ]);
    const ambiguous = await handlers.select_profile({ profile: 'alt' }).catch((e) => e);
    expect(classifyError(ambiguous)).toMatchObject({ code: 'INVALID_INPUT' });
    expect(useConfigStore.getState().config.spoofing.selectedUser).toBe('111');
  });

  it('imports Studio accounts and switches to the one signed in to Studio', async () => {
    vi.spyOn(studioAccounts, 'importStudioAccounts').mockResolvedValue({
      importedCount: 1,
      importedIds: ['222'],
      currentAccountId: '222',
      activatedId: null,
      rejectedCount: 1,
      failedCount: 0,
      users: [{ id: 222, name: 'alt_user', displayName: 'Alt' }],
    });
    await expect(handlers.import_studio_accounts({ activateCurrent: true })).resolves.toMatchObject(
      {
        imported: [{ id: '222', name: 'Alt', username: 'alt_user' }],
        currentStudioAccount: '222',
        activeProfile: { id: '222', groupId: null },
        expiredSkipped: 1,
      },
    );
  });

  it('rejects a numeric group the profile does not manage, accepting it only when unlisted', async () => {
    vi.spyOn(tauriRuntime, 'isTauriRuntime').mockReturnValue(true);
    localStorage.removeItem('TrapSpoofer_DetectedGroups_222');
    let groupsFail = false;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === 'get_manageable_groups') {
        if (groupsFail) throw new Error('HTTP 503');
        return [];
      }
      if (command === 'get_authenticated_user_id') return '222';
      return {};
    });
    const error = await handlers
      .select_profile({ profile: '222', groupId: '764544807' })
      .catch((e) => e);
    expect(classifyError(error)).toMatchObject({ code: 'NOT_FOUND' });
    expect(classifyError(error).action).toContain('manages no groups');
    expect(useConfigStore.getState().config.spoofing.selectedUser).toBe('111');
    localStorage.removeItem('TrapSpoofer_DetectedGroups_222');
    groupsFail = true;
    const result = await handlers.select_profile({ profile: '222', groupId: '764544807' });
    expect(result).toMatchObject({ groupId: '764544807', session: 'ok' });
    expect(String((result as { warnings: string[] }).warnings)).toContain('not verified');
  });

  it('warns when the upload key the profile will use failed validation', async () => {
    const store = useConfigStore.getState();
    store.updateAccountsList(
      store.config.accounts.map((a) => (a.id === '111' ? { ...a, apiKeyValidated: false } : a)),
    );
    useConfigStore.setState({
      accountSecrets: { ...store.accountSecrets, '111': { cookie: 'a'.repeat(60), apiKey: 'k' } },
    });
    const result = await handlers.select_profile({ profile: '111' });
    expect(result).toMatchObject({ uploadAuth: 'personal_key', session: 'ok' });
    expect(String((result as { warnings: string[] }).warnings)).toContain('personal Open Cloud');
  });

  it('keeps the selection unless activateCurrent, and keeps the group of the same profile', async () => {
    // The import itself re-selects an account (with no group) when the selection looks invalid.
    vi.spyOn(studioAccounts, 'importStudioAccounts').mockImplementation(async () => {
      await spoofer.activateProfile('222', null);
      return {
        importedCount: 1,
        importedIds: ['222'],
        currentAccountId: '222',
        activatedId: '222',
        rejectedCount: 0,
        failedCount: 0,
        users: [{ id: 222, name: 'alt_user', displayName: 'Alt' }],
      };
    });
    await expect(handlers.import_studio_accounts({})).resolves.toMatchObject({
      activeProfile: { id: '111', groupId: '900' },
    });
    await spoofer.activateProfile('222', '777');
    await expect(handlers.import_studio_accounts({ activateCurrent: true })).resolves.toMatchObject(
      { activeProfile: { id: '222', groupId: '777' } },
    );
  });

  it('rechecks the session when an import replaces the cookie mid-check', async () => {
    vi.spyOn(tauriRuntime, 'isTauriRuntime').mockReturnValue(true);
    let calls = 0;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command !== 'get_authenticated_user_id') return {};
      if (calls++ > 0) return '111';
      useConfigStore.setState({
        accountSecrets: {
          ...useConfigStore.getState().accountSecrets,
          '111': { cookie: 'c'.repeat(60) },
        },
      });
      throw new Error('Unable to authenticate with Roblox (HTTP 401).');
    });
    await expect(handlers.select_profile({ profile: '111' })).resolves.toMatchObject({
      session: 'ok',
    });
    expect(useConfigStore.getState().config.accounts[0].cookieValidated).toBe(true);
  });

  it('checks the session live and only marks it expired when Roblox rejects it', async () => {
    vi.spyOn(tauriRuntime, 'isTauriRuntime').mockReturnValue(true);
    vi.mocked(invoke).mockRejectedValueOnce('Could not reach Roblox authentication servers');
    await expect(handlers.select_profile({ profile: '111' })).resolves.toMatchObject({
      session: 'ok',
    });
    vi.mocked(invoke).mockRejectedValueOnce('Unable to authenticate with Roblox (HTTP 401).');
    await expect(handlers.select_profile({ profile: '111' })).resolves.toMatchObject({
      session: 'expired',
    });
    expect(invoke).toHaveBeenLastCalledWith('get_authenticated_user_id', {
      cookie: 'a'.repeat(60),
    });
    expect(useConfigStore.getState().config.accounts[0].cookieValidated).toBe(false);
  });
});

describe('MCP Studio scan progress', () => {
  const studio: StudioSession = {
    sessionId: 'studio-a',
    synced: true,
    studioPlaceId: '1',
    studioPlaceName: 'Place',
    scanStatus: null,
  };
  const scanning = (scanned: number, service: string): StudioSession => ({
    ...studio,
    scanStatus: { scanning: true, current_service: service, scanned, total: 0 },
  });

  it('relays new scanned counts once each and stops when the scan ends', async () => {
    useStudioSessionsStore.setState({ sessions: [], selectedSessionId: null });
    vi.mocked(invoke).mockImplementation(async (command) =>
      command === 'get_studio_health_status' ? { sessions: [studio] } : [],
    );
    vi.spyOn(spoofer, 'scanStudio').mockImplementation(async () => {
      const { updateSessions } = useStudioSessionsStore.getState();
      updateSessions([scanning(0, 'Pending')]);
      updateSessions([scanning(120, 'Workspace')]);
      updateSessions([scanning(120, 'Workspace')]);
      updateSessions([scanning(480, 'ReplicatedStorage')]);
      return [];
    });
    const progress = vi.fn();
    await handlers.scan_studio({ studioSessionId: 'studio-a' }, { progress });
    expect(progress.mock.calls).toEqual([
      [0, undefined, 'Scanned 0 instances'],
      [120, undefined, 'Scanned 120 instances (Workspace)'],
      [480, undefined, 'Scanned 480 instances (ReplicatedStorage)'],
    ]);
    useStudioSessionsStore.getState().updateSessions([scanning(900, 'Workspace')]);
    expect(progress).toHaveBeenCalledTimes(3);
    useStudioSessionsStore.setState({ sessions: [], selectedSessionId: null });
  });

  it('reports the scanned count of a scanning session in its status', async () => {
    vi.spyOn(spoofer, 'getActiveTarget').mockReturnValue({
      userId: 'none',
      groupId: 'none',
      cookie: '',
      apiKey: '',
    } as unknown as ReturnType<typeof spoofer.getActiveTarget>);
    vi.spyOn(spoofer, 'jobSnapshot').mockReturnValue({} as ReturnType<typeof spoofer.jobSnapshot>);
    vi.mocked(invoke).mockResolvedValue({ sessions: [scanning(42, 'Workspace')] });
    const status = (await handlers.get_status({ summary: false })) as {
      studio: { sessions: Array<{ scanning: boolean; scannedInstances?: number }> };
    };
    expect(status.studio.sessions[0]).toMatchObject({ scanning: true, scannedInstances: 42 });
    useStudioSessionsStore.setState({ sessions: [], selectedSessionId: null });
  });
});

it('deduplicates failed permission targets and resumes files that still need mesh bounds', async () => {
  const jobId = '68c62c9c-d841-4cb5-91ae-1cef9d51f507';
  const grantPermissions = { enabled: true, subjectType: 'Group', ids: ['77'] };
  const permission = { status: 'failed' };
  const mesh = { path: '/part.obj', name: 'Part' };
  vi.mocked(invoke).mockResolvedValueOnce([
    {
      id: jobId,
      account: { id: '42' },
      config: {
        kind: 'publish',
        publishFiles: [mesh, { path: '/a.png' }, { path: '/copy.png' }, { path: '/ok.png' }],
        grantPermissions,
        normalizeCenter: true,
        groupId: '88',
      },
      assetResults: [
        { id: mesh.path, success: false, meshId: '9', permission, meshMetadataError: 'Pending' },
        { id: '/a.png', success: false, imageId: '5', permission },
        { id: '/copy.png', success: false, imageId: '5', permission },
        { id: '/ok.png', success: true, imageId: '6' },
      ],
    },
  ]);
  const run = vi.spyOn(spoofer, 'runAssetAction').mockResolvedValue({ jobId: 'retry', assets: 2 });
  await handlers.retry_failed({ jobId });
  expect(run).toHaveBeenCalledExactlyOnceWith({
    files: [mesh],
    assetIds: ['5'],
    profile: '42',
    groupId: '88',
    normalizeCenter: true,
    grantPermissions,
  });
});

it('never substitutes current recipients for missing historical permission targets', async () => {
  const jobId = '68c62c9c-d841-4cb5-91ae-1cef9d51f507';
  vi.mocked(invoke).mockResolvedValueOnce([
    {
      id: jobId,
      config: { kind: 'publish', publishFiles: [{ path: '/a.png' }] },
      assetResults: [
        { id: '/a.png', success: false, imageId: '5', permission: { status: 'failed' } },
      ],
    },
  ]);
  const run = vi.spyOn(spoofer, 'runAssetAction');
  await expect(handlers.retry_failed({ jobId })).rejects.toThrow('permission recipients');
  expect(run).not.toHaveBeenCalled();
});
