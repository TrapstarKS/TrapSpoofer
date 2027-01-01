import {
  AlertOctagon,
  CheckCircle2,
  ChevronDown,
  CircleDashed,
  Download,
  Gauge,
  Loader2,
  Pause,
  Play,
  Search,
  SkipForward,
  Square,
  Upload,
  XCircle,
} from 'lucide-react';
import { memo, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';

import { useLanguage } from '../../../contexts/LanguageContext';
import { cn } from '../../../lib/utils';
import type { SpoofAssetType } from '../../../services/assets';
import { cancelJob, forceReset, pauseJob, resumeJob } from '../../../services/spoofer';
import {
  type AssetStage,
  selectConfirmedUploads,
  useSpooferStore,
} from '../../../stores/spooferStore';
import { Button } from '../../ui/button';
import { useActiveTarget, useNow } from '../hooks';
import { Badge, formatDuration, Kbd, Panel, ProgressBar, TYPE_META } from '../ui';
import { VirtualList } from '../VirtualList';
import {
  type Bucket,
  estimateRate,
  estimateRemainingMs,
  formatPerMinute,
  groupRunRows,
  pushRateSample,
  type RateSample,
  type TypeProgress,
} from './runStats';
import { ariaShortcut, shortcutLabel, useWizardShortcuts } from './shortcuts';

/* ------------------------------------------------------------------ */
/* Header / progress                                                   */
/* ------------------------------------------------------------------ */

/** Throughput and a smoothed ETA for the running job. */
function useRunEstimate(current: number, total: number, startTime: number | null, paused: boolean) {
  // Keep the confirmation average on wall time, even while paused, and
  // timestamp a fresh result without waiting for the next one-second tick.
  useNow(startTime !== null);
  const now = Date.now();
  const [samples, setSamples] = useState<RateSample[]>([]);

  useEffect(() => {
    if (startTime === null) {
      setSamples([]);
      return;
    }
    const start = startTime;
    const sample = { at: Date.now(), done: current };
    setSamples((prev) => pushRateSample(prev.length > 0 && prev[0].at < start ? [] : prev, sample));
  }, [current, startTime]);

  const rate = paused ? null : estimateRate(samples, now, startTime, current);
  return {
    elapsed: startTime === null ? 0 : Math.max(0, now - startTime),
    rate,
    eta: estimateRemainingMs(rate, current, total),
  };
}

function formatRate(rate: number | null, format: Intl.NumberFormat) {
  if (rate === null) return '—';
  if (rate > 0 && rate < 0.01) return `<${format.format(0.01)}`;
  return format.format(rate);
}

function ProgressHeader() {
  const { lang, t, tf } = useLanguage();
  const target = useActiveTarget();
  const progress = useSpooferStore((s) => s.spoofProgress);
  const current = useSpooferStore((s) => s.spoofCurrentCount);
  const total = useSpooferStore((s) => s.spoofTotalCount);
  const status = useSpooferStore((s) => s.spoofStatusText);
  const startTime = useSpooferStore((s) => s.spoofStartTime);
  const paused = useSpooferStore((s) => s.isJobPaused);
  const jobId = useSpooferStore((s) => s.activeSpooferJobId);
  const jobKind = useSpooferStore((s) => s.jobTarget?.kind);
  const pacing = useSpooferStore((s) =>
    s.isSpoofing && !s.isReplacing && s.sessionUploadPacing?.jobId === s.activeSpooferJobId
      ? s.sessionUploadPacing
      : null,
  );
  const confirmedUploads = useSpooferStore(selectConfirmedUploads);
  const [cancelling, setCancelling] = useState(false);
  const { elapsed, rate, eta } = useRunEstimate(current, total, startTime, paused);
  const locale = lang === 'pt' ? 'pt-BR' : lang;
  const perMinute = formatPerMinute(rate, locale);
  const announced = Math.floor(Math.max(0, Math.min(100, progress)) / 10) * 10;
  const rateFormat = useMemo(
    () => new Intl.NumberFormat(locale, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
    [locale],
  );

  const cancel = async () => {
    if (cancelling || !jobId) return;
    setCancelling(true);
    const ok = await cancelJob();
    if (!ok) setCancelling(false);
  };

  useWizardShortcuts({ cancel: () => void cancel() }, Boolean(jobId));

  return (
    <Panel className="p-5">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div className="min-w-0 space-y-1">
          <p className="flex items-center gap-2 text-[15px] font-semibold text-text-primary">
            {paused ? (
              <Pause size={16} className="text-warning" />
            ) : (
              <Loader2 size={16} className="animate-spin text-brand motion-reduce:animate-none" />
            )}
            {paused ? t('flow.run.paused') : t('flow.run.title')}
          </p>
          <p className="truncate text-[13px] text-text-muted">
            {t('flow.run.to').replace('{target}', target.groupName ?? target.accountName)}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {paused ? (
            <Button variant="outline" onClick={() => resumeJob()} disabled={!jobId}>
              <Play />
              {t('flow.run.resume')}
            </Button>
          ) : (
            <Button variant="outline" onClick={() => pauseJob()} disabled={!jobId}>
              <Pause />
              {t('flow.run.pause')}
            </Button>
          )}
          <Button
            variant="destructive"
            onClick={() => void cancel()}
            disabled={!jobId || cancelling}
            aria-keyshortcuts={ariaShortcut('cancel')}
          >
            {cancelling ? (
              <Loader2 className="animate-spin motion-reduce:animate-none" />
            ) : (
              <Square />
            )}
            {cancelling ? t('flow.run.cancelling') : t('flow.run.cancel')}
            {!cancelling && <Kbd className="hidden sm:inline-flex">{shortcutLabel('cancel')}</Kbd>}
          </Button>
        </div>
      </div>

      <div className="mt-5 space-y-2">
        <div className="flex items-baseline justify-between gap-3">
          <span className="text-3xl font-semibold tabular-nums tracking-tight text-text-primary">
            {Math.round(progress)}%
          </span>
          <span className="text-[13px] tabular-nums text-text-secondary">
            {t('flow.run.count')
              .replace('{current}', current.toLocaleString(locale))
              .replace('{total}', total ? total.toLocaleString(locale) : '—')}
          </span>
        </div>
        <ProgressBar value={progress} tone={paused ? 'warn' : 'brand'} className="h-2" />
        <p className="sr-only" aria-live="polite" aria-atomic="true">
          {t('flow.run.announce').replace('{percent}', String(announced))}
        </p>
        <div className="flex flex-wrap items-center justify-between gap-2 text-[12px] text-text-muted">
          <span className="min-w-0 truncate">{status || t('flow.run.preparing')}</span>
          <span className="flex shrink-0 flex-wrap items-center gap-3 tabular-nums">
            <span>
              {t('flow.run.elapsed')} {formatDuration(elapsed)}
            </span>
            <span className="flex items-center gap-1">
              <Gauge size={12} aria-hidden />
              {perMinute === null ? '—' : t('flow.run.rate').replace('{rate}', perMinute)}
            </span>
            <span>
              {t('flow.run.eta')} {eta !== null ? `~${formatDuration(eta)}` : '—'}
            </span>
          </span>
        </div>
        {startTime !== null && jobKind !== 'download' && jobKind !== 'permissions' && (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] tabular-nums text-text-secondary">
            <span className="font-medium">
              {tf('flow.run.uploadRate', {
                rate: formatRate(
                  elapsed > 0 ? (confirmedUploads * 1000) / elapsed : null,
                  rateFormat,
                ),
              })}
            </span>
            {pacing && (
              <span
                className={cn(
                  'inline-flex items-center gap-1.5',
                  pacing.mode === 'cooldown' && 'text-warning',
                )}
              >
                <Gauge size={14} aria-hidden />
                {tf(`flow.run.pacing.${pacing.mode}`, {
                  rate: formatRate(pacing.targetPerSecond, rateFormat),
                })}
              </span>
            )}
          </div>
        )}
      </div>

      {cancelling && (
        <div className="mt-4 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-warning/30 bg-warning/[0.07] px-3 py-2 text-[12.5px] text-text-secondary">
          <span>{t('flow.run.cancelHelp')}</span>
          <Button size="sm" variant="ghost" onClick={() => void forceReset()}>
            <AlertOctagon />
            {t('flow.run.forceReset')}
          </Button>
        </div>
      )}
      {!jobId && <p className="mt-3 text-[12px] text-text-muted">{t('flow.run.starting')}</p>}
    </Panel>
  );
}

/* ------------------------------------------------------------------ */
/* Per-type breakdown                                                  */
/* ------------------------------------------------------------------ */

function typeMeta(type: string): (typeof TYPE_META)[SpoofAssetType] | undefined {
  return Object.hasOwn(TYPE_META, type) ? TYPE_META[type as SpoofAssetType] : undefined;
}

const TypeBreakdown = memo(function TypeBreakdown({ types }: { types: TypeProgress[] }) {
  const { t } = useLanguage();
  if (types.length < 2) return null;
  return (
    <ul
      className="flex shrink-0 flex-wrap gap-2 border-b border-border-subtle/70 px-4 py-2.5"
      aria-label={t('flow.run.byType')}
    >
      {types.map((entry) => {
        const meta = typeMeta(entry.type);
        const Icon = meta?.icon ?? CircleDashed;
        const pct = entry.total > 0 ? (entry.finished / entry.total) * 100 : 0;
        return (
          <li
            key={entry.type}
            className="flex min-w-[150px] flex-1 flex-col gap-1.5 rounded-lg border border-border-subtle bg-bg-base/40 px-3 py-2"
          >
            <span className="flex items-center justify-between gap-2 text-[12px]">
              <span className="flex min-w-0 items-center gap-1.5 text-text-secondary">
                <Icon size={12} className={meta?.className.split(' ')[0]} aria-hidden />
                <span className="truncate">{meta ? t(meta.key) : t('flow.run.otherType')}</span>
              </span>
              <span className="tabular-nums text-text-muted">
                {entry.finished}/{entry.total}
                {entry.failed > 0 && (
                  <span className="ml-1.5 text-danger">
                    {t('flow.run.typeFailed').replace('{count}', String(entry.failed))}
                  </span>
                )}
              </span>
            </span>
            <ProgressBar value={pct} tone={entry.failed > 0 ? 'warn' : 'ok'} className="h-1" />
          </li>
        );
      })}
    </ul>
  );
});

/* ------------------------------------------------------------------ */
/* Per-asset statuses                                                  */
/* ------------------------------------------------------------------ */

function StageIcon({ stage, bucket }: { stage: AssetStage; bucket: Bucket }) {
  if (bucket === 'queued') return <CircleDashed size={15} className="text-text-muted" />;
  if (stage === 'done') return <CheckCircle2 size={15} className="text-success" />;
  if (stage === 'skipped') return <SkipForward size={15} className="text-warning" />;
  if (stage === 'error' || stage === 'cancelled')
    return <XCircle size={15} className="text-danger" />;
  if (stage === 'uploading') return <Upload size={15} className="text-brand" />;
  if (stage === 'downloading') return <Download size={15} className="text-info" />;
  return <Search size={15} className="text-info" />;
}

const WAITING_RE = /rate.?limit|backing off/i;

const StatusRow = memo(function StatusRow({
  id,
  name,
  stage,
  message,
  bucket,
}: {
  id: string;
  name: string;
  stage: AssetStage;
  message?: string;
  bucket: Bucket;
}) {
  const { t } = useLanguage();
  const label = bucket === 'queued' ? t('flow.stage.queued') : t(`flow.stage.${stage}`);
  const waiting = WAITING_RE.test(message ?? '');
  return (
    <div className="mx-2 flex h-[40px] items-center gap-3 rounded-lg px-3 hover:bg-bg-elevated/40">
      <StageIcon stage={stage} bucket={bucket} />
      <div className="min-w-0 flex-1">
        <p className="truncate text-[12.5px] font-medium text-text-primary">{name}</p>
        <p className="truncate font-mono text-[11px] text-text-muted">{id}</p>
      </div>
      <span
        className={cn(
          'max-w-[45%] truncate text-right text-[12px]',
          stage === 'error' ? 'text-danger' : waiting ? 'text-warning' : 'text-text-muted',
        )}
        title={message || label}
      >
        {(stage === 'error' || waiting) && message ? message : label}
      </span>
    </div>
  );
});

const FILTERS: ('all' | Bucket)[] = [
  'all',
  'active',
  'queued',
  'error',
  'done',
  'skipped',
  'cancelled',
];

function AssetStatusList() {
  const { t } = useLanguage();
  const liveStatuses = useSpooferStore((s) => s.assetStatuses);
  const meta = useSpooferStore((s) => s.assetMetadataMap);
  const statuses = useDeferredValue(liveStatuses);
  const [filter, setFilter] = useState<'all' | Bucket>('all');

  const groups = useMemo(() => groupRunRows(statuses, meta), [statuses, meta]);
  const shown = filter === 'all' ? groups.rows : groups.byBucket[filter];

  return (
    <Panel className="flex min-h-[280px] flex-1 flex-col overflow-hidden">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border-subtle/70 px-4 py-2.5">
        <p className="text-[13px] font-semibold text-text-primary">{t('flow.run.assets')}</p>
        <div className="flex flex-wrap items-center gap-1" role="tablist">
          {FILTERS.map((id) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={filter === id}
              onClick={() => setFilter(id)}
              className={cn(
                'flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-2 text-[12px] outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
                filter === id
                  ? 'bg-bg-elevated font-medium text-text-primary'
                  : 'text-text-muted hover:text-text-primary',
              )}
            >
              {t(`flow.run.filter.${id}`)}
              <span className="tabular-nums text-text-muted">
                {id === 'all' ? groups.rows.length : groups.byBucket[id].length}
              </span>
            </button>
          ))}
        </div>
      </div>
      <TypeBreakdown types={groups.byType} />
      <VirtualList
        className="min-h-0 flex-1 py-1"
        items={shown}
        rowHeight={40}
        getKey={(r) => r.id}
        renderRow={(r) => (
          <StatusRow
            id={r.id}
            name={r.name}
            stage={r.stage}
            message={r.message}
            bucket={r.bucket}
          />
        )}
        empty={
          <p className="px-5 py-8 text-center text-[13px] text-text-muted">
            {t('flow.run.noneHere')}
          </p>
        }
      />
    </Panel>
  );
}

