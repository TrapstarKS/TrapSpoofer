import { invoke } from '@tauri-apps/api/core';
import { beforeEach, expect, it, vi } from 'vitest';

import * as spoofer from '../services/spoofer';
import { useSpooferStore } from '../stores/spooferStore';
import { sceneBundleJob, startSceneBundle } from './sceneBundle';

beforeEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  useSpooferStore.setState({ isPreparingJob: false, isSpoofing: false, isReplacing: false });
});

it('streams duplicate names and rotated dimensions without losing identity, and reports missing downloads', async () => {
  const records = [
    { id: '1', name: 'Map', className: 'Folder', assetReferences: [] },
    {
      id: '2',
      name: 'Map',
      className: 'MeshPart',
      parentId: '1',
      worldCFrame: [1, 2, 3, 0, -1, 0, 1, 0, 0, 0, 0, 1],
      size: [2, 3, 4],
      assetReferences: [
        { property: 'MeshContent', assetId: '9007199254740993' },
        { property: 'TextureID', assetId: '99999' },
      ],
    },
  ];
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === 'begin_scene_bundle') return { manifestPath: '/tmp/bundle/manifest.json' };
    if (command === 'begin_scene_export') return { exportId: 'capture' };
    if (command === 'read_scene_export')
      return { records, done: true, rootIds: ['1'], metadata: { consistent: true } };
    return null;
  });
  const launch = vi
    .spyOn(spoofer, 'runSpoof')
    .mockResolvedValue({ ok: true, count: 2, warnings: [] });
  vi.spyOn(spoofer, 'waitForJob').mockResolvedValue(true);
  const start = await startSceneBundle({
    sessionId: 'chosen',
    outputDir: '/tmp/bundle',
    rootPaths: ['Workspace.Map'],
    includeLighting: true,
    includeMaterialVariants: true,
    downloadAssets: true,
  });
  vi.spyOn(spoofer, 'jobSnapshot').mockReturnValue({
    jobId: start.jobId,
    running: false,
    current: 2,
    assets: [
      { assetId: '9007199254740993', id: '9007199254740993', status: 'downloaded', success: true },
      { assetId: '99999', id: '99999', status: 'error', success: false, error: 'not accessible' },
    ],
  } as ReturnType<typeof spoofer.jobSnapshot>);
  const result = await sceneBundleJob(start.jobId, 1000);
  expect(result).toMatchObject({
    status: 'partial',
    done: true,
    complete: false,
    instanceCount: 2,
    missingAssets: ['99999'],
  });
  expect(launch).toHaveBeenCalledWith(
    expect.objectContaining({
      downloadOnly: true,
      assetIds: expect.arrayContaining(['9007199254740993', '99999']),
      studioSessionId: 'chosen',
      openDownloadFolder: false,
    }),
  );
  expect(invoke).toHaveBeenCalledWith('append_scene_bundle', {
    jobId: start.jobId,
    sessionId: 'chosen',
    page: 0,
    records,
  });
  expect(invoke).toHaveBeenCalledWith(
    'finish_scene_bundle',
    expect.objectContaining({
      metadata: expect.objectContaining({
        complete: false,
        rootIds: ['1'],
        missingAssets: ['99999'],
      }),
    }),
  );
});

it('never claims a capture with unreadable properties or local-only assets is complete', async () => {
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === 'begin_scene_bundle') return { manifestPath: '/tmp/bundle2/manifest.json' };
    if (command === 'begin_scene_export') return { exportId: 'capture2' };
    if (command === 'read_scene_export')
      return {
        records: [
          {
            id: '1',
            assetReferences: [{ property: 'Texture', uri: 'rbxasset://textures/builtin.png' }],
          },
        ],
        done: true,
        metadata: { consistent: true, unreadablePropertyCount: 1 },
      };
    return null;
  });
  const launch = vi.spyOn(spoofer, 'runSpoof');
  const start = await startSceneBundle({
    sessionId: 'chosen',
    outputDir: '/tmp/bundle2',
    rootPaths: ['Workspace'],
    includeLighting: true,
    includeMaterialVariants: true,
    downloadAssets: false,
  });
  expect(await sceneBundleJob(start.jobId, 1000)).toMatchObject({
    status: 'partial',
    complete: false,
    unresolvedAssets: [{ instanceId: '1', uri: 'rbxasset://textures/builtin.png' }],
  });
  expect(launch).not.toHaveBeenCalled();
});

it('cancels the chosen capture while retaining the page already written', async () => {
  let reads = 0;
  let release: ((page: unknown) => void) | undefined;
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === 'begin_scene_bundle') return { manifestPath: '/tmp/cancel/manifest.json' };
    if (command === 'begin_scene_export') return { exportId: 'cancel-capture' };
    if (command === 'read_scene_export') {
      if (reads++ === 0) return { records: [{ id: 'retained' }], nextCursor: '1', done: false };
      return new Promise((resolve) => {
        release = resolve;
      });
    }
    if (command === 'cancel_scene_export') release?.({ records: [], done: true });
    return null;
  });
  const start = await startSceneBundle({
    sessionId: 'chosen',
    outputDir: '/tmp/cancel',
    rootPaths: ['Workspace'],
    includeLighting: false,
    includeMaterialVariants: false,
    downloadAssets: true,
  });
  await vi.waitFor(() => expect(release).toBeTypeOf('function'));
  const { cancelSceneBundle } = await import('./sceneBundle');
  expect(await cancelSceneBundle(start.jobId)).toMatchObject({ cancelled: true });
  expect(await sceneBundleJob(start.jobId, 1000)).toMatchObject({
    status: 'cancelled',
    complete: false,
    instanceCount: 1,
  });
  expect(invoke).toHaveBeenCalledWith(
    'append_scene_bundle',
    expect.objectContaining({ records: [{ id: 'retained' }] }),
  );
  expect(invoke).toHaveBeenCalledWith(
    'finish_scene_bundle',
    expect.objectContaining({
      metadata: expect.objectContaining({ status: 'cancelled', instanceCount: 1 }),
    }),
  );
});
