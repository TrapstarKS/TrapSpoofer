import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { DEFAULT_APP_CONFIG, useConfigStore } from '../stores/configStore';
import { useSessionStore } from '../stores/sessionStore';
import { useSpooferStore } from '../stores/spooferStore';
import { useStudioSessionsStore } from '../stores/studioSessionsStore';
import { useUpdaterStore } from '../stores/updaterStore';
import { getStudioPlaceIdFallback } from '../utils/apiClient';
import { profileUploadAuth, resolveUploadAuth, uploadAuthNoticeKey } from '../utils/uploadAuth';
import { getActiveTarget, runAssetAction, runSpoof } from './spoofer';

vi.mock('../utils/tauriRuntime', () => ({ isTauriRuntime: () => true }));
vi.mock('../utils/apiClient', () => ({ getStudioPlaceIdFallback: vi.fn().mockResolvedValue('') }));

describe('upload authentication selection', () => {
  it.each(['none', '222'])('accepts no keys for destination %s', (groupId) => {
    expect(resolveUploadAuth({ groupId, apiKey: '  ', groupApiKey: '' })).toEqual({
      method: 'session',
      apiKey: '',
      isGroup: groupId !== 'none',
    });
  });

  it('keeps group keys out of personal publication and prefers them for group publication', () => {
    const keys = { apiKey: 'personal-fixture', groupApiKey: 'group-fixture' };
    expect(resolveUploadAuth({ ...keys, groupId: 'none' }).method).toBe('personal_key');
    expect(resolveUploadAuth({ ...keys, groupId: '222' }).method).toBe('group_key');
    expect(resolveUploadAuth({ groupApiKey: keys.groupApiKey, groupId: 'none' }).apiKey).toBe('');
  });

  it('identifies personal-key fallback for groups and permits explicit session use', () => {
    const auth = resolveUploadAuth({ apiKey: 'personal-fixture', groupId: '222' });
    expect(uploadAuthNoticeKey(auth)).toBe('personalKeyForGroup');
    expect(
      resolveUploadAuth({
        apiKey: 'personal-fixture',
        groupApiKey: 'group-fixture',
        groupId: '222',
        mode: 'session',
      }),
    ).toEqual({
      method: 'session',
      apiKey: '',
      isGroup: true,
    });
  });

  it('does not borrow the active account key for another profile', () => {
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.spoofing.selectedUser = '111';
    config.spoofing.apiKey = 'other-account-fixture';
    expect(profileUploadAuth(config, {}, '333').apiKey).toBe('');
  });

  it('does not revive a cleared key from the active copy while profile changes are saving', () => {
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.spoofing.selectedUser = '111';
    config.spoofing.apiKey = 'old-personal';
    config.spoofing.groupApiKey = 'old-group';
    const secrets = { '111': { apiKey: '', groupApiKey: '' } };
    expect(profileUploadAuth(config, secrets, '111', '222').method).toBe('session');
  });

  it('does not read saved keys in session mode', () => {
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.accounts = [
      {
        id: '111',
        name: 'Fixture',
        isDownloader: true,
        isUploader: false,
        uploadAuthMode: 'session',
      },
    ];
    const read = vi.fn(() => 'saved');
    const keys = {
      get apiKey() {
        return read();
      },
      get groupApiKey() {
        return read();
      },
    };
    expect(profileUploadAuth(config, { '111': keys }, '111', '222').apiKey).toBe('');
    expect(read).not.toHaveBeenCalled();
  });

  it('never resolves the empty selection or an active legacy ID as a keyed profile name', () => {
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.accounts = [
      { id: '123', name: 'none', isDownloader: true, isUploader: true },
      { id: '456', name: '789', isDownloader: true, isUploader: true },
    ];
    useConfigStore.setState({
      config,
      accountSecrets: { '123': { apiKey: 'saved' }, '456': { apiKey: 'saved' } },
    });
    expect(getActiveTarget({ profile: 'none' })).toMatchObject({ userId: 'none', apiKey: '' });
    useConfigStore.getState().updateConfig('spoofing', 'selectedUser', '789');
    expect(getActiveTarget({ profile: '789' })).toMatchObject({ userId: '789', apiKey: '' });
  });
});

