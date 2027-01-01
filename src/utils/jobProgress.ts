import type { AssetStage } from '../stores/spooferStore';
import type { SpooferAssetResult, SpooferProgressPayload } from '../types/tauriEvents';
import { appendSpoofingLogs } from './spoofingLogs';

export const terminalStages = new Set<AssetStage>(['done', 'error', 'skipped', 'cancelled']);

export function publishedAssetId(result: SpooferAssetResult) {
  return (
    result.newId ??
    result.newAssetId ??
    result.new_asset_id ??
    result.imageId ??
    result.meshId ??
    result.assetId
  );
}

export function stageFromResult(result: SpooferAssetResult): AssetStage {
  if (result.cancelled) return 'cancelled';
  if (result.skipped) return 'skipped';
  if (result.moderation === 'rejected' || result.permission?.status === 'failed') return 'error';
  return result.success ? 'done' : 'error';
}

export function normalizeJobResults(
  results: SpooferAssetResult[],
  assets: Record<string, { name: string; type: string }>,
  error: string,
  cancelled = false,
): SpooferAssetResult[] {
  const byId = new Map<string, SpooferAssetResult>();
  for (const result of results) {
    const id = String(result.id ?? '');
    if (id && Object.hasOwn(assets, id)) byId.set(id, { ...assets[id], ...result, id });
  }
  return Object.entries(assets).map(
    ([id, metadata]) =>
      byId.get(id) ?? { id, ...metadata, success: false, cancelled, errorReason: error },
  );
}

export function countJobResults(results: SpooferAssetResult[]) {
  const counts = { completed: 0, errors: 0, skipped: 0, cancelled: 0, total: results.length };
  for (const result of results) {
    switch (stageFromResult(result)) {
      case 'done':
        counts.completed += 1;
        break;
      case 'skipped':
        counts.skipped += 1;
        break;
      case 'cancelled':
        counts.cancelled += 1;
        break;
      default:
        counts.errors += 1;
    }
  }
  return counts;
}

function mergeResult(existing: SpooferAssetResult | undefined, result: SpooferAssetResult) {
  if (
    existing &&
    result.moderation === 'pending' &&
    (existing.moderation === 'approved' || existing.moderation === 'rejected') &&
    (existing.assetId ?? publishedAssetId(existing)) ===
      (result.assetId ?? publishedAssetId(result))
  ) {
    return { ...result, moderation: existing.moderation };
  }
  return result;
}

export function mergeJobResults(
  previous: SpooferAssetResult[],
  results: SpooferAssetResult[],
): SpooferAssetResult[] {
  const byId = new Map<string, SpooferAssetResult>();
  for (const result of [...previous, ...results]) {
    if (!result.id) continue;
    byId.set(result.id, mergeResult(byId.get(result.id), result));
  }
  return [...byId.values()];
}

export function jobReplacements(
  results: SpooferAssetResult[],
  history: Record<string, string> = {},
  assetIds: string[] = [],
): Record<string, string> {
  const pairs =
    results.length > 0
      ? results
          .filter(
            (result) => result.success && !result.cancelled && result.moderation !== 'rejected',
          )
          .map((result) => [result.id, result.newId ?? result.newAssetId ?? result.new_asset_id])
      : assetIds.map((id) => [id, history[id]]);
  return Object.fromEntries(
    pairs.filter(
      (pair): pair is [string, string] =>
        typeof pair[0] === 'string' &&
        /^[1-9]\d*$/.test(pair[0]) &&
        typeof pair[1] === 'string' &&
        /^[1-9]\d*$/.test(pair[1]),
    ),
  );
}

export function acceptsJobEvent(activeJobId: string | null, isRunning: boolean, jobId?: string) {
  return Boolean(isRunning && activeJobId && activeJobId === jobId);
}

export function transferStage(
  current: AssetStage,
  transferId: string,
  status: string | undefined,
  jobId: string,
): AssetStage | null {
  if (!transferId.startsWith(`${jobId}:`) || terminalStages.has(current)) return null;
  if (transferId.startsWith(`${jobId}:up:`) || transferId.startsWith(`${jobId}:local:`))
    return 'uploading';
  if (current === 'uploading') return null;
  if (
    status === 'resolving_location' ||
    status === 'discovering_usage' ||
    status === 'discovering_graph' ||
    status === 'recovering'
  )
    return status;
  if (status?.startsWith('downloading')) return 'downloading';
  return null;
}

/* ------------------------------------------------------------------ */
/* Coalesced job events                                                */
/* ------------------------------------------------------------------ */

