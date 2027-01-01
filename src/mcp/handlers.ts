/**
 * MCP tool implementations. The Rust server (src-tauri/src/mcp) owns the tool
 * catalogue and relays every call here through the `mcp://request` event.
 */
import { invoke } from '@tauri-apps/api/core';
import { z } from 'zod';

import { type SessionStatus, sessionStatus } from '../components/views/accounts/profileActions';
import {
  countByType,
  PUBLIC_NAME_OF,
  PUBLIC_TYPE_NAMES,
  type SpoofAssetType,
} from '../services/assets';
import * as spoofer from '../services/spoofer';
import * as studioAccounts from '../services/studioAccounts';
import { useConfigStore } from '../stores/configStore';
import { isOwnedBy, useSessionStore } from '../stores/sessionStore';
import { useSpooferStore } from '../stores/spooferStore';
import { type StudioSession, useStudioSessionsStore } from '../stores/studioSessionsStore';
import type { PublishFileInspection, SpooferJobStatus } from '../types/bindings';
import type { SpooferAssetResult } from '../types/tauriEvents';
import { loadCachedGroups, loadCachedUsers, normalizeId } from '../utils/robloxProfiles';
import { isTauriRuntime } from '../utils/tauriRuntime';
import { profileUploadAuth } from '../utils/uploadAuth';
import { classifyError, McpError } from './errors';
import { historicalJob, historyResponse, jobResponse, meshSummary } from './jobs';
import {
  activeSceneBundle,
  cancelSceneBundle,
  sceneBundleJob,
  startSceneBundle,
} from './sceneBundle';
import {
  configuredPermissions,
  getSettings,
  grantPermissionsSchema,
  idSchema,
  updateSettings,
} from './settings';

type Args = Record<string, unknown>;
type ProgressReporter = (current: number, total?: number, message?: string) => void;
export interface ToolContext {
  progress?: ProgressReporter;
}
type StudioScanStatus = NonNullable<StudioSession['scanStatus']>;
export type ToolHandler = (args: Args, ctx?: ToolContext) => Promise<unknown>;

const str = (v: unknown) => (typeof v === 'string' ? v : undefined);
const num = (v: unknown, fallback: number) =>
  typeof v === 'number' && Number.isFinite(v) ? v : fallback;

const outputDirectory = z
  .string()
  .min(1)
  .refine(
    (path) => /^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(path) && !path.split(/[\\/]/).includes('..'),
    'outputDir must be an absolute path without parent traversal',
  );

/** No asset changed stage for this long: treat the job as stuck. */
const STALL_SECONDS = 300;

async function jobHealth(running: boolean) {
  const backend = await invoke<SpooferJobStatus>('spoofer_job_status').catch(() => null);
  if (!backend?.jobId) return undefined;
  const stalled = !backend.paused && (backend.idleSeconds ?? 0) >= STALL_SECONDS;
  return {
    backendJobId: backend.jobId,
    idleSeconds: backend.idleSeconds,
    cancelRequested: backend.cancelled,
    stalled,
    hint: stalled
      ? 'No progress for over 5 minutes. Call cancel_job with force:true; completed assets are kept and retry_failed can resume the rest.'
      : running
        ? undefined
        : 'Backend still holds a job the UI finished; call cancel_job with force:true to free the slot.',
  };
}

async function requireExplicitStudio(sessionId: string) {
  const health = await invoke<{ sessionId?: string; synced?: boolean }>(
    'get_studio_health_status',
    { sessionId },
  );
  if (!health.synced || health.sessionId !== sessionId) {
    throw new McpError('STUDIO_TARGET_GONE', `Studio session ${sessionId} is not connected.`);
  }
}

function toTypes(value: unknown): SpoofAssetType[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const out = value
    .map((v) => PUBLIC_TYPE_NAMES[String(v)] ?? (String(v).toLowerCase() as SpoofAssetType))
    .filter((t): t is SpoofAssetType =>
      ['animation', 'audio', 'image', 'mesh', 'video'].includes(t),
    );
  return out.length ? out : undefined;
}

/**
 * Relays the plugin's scanned-instance count from the session store, which the
 * Studio connection hook already refreshes, so a scan adds no extra polling.
 */
function forwardScanProgress(sessionId: string | null, progress: ProgressReporter) {
  let lastScanned = -1;
  return useStudioSessionsStore.subscribe((state) => {
    const scan = state.sessions.find((session) => session.sessionId === sessionId)?.scanStatus;
    if (!scan?.scanning || scan.scanned === lastScanned) return;
    lastScanned = scan.scanned;
    const where = scan.current_service && !/^Pending/.test(scan.current_service);
    progress(
      scan.scanned,
      undefined,
      where
        ? `Scanned ${scan.scanned} instances (${scan.current_service})`
        : `Scanned ${scan.scanned} instances`,
    );
  });
}

function scanSummary() {
  const { source, assets, ownersLoading } = useSessionStore.getState();
  if (!source) return null;
  const counts = countByType(assets);
  const foreign = assets.filter((a) => spoofer.ownershipOf(a.id) !== true).length;
  return {
    source: source.kind,
    name: source.label,
    filePath: source.filePath ?? null,
    scannedAt: new Date(source.scannedAt).toISOString(),
    total: assets.length,
    needsSpoof: foreign,
    ownershipCheckPending: ownersLoading,
    byType: Object.fromEntries(
      Object.entries(counts).map(([type, count]) => [
        PUBLIC_NAME_OF[type as SpoofAssetType],
        count,
      ]),
    ),
  };
}

async function studioStatus() {
  const health = await invoke<{ sessions?: Array<Record<string, unknown>> }>(
    'get_studio_health_status',
  );
  const sessions = health.sessions ?? [];
  useStudioSessionsStore
    .getState()
    .updateSessions(sessions as unknown as import('../stores/studioSessionsStore').StudioSession[]);
  return {
    connected: sessions.some((session) => session.synced),
    selectedSessionId: useStudioSessionsStore.getState().selectedSessionId,
    sessions: sessions
      .filter((session) => session.synced)
      .map((session) => {
        const scan = session.scanStatus as StudioScanStatus | null | undefined;
        const scanning = Boolean(scan?.scanning);
        return {
          sessionId: session.sessionId,
          place: session.studioPlaceName,
          placeId: session.studioPlaceId,
          owner: { type: session.studioCreatorType ?? null, id: session.studioCreatorId ?? null },
          scanning,
          scannedInstances: scanning ? scan?.scanned : undefined,
          busy: session.pendingPatchId
            ? { operation: 'replace', forSeconds: session.busyForSeconds }
            : session.meshApplyPending
              ? { operation: 'mesh_apply' }
              : undefined,
        };
      }),
  };
}

