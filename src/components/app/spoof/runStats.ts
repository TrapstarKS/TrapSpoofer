import type { AssetStage } from '../../../stores/spooferStore';

export type Bucket = 'active' | 'error' | 'done' | 'queued' | 'skipped' | 'cancelled';

/** Display order of the per-asset list: what needs attention first. */
export const BUCKET_ORDER: readonly Bucket[] = [
  'active',
  'error',
  'queued',
  'done',
  'skipped',
  'cancelled',
];

const ACTIVE_STAGES = new Set<AssetStage>([
  'resolving_location',
  'discovering_usage',
  'discovering_graph',
  'recovering',
  'downloading',
  'uploading',
]);

export function bucketOf(stage: AssetStage): Bucket {
  if (stage === 'error') return 'error';
  if (stage === 'done' || stage === 'skipped' || stage === 'cancelled') return stage;
  if (ACTIVE_STAGES.has(stage)) return 'active';
  return 'queued';
}

export interface StatusRowData {
  id: string;
  name: string;
  stage: AssetStage;
  message?: string;
  bucket: Bucket;
}

export interface TypeProgress {
  type: string;
  total: number;
  finished: number;
  failed: number;
}

export interface RunGroups {
  rows: StatusRowData[];
  byBucket: Record<Bucket, StatusRowData[]>;
  byType: TypeProgress[];
}

/** One linear pass: rows grouped by bucket (stable) plus per-type progress. */
export function groupRunRows(
  statuses: Record<string, { stage: AssetStage; message?: string }>,
  meta: Record<string, { name: string; type: string }>,
): RunGroups {
  const byBucket: Record<Bucket, StatusRowData[]> = {
    active: [],
    error: [],
    queued: [],
    done: [],
    skipped: [],
    cancelled: [],
  };
  const types = new Map<string, TypeProgress>();
  for (const id of Object.keys(statuses)) {
    const status = statuses[id];
    const info = Object.hasOwn(meta, id) ? meta[id] : undefined;
    const bucket = bucketOf(status.stage);
    byBucket[bucket].push({
      id,
      name: info?.name ?? `Asset ${id}`,
      stage: status.stage,
      message: status.message,
      bucket,
    });
    const type = info?.type || 'unknown';
    let entry = types.get(type);
    if (!entry) {
      entry = { type, total: 0, finished: 0, failed: 0 };
      types.set(type, entry);
    }
    entry.total += 1;
    if (bucket === 'error') entry.failed += 1;
    if (bucket !== 'active' && bucket !== 'queued') entry.finished += 1;
  }
  return {
    rows: BUCKET_ORDER.flatMap((bucket) => byBucket[bucket]),
    byBucket,
    byType: [...types.values()].sort((a, b) => b.total - a.total),
  };
}

/* ------------------------------------------------------------------ */
/* Throughput and ETA                                                  */
/* ------------------------------------------------------------------ */

export interface RateSample {
  at: number;
  done: number;
}

export const RATE_WINDOW_MS = 90_000;
const MIN_WINDOW_MS = 15_000;

/**
 * Records a completed-count sample, keeping the samples of the last window
 * plus the newest one before it as the window's starting point.
 */
export function pushRateSample(
  samples: RateSample[],
  sample: RateSample,
  windowMs = RATE_WINDOW_MS,
): RateSample[] {
  const last = samples.at(-1);
  if (last && sample.done < last.done) return [sample];
  if (last && sample.done === last.done) return samples;
  const cutoff = sample.at - windowMs;
  let start = 0;
  while (start < samples.length - 1 && samples[start + 1].at <= cutoff) start += 1;
  return [...samples.slice(start), sample];
}

/**
 * Assets per millisecond: the recent window reacts to slowdowns (rate limits),
 * the whole-run average keeps the estimate from jumping around.
 */
export function estimateRate(
  samples: readonly RateSample[],
  now: number,
  startTime: number | null,
  done: number,
): number | null {
  if (startTime === null || done <= 0) return null;
  const elapsed = now - startTime;
  if (elapsed <= 0) return null;
  const overall = done / elapsed;
  const anchor = samples[0];
  if (!anchor || now - anchor.at < MIN_WINDOW_MS) return overall;
  const recent = Math.max(0, done - anchor.done) / (now - anchor.at);
  return recent * 0.7 + overall * 0.3;
}

/** Rounds an ETA to a step that grows with it, so the countdown does not flicker. */
export function roundEta(ms: number): number {
  const step = ms < 60_000 ? 5_000 : ms < 600_000 ? 15_000 : ms < 3_600_000 ? 60_000 : 300_000;
  return Math.max(step, Math.ceil(ms / step) * step);
}

export function estimateRemainingMs(
  rate: number | null,
  done: number,
  total: number,
): number | null {
  if (rate === null || rate <= 0 || total <= done) return null;
  return roundEta((total - done) / rate);
}

/** Assets per minute, with one decimal below 10. */
export function formatPerMinute(rate: number | null, locale: string): string | null {
  if (rate === null) return null;
  const perMinute = rate * 60_000;
  return perMinute.toLocaleString(locale, {
    maximumFractionDigits: perMinute < 10 ? 1 : 0,
  });
}