type AssetStatus = { stage: AssetStage; message?: string };

/** High-frequency backend events, applied to the store in batches. */
export type JobEvent =
  | { kind: 'log'; jobId?: string; line: string }
  | { kind: 'progress'; payload: SpooferProgressPayload }
  | { kind: 'asset-status'; jobId: string; id: string; stage: AssetStage; message?: string }
  | { kind: 'asset-result'; jobId: string; result: SpooferAssetResult }
  | { kind: 'transfer'; id: string; originalAssetId?: string; status?: string; error?: string };

export interface JobEventState {
  activeSpooferJobId: string | null;
  isSpoofing: boolean;
  assetStatuses: Record<string, AssetStatus>;
  assetMetadataMap: Record<string, { name: string; type: string }>;
  lastAssetResults: SpooferAssetResult[];
  spoofingLogs: string[];
  spoofStatusText: string;
  spoofCurrentCount: number;
  spoofTotalCount: number;
  spoofProgress: number;
}

interface ResultIndex {
  assets: JobEventState['assetMetadataMap'];
  positions: Map<string, number>;
  uploaded: Set<string>;
}

// An immutable results snapshot can be replaced by retries or moderation checks.
// Index it lazily, then update only the changed entry as partial results arrive.
const resultIndexes = new WeakMap<SpooferAssetResult[], ResultIndex>();

function indexResult(index: ResultIndex, result: SpooferAssetResult, position: number) {
  const { id } = result;
  if (!id) return;
  index.positions.set(id, position);
  const newId = publishedAssetId(result);
  if (
    newId &&
    /^[1-9]\d*$/.test(newId) &&
    newId !== id &&
    Object.hasOwn(index.assets, id) &&
    (result.type ?? result.assetType ?? index.assets[id].type) !== 'permission' &&
    !result.cacheHit &&
    !result.status &&
    stageFromResult(result) === 'done'
  ) {
    index.uploaded.add(id);
  } else {
    index.uploaded.delete(id);
  }
}

function resultIndex({ lastAssetResults, assetMetadataMap }: JobEventState): ResultIndex {
  const cached = resultIndexes.get(lastAssetResults);
  if (cached?.assets === assetMetadataMap) return cached;
  const index: ResultIndex = {
    assets: assetMetadataMap,
    positions: new Map(),
    uploaded: new Set(),
  };
  lastAssetResults.forEach((result, position) => indexResult(index, result, position));
  resultIndexes.set(lastAssetResults, index);
  return index;
}

export function countConfirmedUploads(state: JobEventState): number {
  return resultIndex(state).uploaded.size;
}

function mergePartialResults(state: JobEventState, results: SpooferAssetResult[]) {
  const previous = state.lastAssetResults;
  const index = resultIndex(state);
  const next = previous.slice();
  // Move the index so a reader of an older snapshot still sees its original count.
  resultIndexes.delete(previous);
  for (const result of results) {
    if (!result.id) continue;
    const position = index.positions.get(result.id) ?? next.length;
    next[position] = mergeResult(next[position], result);
    indexResult(index, next[position], position);
  }
  resultIndexes.set(next, index);
  return next;
}

export type JobEventPatch = Partial<
  Pick<
    JobEventState,
    | 'assetStatuses'
    | 'lastAssetResults'
    | 'spoofingLogs'
    | 'spoofStatusText'
    | 'spoofCurrentCount'
    | 'spoofTotalCount'
    | 'spoofProgress'
  >
>;

function statusOf(statuses: Record<string, AssetStatus>, id: string): AssetStatus | undefined {
  return id && Object.hasOwn(statuses, id) ? statuses[id] : undefined;
}

/**
 * Applies a batch of events in arrival order and returns only the fields that
 * changed, so a burst of events costs one store update instead of one each.
 */
