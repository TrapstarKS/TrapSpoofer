/**
 * TrapSpoofer core actions. Everything that used to live inside the hidden
 * SpoofingView (scan, run, push, discover...) goes through here, so the UI,
 * the legacy explorer and the MCP server all share one code path.
 */
import { invoke } from '@tauri-apps/api/core';

import { McpError } from '../mcp/errors';
import {
  configuredPermissions,
  type GrantPermissions,
  grantPermissionsSchema,
  permissionConfig,
} from '../mcp/settings';
import { type AppConfig, useConfigStore } from '../stores/configStore';
import { isOwnedBy, type SessionSource, useSessionStore } from '../stores/sessionStore';
import {
  applyReplacements,
  jobEventQueue,
  type JobTarget,
  type LastJobTarget,
  useSpooferStore,
} from '../stores/spooferStore';
import { requireStudioSession, useStudioSessionsStore } from '../stores/studioSessionsStore';
import { assertAppIsNotUpdating } from '../stores/updaterStore';
import type { BundleMeshes } from '../types/bindings';
import type { SpooferAssetResult } from '../types/tauriEvents';
import { getStudioPlaceIdFallback } from '../utils/apiClient';
import { addDebugLog } from '../utils/debugLogger';
import { serviceText } from '../utils/i18n/serviceText';
import {
  countJobResults,
  jobReplacements,
  mergeJobResults,
  publishedAssetId,
  stageFromResult,
} from '../utils/jobProgress';
import {
  loadCachedGroups,
  loadCachedUsers,
  logIsm,
  normalizeId,
  type RobloxGroup,
  saveCachedGroups,
} from '../utils/robloxProfiles';
import { appendSpoofingLog } from '../utils/spoofingLogs';
import { triggerStudioScan } from '../utils/studioScan';
import { isTauriRuntime } from '../utils/tauriRuntime';
import { profileUploadAuth, type UploadAuthMethod } from '../utils/uploadAuth';
import {
  type AssetOwner,
  type AssetStores,
  buildAssetList,
  buildExplorerTree,
  parseAssetIds,
  scriptRefIds,
  type SpoofAsset,
  type SpoofAssetType,
} from './assets';

const log = (line: string) =>
  useSpooferStore.getState().setSpoofingLogs((prev) => appendSpoofingLog(prev, line));

const SCAN_TYPE_KEYS: Record<SpoofAssetType, string> = {
  animation: 'animations',
  audio: 'sounds',
  image: 'images',
  mesh: 'meshes',
  video: 'images',
};

/* ------------------------------------------------------------------ */
/* Sources                                                             */
/* ------------------------------------------------------------------ */

async function resolveScriptRefs(stores: AssetStores): Promise<Record<string, string>> {
  const ids = scriptRefIds(stores);
  if (ids.length === 0 || !isTauriRuntime()) return {};
  try {
    return (
      (await invoke<Record<string, string> | null>('resolve_script_references', {
        assetIds: ids,
      })) ?? {}
    );
  } catch (e) {
    addDebugLog('warn', ['resolve_script_references failed', e]);
    return {};
  }
}

/** Mirror the session into the legacy explorer tree. */
function syncExplorer(assets: SpoofAsset[], label: string, filePath?: string) {
  const spoofer = useSpooferStore.getState();
  spoofer.setRootInstances([buildExplorerTree(assets, label)]);
  spoofer.setLoadedFileName(label);
  spoofer.setLoadedFilePath(filePath ?? null);
  spoofer.setLastScanTime(Date.now());
  const ids = new Set(assets.map((a) => a.id));
  spoofer.setSelectedAssetIds(ids);
  spoofer.setSelectedAssetKeys(new Set());
}

async function adoptStores(
  stores: AssetStores,
  source: {
    kind: 'studio' | 'file';
    label: string;
    filePath?: string;
    placeId?: string | null;
    studioSessionId?: string;
  },
): Promise<SpoofAsset[]> {
  const session = useSessionStore.getState();
  session.setScanPhase('resolving');
  const scriptTypes = await resolveScriptRefs(stores);
  const assets = buildAssetList(stores, scriptTypes);
  useSpooferStore.setState({ lastJobTarget: null });
  session.setSource({ ...source, scannedAt: Date.now() }, assets);
  session.setScanPhase('done');
  syncExplorer(assets, source.label, source.filePath);
  void resolveOwners();
  return assets;
}

export interface StudioScanOptions {
  types?: SpoofAssetType[];
  scanPath?: string;
}

export async function scanStudio(options: StudioScanOptions = {}): Promise<SpoofAsset[]> {
  assertAppIsNotUpdating();
  const session = useSessionStore.getState();
  const spoofer = useSpooferStore.getState();
  if (
    spoofer.isPreparingJob ||
    spoofer.isSpoofing ||
    spoofer.isReplacing ||
    session.scanPhase === 'scanning' ||
    session.scanPhase === 'resolving'
  ) {
    throw new Error(serviceText('scanBusy'));
  }
  const sessionId = requireStudioSession();
  const types = options.types?.length
    ? Array.from(new Set(options.types.map((t) => SCAN_TYPE_KEYS[t])))
    : ['animations', 'sounds', 'images', 'meshes'];
  types.push('scripts');

  session.setScanPhase('scanning');
  spoofer.setIsScanningStudio(true);
  log('[INFO] Scanning Roblox Studio for assets...');
  try {
    const scanId = await triggerStudioScan({
      scanTypes: types,
      scanPath: options.scanPath,
      sessionId,
    });
    const stores = await invoke<AssetStores & { sessionId: string; scanId: string }>(
      'get_studio_asset_snapshots',
      { sessionId },
    );
    if (stores.sessionId !== sessionId || stores.scanId !== scanId)
      throw new Error('The Studio scan changed before its results could be loaded.');
    const health = await invoke<{ studioPlaceId?: string | null; studioPlaceName?: string | null }>(
      'get_studio_health_status',
      { sessionId },
    ).catch(() => ({}) as { studioPlaceId?: string | null; studioPlaceName?: string | null });
    const label =
      health.studioPlaceName?.trim() ||
      (health.studioPlaceId && health.studioPlaceId !== '0'
        ? `Place ${health.studioPlaceId}`
        : 'Roblox Studio');
    const assets = await adoptStores(stores, {
      kind: 'studio',
      studioSessionId: sessionId,
      label,
      placeId: health.studioPlaceId ?? null,
    });
    log(`[SUCCESS] Studio scan complete: ${assets.length} unique asset(s).`);
    logIsm('info', serviceText('studioScanDone', { count: assets.length }), true);
    return assets;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    session.setScanPhase('error', message);
    log(`[ERROR] Studio scan failed: ${message}`);
    throw new Error(message, { cause: error });
  } finally {
    spoofer.setIsScanningStudio(false);
  }
}