/* ------------------------------------------------------------------ */
/* Live log                                                            */
/* ------------------------------------------------------------------ */

const LOG_TAIL = 300;

function logTone(line: string) {
  if (/\[(ERROR|FATAL)\]/i.test(line)) return 'text-danger';
  if (/\[WARN/i.test(line)) return 'text-warning';
  if (/\[SUCCESS\]/i.test(line)) return 'text-success';
  return 'text-text-secondary';
}

function isProblem(line: string) {
  return /\[(ERROR|FATAL|WARN)/i.test(line);
}

function LogLines({ problemsOnly }: { problemsOnly: boolean }) {
  const { t } = useLanguage();
  const logs = useSpooferStore((s) => s.spoofingLogs);
  const ref = useRef<HTMLDivElement>(null);
  const tail = useMemo(() => {
    const recent = logs.slice(-LOG_TAIL);
    return problemsOnly ? recent.filter(isProblem) : recent;
  }, [logs, problemsOnly]);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
    if (nearBottom) el.scrollTop = el.scrollHeight;
  }, [tail]);

  return (
    <div
      ref={ref}
      role="log"
      aria-label={t('flow.run.log')}
      className="max-h-64 overflow-y-auto border-t border-border-subtle/70 bg-bg-base/50 px-4 py-2.5 font-mono text-[11.5px] leading-relaxed"
    >
      {tail.length === 0 ? (
        <p className="text-text-muted">
          {problemsOnly ? t('flow.run.logNoProblems') : t('flow.run.logEmpty')}
        </p>
      ) : (
        tail.map((line, i) => (
          <div key={i} className={cn('break-words whitespace-pre-wrap', logTone(line))}>
            {line.trimEnd()}
          </div>
        ))
      )}
    </div>
  );
}