/** Explicit session, else the preferred (job) one while still connected, else the selected one. */
async function resolveStudioTarget(explicit?: string, preferred?: string | null) {
  const status = await studioStatus();
  const connected = new Set(status.sessions.map((session) => session.sessionId as string));
  if (explicit) {
    if (!connected.has(explicit))
      throw new McpError('STUDIO_TARGET_GONE', `Studio session ${explicit} is not connected.`);
    selectStudioSession(explicit);
    return explicit;
  }
  if (preferred && connected.has(preferred)) return preferred;
  const selected = useStudioSessionsStore.getState().selectedSessionId;
  if (selected && connected.has(selected)) return selected;
  if (connected.size === 1) return [...connected][0]!;
  throw new McpError(
    'STUDIO_TARGET_GONE',
    connected.size
      ? 'Several Studio windows are open; pass studioSessionId.'
      : 'No Studio window is connected.',
  );
}

const replaceInputSchema = z
  .object({
    mappings: z.record(z.string(), z.unknown()).optional(),
    batchSize: z.number().int().min(1).max(500).optional(),
    timeoutSeconds: z.number().int().min(10).max(3600).optional(),
    studioSessionId: z.string().min(1).optional(),
    resume: z.boolean().optional(),
    dry_run: z.boolean().optional(),
  })
  .strict();

/** Mappings left by the last failed/timed-out batch run, for `replace_ids({resume:true})`. */
let pendingReplacement: {
  mappings: Record<string, string>;
  sessionId: string;
  animationMode?: spoofer.AnimationMode;
} | null = null;

async function replaceInBatches(
  mappings: Record<string, string>,
  options: {
    sessionId: string;
    batchSize?: number;
    timeoutSeconds?: number;
    animationMode?: spoofer.AnimationMode;
  },
  ctx?: ToolContext,
) {
  const advanced = useConfigStore.getState().config.advanced;
  const size = options.batchSize ?? advanced.replaceBatchSize;
  const deadline = Date.now() + (options.timeoutSeconds ?? advanced.replaceTimeoutSeconds) * 1000;
  const entries = Object.entries(mappings);
  const batches: Array<Array<[string, string]>> = [];
  for (let i = 0; i < entries.length; i += size) batches.push(entries.slice(i, i + size));
  const totals = {
    succeeded: 0,
    failed: 0,
    meshesSwapped: 0,
    texturesPreserved: 0,
    texturesLost: 0,
  };
  const report: Array<Record<string, unknown>> = [];
  let completed = 0;
  let error: ReturnType<typeof classifyError> | undefined;
  for (const [index, batch] of batches.entries()) {
    const remaining = deadline - Date.now();
    if (remaining <= 0) {
      error = classifyError(
        new McpError('STUDIO_TIMEOUT', 'Replacement timeout reached before every batch ran.'),
      );
      break;
    }
    ctx?.progress?.(index, batches.length, `Batch ${index + 1}/${batches.length}`);
    try {
      const result = await spoofer.applyStudioBatch(
        Object.fromEntries(batch),
        options.sessionId,
        options.animationMode,
        remaining,
      );
      for (const key of Object.keys(totals) as Array<keyof typeof totals>)
        totals[key] += Number(result?.[key] ?? 0);
      report.push({ batch: index + 1, mappings: batch.length, patches: result?.succeeded ?? 0 });
    } catch (caught) {
      if (/No matching assets were found/.test(String(caught))) {
        report.push({ batch: index + 1, mappings: batch.length, noOccurrence: true });
      } else {
        error = classifyError(caught);
        if (Date.now() >= deadline) error = { ...error, code: 'STUDIO_TIMEOUT', retryable: true };
        if (error.code !== 'STUDIO_BUSY')
          await invoke('cancel_studio_operation', { sessionId: options.sessionId }).catch(
            () => undefined,
          );
        report.push({ batch: index + 1, mappings: batch.length, failed: true, code: error.code });
        break;
      }
    }
    completed++;
  }
  ctx?.progress?.(completed, batches.length, `${completed}/${batches.length} batches done`);
  const pending = Object.fromEntries(entries.slice(completed * size));
  pendingReplacement = Object.keys(pending).length
    ? { mappings: pending, sessionId: options.sessionId, animationMode: options.animationMode }
    : null;
  return {
    done: !error,
    sessionId: options.sessionId,
    totalMappings: entries.length,
    appliedMappings: Math.min(entries.length, completed * size),
    totalBatches: batches.length,
    completedBatches: completed,
    patchesApplied: totals.succeeded,
    patchesFailed: totals.failed,
    meshesSwapped: totals.meshesSwapped,
    texturesPreserved: totals.texturesPreserved,
    texturesLost: totals.texturesLost,
    batches: report,
    error,
    pendingMappings: error ? pending : undefined,
    next: error
      ? 'Fix the cause, then call replace_ids({resume:true}).'
      : 'Save the place in Studio.',
  };
}

function selectStudioSession(sessionId: unknown) {
  if (typeof sessionId !== 'string') return;
  const store = useStudioSessionsStore.getState();
  store.selectSession(sessionId);
  if (useStudioSessionsStore.getState().selectedSessionId !== sessionId)
    throw new Error('Studio session is not connected');
}

const publishTypeSchema = z.enum(['Image', 'Audio', 'Mesh', 'Animation']);
const bundleMeshesSchema = z
  .object({
    maxMeshes: z.number().int().min(1).max(1000).default(25),
    maxMB: z.number().int().min(1).max(20).default(18),
  })
  .strict();