export function reduceJobEvents(
  state: JobEventState,
  events: readonly JobEvent[],
  logLimit = 500,
): JobEventPatch {
  const accepted = (jobId?: string) =>
    acceptsJobEvent(state.activeSpooferJobId, state.isSpoofing, jobId);
  let statuses: Record<string, AssetStatus> | null = null;
  const lines: string[] = [];
  const results: SpooferAssetResult[] = [];
  let statusText = state.spoofStatusText;
  let current = state.spoofCurrentCount;
  let total = state.spoofTotalCount;
  let progress = state.spoofProgress;

  for (const event of events) {
    switch (event.kind) {
      case 'log':
        if (!event.jobId || accepted(event.jobId)) lines.push(event.line);
        break;
      case 'progress': {
        const payload = event.payload;
        if (!accepted(payload.jobId)) break;
        const reported = payload.current;
        if (reported !== undefined && reported < current) break;
        if (payload.message) statusText = payload.message;
        if (payload.total !== undefined && payload.total >= current) total = payload.total;
        if (reported !== undefined) current = Math.min(reported, total);
        if (payload.progress !== undefined || reported !== undefined) {
          const percent = payload.progress ?? (total > 0 ? (current / total) * 100 : 0);
          progress = Math.min(100, Math.max(progress, percent));
        }
        break;
      }
      case 'asset-status': {
        if (!accepted(event.jobId)) break;
        const existing = statusOf(statuses ?? state.assetStatuses, event.id);
        if (!existing || terminalStages.has(existing.stage)) break;
        if (existing.stage === event.stage && existing.message === event.message) break;
        statuses ??= { ...state.assetStatuses };
        statuses[event.id] = { stage: event.stage, message: event.message };
        break;
      }
      case 'asset-result': {
        if (!accepted(event.jobId)) break;
        const id = event.result.id;
        if (!id || !Object.hasOwn(state.assetMetadataMap, id)) break;
        results.push(event.result);
        break;
      }
      case 'transfer': {
        const jobId = state.activeSpooferJobId;
        if (!jobId || !state.isSpoofing) break;
        const assetId = event.originalAssetId || event.id.split(':').at(-1) || '';
        const existing = statusOf(statuses ?? state.assetStatuses, assetId);
        if (!existing || !Object.hasOwn(state.assetMetadataMap, assetId)) break;
        const stage = transferStage(existing.stage, event.id, event.status, jobId);
        const message = event.error || event.status;
        if (!stage || (existing.stage === stage && existing.message === message)) break;
        statuses ??= { ...state.assetStatuses };
        statuses[assetId] = { stage, message };
        break;
      }
    }
  }

  const patch: JobEventPatch = {};
  if (statuses !== null) patch.assetStatuses = statuses;
  if (results.length > 0) patch.lastAssetResults = mergePartialResults(state, results);
  if (lines.length > 0) {
    const logs = appendSpoofingLogs(state.spoofingLogs, lines);
    patch.spoofingLogs = logs.length > logLimit ? logs.slice(logs.length - logLimit) : logs;
  }
  if (statusText !== state.spoofStatusText) patch.spoofStatusText = statusText;
  if (current !== state.spoofCurrentCount) patch.spoofCurrentCount = current;
  if (total !== state.spoofTotalCount) patch.spoofTotalCount = total;
  if (progress !== state.spoofProgress) patch.spoofProgress = progress;
  return patch;
}

export interface JobEventQueue {
  push: (event: JobEvent) => void;
  /** Applies everything queued so far, synchronously. */
  flush: () => void;
  /** Drops queued events without applying them. */
  clear: () => void;
}

export function createJobEventQueue(
  apply: (events: JobEvent[]) => void,
  delayMs = 100,
): JobEventQueue {
  let pending: JobEvent[] = [];
  let timer: ReturnType<typeof setTimeout> | null = null;
  const cancelTimer = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  };
  const flush = () => {
    cancelTimer();
    if (pending.length === 0) return;
    const events = pending;
    pending = [];
    apply(events);
  };
  return {
    push: (event) => {
      pending.push(event);
      timer ??= setTimeout(flush, delayMs);
    },
    flush,
    clear: () => {
      cancelTimer();
      pending = [];
    },
  };
}

/* ------------------------------------------------------------------ */
/* Failure summary                                                     */
/* ------------------------------------------------------------------ */

export interface FailureGroup {
  reason: string;
  count: number;
  ids: string[];
}

/** Groups failures by reason; long digit runs (asset ids) do not split a group. */
export function groupFailureReasons(
  failures: readonly SpooferAssetResult[],
  fallback: string,
): FailureGroup[] {
  const groups = new Map<string, FailureGroup>();
  for (const result of failures) {
    const reason = (result.errorReason || result.reason || fallback).trim() || fallback;
    const key = reason.replace(/\d{4,}/g, '#').toLowerCase();
    let group = groups.get(key);
    if (!group) {
      group = { reason, count: 0, ids: [] };
      groups.set(key, group);
    }
    group.count += 1;
    if (result.id) group.ids.push(String(result.id));
  }
  return [...groups.values()].sort((a, b) => b.count - a.count);
}
