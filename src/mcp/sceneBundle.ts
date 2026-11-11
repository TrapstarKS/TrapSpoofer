import { invoke } from '@tauri-apps/api/core';

import * as spoofer from '../services/spoofer';
import { useSpooferStore } from '../stores/spooferStore';
import type { SpooferAssetResult } from '../types/tauriEvents';
import { classifyError, McpError } from './errors';

export interface SceneBundleInput {
  sessionId: string;
  outputDir: string;
  rootPaths?: string[];
  roots?: Array<{ id?: string; path?: string; className?: string; ordinal?: number }>;
  includeLighting: boolean;
  includeMaterialVariants: boolean;
  downloadAssets: boolean;
}

interface ScenePage {
  records?: Array<Record<string, unknown>>;
  nextCursor?: string;
  done: boolean;
  progress?: unknown;
  rootIds?: string[];
  metadata?: Record<string, unknown>;
  error?: string;
}

interface BundleJob {
  jobId: string;
  sessionId: string;
  manifestPath: string;
  kind: 'scene_bundle';
  status: 'queued' | 'capturing' | 'downloading' | 'finished' | 'partial' | 'failed' | 'cancelled';
  running: boolean;
  done: boolean;
  complete: boolean;
  progress: number;
  total: number;
  current: number;
  instanceCount: number;
  assets: SpooferAssetResult[];
  missingAssets: string[];
  unsupportedGeometry: Array<{ id: unknown; className: unknown; reason: unknown }>;
  unresolvedAssets: Array<{ instanceId: unknown; property?: string; uri: string }>;
  error?: ReturnType<typeof classifyError>;
  exportId?: string;
  cancelRequested: boolean;
  completion: Promise<void>;
}

const jobs = new Map<string, BundleJob>();
let preparing = false;
const delay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function publicJob(job: BundleJob) {
  const { completion: _completion, cancelRequested: _cancel, exportId: _export, ...view } = job;
  if (job.status === 'downloading') {
    const current = spoofer.jobSnapshot();
    if (current.jobId === job.jobId) {
      return {
        ...view,
        progress: 50 + current.progress / 2,
        assets: current.assets,
        total: current.total,
        current: current.current,
      };
    }
  }
  return { ...view, assets: [...job.assets], missingAssets: [...job.missingAssets] };
}

export function activeSceneBundle() {
  return [...jobs.values()].find((job) => job.running);
}

export async function sceneBundleJob(jobId?: string, waitMs = 0) {
  const job = jobId ? jobs.get(jobId) : activeSceneBundle();
  if (!job) return null;
  if (waitMs > 0 && job.running)
    await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, waitMs);
      void job.completion.finally(() => {
        clearTimeout(timer);
        resolve();
      });
    });
  return publicJob(job);
}

export async function cancelSceneBundle(jobId?: string) {
  const job = jobId ? jobs.get(jobId) : activeSceneBundle();
  if (!job) return null;
  if (!job.running) return { cancelled: false, jobId: job.jobId };
  job.cancelRequested = true;
  if (job.exportId)
    await invoke('cancel_scene_export', { sessionId: job.sessionId, exportId: job.exportId }).catch(
      () => undefined,
    );
  if (spoofer.jobSnapshot().jobId === job.jobId) await spoofer.cancelJob();
  return { cancelled: true, jobId: job.jobId };
}

export async function startSceneBundle(input: SceneBundleInput) {
  const state = useSpooferStore.getState();
  if (
    preparing ||
    activeSceneBundle() ||
    state.isPreparingJob ||
    state.isSpoofing ||
    state.isReplacing
  ) {
    throw new McpError('STUDIO_BUSY', 'A job is already running.');
  }
  preparing = true;
  try {
    const jobId = crypto.randomUUID();
    const writer = await invoke<{ manifestPath: string }>('begin_scene_bundle', {
      outputDir: input.outputDir,
      jobId,
      sessionId: input.sessionId,
    });
    const job: BundleJob = {
      jobId,
      sessionId: input.sessionId,
      manifestPath: writer.manifestPath,
      kind: 'scene_bundle',
      status: 'queued',
      running: true,
      done: false,
      complete: false,
      progress: 0,
      total: 0,
      current: 0,
      instanceCount: 0,
      assets: [],
      missingAssets: [],
      unsupportedGeometry: [],
      unresolvedAssets: [],
      cancelRequested: false,
      completion: Promise.resolve(),
    };
    jobs.set(jobId, job);
    for (const [id, old] of jobs) if (jobs.size > 50 && !old.running) jobs.delete(id);
    job.completion = runSceneBundle(job, input);
    return {
      started: true,
      jobId,
      manifestPath: job.manifestPath,
      sessionId: input.sessionId,
      next: 'Call get_job with jobId to follow capture and downloads.',
    };
  } finally {
    preparing = false;
  }
}