const publishOptionsSchema = z.object({
  assetType: publishTypeSchema.optional(),
  profile: z.string().min(1).optional(),
  groupId: idSchema.nullable().optional(),
  grantPermissions: grantPermissionsSchema.optional(),
  studioPathMap: z.record(z.string(), z.string()).optional(),
  pushToStudio: z.boolean().optional(),
  studioSessionId: z.string().optional(),
  dry_run: z.boolean().optional(),
  normalizeCenter: z.boolean().optional(),
  bundleMeshes: bundleMeshesSchema.optional(),
});
const publishSchema = publishOptionsSchema
  .extend({
    files: z
      .array(
        z
          .object({
            path: z.string().min(1),
            type: publishTypeSchema.optional(),
            name: z.string().min(1).max(100).optional(),
            description: z.string().max(1000).optional(),
          })
          .strict(),
      )
      .min(1)
      .max(1000),
  })
  .strict();

function safeDestination(options: { profile?: string; groupId?: string | null } = {}) {
  const target = spoofer.getActiveTarget(options);
  return {
    profile: target.userId,
    name: target.accountName,
    groupId: target.groupId === 'none' ? null : target.groupId,
  };
}

async function publishAssets(
  request: z.infer<typeof publishSchema>,
  destination = safeDestination(request),
) {
  const { assetType, ...input } = {
    ...request,
    // A per-file type wins; otherwise the call-wide assetType must match each file.
    files: request.files.map((file) =>
      file.type || !request.assetType ? file : { ...file, type: request.assetType },
    ),
  };
  const hasMesh = input.files.some((file) =>
    file.type ? file.type === 'Mesh' : /\.(mesh|fbx|obj|gltf|glb)$/i.test(file.path),
  );
  const guidance = hasMesh
    ? {
        meshGuidance:
          'Use meshId from get_job for MeshPart.MeshId. Multi-mesh GLBs return meshes with name, meshId and textureId per node. The assetId identifies the Model. In Studio, render the original and published meshes from the front on clones with the same size and rotation. Draco vertices alone cannot verify orientation.',
      }
    : {};
  // The publisher already validates, hashes and prepares each file as it goes.
  if (input.dry_run) {
    const files = await invoke<PublishFileInspection[]>('inspect_publish_files', {
      files: input.files,
      profileId: destination.profile,
      groupId: destination.groupId,
      normalizeCenter: input.normalizeCenter ?? false,
    });
    return {
      dry_run: true,
      count: files.length,
      ...(assetType ? { assetType } : {}),
      ...(input.bundleMeshes ? { bundleMeshes: input.bundleMeshes } : {}),
      byType: publishTypeCounts(files),
      ...meshSummary(files),
      ...guidance,
      errors: files.filter((file) => file.error).length,
      destination,
      grantPermissions: input.grantPermissions ?? configuredPermissions(),
      quotaEstimate: {
        uploads: files.filter((file) => !file.cacheHit && !file.error).length,
        audioUploads: files.filter(
          (file) =>
            !file.cacheHit && !file.error && (file.type === 'Audio' || file.type === 'audio'),
        ).length,
        note: input.bundleMeshes
          ? 'Estimate counts uncached files before grouping .mesh files. Each successful bundle creates one Model.'
          : 'Estimate; cache hits use no upload quota. Roblox enforces creator-specific limits.',
      },
      files,
    };
  }
  let studioPathMap = input.studioPathMap;
  if (input.pushToStudio) {
    await studioStatus();
    selectStudioSession(input.studioSessionId);
    const sessionId = input.studioSessionId ?? useStudioSessionsStore.getState().selectedSessionId;
    let refs: Array<{ uri: string; path: string | null }>;
    try {
      refs = await invoke('get_studio_local_references', { sessionId });
    } catch (error) {
      if (!String(error).includes('Complete a scan')) throw error;
      if (input.studioPathMap && Object.keys(input.studioPathMap).length) refs = [];
      else {
        await spoofer.scanStudio();
        refs = await invoke('get_studio_local_references', { sessionId });
      }
    }
    studioPathMap = {
      ...Object.fromEntries(refs.filter((ref) => ref.path).map((ref) => [ref.path!, ref.uri])),
      ...studioPathMap,
    };
  }
  return {
    started: true,
    // A folder listing or Studio scan can outlive the active profile selection.
    ...(await spoofer.runAssetAction({
      ...input,
      profile: destination.profile,
      groupId: destination.groupId,
      studioPathMap,
    })),
    destination,
    ...guidance,
    next: 'Call get_job with jobId and waitSeconds for moderation, assetId, meshes, meshId, imageId, permission results and pathMappings.',
  };
}

/** Live, read-only session check; a network failure keeps the stored status. */
async function checkSession(accountId: string): Promise<SessionStatus> {
  const store = useConfigStore.getState();
  const account = store.config.accounts.find((a) => a.id === accountId);
  const cookie = store.accountSecrets[accountId]?.cookie?.trim();
  if (!account) return 'missing';
  const stored = sessionStatus(account, cookie);
  if (!cookie || !isTauriRuntime()) return stored;
  const live: SessionStatus = await invoke<string>('get_authenticated_user_id', { cookie }).then(
    (id) => (normalizeId(id) === accountId ? 'ok' : 'expired'),
    (error) => (/HTTP 401/.test(String(error)) ? 'expired' : stored),
  );
  // An import replaced the cookie while this check was in flight: check the new one instead.
  if (useConfigStore.getState().accountSecrets[accountId]?.cookie?.trim() !== cookie)
    return checkSession(accountId);
  if (live !== stored)
    store.updateAccountsList(
      useConfigStore
        .getState()
        .config.accounts.map((a) =>
          a.id === accountId ? { ...a, cookieValidated: live === 'ok' } : a,
        ),
    );
  return live;
}

function publishTypeCounts(files: PublishFileInspection[]) {
  const counts: Record<string, number> = {};
  for (const file of files) {
    const type = typeof file.type === 'string' && file.type ? file.type : 'unsupported';
    counts[type] = (counts[type] ?? 0) + 1;
  }
  return counts;
}