export interface FileScanResult {
  fileName: string;
  filePath: string;
  format: 'binary' | 'xml';
  kind: 'place' | 'model';
  instanceCount: number;
  recordCount: number;
  stores: AssetStores;
}

/** Drop the Windows extended-length prefix (\\?\) the backend returns. */
export const displayPath = (path: string) => path.replace(/^\\\\\?\\/, '');

export async function scanFile(
  path: string,
): Promise<{ assets: SpoofAsset[]; info: FileScanResult }> {
  assertAppIsNotUpdating();
  const session = useSessionStore.getState();
  session.setScanPhase('scanning');
  useSpooferStore.getState().setParsingFileName(path.split(/[\\/]/).pop() ?? path);
  try {
    const info = await invoke<FileScanResult>('scan_place_file_assets', { path });
    const assets = await adoptStores(info.stores, {
      kind: 'file',
      label: info.fileName,
      filePath: displayPath(info.filePath || path),
    });
    log(`[SUCCESS] Loaded ${info.fileName}: ${assets.length} unique asset(s).`);
    return { assets, info };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    session.setScanPhase('error', message);
    throw new Error(message, { cause: error });
  } finally {
    useSpooferStore.getState().setParsingFileName(null);
  }
}

export async function pickAndScanFile() {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const picked = await open({
    multiple: false,
    filters: [{ name: 'Roblox place/model', extensions: ['rbxl', 'rbxlx', 'rbxm', 'rbxmx'] }],
  });
  if (!picked || Array.isArray(picked)) return null;
  return scanFile(picked);
}

/** Add ids typed/pasted by the user. Types are looked up when possible. */
export async function addManualIds(text: string): Promise<SpoofAsset[]> {
  const ids = parseAssetIds(text);
  if (ids.length === 0) return [];
  let types: Record<string, string> = {};
  if (isTauriRuntime()) {
    types =
      (await invoke<Record<string, string> | null>('resolve_script_references', {
        assetIds: ids,
      }).catch(() => null)) ?? {};
  }
  const assets: SpoofAsset[] = ids.map((id) => {
    const resolved = (types[id] || '').toLowerCase();
    const type: SpoofAssetType =
      resolved === 'audio' || resolved === 'image' || resolved === 'mesh' || resolved === 'video'
        ? resolved
        : 'animation';
    return { id, type, name: `Asset ${id}`, usages: [], fromScript: false };
  });
  useSpooferStore.setState({ lastJobTarget: null });
  useSessionStore.getState().addManualAssets(assets);
  const all = useSessionStore.getState().assets;
  syncExplorer(all, useSessionStore.getState().source?.label ?? 'IDs');
  void resolveOwners();
  return assets;
}

/* ------------------------------------------------------------------ */
/* Profiles                                                            */
/* ------------------------------------------------------------------ */

export interface ActiveTarget {
  userId: string;
  groupId: string;
  cookie: string;
  apiKey: string;
  uploadAuthMethod: UploadAuthMethod;
  accountName: string;
  groupName: string | null;
}

/** Find a saved profile by id, display name or Roblox username (`@` optional, any case). */
export function findProfile(query: string) {
  const { accounts } = useConfigStore.getState().config;
  const wanted = query.trim().replace(/^@/, '').toLowerCase();
  const byId = accounts.find((a) => a.id === wanted);
  if (byId) return byId;
  const users = loadCachedUsers();
  const matches = accounts.filter(
    (a) =>
      a.name.toLowerCase() === wanted ||
      users.some((u) => normalizeId(u.id) === a.id && u.name?.toLowerCase() === wanted),
  );
  if (matches.length === 1) return matches[0];
  const list = (matches.length ? matches : accounts).map((a) => `${a.name} (${a.id})`).join(', ');
  throw matches.length
    ? new McpError('INVALID_INPUT', `Profile "${query}" is ambiguous: ${list}.`, {
        action: 'Pass the profile id instead.',
      })
    : new McpError('NOT_FOUND', `Profile not found: ${query}. Saved profiles: ${list || 'none'}.`, {
        action:
          'Use an id, name or @username from list_profiles. To add an account, sign in to it in Roblox Studio and call import_studio_accounts.',
      });
}

export function getActiveTarget(
  options: { profile?: string; groupId?: string | null } = {},
): ActiveTarget {
  const { config, accountSecrets } = useConfigStore.getState();
  const selected = config.spoofing.selectedUser;
  // A pinned active ID can also refer to a legacy session without a saved profile.
  const account =
    options.profile && options.profile !== selected
      ? findProfile(options.profile)
      : config.accounts.find((a) => a.id === selected);
  const accountId = account?.id ?? selected;
  if (!accountId) throw new Error('Profile not found');
  // Another profile never inherits the active profile's group.
  const inheritedGroup = accountId === selected ? config.spoofing.selectedGroup : 'none';
  const groupId = options.groupId === undefined ? inheritedGroup : (options.groupId ?? 'none');
  const isGroup = groupId !== 'none';
  const auth = profileUploadAuth(config, accountSecrets, accountId, groupId);
  const cachedUser = account?.name
    ? undefined
    : loadCachedUsers().find((u) => String(u.id) === accountId);
  const group = isGroup
    ? loadCachedGroups(accountId).find((g) => normalizeId(g.id) === normalizeId(groupId))
    : undefined;
  return {
    userId: accountId,
    groupId,
    cookie: (
      (accountId === config.spoofing.selectedUser ? config.spoofing.cookie : '') ||
      accountSecrets[accountId]?.cookie ||
      ''
    ).trim(),
    apiKey: auth.apiKey,
    uploadAuthMethod: auth.method,
    accountName: account?.name || cachedUser?.displayName || cachedUser?.name || 'Sem perfil',
    groupName: isGroup ? group?.name || `Grupo ${groupId}` : null,
  };
}