describe('upload job authentication', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    const config = structuredClone(DEFAULT_APP_CONFIG);
    config.accounts = [
      { id: '111', name: 'Fixture', isDownloader: true, isUploader: false, cookieValidated: true },
    ];
    config.spoofing.selectedUser = '111';
    config.spoofing.cookie = 's'.repeat(60);
    useConfigStore.setState({
      config,
      accountSecrets: { '111': { cookie: config.spoofing.cookie } },
      secretsLoaded: true,
      secretsLoadFailed: false,
      importingStudioAccounts: false,
    });
    useSpooferStore.setState({
      isPreparingJob: false,
      isSpoofing: false,
      isReplacing: false,
      isScanningStudio: false,
      assetForcePlaceIds: {},
      lastReplacements: {},
    });
    useSessionStore.getState().clear();
    useStudioSessionsStore.setState({ sessions: [], selectedSessionId: null });
    useUpdaterStore.setState({ status: 'idle' });
    vi.mocked(invoke).mockImplementation(async (command) =>
      command === 'get_authenticated_user_id' ? '111' : null,
    );
    vi.mocked(getStudioPlaceIdFallback).mockResolvedValue('');
  });

  it.each([true, false])(
    'passes the same transfer settings to all job types with concurrent uploads set to %s',
    async (concurrent) => {
      useConfigStore.getState().updateCategory('advanced', {
        concurrentSpoofing: concurrent,
        concurrentDownloading: !concurrent,
        maxConcurrency: 7,
        maxDownloadConcurrency: 3,
        operationPollIntervalMs: 470,
        proxyUrl: 'http://localhost:8080',
      });
      const jobs = [
        () => runSpoof({ assetIds: ['12345678'] }),
        () => runSpoof({ assetIds: ['12345678'], downloadOnly: true }),
        () => runAssetAction({ files: [{ path: '/mesh.obj' }] }),
        () =>
          runAssetAction({
            assetIds: ['12345678'],
            grantPermissions: { enabled: true, subjectType: 'Universe', ids: ['98765'] },
          }),
      ];
      for (const start of jobs) {
        await start();
        expect(invoke).toHaveBeenLastCalledWith('run_spoofer_action', {
          data: expect.objectContaining({
            concurrent,
            concurrentDownloading: !concurrent,
            maxConcurrency: 7,
            maxDownloadConcurrency: 3,
            operationPollIntervalMs: 470,
            proxyUrl: 'http://localhost:8080',
          }),
        });
        useSpooferStore.setState({ isSpoofing: false, activeSpooferJobId: null });
      }
      expect(
        vi.mocked(invoke).mock.calls.filter(([name]) => name === 'run_spoofer_action'),
      ).toHaveLength(jobs.length);
    },
  );

  it('initializes a large queue in one update with all assets and permission tasks', async () => {
    const assetIds = Array.from({ length: 500 }, (_, index) => String(1000000 + index));
    const sizes: number[] = [];
    const unsubscribe = useSpooferStore.subscribe((state, previous) => {
      if (state.assetStatuses !== previous.assetStatuses) {
        sizes.push(Object.keys(state.assetStatuses).length);
      }
    });
    try {
      const result = await runSpoof({
        assetIds,
        grantPermissions: { enabled: true, subjectType: 'Universe', ids: ['98765'] },
        permissionAssetIds: ['12345678', '12345678', assetIds[0]],
      });
      expect(result).toMatchObject({ ok: true, count: 501 });
    } finally {
      unsubscribe();
    }
    expect(sizes).toEqual([501]);
    expect(useSpooferStore.getState()).toMatchObject({
      spoofTotalCount: 501,
      assetMetadataMap: {
        '12345678': { type: 'permission' },
        [assetIds[0]]: { type: 'animation' },
      },
      assetStatuses: { '12345678': { stage: 'queued' }, [assetIds[499]]: { stage: 'queued' } },
    });
  });

  it.each(['none', '222'])(
    'launches destination %s through the session branch without key prevalidation',
    async (groupId) => {
      useConfigStore.getState().updateConfig('spoofing', 'selectedGroup', groupId);
      const result = await runSpoof({ assetIds: ['12345678'] });
      expect(result.ok).toBe(true);
      expect(invoke).toHaveBeenCalledWith(
        'run_spoofer_action',
        expect.objectContaining({
          data: expect.objectContaining({
            apiKey: '',
            groupId: groupId === 'none' ? null : groupId,
            account: expect.objectContaining({ id: '111' }),
          }),
        }),
      );
      expect(vi.mocked(invoke).mock.calls.map(([command]) => command)).toEqual([
        'get_authenticated_user_id',
        'run_spoofer_action',
      ]);
    },
  );

  it('rejects an expired or mismatched session even when a previous check succeeded', async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error('Expired')).mockResolvedValueOnce('222');
    for (let attempt = 0; attempt < 2; attempt++) {
      await expect(runSpoof({ assetIds: ['12345678'] })).resolves.toMatchObject({
        ok: false,
        reason: 'bad_cookie',
      });
    }
    expect(vi.mocked(invoke).mock.calls.map(([command]) => command)).toEqual([
      'get_authenticated_user_id',
      'get_authenticated_user_id',
    ]);
  });

  it('checks quota and uploads with the requested session even if the active profile has a key', async () => {
    const cookie = 'b'.repeat(60);
    useConfigStore.setState(({ config }) => ({
      config: {
        ...config,
        accounts: [
          { ...config.accounts[0], name: '222' },
          { ...config.accounts[0], id: '222', uploadAuthMode: 'session' },
        ],
      },
      accountSecrets: {
        '111': { cookie: config.spoofing.cookie, apiKey: 'other-profile-key' },
        '222': { cookie, apiKey: 'saved-personal', groupApiKey: 'saved-group' },
      },
    }));
    vi.mocked(invoke).mockResolvedValueOnce('222');
    const result = await runSpoof({
      profile: '222',
      groupId: '333',
      assetIds: ['12345678'],
      assetTypes: { '12345678': 'audio' },
    });
    expect(result.ok).toBe(true);
    expect(invoke).toHaveBeenNthCalledWith(1, 'get_authenticated_user_id', { cookie });
    expect(invoke).toHaveBeenNthCalledWith(2, 'fetch_audio_quota', { cookie, autoDetect: false });
    expect(invoke).toHaveBeenNthCalledWith(3, 'run_spoofer_action', {
      data: expect.objectContaining({ cookie, apiKey: '', groupId: '333' }),
    });
  });

  it('download-only isolates explicit Studio context and disables every publication option', async () => {
    useConfigStore.getState().updateConfig('general', 'autoApplyResults', true);
    useConfigStore.getState().updateConfig('permissions', 'enabled', true);
    useSessionStore.setState({
      source: { kind: 'file', label: 'Other place', scannedAt: Date.now(), placeId: '99999' },
    });
    useSpooferStore.setState({
      assetForcePlaceIds: { '9007199254740993': '88888' },
      lastReplacements: { '9007199254740993': '77777' },
    });
    vi.mocked(getStudioPlaceIdFallback).mockResolvedValue('11111');
    const result = await runSpoof({
      assetIds: ['9007199254740993'],
      downloadOnly: true,
      studioSessionId: 'chosen',
      downloadPath: '/tmp/export',
      overwriteDownloads: false,
      openDownloadFolder: false,
    });
    expect(result.ok).toBe(true);
    expect(invoke).not.toHaveBeenCalledWith('get_authenticated_user_id', expect.anything());
    expect(getStudioPlaceIdFallback).toHaveBeenCalledExactlyOnceWith('chosen');
    expect(invoke).toHaveBeenCalledWith('run_spoofer_action', {
      data: expect.objectContaining({
        uploadTypes: ['download'],
        apiKey: '',
        skipOwned: false,
        skipExistingReplacements: false,
        grantPermissions: { enabled: false, subjectType: 'Universe', ids: [] },
        permissionAssetIds: undefined,
        forcePlaceIds: '11111',
        assetForcePlaceIds: null,
        downloadPath: '/tmp/export',
        openDownloadFolder: false,
      }),
    });
    expect(useSpooferStore.getState().jobTarget).toMatchObject({
      kind: 'download',
      autoApply: false,
      studioSessionId: 'chosen',
    });
  });

  it('uses session mode with saved rejected keys without erasing or sending them', async () => {
    useConfigStore.setState((state) => ({
      config: {
        ...state.config,
        accounts: state.config.accounts.map((account) => ({
          ...account,
          uploadAuthMode: 'session' as const,
          apiKeyValidated: false,
        })),
      },
      accountSecrets: {
        '111': {
          cookie: 's'.repeat(60),
          apiKey: 'saved-personal-fixture',
          groupApiKey: 'saved-group-fixture',
        },
      },
    }));
    expect(getActiveTarget().uploadAuthMethod).toBe('session');
    expect((await runSpoof({ assetIds: ['12345678'] })).ok).toBe(true);
    expect(useSpooferStore.getState().jobTarget?.apiKey).toBe('');
    expect(useConfigStore.getState().accountSecrets['111'].apiKey).toBe('saved-personal-fixture');
    expect(
      vi
        .mocked(invoke)
        .mock.calls.some(([command]) => command === 'detect_opencloud_api_key_owner'),
    ).toBe(false);
  });

  it.each([
    {
      sourceName: 'Studio source',
      source: {
        kind: 'studio' as const,
        label: 'A',
        studioSessionId: 'window-a',
        placeId: null,
        scannedAt: 1,
      },
    },
    {
      sourceName: 'manual source',
      source: {
        kind: 'manual' as const,
        label: 'IDs',
        placeId: null,
        scannedAt: 1,
      },
    },
  ])(
    'keeps window A for place fallback with $sourceName when selection changes during preparation',
    async ({ source }) => {
      useStudioSessionsStore.setState({
        selectedSessionId: 'window-a',
        sessions: [
          {
            sessionId: 'window-a',
            synced: true,
            studioPlaceId: '11111111',
            studioPlaceName: 'A',
            scanStatus: null,
          },
          {
            sessionId: 'window-b',
            synced: true,
            studioPlaceId: '22222222',
            studioPlaceName: 'B',
            scanStatus: null,
          },
        ],
      });
      useSessionStore.getState().setSource(source, []);
      vi.mocked(getStudioPlaceIdFallback).mockImplementation(async (sessionId) => {
        const resolvedSessionId = sessionId ?? useStudioSessionsStore.getState().selectedSessionId;
        return resolvedSessionId === 'window-a' ? '11111111' : '22222222';
      });

      let resolveProfile!: (id: string) => void;
      vi.mocked(invoke).mockReturnValueOnce(
        new Promise((resolve) => {
          resolveProfile = resolve;
        }),
      );

      const running = runSpoof({ assetIds: ['12345678'] });
      expect(invoke).toHaveBeenCalledWith('get_authenticated_user_id', expect.anything());
      useStudioSessionsStore.setState({ selectedSessionId: 'window-b' });
      resolveProfile('111');

      await expect(running).resolves.toMatchObject({ ok: true });
      expect(getStudioPlaceIdFallback).toHaveBeenCalledWith('window-a');
      expect(useSpooferStore.getState().jobTarget?.studioSessionId).toBe('window-a');
      expect(invoke).toHaveBeenCalledWith(
        'run_spoofer_action',
        expect.objectContaining({
          data: expect.objectContaining({ forcePlaceIds: '11111111' }),
        }),
      );
    },
  );

  it('reports an explicitly selected rejected key with guidance instead of changing authentication silently', async () => {
    useConfigStore.setState({
      accountSecrets: { '111': { cookie: 's'.repeat(60), apiKey: 'invalid-key-fixture' } },
    });
    vi.mocked(invoke)
      .mockResolvedValueOnce('111')
      .mockResolvedValueOnce({ ok: false, message: 'Invalid API key' });
    const result = await runSpoof({ assetIds: ['12345678'] });
    expect(result).toMatchObject({ ok: false, reason: 'bad_api_key' });
    expect(vi.mocked(invoke).mock.calls.some(([command]) => command === 'run_spoofer_action')).toBe(
      false,
    );
    expect(useSpooferStore.getState().isPreparingJob).toBe(false);
  });
});