export const handlers: Record<string, ToolHandler> = {
  async get_status(args) {
    const input = z.object({ summary: z.boolean().optional() }).strict().parse(args);
    const target = spoofer.getActiveTarget();
    const studio = await studioStatus();
    const job = spoofer.jobSnapshot();
    if (input.summary ?? true) {
      const selected = studio.sessions.find(
        (session) => session.sessionId === studio.selectedSessionId,
      );
      const noProfile = target.userId === 'none';
      const account = useConfigStore.getState().config.accounts.find((a) => a.id === target.userId);
      return {
        profile: noProfile ? null : target.accountName,
        profileId: noProfile ? null : target.userId,
        session: account ? sessionStatus(account, target.cookie) : undefined,
        uploadTarget:
          target.groupId === 'none'
            ? 'user'
            : `group ${target.groupName ?? ''} (${target.groupId})`.replace('  ', ' '),
        studio: selected
          ? {
              sessionId: selected.sessionId,
              place: selected.place,
              busy: selected.busy,
              scanning: selected.scanning,
              scannedInstances: selected.scannedInstances,
            }
          : `${studio.sessions.length} connected, none selected`,
        job: job.running
          ? { jobId: job.jobId, status: job.status, progress: `${job.current}/${job.total}` }
          : undefined,
        next: noProfile
          ? 'No profile selected: call list_profiles, then select_profile (or import_studio_accounts).'
          : undefined,
      };
    }
    return {
      studio,
      profile: {
        userId: target.userId === 'none' ? null : target.userId,
        name: target.userId === 'none' ? null : target.accountName,
        uploadTarget: target.groupId === 'none' ? 'user' : 'group',
        groupId: target.groupId === 'none' ? null : target.groupId,
        groupName: target.groupName,
        hasCookie: target.cookie.length >= 50,
        hasApiKey: target.apiKey.length >= 20,
      },
      lastScan: scanSummary(),
      job,
    };
  },

  async scan_studio(args, ctx) {
    await studioStatus();
    selectStudioSession(args.studioSessionId);
    const stopProgress = ctx?.progress
      ? forwardScanProgress(useStudioSessionsStore.getState().selectedSessionId, ctx.progress)
      : undefined;
    try {
      await spoofer.scanStudio();
    } finally {
      stopProgress?.();
    }
    const localReferences = await invoke('get_studio_local_references', {
      sessionId: useSessionStore.getState().source?.studioSessionId ?? null,
    });
    return { ...scanSummary(), localReferences };
  },

  async scan_file(args) {
    const path = str(args.path);
    if (!path) throw new Error('path is required');
    const { info } = await spoofer.scanFile(path);
    return {
      ...scanSummary(),
      format: info.format,
      kind: info.kind,
      instances: info.instanceCount,
    };
  },

  async list_assets(args) {
    const { assets, owners } = useSessionStore.getState();
    const type = str(args.type) ? PUBLIC_TYPE_NAMES[str(args.type)!] : undefined;
    const search = str(args.search)?.toLowerCase();
    const onlyForeign = args.onlyForeign !== false;
    const limit = Math.min(500, num(args.limit, 100));
    const offset = num(args.offset, 0);
    const filtered = assets.filter((a) => {
      if (type && a.type !== type) return false;
      if (onlyForeign && spoofer.ownershipOf(a.id) === true) return false;
      if (search) {
        const hay = `${a.id} ${a.name} ${a.usages.map((u) => u.path).join(' ')}`.toLowerCase();
        if (!hay.includes(search)) return false;
      }
      return true;
    });
    return {
      total: filtered.length,
      offset,
      items: filtered.slice(offset, offset + limit).map((a) => ({
        id: a.id,
        type: PUBLIC_NAME_OF[a.type],
        name: a.name,
        owner: owners[a.id]?.creator ?? null,
        ownerType: owners[a.id]?.creatorType ?? null,
        needsSpoof: spoofer.ownershipOf(a.id) !== true,
        usedAt: a.usages.slice(0, 3).map((u) => `${u.path}.${u.property}`),
        usageCount: a.usages.length,
      })),
    };
  },

  async get_settings() {
    return getSettings();
  },

  async update_settings(args) {
    return updateSettings(args);
  },

  async download_assets(args) {
    const input = z
      .object({
        assetIds: z.array(idSchema).min(1).max(10000),
        outputDir: outputDirectory,
        sessionId: z.string().min(1),
        overwrite: z.boolean().default(false),
      })
      .strict()
      .parse(args);
    if (activeSceneBundle()) throw new McpError('STUDIO_BUSY', 'A scene bundle job is running.');
    await requireExplicitStudio(input.sessionId);
    const assetIds = [...new Set(input.assetIds)];
    const result = await spoofer.runSpoof({
      assetIds,
      downloadOnly: true,
      studioSessionId: input.sessionId,
      downloadPath: input.outputDir,
      overwriteDownloads: input.overwrite,
      openDownloadFolder: false,
    });
    if (!result.ok) throw new Error(result.message);
    return {
      started: true,
      jobId: spoofer.jobSnapshot().jobId,
      requestedCount: input.assetIds.length,
      uniqueCount: assetIds.length,
      sessionId: input.sessionId,
      next: 'Call get_job with jobId for downloaded files, hashes and individual errors.',
    };
  },

  async export_scene_bundle(args) {
    const input = z
      .object({
        sessionId: z.string().min(1),
        outputDir: outputDirectory,
        rootPaths: z.array(z.string().min(1)).min(1).max(128).optional(),
        roots: z
          .array(
            z
              .object({
                id: z.string().min(1).optional(),
                path: z.string().min(1).optional(),
                className: z.string().min(1).optional(),
                ordinal: z.number().int().min(1).optional(),
              })
              .strict()
              .refine(
                (root) => Boolean(root.id) !== Boolean(root.path),
                'Specify either id or path',
              ),
          )
          .min(1)
          .max(128)
          .optional(),
        includeLighting: z.boolean().default(true),
        includeMaterialVariants: z.boolean().default(true),
        downloadAssets: z.boolean().default(true),
      })
      .strict()
      .refine(
        (value) => Boolean(value.rootPaths) !== Boolean(value.roots),
        'Specify either rootPaths or roots',
      )
      .parse(args);
    await requireExplicitStudio(input.sessionId);
    return startSceneBundle(input);
  },

  async spoof_assets(args) {
    if (activeSceneBundle()) throw new McpError('STUDIO_BUSY', 'A scene bundle job is running.');
    const input = z
      .object({
        assetIds: z.array(idSchema).max(10000).optional(),
        types: z.array(z.enum(['Animation', 'Sound', 'Image', 'Mesh', 'Video'])).optional(),
        autoPush: z.boolean().optional(),
        grantPermissions: grantPermissionsSchema.optional(),
        skipOwned: z.boolean().optional(),
        keepNameAndDescription: z.boolean().optional(),
        dry_run: z.boolean().optional(),
      })
      .strict()
      .parse(args);
    const { assets, owners } = useSessionStore.getState();
    const { advanced, spoofing } = useConfigStore.getState().config;
    const skipOwned = input.skipOwned ?? advanced.skipOwned;
    const types = new Set(toTypes(input.types) ?? ['animation', 'audio']);
    const ids = [
      ...new Set(input.assetIds ?? assets.filter((a) => types.has(a.type)).map((a) => a.id)),
    ];
    const selected = skipOwned
      ? ids.filter(
          (id) => isOwnedBy(owners[id], spoofing.selectedUser, spoofing.selectedGroup) !== true,
        )
      : ids;
    if (input.dry_run) {
      const byId = new Map(assets.map((asset) => [asset.id, asset.type]));
      return {
        dry_run: true,
        count: selected.length,
        skippedOwned: ids.length - selected.length,
        assetIds: selected,
        byType: selected.reduce<Record<string, number>>((counts, id) => {
          const type = byId.get(id) ?? 'animation';
          counts[type] = (counts[type] ?? 0) + 1;
          return counts;
        }, {}),
        destination: safeDestination(),
        grantPermissions: input.grantPermissions ?? configuredPermissions(),
        quotaEstimate: {
          uploads: selected.length,
          audioUploads: selected.filter((id) => byId.get(id) === 'audio').length,
          note: 'Estimate; Roblox enforces creator-specific limits.',
        },
      };
    }
    const result = await spoofer.runSpoof({
      autoApply: input.autoPush,
      assetIds: selected,
      ignoreQuota: false,
      skipOwned: input.skipOwned,
      keepNameAndDescription: input.keepNameAndDescription,
      grantPermissions: input.grantPermissions,
    });
    if (!result.ok) throw new Error(result.message);
    return {
      started: true,
      jobId: spoofer.jobSnapshot().jobId,
      assets: result.count,
      warnings: result.warnings,
      next: 'Call get_job with jobId and waitSeconds to follow progress.',
    };
  },

  async publish_assets(args) {
    return publishAssets(publishSchema.parse(args));
  },

  async publish_folder(args) {
    const input = publishOptionsSchema
      .extend({
        dir: z.string().min(1),
        recursive: z.boolean().default(false),
        glob: z.string().optional(),
      })
      .strict()
      .parse(args);
    const destination = safeDestination(input);
    const files = await invoke<spoofer.AssetActionOptions['files']>('list_publish_folder', {
      directory: input.dir,
      recursive: input.recursive,
      glob: input.glob ?? null,
      assetType: input.assetType ?? null,
    });
    const { dir: _dir, recursive: _recursive, glob: _glob, ...options } = input;
    return publishAssets({ ...options, files: files ?? [] }, destination);
  },

  async grant_permissions(args) {
    const input = z
      .object({
        assetIds: z.array(idSchema).min(1).max(1000),
        subjectType: z.enum(['Universe', 'Group', 'User']),
        ids: z.array(idSchema).min(1).max(100),
        dry_run: z.boolean().optional(),
      })
      .strict()
      .parse(args);
    const assetIds = [...new Set(input.assetIds)];
    const grantPermissions = {
      enabled: true,
      subjectType: input.subjectType,
      ids: [...new Set(input.ids)],
    };
    if (input.dry_run)
      return {
        dry_run: true,
        count: assetIds.length,
        assetIds,
        grantPermissions,
        destination: safeDestination(),
        quotaEstimate: {
          uploads: 0,
          permissionUpdates: assetIds.length * grantPermissions.ids.length,
        },
      };
    return { started: true, ...(await spoofer.runAssetAction({ assetIds, grantPermissions })) };
  },

  async get_permissions(args) {
    const { assetIds } = z
      .object({ assetIds: z.array(idSchema).min(1).max(1000) })
      .strict()
      .parse(args);
    const target = spoofer.getActiveTarget();
    return invoke('get_asset_permissions', {
      assetIds: [...new Set(assetIds)],
      cookie: target.cookie || null,
      apiKey: target.apiKey || null,
    });
  },

  async lookup_ids(args) {
    const { ids } = z
      .object({ ids: z.array(z.string().min(1)).min(1).max(1000) })
      .strict()
      .parse(args);
    const history = await invoke<Array<{ assetResults?: SpooferAssetResult[] }>>('get_jobs');
    const results = [
      ...spoofer.jobSnapshot().assets,
      ...history.flatMap((job) => job.assetResults ?? []),
    ];
    const wanted = new Set(ids);
    const byId = new Map<string, SpooferAssetResult>();
    for (const asset of results) {
      for (const alias of [
        asset.id,
        asset.path,
        asset.newId,
        asset.assetId,
        asset.meshId,
        asset.imageId,
      ]) {
        if (alias && wanted.has(alias) && !byId.has(alias)) byId.set(alias, asset);
      }
      for (const { meshId } of asset.meshes ?? []) {
        if (wanted.has(meshId) && !byId.has(meshId)) byId.set(meshId, { ...asset, meshId });
      }
    }
    return ids.map((id) => {
      const result = byId.get(id);
      return {
        id,
        found: Boolean(result),
        newId: result?.meshId ?? result?.imageId ?? result?.newId ?? null,
        type: result?.type ?? result?.assetType ?? null,
        moderation: result?.moderation ?? null,
      };
    });
  },

  async check_access(args) {
    const input = z
      .object({
        assetIds: z.array(idSchema).min(1).max(1000),
        universeId: idSchema.optional(),
        groupId: idSchema.optional(),
      })
      .strict()
      .refine(
        (value) => Boolean(value.universeId) !== Boolean(value.groupId),
        'Provide universeId or groupId',
      )
      .parse(args);
    const target = spoofer.getActiveTarget();
    return invoke('check_asset_access', {
      ...input,
      assetIds: [...new Set(input.assetIds)],
      universeId: input.universeId ?? null,
      groupId: input.groupId ?? null,
      cookie: target.cookie || null,
      apiKey: target.apiKey || null,
    });
  },

  async recheck_moderation(args) {
    const { assetIds } = z
      .object({ assetIds: z.array(idSchema).min(1).max(1000) })
      .strict()
      .parse(args);
    const target = spoofer.getActiveTarget();
    const pendingAssets = spoofer.jobSnapshot().assets;
    const updates = await invoke<
      Array<{ assetId: string; moderation: SpooferAssetResult['moderation']; checked: boolean }>
    >('recheck_asset_moderation', {
      assetIds: [...new Set(assetIds)],
      pendingAssets,
      cookie: target.cookie || null,
      apiKey: target.apiKey || null,
    });
    const checked = new Map(
      updates.filter((item) => item.checked).map((item) => [item.assetId, item]),
    );
    // One Model can own several file results. A recheck by geometry ID applies to all of them.
    for (const asset of pendingAssets) {
      if (!asset.assetId) continue;
      const update =
        (asset.meshId && checked.get(asset.meshId)) ||
        asset.meshes?.map(({ meshId }) => checked.get(meshId)).find(Boolean);
      if (update) checked.set(asset.assetId, update);
    }
    useSpooferStore.setState((state) => ({
      lastAssetResults: state.lastAssetResults.map((result) => {
        const update = [result.id, result.newId, result.assetId, result.meshId, result.imageId]
          .map((id) => (id ? checked.get(id) : undefined))
          .find(Boolean);
        return update?.moderation ? { ...result, moderation: update.moderation } : result;
      }),
    }));
    return updates;
  },

  async apply_mesh_to_studio(args) {
    const input = z
      .object({
        meshId: idSchema,
        instancePath: z.string().min(1).max(4096),
        meshPartName: z.string().min(1).max(100).optional(),
        studioSessionId: z.string().optional(),
        preserveSize: z.boolean().optional(),
      })
      .strict()
      .parse(args);
    await studioStatus();
    selectStudioSession(input.studioSessionId);
    return invoke('apply_mesh_to_studio', {
      meshId: input.meshId,
      instancePath: input.instancePath,
      meshPartName: input.meshPartName ?? null,
      sessionId: input.studioSessionId ?? useStudioSessionsStore.getState().selectedSessionId,
      preserveSize: input.preserveSize ?? true,
    });
  },

  async retry_failed(args) {
    const { jobId } = z.object({ jobId: z.string().uuid() }).strict().parse(args);
    const snapshot = spoofer.jobSnapshot();
    if (snapshot.running) throw new Error('A job is still running');
    const history = await invoke<Array<Record<string, unknown>>>('get_jobs');
    const job = history.find((item) => item.id === jobId);
    if (!job) throw new Error('Job not found in local history');
    const results = (job.assetResults ?? []) as SpooferAssetResult[];
    const failed = results.filter(
      (result) =>
        result.moderation !== 'rejected' &&
        !result.cancelled &&
        ((!result.success && !result.skipped) || result.permission?.status === 'failed'),
    );
    if (!failed.length)
      return {
        started: false,
        assets: 0,
        message: results.some((result) => result.moderation === 'rejected')
          ? 'No retryable failures. Roblox moderation rejected the affected assets.'
          : 'No failed assets or permissions',
      };
    const config = (job.config ?? {}) as Record<string, unknown>;
    if (
      config.kind === 'download' ||
      config.kind === 'scene_bundle' ||
      (Array.isArray(config.uploadTypes) && config.uploadTypes.includes('download'))
    ) {
      throw new McpError(
        'INVALID_INPUT',
        'Repeat download_assets with the same outputDir to retry downloads, or export_scene_bundle with a new outputDir for a fresh capture.',
      );
    }
    const account = job.account as { id?: string | number } | undefined;
    const profile = account?.id == null ? undefined : String(account.id);
    const groupId = typeof config.groupId === 'string' ? config.groupId : null;
    const grant = config.grantPermissions
      ? grantPermissionsSchema.parse(config.grantPermissions)
      : undefined;
    const permissionTargets = new Set<string>();
    const uploadFailures: SpooferAssetResult[] = [];
    for (const result of failed) {
      const permissionOnly = config.kind === 'permissions' || result.type === 'permission';
      const permissionFailed = permissionOnly || result.permission?.status === 'failed';
      const uploadedId = result.meshId ?? result.imageId ?? result.newId;
      const targetId = permissionOnly ? (uploadedId ?? result.assetId ?? result.id) : uploadedId;
      if (permissionFailed && !grant?.enabled)
        throw new Error('This historical job does not contain its permission recipients');
      if (result.permission?.status === 'failed' && result.permission.failedAssetIds?.length) {
        for (const meshId of result.permission.failedAssetIds) permissionTargets.add(meshId);
      } else if (permissionFailed && targetId && !result.meshMetadataError) {
        permissionTargets.add(targetId);
      } else {
        // A mesh with missing bounds still needs to resume its cached upload.
        uploadFailures.push(result);
      }
    }
    const permissionIds = [...permissionTargets];
    if (config.kind === 'publish') {
      const files = (config.publishFiles ?? []) as NonNullable<spoofer.AssetActionOptions['files']>;
      const paths = new Set(uploadFailures.map((result) => result.path ?? result.id));
      return {
        started: true,
        ...(await spoofer.runAssetAction({
          files: files.filter((file) => paths.has(file.path)),
          ...(config.normalizeCenter === true ? { normalizeCenter: true } : {}),
          ...(config.bundleMeshes
            ? { bundleMeshes: bundleMeshesSchema.parse(config.bundleMeshes) }
            : {}),
          assetIds: permissionIds,
          profile,
          groupId,
          grantPermissions: grant,
        })),
      };
    }
    if (config.kind === 'permissions' || !uploadFailures.length) {
      return {
        started: true,
        ...(await spoofer.runAssetAction({
          assetIds: permissionIds,
          profile,
          groupId,
          grantPermissions: grant,
        })),
      };
    }
    const result = await spoofer.runSpoof({
      autoApply: false,
      assetIds: uploadFailures
        .filter((r) => !r.success)
        .map((r) => r.id!)
        .filter(Boolean),
      permissionAssetIds: permissionIds,
      assetTypes: Object.fromEntries(
        uploadFailures.map((r) => [r.id, r.type ?? r.assetType ?? 'animation']),
      ),
      profile,
      groupId,
      grantPermissions: grant,
      enableArchiveRecovery: true,
      ignoreQuota: false,
    });
    if (!result.ok) throw new Error(result.message);
    return { started: true, jobId: spoofer.jobSnapshot().jobId, assets: result.count };
  },

  async get_job(args) {
    const input = z
      .object({
        jobId: z.string().uuid().optional(),
        waitSeconds: z.number().finite().optional(),
        waitUntilDone: z.boolean().optional(),
        includeMappings: z.boolean().optional(),
        summary: z.boolean().optional(),
      })
      .strict()
      .parse(args);
    const wait = input.waitUntilDone ? 3600 : Math.max(0, Math.min(600, input.waitSeconds ?? 0));
    const jobId = input.jobId;
    const bundle = await sceneBundleJob(jobId, wait * 1000);
    if (bundle) return jobResponse(bundle, input);
    if (jobId && jobId !== spoofer.jobSnapshot().jobId) {
      const jobs = await invoke<Array<Record<string, unknown>>>('get_jobs');
      const job = jobs.find((item) => item.id === jobId);
      if (!job) throw new Error('Job not found');
      return jobResponse(historicalJob(job), input);
    }
    const requestedJobId = jobId ?? spoofer.jobSnapshot().jobId;
    if (wait > 0) await spoofer.waitForJob(wait * 1000, requestedJobId);
    const snapshot = spoofer.jobSnapshot();
    if (requestedJobId && snapshot.jobId !== requestedJobId) {
      const jobs = await invoke<Array<Record<string, unknown>>>('get_jobs');
      const job = jobs.find((item) => item.id === requestedJobId);
      if (!job) throw new Error('Job not found');
      return jobResponse(historicalJob(job), input);
    }
    return { ...jobResponse(snapshot, input), health: await jobHealth(snapshot.running) };
  },

  async cancel_job(args) {
    const input = z
      .object({ jobId: z.string().uuid().optional(), force: z.boolean().optional() })
      .strict()
      .parse(args);
    const bundle = await cancelSceneBundle(input.jobId);
    if (bundle) return bundle;
    const backend = await invoke<SpooferJobStatus>('spoofer_job_status').catch(() => ({
      jobId: null,
    }));
    const uiJobId = spoofer.jobSnapshot().jobId;
    if (input.jobId && uiJobId !== input.jobId && backend.jobId !== input.jobId)
      return { cancelled: false, jobId: input.jobId };
    // Force stop aborts in-flight work and frees the job slot; also used when the
    // backend still holds a job the UI no longer tracks.
    if (input.force || (backend.jobId && backend.jobId !== uiJobId)) {
      await spoofer.forceReset();
      return { cancelled: true, forced: true, jobId: backend.jobId ?? uiJobId };
    }
    return { cancelled: await spoofer.cancelJob(), jobId: uiJobId };
  },

  async push_to_studio(args, ctx) {
    const input = z
      .object({
        studioSessionId: z.string().min(1).optional(),
        jobId: z.string().uuid().optional(),
        batchSize: z.number().int().min(1).max(500).optional(),
        timeoutSeconds: z.number().int().min(10).max(3600).optional(),
      })
      .strict()
      .parse(args);
    let mappings: Record<string, string>;
    let preferred: string | null | undefined;
    let animationMode: spoofer.AnimationMode | undefined;
    if (input.jobId && input.jobId !== spoofer.jobSnapshot().jobId) {
      const jobs = await invoke<Array<Record<string, unknown>>>('get_jobs');
      const job = jobs.find((item) => item.id === input.jobId);
      if (!job) throw new McpError('NOT_FOUND', 'Job not found');
      mappings =
        (
          jobResponse(historicalJob(job), { includeMappings: true }) as {
            mappings?: Record<string, string>;
          }
        ).mappings ?? {};
    } else {
      const target = useSpooferStore.getState().lastJobTarget;
      mappings = spoofer.currentReplacements();
      preferred = target?.studioSessionId;
      animationMode = target?.animationMode;
    }
    if (!Object.keys(mappings).length)
      throw new McpError('NOT_FOUND', 'That job has no mappings to apply.');
    const sessionId = await resolveStudioTarget(input.studioSessionId, preferred);
    return {
      ...(await replaceInBatches(mappings, { ...input, sessionId, animationMode }, ctx)),
      targetChanged: Boolean(preferred && preferred !== sessionId),
    };
  },

  async replace_ids(args, ctx) {
    const input = replaceInputSchema.parse(args);
    let mappings: Record<string, string> = {};
    let animationMode: spoofer.AnimationMode | undefined;
    let preferred: string | undefined;
    if (input.resume) {
      if (!pendingReplacement) throw new McpError('NOT_FOUND', 'No pending replacement to resume.');
      ({ mappings, animationMode, sessionId: preferred } = pendingReplacement);
    }
    for (const [from, to] of Object.entries(input.mappings ?? {})) {
      if (/^\d+$/.test(from) && /^\d+$/.test(String(to))) mappings[from] = String(to);
    }
    if (!Object.keys(mappings).length)
      throw new McpError('INVALID_INPUT', 'mappings must be an object of numeric oldId -> newId');
    const sessionId = await resolveStudioTarget(input.studioSessionId, preferred);
    if (input.dry_run)
      return invoke('preview_studio_replacements', {
        mappings,
        sessionId,
        batchSize: input.batchSize ?? useConfigStore.getState().config.advanced.replaceBatchSize,
      });
    return replaceInBatches(mappings, { ...input, sessionId, animationMode }, ctx);
  },

  async cancel_studio_operation(args) {
    const input = z
      .object({ studioSessionId: z.string().min(1).optional() })
      .strict()
      .parse(args);
    return invoke('cancel_studio_operation', {
      sessionId: input.studioSessionId ?? useStudioSessionsStore.getState().selectedSessionId,
    });
  },

  async list_profiles(args) {
    const input = z.object({ refreshGroups: z.boolean().optional() }).strict().parse(args);
    const { config, accountSecrets } = useConfigStore.getState();
    const { selectedUser, selectedGroup } = config.spoofing;
    const users = loadCachedUsers();
    return Promise.all(
      config.accounts.map(async (a) => {
        const secrets = accountSecrets[a.id] ?? {};
        const active = a.id === selectedUser;
        const groupId = active ? selectedGroup : 'none';
        const groups = input.refreshGroups
          ? await spoofer.fetchGroups(a.id)
          : loadCachedGroups(a.id);
        return {
          id: a.id,
          name: a.name,
          username: users.find((u) => normalizeId(u.id) === a.id)?.name,
          active,
          groupId: groupId === 'none' ? undefined : groupId,
          session: sessionStatus(a, secrets.cookie),
          uploadAuth: profileUploadAuth(config, accountSecrets, a.id, groupId).method,
          hasCookie: Boolean(secrets.cookie),
          hasApiKey: Boolean(secrets.apiKey || secrets.groupApiKey),
          groups: groups.map((g) => ({ id: String(g.id), name: g.name })),
        };
      }),
    );
  },

  async select_profile(args) {
    const input = z
      .object({
        profile: z.string().min(1),
        groupId: z
          .union([z.string().min(1), z.number()])
          .nullable()
          .optional(),
      })
      .strict()
      .parse(args);
    const account = spoofer.findProfile(input.profile);
    const warnings: string[] = [];
    let groupId: string | null = null;
    if (input.groupId != null && input.groupId !== 'none') {
      const wanted = String(input.groupId).trim();
      // `fresh` is false only when Roblox could not be asked; then the cache is the best guess.
      let fresh = true;
      const groups = await spoofer.fetchGroups(account.id, true).catch(() => {
        fresh = false;
        return loadCachedGroups(account.id);
      });
      const byName = groups.filter((g) => g.name.toLowerCase() === wanted.toLowerCase());
      const group =
        groups.find((g) => normalizeId(g.id) === wanted) ??
        (byName.length === 1 ? byName[0] : undefined);
      if (group) groupId = normalizeId(group.id);
      else if (fresh || groups.length || !/^[1-9]\d*$/.test(wanted))
        throw new McpError('NOT_FOUND', `Group not found for ${account.name}: ${wanted}.`, {
          action: groups.length
            ? 'Pass a group id or exact name from availableGroups, or omit groupId to upload as the user.'
            : 'This profile manages no groups: omit groupId to upload as the user.',
          availableGroups: groups.map((g) => ({ id: String(g.id), name: g.name })),
        });
      else {
        groupId = wanted;
        warnings.push("Could not list this profile's groups, so the group was not verified.");
      }
    }
    await spoofer.activateProfile(account.id, groupId);
    const session = await checkSession(account.id);
    if (session !== 'ok')
      warnings.push(
        `Roblox session is ${session}: downloads and session uploads will fail. Sign in to this account in Roblox Studio and call import_studio_accounts, or fix it in the app's Accounts page.`,
      );
    const target = spoofer.getActiveTarget();
    const badKey =
      (target.uploadAuthMethod === 'personal_key' && account.apiKeyValidated === false) ||
      (target.uploadAuthMethod === 'group_key' && account.groupApiKeyValidated === false);
    if (badKey)
      warnings.push(
        `The saved ${target.uploadAuthMethod === 'group_key' ? 'group' : 'personal'} Open Cloud API key failed validation, so uploads will fail. Fix it in the app's Accounts page.`,
      );
    return {
      profileId: target.userId,
      profile: target.accountName,
      uploadTarget: target.groupName ?? 'user account',
      groupId: target.groupId === 'none' ? null : target.groupId,
      uploadAuth: target.uploadAuthMethod,
      session,
      warnings,
    };
  },

  async import_studio_accounts(args) {
    const input = z.object({ activateCurrent: z.boolean().optional() }).strict().parse(args);
    const before = useConfigStore.getState().config;
    const { selectedUser, selectedGroup } = before.spoofing;
    const hadProfile = before.accounts.some((a) => a.id === selectedUser);
    const result = await studioAccounts.importStudioAccounts();
    const current = result.currentAccountId;
    // The import may re-select an account on its own; only activateCurrent switches profiles,
    // and re-selecting the same profile keeps its upload group.
    const wanted = input.activateCurrent && current ? current : hadProfile ? selectedUser : null;
    if (wanted) {
      const group = wanted === selectedUser ? selectedGroup : 'none';
      const now = useConfigStore.getState().config.spoofing;
      if (now.selectedUser !== wanted || now.selectedGroup !== group)
        await spoofer.activateProfile(wanted, group === 'none' ? null : group);
    }
    const target = spoofer.getActiveTarget();
    return {
      imported: result.users.map((u) => ({
        id: normalizeId(u.id),
        name: u.displayName || u.name,
        username: u.name,
      })),
      currentStudioAccount: current,
      activeProfile:
        target.userId === 'none'
          ? null
          : {
              id: target.userId,
              name: target.accountName,
              groupId: target.groupId === 'none' ? null : target.groupId,
            },
      expiredSkipped: result.rejectedCount,
      failed: result.failedCount,
      next: result.importedCount
        ? 'Call select_profile with an imported id to switch, or list_profiles to see every profile.'
        : 'No signed-in Roblox Studio account was found. Sign in to the account in Roblox Studio, then call this again.',
    };
  },

  async get_history(args) {
    const input = z
      .object({
        jobId: z.string().uuid().optional(),
        limit: z.number().int().min(1).max(50).optional(),
        summary: z.boolean().optional(),
      })
      .strict()
      .parse(args);
    const jobs = await invoke<Array<Record<string, unknown>>>('get_jobs');
    return jobs
      .filter((job) => !input.jobId || job.id === input.jobId)
      .slice(0, input.limit ?? 10)
      .map((job) => historyResponse(job, input.summary ?? true));
  },

  async write_spoofed_file(args) {
    const path = str(args.path);
    const mappings =
      args.mappings && typeof args.mappings === 'object'
        ? Object.fromEntries(
            Object.entries(args.mappings as Record<string, unknown>).map(([k, v]) => [
              k,
              String(v),
            ]),
          )
        : undefined;
    return spoofer.writeSpoofedFile({ path, outputPath: str(args.outputPath), mappings });
  },
};