/** Single entry point for switching profile + upload target. */
export async function activateProfile(accountId: string, groupId: string | null = null) {
  const store = useConfigStore.getState();
  const account = store.config.accounts.find((a) => a.id === accountId);
  if (!account) throw new Error(serviceText('profileNotFound', { id: accountId }));
  const secrets = store.accountSecrets[accountId] ?? {};
  store.updateCategory('advanced', { autoCookieStudio: false, autoCookieBrowser: false });
  store.updateCategory('spoofing', {
    selectedUser: accountId,
    selectedGroup: groupId && groupId !== 'none' ? groupId : 'none',
    cookie: secrets.cookie ?? '',
    apiKey: secrets.apiKey ?? '',
    groupApiKey: secrets.groupApiKey ?? '',
  });
  useSessionStore.setState({ owners: {} });
  void resolveOwners();
}

/** Deselect the active profile (e.g. after removing it). */
export function clearActiveProfile() {
  useConfigStore.getState().updateCategory('spoofing', {
    selectedUser: 'none',
    selectedGroup: 'none',
    cookie: '',
    apiKey: '',
    groupApiKey: '',
  });
  useSessionStore.setState({ owners: {} });
}

export async function setUploadGroup(groupId: string | null) {
  const store = useConfigStore.getState();
  const accountId = store.config.spoofing.selectedUser;
  const secrets = store.accountSecrets[accountId] ?? {};
  store.updateCategory('spoofing', {
    selectedGroup: groupId && groupId !== 'none' ? groupId : 'none',
    groupApiKey: secrets.groupApiKey ?? store.config.spoofing.groupApiKey ?? '',
  });
}

/** `fresh` throws instead of falling back to the cache, so `[]` means "no groups". */
export async function fetchGroups(accountId?: string, fresh = false): Promise<RobloxGroup[]> {
  const store = useConfigStore.getState();
  const userId = accountId ?? store.config.spoofing.selectedUser;
  const cookie =
    (userId === store.config.spoofing.selectedUser ? store.config.spoofing.cookie : '') ||
    store.accountSecrets[userId]?.cookie ||
    '';
  const cached = loadCachedGroups(userId);
  if (!cookie || !isTauriRuntime()) {
    if (fresh) throw new Error('Groups cannot be listed without a session.');
    return cached;
  }
  try {
    const raw = await invoke<RobloxGroup[]>('get_manageable_groups', { cookie });
    const icons = await invoke<Record<string, string>>('get_group_icons_batch', {
      groupIds: raw.map((g) => String(g.id)),
    }).catch(() => ({}) as Record<string, string>);
    const groups = raw.map((g) => ({ ...g, iconUrl: icons[String(g.id)] || undefined }));
    saveCachedGroups(userId, groups);
    return groups;
  } catch (e) {
    addDebugLog('warn', ['get_manageable_groups failed', e]);
    if (fresh) throw e;
    return cached;
  }
}

/* ------------------------------------------------------------------ */
/* Ownership                                                           */
/* ------------------------------------------------------------------ */

let ownersRun = 0;

export async function resolveOwners(): Promise<void> {
  const session = useSessionStore.getState();
  const { cookie } = getActiveTarget();
  const run = ++ownersRun;
  const missing = session.assets.filter((a) => !session.owners[a.id]).map((a) => a.id);
  if (!isTauriRuntime() || missing.length === 0) {
    session.setOwnersLoading(false);
    return;
  }
  session.setOwnersLoading(true);
  try {
    const resolved = await invoke<
      Array<{
        assetId: string;
        creatorId?: string | null;
        creatorType?: string | null;
        creator?: string | null;
        name?: string | null;
      }>
    >('resolve_asset_creators', {
      assets: missing.map((id) => ({ assetId: id })),
      cookie,
    });
    if (run !== ownersRun) return;
    const owners: Record<string, AssetOwner> = {};
    for (const r of resolved) {
      if (r.creatorId && /^(user|group)$/i.test(r.creatorType ?? '')) owners[r.assetId] = r;
    }
    useSessionStore.getState().setOwners(owners);
    // Real names beat "Asset 123" placeholders.
    useSessionStore.setState((state) => ({
      assets: state.assets.map((a) =>
        a.name.startsWith('Asset ') && owners[a.id]?.name ? { ...a, name: owners[a.id]!.name! } : a,
      ),
    }));
  } catch (e) {
    addDebugLog('warn', ['resolve_asset_creators failed', e]);
  } finally {
    if (run === ownersRun) useSessionStore.getState().setOwnersLoading(false);
  }
}

/** true = already owned by the active target (no need to spoof). */
export function ownershipOf(assetId: string): boolean | undefined {
  const { owners } = useSessionStore.getState();
  const { userId, groupId } = getActiveTarget();
  return isOwnedBy(owners[assetId], userId, groupId);
}

/* ------------------------------------------------------------------ */
/* Spoof job                                                           */
/* ------------------------------------------------------------------ */

export type RunFailure =
  'busy' | 'no_profile' | 'bad_cookie' | 'no_assets' | 'bad_api_key' | 'quota' | 'launch_failed';

export type RunResult =
  | { ok: true; count: number; warnings: string[] }
  | {
      ok: false;
      reason: RunFailure;
      message: string;
      quota?: { audioCount: number; remaining: number };
    };