async function runSceneBundle(job: BundleJob, input: SceneBundleInput) {
  let metadata: Record<string, unknown> = {};
  let rootIds: string[] = [];
  const assetTypes: Record<string, string> = {};
  try {
    job.status = 'capturing';
    const capture = await invoke<{ exportId: string }>('begin_scene_export', {
      sessionId: input.sessionId,
      rootPaths: input.rootPaths,
      roots: input.roots,
      includeLighting: input.includeLighting,
      includeMaterialVariants: input.includeMaterialVariants,
    });
    job.exportId = capture.exportId;
    let cursor: string | undefined;
    let pageIndex = 0;
    let lastActivity = Date.now();
    let lastProgress: string | undefined;
    while (!job.cancelRequested) {
      const page = await invoke<ScenePage>('read_scene_export', {
        sessionId: input.sessionId,
        exportId: capture.exportId,
        cursor,
      });
      if (page.error) throw new Error(page.error);
      const progress = JSON.stringify(page.progress);
      if (progress !== lastProgress || page.records?.length) lastActivity = Date.now();
      lastProgress = progress;
      if (Date.now() - lastActivity > 180_000)
        throw new Error('Studio scene capture stopped reporting progress.');
      if (page.rootIds) rootIds = page.rootIds;
      if (page.metadata) metadata = { ...metadata, ...page.metadata };
      if (page.records?.length) {
        await invoke('append_scene_bundle', {
          jobId: job.jobId,
          sessionId: input.sessionId,
          page: pageIndex++,
          records: page.records,
        });
        job.instanceCount += page.records.length;
        for (const record of page.records) {
          const geometry = record.geometry as { status?: string; reason?: string } | undefined;
          if (geometry?.status === 'unsupported')
            job.unsupportedGeometry.push({
              id: record.id,
              className: record.className,
              reason: geometry.reason,
            });
          for (const ref of (record.assetReferences ?? []) as Array<{
            assetId?: string;
            property?: string;
            uri?: string;
          }>) {
            if (typeof ref.assetId !== 'string' || !/^[1-9]\d{0,19}$/.test(ref.assetId)) {
              if (ref.uri)
                job.unresolvedAssets.push({
                  instanceId: record.id,
                  property: ref.property,
                  uri: ref.uri,
                });
              continue;
            }
            assetTypes[ref.assetId] = /mesh/i.test(ref.property ?? '') ? 'mesh' : 'unknown';
          }
        }
        job.progress = Math.min(49, job.progress + 1);
      }
      cursor = page.nextCursor ?? cursor;
      if (page.done) break;
      if (!page.records?.length) await delay(250);
    }
    job.missingAssets = Object.keys(assetTypes);
    job.total = job.missingAssets.length;
    if (input.downloadAssets && job.total > 0 && !job.cancelRequested) {
      job.status = 'downloading';
      job.progress = 50;
      const result = await spoofer.runSpoof({
        jobId: job.jobId,
        assetIds: job.missingAssets,
        assetTypes,
        downloadOnly: true,
        downloadPath: input.outputDir,
        studioSessionId: input.sessionId,
        overwriteDownloads: false,
        openDownloadFolder: false,
      });
      if (!result.ok) throw new Error(result.message);
      if (job.cancelRequested) await spoofer.cancelJob();
      await spoofer.waitForJob(3_600_000, job.jobId);
      const snapshot = spoofer.jobSnapshot();
      if (snapshot.jobId !== job.jobId || snapshot.running)
        throw new Error('Asset download job did not finish.');
      job.assets = snapshot.assets;
      job.current = snapshot.current;
      const downloaded = new Set(
        job.assets
          .filter((asset) => asset.status === 'downloaded')
          .map((asset) => asset.assetId ?? asset.id),
      );
      job.missingAssets = Object.keys(assetTypes).filter((id) => !downloaded.has(id));
    }
    job.complete =
      !job.cancelRequested &&
      job.missingAssets.length === 0 &&
      job.unsupportedGeometry.length === 0 &&
      job.unresolvedAssets.length === 0 &&
      metadata.consistent === true &&
      !metadata.unreadablePropertyCount &&
      !metadata.unsupportedPropertyCount;
    job.status = job.cancelRequested ? 'cancelled' : job.complete ? 'finished' : 'partial';
  } catch (error) {
    job.error = classifyError(error);
    job.status = job.cancelRequested ? 'cancelled' : 'failed';
    job.missingAssets = Object.keys(assetTypes).filter(
      (id) => !job.assets.some((a) => (a.assetId ?? a.id) === id && a.status === 'downloaded'),
    );
  } finally {
    if (job.exportId)
      await invoke('cancel_scene_export', {
        sessionId: input.sessionId,
        exportId: job.exportId,
      }).catch(() => undefined);
    job.progress = 100;
    try {
      await invoke('finish_scene_bundle', {
        jobId: job.jobId,
        sessionId: input.sessionId,
        metadata: {
          ...metadata,
          jobId: job.jobId,
          rootIds,
          status: job.status,
          complete: job.complete,
          capturedAt: new Date().toISOString(),
          instanceCount: job.instanceCount,
          assets: job.assets,
          missingAssets: job.missingAssets,
          unsupportedGeometry: job.unsupportedGeometry,
          unresolvedAssets: job.unresolvedAssets,
          downloadAssets: input.downloadAssets,
          error: job.error,
        },
      });
    } catch (error) {
      job.error = classifyError(error);
      job.status = 'failed';
      job.complete = false;
    }
    job.running = false;
    job.done = true;
  }
}
