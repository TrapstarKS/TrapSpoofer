import type { SpooferAssetResult } from '../types/tauriEvents';

type Job = Record<string, unknown>;

export function meshSummary(
  assets: Pick<SpooferAssetResult, 'type' | 'meshVersion' | 'warnings'>[],
) {
  const byMeshVersion: Record<string, number> = {};
  let meshesWithWarnings = 0;
  let hasMesh = false;
  for (const { type, meshVersion, warnings } of assets) {
    if (type !== 'Mesh' && type !== 'mesh') continue;
    hasMesh = true;
    if (meshVersion) byMeshVersion[meshVersion] = (byMeshVersion[meshVersion] ?? 0) + 1;
    if (warnings?.length) meshesWithWarnings++;
  }
  return hasMesh ? { byMeshVersion, meshesWithWarnings } : {};
}

export function jobCounts(assets: SpooferAssetResult[], total = assets.length) {
  const counts = {
    total,
    completed: 0,
    failed: 0,
    skipped: 0,
    cancelled: 0,
    pending: 0,
    moderation: { approved: 0, pending: 0, rejected: 0 },
    permission: { granted: 0, failed: 0, rate_limited: 0, not_requested: 0 },
  };
  for (const asset of assets) {
    if (asset.cancelled) counts.cancelled++;
    else if (asset.skipped) counts.skipped++;
    else if (
      asset.success === false ||
      asset.moderation === 'rejected' ||
      asset.permission?.status === 'failed'
    )
      counts.failed++;
    else if (asset.success === true) counts.completed++;
    if (asset.moderation) counts.moderation[asset.moderation]++;
    if (asset.permission?.code === 'RATE_LIMITED') counts.permission.rate_limited++;
    else if (asset.permission) counts.permission[asset.permission.status]++;
  }
  counts.pending = Math.max(
    0,
    total - counts.completed - counts.failed - counts.skipped - counts.cancelled,
  );
  return counts;
}

export function jobFailures(assets: SpooferAssetResult[]) {
  return assets
    .filter(
      (asset) =>
        (asset.success === false && !asset.skipped && !asset.cancelled) ||
        asset.permission?.status === 'failed' ||
        asset.moderation === 'rejected',
    )
    .map((asset) => ({
      id: asset.id,
      code: asset.permission?.code,
      retryAfterSeconds: asset.permission?.retryAfterSeconds,
      reason:
        asset.errorReason ||
        asset.reason ||
        asset.permission?.reason ||
        (asset.moderation === 'rejected' ? 'Moderation rejected' : 'Failed'),
    }));
}

const REJECTED_TEXT = /moderat|inappropriate|rejected|violat/i;

/** Moderation rejections with what's needed to find the offending source. */
export function jobRejections(assets: SpooferAssetResult[]) {
  return assets
    .filter(
      (asset) =>
        asset.moderation === 'rejected' ||
        (asset.success === false && REJECTED_TEXT.test(asset.errorReason ?? asset.reason ?? '')),
    )
    .map((asset) => ({
      assetId: asset.assetId ?? asset.newId,
      type: asset.type ?? asset.assetType,
      source: asset.path ?? asset.localPath,
      originalId: asset.path ? undefined : asset.id,
      name: asset.name,
      sha256: asset.sha256,
      code: 'MODERATION_REJECTED',
      robloxText: asset.moderationText ?? asset.errorReason ?? asset.reason,
    }));
}

export function historicalJob(job: Job) {
  const assets = (job.assetResults ?? []) as SpooferAssetResult[];
  const failed =
    job.status === 'errored' ||
    job.status === 'failed' ||
    job.status === 'partially_finished' ||
    jobFailures(assets).length > 0;
  return {
    id: job.id,
    jobId: job.id,
    running: false,
    done: true,
    status: failed
      ? 'failed'
      : job.status === 'cancelled'
        ? 'cancelled'
        : job.status === 'partial'
          ? 'partial'
          : 'finished',
    ...((job.config as { kind?: string } | undefined)?.kind === 'scene_bundle'
      ? {
          ...(job.bundle as Record<string, unknown>),
          kind: 'scene_bundle',
          manifestPath: job.manifestPath,
        }
      : {}),
    progress: 100,
    current: assets.length,
    total: assets.length,
    assets,
    error: job.error,
    startTime: job.startTime,
    endTime: job.endTime,
    durationMs: job.durationMs,
    account: job.account,
    group: job.group,
    pathMappings: Object.fromEntries(
      assets
        .filter(
          (asset) =>
            asset.success &&
            asset.moderation !== 'rejected' &&
            asset.path &&
            (asset.meshId ?? asset.imageId ?? asset.newId),
        )
        .map((asset) => [
          asset.path,
          `rbxassetid://${asset.meshId ?? asset.imageId ?? asset.newId}`,
        ]),
    ),
  };
}

export function jobResponse(
  job: Job,
  options: { summary?: boolean; includeMappings?: boolean } = {},
) {
  const assets = (job.assets ?? []) as SpooferAssetResult[];
  const counts = jobCounts(assets, Number(job.total ?? assets.length));
  const meshes = meshSummary(assets);
  const failures = jobFailures(assets);
  if (job.error && failures.length === 0)
    failures.push({
      id: undefined,
      code: undefined,
      retryAfterSeconds: undefined,
      reason:
        typeof job.error === 'object' && job.error !== null && 'message' in job.error
          ? String(job.error.message)
          : String(job.error),
    });
  const rejected = jobRejections(assets);
  const partial = counts.completed > 0 && (counts.failed > 0 || counts.cancelled > 0);
  if (options.summary)
    return {
      jobId: job.jobId,
      status: job.status,
      running: job.running,
      done: job.done,
      counts,
      ...meshes,
      failures,
      rejected,
      partial: job.status === 'partial' || partial,
      ...(job.manifestPath
        ? {
            manifestPath: job.manifestPath,
            complete: job.complete,
            missingAssets: job.missingAssets,
            instanceCount: job.instanceCount,
          }
        : {}),
    };
  const { mappings: _mappings, assetResults: _assetResults, ...scoped } = job;
  return {
    ...scoped,
    partial: job.status === 'partial' || partial,
    counts,
    ...meshes,
    failures,
    rejected,
    ...(options.includeMappings
      ? {
          mappings: Object.fromEntries(
            assets
              .filter(
                (asset) =>
                  asset.success &&
                  asset.moderation !== 'rejected' &&
                  !asset.cancelled &&
                  asset.id &&
                  (asset.meshId ?? asset.imageId ?? asset.newId),
              )
              .map((asset) => [asset.id, asset.meshId ?? asset.imageId ?? asset.newId]),
          ),
        }
      : {}),
  };
}

export function historyResponse(job: Job, summary = true) {
  const view = historicalJob(job);
  const compact = jobResponse(view, { summary: true });
  if (summary) return compact;
  return {
    ...compact,
    id: view.id,
    startTime: view.startTime,
    endTime: view.endTime,
    durationMs: view.durationMs,
    account: view.account,
    group: view.group,
  };
}