export interface RunOptions {
  /** An MCP override applies only to the job that requested it. */
  autoApply?: boolean;
  jobId?: string;
  studioSessionId?: string;
  downloadPath?: string;
  overwriteDownloads?: boolean;
  openDownloadFolder?: boolean;
  /** Explicit ids. Default: current selection filtered by the type filter. */
  assetIds?: string[];
  /** Override detected types (retry flows). */
  assetTypes?: Record<string, string>;
  profile?: string;
  groupId?: string | null;
  enableArchiveRecovery?: boolean;
  permissionAssetIds?: string[];
  grantPermissions?: GrantPermissions;
  skipOwned?: boolean;
  keepNameAndDescription?: boolean;
  ignoreQuota?: boolean;
  downloadOnly?: boolean;
  /** Keep previous mappings for ids that were already spoofed. */
  skipAlreadySpoofed?: boolean;
}

interface RetryContext {
  results: SpooferAssetResult[];
  source: SessionSource | null;
  target: LastJobTarget | null;
  recovery: boolean;
}

function transferSettings(advanced: AppConfig['advanced']) {
  return {
    concurrent: advanced.concurrentSpoofing,
    concurrentDownloading: advanced.concurrentDownloading,
    maxConcurrency: advanced.maxConcurrency,
    maxDownloadConcurrency: advanced.maxDownloadConcurrency,
    operationPollIntervalMs: advanced.operationPollIntervalMs ?? 250,
    proxyUrl: advanced.proxyUrl || null,
  };
}

/** Retain the destination and job kind for retries without retaining credentials. */
export function lastJobTarget(target: JobTarget | null): LastJobTarget | null {
  if (!target) return null;
  return {
    studioSessionId: target.studioSessionId,
    animationMode: target.animationMode,
    kind: target.kind,
    publishFiles: target.publishFiles,
    studioPathMap: target.studioPathMap,
    grantPermissions: target.grantPermissions,
    userId: target.userId,
    groupId: target.groupId,
  };
}

function permissionAsset(id: string) {
  return { id, name: `Asset ${id}`, type: 'permission' };
}

function queueJob(
  jobId: string,
  jobTarget: JobTarget,
  assets: { id: string; name: string; type: string }[],
  spoofingLogs: string[] = [],
) {
  const assetMetadataMap = Object.fromEntries(
    assets.map(({ id, name, type }) => [id, { name, type }]),
  );
  // Publish one complete queue. Per-asset updates copy the entire status map each time.
  useSpooferStore.setState({
    studioPushError: null,
    jobStatus: 'queued',
    activeSpooferJobId: jobId,
    isSpoofing: true,
    isJobPaused: false,
    spoofStartTime: Date.now(),
    spoofProgress: 0,
    spoofStatusText: '',
    spoofCurrentCount: 0,
    spoofTotalCount: assets.length,
    assetMetadataMap,
    lastJobStats: null,
    sessionUploadPacing: null,
    lastSessionUploadStats: null,
    assetStatuses: Object.fromEntries(assets.map(({ id }) => [id, { stage: 'queued' as const }])),
    spoofingLogs,
    jobTarget,
    lastJobSource: jobTarget.source,
    lastJobTarget: jobTarget.previousResults ? lastJobTarget(jobTarget) : null,
    lastAssetResults:
      jobTarget.previousResults?.filter((r) => r.id && !Object.hasOwn(assetMetadataMap, r.id)) ??
      [],
  });
}

function failJobLaunch(jobId: string, message: string) {
  const { activeSpooferJobId, assetMetadataMap, jobTarget } = useSpooferStore.getState();
  if (activeSpooferJobId !== jobId) return;
  const failures = Object.entries(assetMetadataMap).map(([id, metadata]) => ({
    id,
    ...metadata,
    success: false,
    errorReason: message,
  }));
  useSpooferStore.setState({
    isSpoofing: false,
    isJobPaused: false,
    jobStatus: 'failed',
    lastJobId: jobId,
    activeSpooferJobId: null,
    lastJobTarget: lastJobTarget(jobTarget),
    jobTarget: null,
    assetStatuses: Object.fromEntries(
      failures.map(({ id }) => [id, { stage: 'error' as const, message }]),
    ),
    lastAssetResults: mergeJobResults(jobTarget?.previousResults ?? [], failures),
    spoofStartTime: null,
    spoofStatusText: message,
    spoofCurrentCount: failures.length,
    spoofProgress: 100,
  });
}

type ApiKeyOwner = { ok: boolean; ownerUserId?: string | null; message?: string };

export function parseAudioQuota(payload: unknown): { remaining: number; total: number } | null {
  if (!payload || typeof payload !== 'object') return null;
  const response = payload as Record<string, unknown>;
  const records: unknown[] = Array.isArray(payload)
    ? payload
    : Array.isArray(response.assetQuotas)
      ? response.assetQuotas
      : Array.isArray(response.quotas)
        ? response.quotas
        : [payload];
  const record =
    records.find((item) => {
      if (!item || typeof item !== 'object') return false;
      const assetType = String((item as Record<string, unknown>).assetType || '').toLowerCase();
      return !assetType || assetType === 'audio';
    }) || records[0];
  if (!record || typeof record !== 'object') return null;
  const quota = record as Record<string, unknown>;
  const total = Number(quota.capacity);
  const usage = Number(quota.usage);
  if (!Number.isFinite(total) || !Number.isFinite(usage)) return null;
  return { remaining: Math.max(0, total - usage), total };
}

export async function getAudioQuota(
  cookie = getActiveTarget().cookie,
): Promise<{ remaining: number; total?: number } | null> {
  if (!cookie || !isTauriRuntime()) return null;
  try {
    const payload = await invoke<unknown>('fetch_audio_quota', { cookie, autoDetect: false });
    return parseAudioQuota(payload);
  } catch {
    return null;
  }
}

export function selectedAssetIds(): string[] {
  const { assets, selected, typeFilter } = useSessionStore.getState();
  return assets.filter((a) => selected.has(a.id) && typeFilter.has(a.type)).map((a) => a.id);
}

export async function runSpoof(options: RunOptions = {}): Promise<RunResult> {
  return launchSpoof(options);
}