export function LiveLog({ defaultOpen = false }: { defaultOpen?: boolean }) {
  const { t } = useLanguage();
  const [open, setOpen] = useState(defaultOpen);
  const [problemsOnly, setProblemsOnly] = useState(false);
  const count = useSpooferStore((s) => Math.min(LOG_TAIL, s.spoofingLogs.length));

  return (
    <Panel className="overflow-hidden">
      <div className="flex items-center justify-between gap-2 pr-3">
        <button
          type="button"
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          className="flex min-w-0 flex-1 cursor-pointer items-center justify-between gap-2 px-4 py-3 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/40"
        >
          <span className="flex items-center gap-2 text-[13px] font-semibold text-text-primary">
            <ChevronDown
              size={15}
              className={cn(
                'transition-transform motion-reduce:transition-none',
                !open && '-rotate-90',
              )}
            />
            {t('flow.run.log')}
          </span>
          <Badge>{count}</Badge>
        </button>
        {open && (
          <button
            type="button"
            aria-pressed={problemsOnly}
            onClick={() => setProblemsOnly((v) => !v)}
            className={cn(
              'h-7 shrink-0 cursor-pointer rounded-md px-2 text-[12px] outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
              problemsOnly
                ? 'bg-bg-elevated font-medium text-text-primary'
                : 'text-text-muted hover:text-text-primary',
            )}
          >
            {t('flow.run.logProblems')}
          </button>
        )}
      </div>
      {open && <LogLines problemsOnly={problemsOnly} />}
    </Panel>
  );
}

export default function RunningPanel() {
  return (
    <div className="flex h-full flex-col gap-4">
      <ProgressHeader />
      <AssetStatusList />
      <LiveLog />
    </div>
  );
}