async function launchSpoof(options: RunOptions, retry?: RetryContext): Promise<RunResult> {
  try {
    assertAppIsNotUpdating();
  } catch (error) {
    return { ok: false, reason: 'busy', message: String(error) };
  }
  const state = useSpooferStore.getState();
  if (state.isPreparingJob || state.isSpoofing || state.isReplacing || state.isScanningStudio)
    return { ok: false, reason: 'busy', message: serviceText('jobBusy') };
  useSpooferStore.setState({ isPreparingJob: true });
  try {
    return await startSpoof(options, retry);
  } finally {
    useSpooferStore.setState({ isPreparingJob: false });
  }
}

async function startSpoof(options: RunOptions, retry?: RetryContext): Promise<RunResult> {
  const spoofer = useSpooferStore.getState();
  const { config, accountSecrets } = useConfigStore.getState();
  const session = useSessionStore.getState();
  const downloadOnly = options.downloadOnly ?? config.spoofing.downloadOnly;
  const source =
    downloadOnly && options.studioSessionId ? null : retry ? retry.source : session.source;
  const studioSessionId =
    options.studioSessionId ??
    (retry
      ? (retry.target?.studioSessionId ?? source?.studioSessionId ?? null)
      : source?.kind === 'file'
        ? null
        : (source?.studioSessionId ?? useStudioSessionsStore.getState().selectedSessionId));
  const animationMode = retry?.target?.animationMode ?? config.spoofing.animationMode;
  const warnings: string[] = [];
  const grantPermissions = grantPermissionsSchema.parse(
    downloadOnly
      ? { enabled: false, subjectType: 'Universe', ids: [] }
      : (options.grantPermissions ?? configuredPermissions(config)),
  );

  if (spoofer.isSpoofing) {
    return { ok: false, reason: 'busy', message: serviceText('jobBusy') };
  }

  const target = getActiveTarget(options);
  if (target.cookie.length < 50) {
    return {
      ok: false,
      reason: 'no_profile',
      message: serviceText('noProfile'),
    };
  }
  if (!downloadOnly) {
    try {
      // Verify the session on every launch. Profile details and avatars are
      // refreshed by account management and are not required for publication.
      const userId = await invoke<string>('get_authenticated_user_id', { cookie: target.cookie });
      if (userId !== target.userId) {
        return {
          ok: false,
          reason: 'bad_cookie',
          message:
            'The Roblox session belongs to a different account. Select that account or sign in again.',
        };
      }
    } catch {
      return {
        ok: false,
        reason: 'bad_cookie',
        message: serviceText('badCookie'),
      };
    }
  }

  const ids = new Set(
    (
      options.assetIds ??
      session.assets
        .filter((asset) => session.selected.has(asset.id) && session.typeFilter.has(asset.type))
        .map((asset) => asset.id)
    ).filter((id) => /^[1-9]\d{0,19}$/.test(id)),
  );
  if (ids.size === 0) {
    return {
      ok: false,
      reason: 'no_assets',
      message: serviceText('noAssets'),
    };
  }

  const byId = new Map(session.assets.map((a) => [a.id, a]));
  const payload = Array.from(ids, (id) => {
    const asset = byId.get(id);
    const override = options.assetTypes?.[id];
    const type =
      override &&
      ['animation', 'audio', 'image', 'mesh', 'script_ref', 'raw_keyframe_sequence'].includes(
        override,
      )
        ? override
        : (asset?.type ?? (downloadOnly ? 'unknown' : 'animation'));
    return { id, type, name: asset?.name ?? `Asset ${id}`, rawValue: `rbxassetid://${id}` };
  });

  if (!options.ignoreQuota && !downloadOnly) {
    const audioCount = payload.filter((p) => p.type === 'audio').length;
    if (audioCount > 0) {
      const quota = await getAudioQuota(target.cookie);
      if (quota && audioCount > quota.remaining) {
        return {
          ok: false,
          reason: 'quota',
          message: serviceText('quota', { count: audioCount, remaining: quota.remaining }),
          quota: { audioCount, remaining: quota.remaining },
        };
      }
    }
  }

  if (!downloadOnly && target.apiKey && isTauriRuntime()) {
    try {
      const owner = await invoke<ApiKeyOwner>('detect_opencloud_api_key_owner', {
        key: target.apiKey,
      });
      if (!owner.ok && /invalid|unauthorized/i.test(owner.message || '')) {
        return {
          ok: false,
          reason: 'bad_api_key',
          message: serviceText('apiKeyRejected'),
        };
      }
      if (
        owner.ok &&
        owner.ownerUserId &&
        target.groupId === 'none' &&
        normalizeId(owner.ownerUserId) !== normalizeId(target.userId)
      ) {
        warnings.push(
          serviceText('apiKeyOwnerMismatch', { owner: owner.ownerUserId, profile: target.userId }),
        );
      }
    } catch (e) {
      warnings.push(serviceText('apiKeyPrecheckFailed', { error: String(e) }));
    }
  }

  const jobId = options.jobId ?? crypto.randomUUID();
  const permissionAssetIds =
    !downloadOnly && options.permissionAssetIds?.length
      ? [...new Set(options.permissionAssetIds)]
      : undefined;
  const queue = permissionAssetIds
    ? [...payload, ...permissionAssetIds.filter((id) => !ids.has(id)).map(permissionAsset)]
    : payload;
  queueJob(
    jobId,
    {
      source,
      studioSessionId,
      animationMode,
      previousResults: retry?.results,
      autoApply: !downloadOnly && (options.autoApply ?? config.general.autoApplyResults),
      userId: target.userId,
      groupId: target.groupId,
      cookie: target.cookie,
      apiKey: downloadOnly ? '' : target.apiKey,
      permissions: permissionConfig(grantPermissions),
      grantPermissions,
      kind: downloadOnly ? 'download' : 'spoof',
    },
    queue,
    [
      `[INFO] Job iniciado: ${queue.length} asset(s) -> ${target.groupName ?? target.accountName}\n`,
      ...warnings.map((w) => `[WARN] ${w}\n`),
    ],
  );
  useSessionStore.setState({ lastFileWrite: null });

  try {
    const cachedUser = loadCachedUsers().find((u) => String(u.id) === target.userId);
    const account = {
      id: target.userId,
      name: target.accountName,
      avatarUrl:
        cachedUser?.avatarUrl ||
        config.accounts.find((a) => a.id === target.userId)?.avatarUrl ||
        '',
    };
    const groupInfo =
      target.groupId !== 'none'
        ? loadCachedGroups(target.userId).find(
            (g) => normalizeId(g.id) === normalizeId(target.groupId),
          )
        : undefined;
    const group =
      target.groupId !== 'none'
        ? {
            id: target.groupId,
            name: groupInfo?.name ?? 'Grupo',
            iconUrl: groupInfo?.iconUrl ?? '',
          }
        : null;

    const placeIdFallback =
      source?.placeId && source.placeId !== '0'
        ? source.placeId
        : studioSessionId
          ? await getStudioPlaceIdFallback(studioSessionId).catch(() => '')
          : '';
    const forced =
      downloadOnly && options.studioSessionId
        ? {}
        : useSpooferStore.getState().assetForcePlaceIds || {};
    const forcePlaceIds = Array.from(
      new Set(
        payload
          .map((p) => forced[p.id]?.trim() || placeIdFallback?.trim())
          .filter((p): p is string => Boolean(p)),
      ),
    ).join(',');

    const fallbackCookies = config.accounts
      .filter((a) => a.isDownloader && a.id !== target.userId)
      .map((a) => accountSecrets[a.id]?.cookie)
      .filter((c): c is string => Boolean(c));

    const adv = config.advanced;
    await invoke('run_spoofer_action', {
      data: {
        jobId,
        assets: JSON.stringify(payload),
        cookie: target.cookie,
        fallbackCookies: fallbackCookies.length ? fallbackCookies : null,
        apiKey: downloadOnly ? '' : target.apiKey,
        groupId: target.groupId !== 'none' ? target.groupId : null,
        spoofSounds: config.spoofing.audio,
        uploadTypes: downloadOnly ? ['download'] : config.spoofing.uploadTypes,
        downloadPath: options.downloadPath ?? config.spoofing.downloadPath,
        overwriteDownloads: options.overwriteDownloads ?? false,
        openDownloadFolder: options.openDownloadFolder ?? true,
        placeName: source?.label ?? null,
        ...transferSettings(adv),
        skipOwned: !downloadOnly && (options.skipOwned ?? adv.skipOwned),
        excludedUserIds: adv.excludedUserIds,
        excludedGroupIds: adv.excludedGroupIds,
        skipExistingReplacements: !downloadOnly && (options.skipAlreadySpoofed ?? false),
        existingReplacements: useSpooferStore.getState().lastReplacements,
        account,
        group,
        preserveMetadata: options.keepNameAndDescription ?? config.spoofing.preserveMetadata,
        grantPermissions,
        permissionAssetIds,
        enableArchiveRecovery:
          options.enableArchiveRecovery ?? retry?.recovery ?? adv.enableArchiveRecovery,
        forcePlaceIds: forcePlaceIds || null,
        assetForcePlaceIds: Object.keys(forced).length ? forced : null,
      },
    });
    return { ok: true, count: queue.length, warnings };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    failJobLaunch(jobId, message);
    logIsm('error', serviceText('launchFailed', { error: message }), true);
    return { ok: false, reason: 'launch_failed', message };
  }
}

export function pauseJob() {
  const id = useSpooferStore.getState().activeSpooferJobId;
  if (!id) return false;
  void invoke('spoofer_pause', { jobId: id });
  useSpooferStore.getState().setIsJobPaused(true);
  return true;
}

export function resumeJob() {
  const id = useSpooferStore.getState().activeSpooferJobId;
  if (!id) return false;
  void invoke('spoofer_resume', { jobId: id });
  useSpooferStore.getState().setIsJobPaused(false);
  return true;
}

export async function cancelJob(): Promise<boolean> {
  const id = useSpooferStore.getState().activeSpooferJobId;
  if (!id) return false;
  const ok = await invoke<boolean>('spoofer_cancel', { jobId: id }).catch(() => false);
  if (ok) log(`[WARN] ${serviceText('cancelRequested')}`);
  return ok;
}

export async function forceReset() {
  await invoke('force_reset_spoofer_job').catch(() => undefined);
  const spoofer = useSpooferStore.getState();
  spoofer.setIsSpoofing(false);
  spoofer.setActiveSpooferJobId(null);
  spoofer.setIsJobPaused(false);
  useSpooferStore.setState({ jobTarget: null, lastJobTarget: null, isPreparingJob: false });
}

/** Resolves true when no job is running (or false on timeout). */
export function waitForJob(
  timeoutMs: number,
  jobId = useSpooferStore.getState().activeSpooferJobId,
): Promise<boolean> {
  const busy = () => {
    const state = useSpooferStore.getState();
    return (
      (state.isSpoofing || (state.isPreparingJob && state.activeSpooferJobId !== null)) &&
      (!jobId || state.activeSpooferJobId === jobId)
    );
  };
  if (!busy()) return Promise.resolve(true);
  return new Promise((resolve) => {
    const timer = window.setTimeout(
      () => {
        unsubscribe();
        resolve(false);
      },
      Math.min(3_600_000, Math.max(0, timeoutMs)),
    );
    const unsubscribe = useSpooferStore.subscribe((state) => {
      if (
        (!state.isSpoofing && (!state.isPreparingJob || state.activeSpooferJobId === null)) ||
        (jobId && state.activeSpooferJobId !== jobId)
      ) {
        window.clearTimeout(timer);
        unsubscribe();
        resolve(true);
      }
    });
  });
}

export function jobSnapshot() {
  jobEventQueue.flush();
  const s = useSpooferStore.getState();
  const running = s.isSpoofing || (s.isPreparingJob && s.activeSpooferJobId !== null);
  const results = s.lastAssetResults.filter(
    (result) => result.id && Object.hasOwn(s.assetMetadataMap, result.id),
  );
  const byId = new Map(results.map((result) => [result.id, result]));
  const assets: SpooferAssetResult[] = Object.entries(s.assetMetadataMap).map(
    ([id, metadata]) =>
      byId.get(id) ?? { id, ...metadata, stage: s.assetStatuses[id]?.stage ?? 'queued' },
  );
  const counts = countJobResults(results);
  const failed = results.filter((r) => stageFromResult(r) === 'error');
  const permissionFailures = results
    .filter((r) => r.permission?.status === 'failed')
    .map((r) => ({ id: r.id, reason: r.permission?.reason }));
  const status = running
    ? s.jobStatus === 'queued' && !s.isReplacing
      ? 'queued'
      : 'running'
    : s.jobStatus === 'failed' || failed.length || permissionFailures.length
      ? 'failed'
      : 'finished';
  return {
    running,
    done: !running,
    paused: s.isJobPaused,
    jobId: s.activeSpooferJobId ?? s.lastJobId,
    progress: Math.round(s.spoofProgress),
    current: s.spoofCurrentCount,
    total: s.spoofTotalCount,
    status,
    lastResult: running
      ? null
      : {
          succeeded: counts.completed,
          skipped: counts.skipped,
          cancelled: counts.cancelled,
          permissionFailures,
          failed: failed.map((r) => ({
            id: String(r.id ?? ''),
            reason: r.errorReason || r.reason || 'Failed',
          })),
        },
    assets,
    studioPushError: s.studioPushError,
    pathMappings: Object.fromEntries(
      results
        .filter(
          (r) =>
            r.success &&
            r.moderation !== 'rejected' &&
            r.path &&
            (r.meshId ?? r.imageId ?? r.newId),
        )
        .map((r) => [r.path, `rbxassetid://${r.meshId ?? r.imageId ?? r.newId}`]),
    ),
  };
}

export async function retryFailed(): Promise<RunResult> {
  return retryFailedAssets(false);
}

export async function recoverFailed(): Promise<RunResult> {
  return retryFailedAssets(true);
}

async function retryFailedAssets(recovery: boolean): Promise<RunResult> {
  const state = useSpooferStore.getState();
  if (state.lastJobTarget?.kind === 'download') {
    return {
      ok: false,
      reason: 'launch_failed',
      message:
        'Repeat download_assets with the same outputDir to retry; completed originals are reused.',
    };
  }
  const results = state.lastAssetResults;
  const assetTypes: Record<string, string> = {};
  const ids: string[] = [];
  for (const r of results) {
    // A failed grant or moderation review can make a completed upload an error.
    // This retry path starts fresh uploads, so only failed transfers belong here.
    if (
      r.success !== false ||
      r.cancelled ||
      r.skipped ||
      r.moderation ||
      r.permission?.status === 'failed' ||
      (r.type ?? r.assetType) === 'permission' ||
      publishedAssetId(r)
    )
      continue;
    const id = String(r.id ?? '');
    if (!/^[1-9]\d{0,19}$/.test(id)) continue;
    ids.push(id);
    const type = String(r.type || r.assetType || '');
    if (type) assetTypes[id] = type;
  }
  if (!ids.length || (state.lastJobTarget?.kind && state.lastJobTarget.kind !== 'spoof')) {
    return { ok: false, reason: 'no_assets', message: serviceText('noAssets') };
  }
  return launchSpoof(
    { assetIds: ids, assetTypes, ignoreQuota: true },
    {
      results,
      source: state.lastJobSource ?? useSessionStore.getState().source,
      target: state.lastJobTarget,
      recovery,
    },
  );
}

/* ------------------------------------------------------------------ */
/* Applying results                                                    */
/* ------------------------------------------------------------------ */

export function currentReplacements() {
  const state = useSpooferStore.getState();
  return jobReplacements(
    state.lastAssetResults,
    state.lastReplacements,
    useSessionStore.getState().assets.map((asset) => asset.id),
  );
}

export async function pushToStudio(
  mappings?: Record<string, string>,
  options: { persist?: boolean } = {},
) {
  const map = mappings ?? currentReplacements();
  if (Object.keys(map).length === 0) throw new Error('Nenhum mapeamento para aplicar ainda.');
  if (mappings) {
    await applyReplacements(map, !(options.persist ?? false));
  } else {
    const target = useSpooferStore.getState().lastJobTarget;
    if (!target?.studioSessionId)
      throw new Error('The last Studio job target is no longer available. Run the job again.');
    await applyReplacements(map, true, target.studioSessionId, target.animationMode);
  }
  return Object.keys(map).length;
}

export type AnimationMode = NonNullable<Parameters<typeof applyReplacements>[3]>;

/** One replacement batch on a specific Studio window; resolves with the plugin's counts. */
export function applyStudioBatch(
  mappings: Record<string, string>,
  sessionId: string,
  animationMode?: Parameters<typeof applyReplacements>[3],
  timeoutMs?: number,
) {
  return applyReplacements(mappings, true, sessionId, animationMode, timeoutMs);
}

export async function writeSpoofedFile(options: {
  path?: string;
  outputPath?: string;
  mappings?: Record<string, string>;
}) {
  assertAppIsNotUpdating();
  const { lastJobSource, lastJobTarget, lastJobId } = useSpooferStore.getState();
  const source = lastJobSource ?? useSessionStore.getState().source;
  const animationMode =
    lastJobTarget?.animationMode ?? useConfigStore.getState().config.spoofing.animationMode;
  const path = options.path ?? source?.filePath;
  if (!path) throw new Error(serviceText('noFileLoaded'));
  const mappings = options.mappings ?? currentReplacements();
  if (Object.keys(mappings).length === 0) {
    throw new Error(serviceText('noMappings'));
  }
  const result = await invoke<{
    outputPath: string;
    patchesApplied: number;
    patchesFailed: number;
    warnings: string[];
  }>('write_spoofed_place_file', {
    path,
    outputPath: options.outputPath ?? null,
    mappings,
    animationMode,
    cookie: animationMode === 'animation' ? null : getActiveTarget().cookie || null,
    placeId: source?.placeId && source.placeId !== '0' ? source.placeId : null,
  });
  result.outputPath = displayPath(result.outputPath);
  const current = useSpooferStore.getState();
  const currentSource = current.lastJobSource ?? useSessionStore.getState().source;
  if (
    current.lastJobId === lastJobId &&
    currentSource === source &&
    (!source || path === source.filePath)
  ) {
    useSessionStore.getState().setLastFileWrite(result);
  }
  const saved = serviceText(result.patchesFailed > 0 ? 'filePartial' : 'fileSaved', {
    path: result.outputPath,
    count: result.patchesApplied,
    failed: result.patchesFailed,
  });
  log(`[${result.patchesFailed > 0 ? 'WARN' : 'SUCCESS'}] ${saved}`);
  for (const warning of result.warnings) log(`[WARN] ${warning}`);
  return result;
}

/* ------------------------------------------------------------------ */
/* Place-id discovery (private animations)                             */
/* ------------------------------------------------------------------ */

export async function discoverPlaceIds(assetIds?: string[], timeoutSecs = 60) {
  const store = useSpooferStore.getState();
  const { cookie } = getActiveTarget();
  if (cookie.length < 50) throw new Error(serviceText('needCookieProfile'));
  const ids = assetIds?.length ? assetIds : selectedAssetIds();
  if (ids.length === 0) throw new Error(serviceText('nothingToDiscover'));

  store.setIsDiscoveringPlaceIds(true);
  let found = 0;
  const queue = [...ids];
  const concurrency = Math.min(
    useConfigStore.getState().config.advanced.discoveryConcurrency ?? 30,
    ids.length,
  );
  const worker = async () => {
    while (queue.length > 0) {
      const id = queue.shift();
      if (!id) continue;
      store.setAssetStatus(id, { stage: 'discovering_graph', message: 'Procurando Place ID...' });
      try {
        const pid = await Promise.race([
          invoke<string | null>('discover_asset_place_id', {
            assetId: id,
            cookie,
            forcedPlaceId: useSpooferStore.getState().assetForcePlaceIds[id] || null,
          }),
          new Promise<null>((resolve) => setTimeout(() => resolve(null), timeoutSecs * 1000)),
        ]);
        if (pid) {
          found++;
          store.setAssetForcePlaceIds((prev) => ({ ...prev, [id]: pid }));
          store.setAssetStatus(id, { stage: 'done', message: `Place ID: ${pid}` });
        } else {
          store.setAssetStatus(id, { stage: 'error', message: 'Nenhum Place ID encontrado' });
        }
      } catch {
        store.setAssetStatus(id, { stage: 'error', message: 'Falha na busca' });
      }
    }
  };
  try {
    await Promise.all(Array.from({ length: concurrency }, worker));
  } finally {
    store.setIsDiscoveringPlaceIds(false);
  }
  return { searched: ids.length, found };
}

export interface AssetActionOptions {
  files?: import('../stores/spooferStore').PublishFile[];
  assetIds?: string[];
  profile?: string;
  groupId?: string | null;
  grantPermissions?: GrantPermissions;
  pushToStudio?: boolean;
  studioPathMap?: Record<string, string>;
  studioSessionId?: string;
  normalizeCenter?: boolean;
  bundleMeshes?: BundleMeshes;
}

export async function runAssetAction(
  options: AssetActionOptions,
): Promise<{ jobId: string; assets: number }> {
  assertAppIsNotUpdating();
  const state = useSpooferStore.getState();
  if (state.isPreparingJob || state.isSpoofing || state.isReplacing || state.isScanningStudio)
    throw new Error(serviceText('jobBusy'));
  const target = getActiveTarget(options);
  if (target.userId === 'none' || (!target.cookie && !target.apiKey))
    throw new Error(serviceText('noProfile'));
  const grantPermissions = grantPermissionsSchema.parse(
    options.grantPermissions ?? configuredPermissions(),
  );
  const files = options.files?.length ? options.files : undefined;
  const permissionIds = [...new Set(options.assetIds ?? [])];
  const queue = [
    ...(files ?? []).map((file) => ({
      id: file.path,
      name: file.name ?? file.path,
      type: file.type?.toLowerCase() ?? 'asset',
    })),
    ...permissionIds.map(permissionAsset),
  ];
  if (!queue.length) throw new Error(serviceText('noAssets'));
  const studioSessionId = options.pushToStudio
    ? requireStudioSession(options.studioSessionId)
    : null;
  const config = useConfigStore.getState().config;
  const jobId = crypto.randomUUID();
  const kind = files ? 'publish' : 'permissions';
  queueJob(
    jobId,
    {
      kind,
      publishFiles: files,
      grantPermissions,
      studioSessionId,
      animationMode: config.spoofing.animationMode,
      source: null,
      autoApply: options.pushToStudio ?? false,
      studioPathMap: options.studioPathMap,
      userId: target.userId,
      groupId: target.groupId,
      cookie: target.cookie,
      apiKey: target.apiKey,
      permissions: permissionConfig(grantPermissions),
    },
    queue,
  );
  try {
    await invoke('run_spoofer_action', {
      data: {
        jobId,
        publishFiles: files ?? null,
        normalizeCenter: options.normalizeCenter ?? false,
        bundleMeshes: options.bundleMeshes ?? null,
        publishRateLimit: config.advanced.publishRateLimit,
        permissionAssetIds: permissionIds.length ? permissionIds : null,
        grantPermissions,
        cookie: target.cookie,
        apiKey: target.apiKey,
        groupId: target.groupId === 'none' ? null : target.groupId,
        account: { id: target.userId, name: target.accountName },
        group: target.groupId === 'none' ? null : { id: target.groupId, name: target.groupName },
        ...transferSettings(config.advanced),
      },
    });
  } catch (error) {
    failJobLaunch(jobId, String(error));
    throw error;
  }
  return { jobId, assets: queue.length };
}

export function localPathReplacements(
  results: SpooferAssetResult[],
  pathMap: Record<string, string> = {},
) {
  const mappings: Record<string, string> = {};
  for (const result of results) {
    const path = result.path ?? result.id;
    const id = result.meshId ?? result.imageId ?? result.newId;
    if (!result.success || result.moderation === 'rejected' || !path || !id) continue;
    const reference = pathMap[path] ?? (path.startsWith('rbxasset://') ? path : null);
    if (reference)
      mappings[reference.startsWith('rbxasset://') ? reference : `rbxasset://${reference}`] = id;
  }
  return mappings;
}
