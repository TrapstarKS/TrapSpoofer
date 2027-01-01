import { invoke } from '@tauri-apps/api/core';
import {
  ArrowRight,
  CheckCircle2,
  ChevronDown,
  Clock,
  Download,
  FileSpreadsheet,
  FileText,
  Gauge,
  History,
  Play,
  RotateCcw,
  Search,
  SkipForward,
  Trash2,
  User2,
  XCircle,
} from 'lucide-react';
import { memo, useCallback, useEffect, useMemo, useState } from 'react';

import { useLanguage } from '../../contexts/LanguageContext';
import { saveTextFile, timestampedFileName } from '../../lib/saveText';
import { cn } from '../../lib/utils';
import { buildExplorerTree, type SpoofAsset, type SpoofAssetType } from '../../services/assets';
import { activateProfile, setUploadGroup } from '../../services/spoofer';
import { useConfigStore } from '../../stores/configStore';
import { useSessionStore } from '../../stores/sessionStore';
import { useSpooferStore } from '../../stores/spooferStore';
import { errorText } from '../../utils/errorText';
import { jobReplacements } from '../../utils/jobProgress';
import {
  countSpoofJobResults,
  type SpoofJob,
  type SpoofJobAssetResult,
  spoofJobResultKind,
} from '../../utils/jobTypes';
import { logIsm } from '../../utils/robloxProfiles';
import { goTo } from '../app/nav';
import { useFlowStore } from '../app/spoof/flowStore';
import {
  Badge,
  CopyButton,
  EmptyState,
  formatDuration,
  formatRelative,
  PageShell,
  Panel,
  Skeleton,
} from '../app/ui';
import { VirtualList } from '../app/VirtualList';
import SessionUploadSummary from '../shared/SessionUploadSummary';
import { Button } from '../ui/button';
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from '../ui/dialog';
import {
  indexJobs,
  type JobFilter,
  jobReportCsv,
  type JobSort,
  replayableRows,
  selectJobs,
} from './activity/jobReport';

const FILTERS: JobFilter[] = ['all', 'failed', 'uploaded'];
const SORTS: JobSort[] = ['newest', 'oldest', 'failures'];

const TYPE_ALIASES: Record<string, SpoofAssetType> = {
  animation: 'animation',
  audio: 'audio',
  sound: 'audio',
  image: 'image',
  decal: 'image',
  mesh: 'mesh',
  video: 'video',
};

/** Loads a past job's assets into the Spoofar flow (step "Enviar") so the user can confirm. */
async function loadJobIntoFlow(job: SpoofJob, results: SpoofJobAssetResult[], label: string) {
  const assets: SpoofAsset[] = results.map((r) => {
    const { id } = r;
    const type = TYPE_ALIASES[String(r.type || r.assetType || '').toLowerCase()] ?? 'animation';
    return { id, type, name: r.name || `Asset ${id}`, usages: [], fromScript: false };
  });
  if (assets.length === 0) return;

  // Switch to the profile / group the job used, when we still have it.
  const { config } = useConfigStore.getState();
  const accountId = job.account?.id;
  const groupId = job.group?.id ?? job.config?.groupId ?? null;
  try {
    if (accountId && config.accounts.some((a) => a.id === accountId)) {
      if (config.spoofing.selectedUser !== accountId) await activateProfile(accountId, groupId);
      else if ((config.spoofing.selectedGroup || 'none') !== (groupId || 'none'))
        await setUploadGroup(groupId);
    }
  } catch (e) {
    logIsm('warn', String(e), false);
  }

  const session = useSessionStore.getState();
  session.setSource({ kind: 'manual', label, scannedAt: Date.now() }, assets);
  const spoofer = useSpooferStore.getState();
  spoofer.setRootInstances([buildExplorerTree(assets, label)]);
  spoofer.setLoadedFileName(label);
  spoofer.setLoadedFilePath(null);
  spoofer.setSelectedAssetIds(new Set(assets.map((a) => a.id)));
  spoofer.clearAssetStatuses();

  goTo('spoof');
  useFlowStore.getState().setStep(2);
}

function DeleteHistoryButton({
  description,
  onDelete,
}: {
  description: string;
  onDelete: () => Promise<void>;
}) {
  const { t } = useLanguage();
  const [open, setOpen] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState('');

  const confirm = async () => {
    setDeleting(true);
    setError('');
    try {
      await onDelete();
    } catch (reason) {
      setError(errorText(reason));
      setDeleting(false);
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!deleting) {
          setOpen(next);
          setError('');
        }
      }}
    >
      <DialogTrigger
        render={
          <Button size="sm" variant="ghost" className="ml-auto text-danger hover:text-danger" />
        }
      >
        <Trash2 />
        {t('history.delete')}
      </DialogTrigger>
      <DialogContent showCloseButton={false}>
        <DialogHeader>
          <DialogTitle>{t('history.confirmDelete')}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        {error && (
          <p role="alert" className="break-words text-sm text-danger">
            {t('history.deleteFailed')} {error}
          </p>
        )}
        <DialogFooter>
          <DialogClose render={<Button variant="outline" disabled={deleting} />}>
            {t('common.cancel')}
          </DialogClose>
          <Button variant="destructive" disabled={deleting} onClick={() => void confirm()}>
            {t('history.delete')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

const JobCard = memo(function JobCard({
  job,
  visibleResults,
  open,
  onToggle,
  onDelete,
}: {
  job: SpoofJob;
  visibleResults: SpoofJobAssetResult[];
  open: boolean;
  onToggle: (id: string) => void;
  onDelete: (id: string) => Promise<void>;
}) {
  const { t, lang } = useLanguage();
  const results = job.assetResults ?? [];
  const counts = countSpoofJobResults(results);
  const replay = open ? replayableRows(results) : null;
  const pairs = open
    ? Object.entries(jobReplacements(visibleResults))
        .filter(([original, replacement]) => original !== replacement)
        .map(([original, replacement]) => `${original} -> ${replacement}`)
        .join('\n')
    : '';
  const locale = lang === 'pt' ? 'pt-BR' : lang;
  const date = new Date(job.startTime);
  const dateText = Number.isFinite(date.getTime())
    ? date.toLocaleString(locale, {
        day: '2-digit',
        month: 'short',
        hour: '2-digit',
        minute: '2-digit',
      })
    : job.startTime;

  const openLog = async (logPath?: string | null) => {
    if (!logPath) return;
    try {
      await invoke('open_job_log', { logPath });
    } catch (error) {
      logIsm('error', `${t('history.logFailed')} ${String(error)}`, true);
    }
  };

  const name = job.group?.name || job.account?.name || t('history.unknown');

  const exportCsv = async () => {
    try {
      await saveTextFile(
        timestampedFileName(
          `trapspoofer-job-${job.id}`.replace(/[^\w.-]+/g, '_'),
          'csv',
          Number.isFinite(date.getTime()) ? date : new Date(),
        ),
        jobReportCsv(visibleResults),
        { name: 'CSV', extensions: ['csv'] },
      );
    } catch (error) {
      logIsm('error', `${t('history.exportFailed')} ${errorText(error)}`, true);
    }
  };

  return (
    <Panel className={cn('overflow-hidden transition-colors', open && 'border-border-strong')}>
      <button
        type="button"
        onClick={() => onToggle(job.id)}
        aria-expanded={open}
        className="flex w-full cursor-pointer items-center gap-4 px-4 py-3.5 text-left outline-none hover:bg-bg-elevated/30 focus-visible:ring-2 focus-visible:ring-ring/40"
      >
        <div className="relative size-10 shrink-0">
          {job.account?.avatarUrl ? (
            <img
              src={job.account.avatarUrl}
              alt=""
              className="size-10 rounded-full border border-border-subtle bg-bg-base object-cover"
            />
          ) : (
            <div className="flex size-10 items-center justify-center rounded-full border border-border-subtle bg-bg-base">
              <User2 size={16} className="text-text-muted" />
            </div>
          )}
          {job.group?.iconUrl && (
            <img
              src={job.group.iconUrl}
              alt=""
              className="absolute -right-1 -bottom-1 size-5 rounded-full border-2 border-bg-surface bg-bg-base object-cover"
            />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[13.5px] font-semibold text-text-primary">
            {t('history.to').replace('{name}', name)}
          </p>
          <p className="flex flex-wrap items-center gap-x-2 text-[12px] text-text-muted">
            <span>{dateText}</span>
            <span aria-hidden>·</span>
            <span>{formatRelative(job.startTime, lang)}</span>
            {job.durationMs > 0 && (
              <>
                <span aria-hidden>·</span>
                <span className="flex items-center gap-1">
                  <Clock size={11} />
                  {formatDuration(job.durationMs)}
                </span>
              </>
            )}
          </p>
        </div>
        <div className="hidden items-center gap-1.5 sm:flex">
          {counts.uploaded > 0 && (
            <Badge tone="ok">
              <CheckCircle2 size={11} />
              {counts.uploaded}
            </Badge>
          )}
          {counts.downloaded > 0 && (
            <Badge>
              <Download size={11} />
              {counts.downloaded}
            </Badge>
          )}
          {counts.skipped > 0 && (
            <Badge tone="warn">
              <SkipForward size={11} />
              {counts.skipped}
            </Badge>
          )}
          {counts.failed > 0 && (
            <Badge tone="error">
              <XCircle size={11} />
              {counts.failed}
            </Badge>
          )}
          {counts.cancelled > 0 && (
            <Badge tone="warn">
              <XCircle size={11} />
              {counts.cancelled}
            </Badge>
          )}
        </div>
        <ChevronDown
          size={16}
          className={cn('shrink-0 text-text-muted transition-transform', !open && '-rotate-90')}
        />
      </button>

      {replay && (
        <div className="border-t border-border-subtle/70 bg-bg-base/30 px-4 pt-3 pb-4">
          <div className="mb-3 flex flex-wrap items-center gap-2">
            {replay.all.length > 0 && (
              <Button
                size="sm"
                onClick={() => void loadJobIntoFlow(job, replay.all, t('history.redoLabel'))}
              >
                <Play />
                {t('history.redo')}
              </Button>
            )}
            {replay.failed.length > 0 && (
              <Button
                size="sm"
                variant="outline"
                onClick={() => void loadJobIntoFlow(job, replay.failed, t('history.retryLabel'))}
              >
                <RotateCcw />
                {t('history.retryFailed').replace('{count}', String(replay.failed.length))}
              </Button>
            )}
            {job.logFilePath && (
              <Button size="sm" variant="outline" onClick={() => void openLog(job.logFilePath)}>
                <FileText />
                {t('history.viewLog')}
              </Button>
            )}
            {job.uploadLogPath && (
              <Button size="sm" variant="outline" onClick={() => void openLog(job.uploadLogPath)}>
                <Gauge />
                {t('history.uploadLimits')}
              </Button>
            )}
            {pairs && <CopyButton text={pairs} label={t('history.copyPairs')} className="h-8" />}
            {visibleResults.length > 0 && (
              <Button size="sm" variant="outline" onClick={() => void exportCsv()}>
                <FileSpreadsheet />
                {t('history.exportCsv')}
              </Button>
            )}
            {job.uploadAuth === 'key' && <Badge>{t('profiles.howItWorks.apiKey')}</Badge>}
            {job.uploadAuth === 'session' && !job.sessionUploadStats?.attempts && (
              <Badge>{t('uploadAuth.session')}</Badge>
            )}
            <DeleteHistoryButton
              description={t('history.deleteDescription')
                .replace('{name}', name)
                .replace('{date}', dateText)}
              onDelete={() => onDelete(job.id)}
            />
          </div>

          {job.uploadAuth !== 'key' && (
            <SessionUploadSummary stats={job.sessionUploadStats} className="mb-3" />
          )}
          {visibleResults.length !== results.length && (
            <p className="mb-2 text-xs tabular-nums text-text-muted">
              {t('history.matchingAssets')
                .replace('{count}', String(visibleResults.length))
                .replace('{total}', String(results.length))}
            </p>
          )}
          <div className="overflow-hidden rounded-lg border border-border-subtle/70 bg-bg-base/40">
            <VirtualList
              className={cn('py-1', visibleResults.length > 7 ? 'h-[288px]' : '')}
              items={visibleResults}
              rowHeight={40}
              getKey={(r, i) => `${r.id}-${i}`}
              renderRow={(res) => {
                const kind = spoofJobResultKind(res);
                return (
                  <div className="mx-1 flex h-[40px] items-center gap-3 rounded-md px-2.5 text-[12px] hover:bg-bg-elevated/40">
                    {kind === 'uploaded' ? (
                      <CheckCircle2 size={14} className="shrink-0 text-success" />
                    ) : kind === 'downloaded' ? (
                      <Download size={14} className="shrink-0 text-info" />
                    ) : kind === 'skipped' ? (
                      <SkipForward size={14} className="shrink-0 text-warning" />
                    ) : (
                      <XCircle
                        size={14}
                        className={cn(
                          'shrink-0',
                          kind === 'cancelled' ? 'text-warning' : 'text-danger',
                        )}
                      />
                    )}
                    <span className="w-[120px] max-w-[32%] shrink-0 truncate font-mono text-text-muted">
                      {res.id}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-text-primary">
                      {res.name || t('history.unknownAsset')}
                    </span>
                    {res.newId && (
                      <span className="flex shrink-0 items-center gap-1 font-mono text-success">
                        <ArrowRight size={12} />
                        {res.newId}
                      </span>
                    )}
                    {(kind === 'failed' || kind === 'cancelled' || kind === 'skipped') &&
                      (res.errorReason || res.reason) && (
                        <span
                          className={cn(
                            'max-w-[40%] shrink truncate',
                            kind === 'failed' ? 'text-danger' : 'text-warning',
                          )}
                        >
                          {res.errorReason || res.reason}
                        </span>
                      )}
                  </div>
                );
              }}
              empty={
                <p className="px-4 py-6 text-center text-[12.5px] text-text-muted">
                  {t('history.noAssets')}
                </p>
              }
            />
          </div>
        </div>
      )}
    </Panel>
  );
});

export default function ActivityView() {
  const { t } = useLanguage();
  const [jobs, setJobs] = useState<SpoofJob[]>([]);
  const [isLoading, setIsLoading] = useState(true);
  const [loadError, setLoadError] = useState('');
  const [attempt, setAttempt] = useState(0);
  const [openId, setOpenId] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<JobFilter>('all');
  const [sort, setSort] = useState<JobSort>('newest');
  const completion = useSpooferStore((s) => s.spoofCompletionVersion);

  useEffect(() => {
    let cancelled = false;
    setIsLoading(true);
    setLoadError('');
    invoke<SpoofJob[]>('get_jobs')
      .then((data) => {
        if (cancelled) return;
        if (!Array.isArray(data)) throw new Error(t('history.invalidData'));
        const list = [...data];
        list.sort((a, b) => new Date(b.startTime).getTime() - new Date(a.startTime).getTime());
        setJobs(list);
      })
      .catch((e) => {
        if (!cancelled) setLoadError(errorText(e));
      })
      .finally(() => {
        if (!cancelled) setIsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [completion, attempt, t]);

  const handleDelete = useCallback(async (jobId: string) => {
    await invoke('delete_job', { jobId });
    setJobs((prev) => prev.filter((j) => j.id !== jobId));
  }, []);
  const toggleJob = useCallback((id: string) => setOpenId((cur) => (cur === id ? null : id)), []);

  const indexed = useMemo(() => indexJobs(jobs), [jobs]);
  const visible = useMemo(
    () => selectJobs(indexed, query, filter, sort),
    [indexed, query, filter, sort],
  );

  return (
    <PageShell title={t('history.title')} description={t('history.subtitle')}>
      {loadError && (
        <Panel className="flex flex-wrap items-center justify-between gap-3 p-4">
          <p role="alert" className="min-w-0 break-words text-sm text-danger">
            {t('history.loadFailed')} {loadError}
          </p>
          <Button variant="outline" onClick={() => setAttempt((n) => n + 1)}>
            <RotateCcw />
            {t('history.reload')}
          </Button>
        </Panel>
      )}
      {jobs.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-0 flex-[1_1_220px]">
            <Search
              size={14}
              className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-text-muted"
            />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('history.search')}
              aria-label={t('history.search')}
              className="h-9 w-full rounded-lg border border-border-strong bg-bg-base/50 pr-3 pl-8 text-[13px] text-text-primary outline-none placeholder:text-text-muted/70 focus:border-brand/50 focus:ring-2 focus:ring-brand/15"
            />
          </div>
          <div className="flex items-center gap-1 rounded-lg border border-border-subtle bg-bg-surface/60 p-0.5">
            {FILTERS.map((f) => (
              <button
                key={f}
                type="button"
                aria-pressed={filter === f}
                onClick={() => setFilter(f)}
                className={cn(
                  'h-8 cursor-pointer rounded-md px-3 text-[12.5px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
                  filter === f
                    ? 'bg-bg-elevated text-text-primary'
                    : 'text-text-muted hover:text-text-primary',
                )}
              >
                {t(`history.filter.${f}`)}
              </button>
            ))}
          </div>
          <select
            value={sort}
            onChange={(e) => setSort(e.target.value as JobSort)}
            aria-label={t('history.sort.label')}
            className="h-9 cursor-pointer rounded-lg border border-border-subtle bg-bg-surface/60 px-2.5 text-[12.5px] font-medium text-text-secondary outline-none hover:text-text-primary focus-visible:ring-2 focus-visible:ring-ring/40"
          >
            {SORTS.map((option) => (
              <option key={option} value={option}>
                {t(`history.sort.${option}`)}
              </option>
            ))}
          </select>
        </div>
      )}

      {isLoading && jobs.length === 0 ? (
        <div className="space-y-3">
          {Array.from({ length: 4 }).map((_, i) => (
            <Skeleton key={i} className="h-[68px] rounded-xl" />
          ))}
        </div>
      ) : jobs.length === 0 && loadError ? null : jobs.length === 0 ? (
        <Panel>
          <EmptyState
            icon={<History size={20} />}
            title={t('history.empty')}
            description={t('history.emptyHelp')}
            action={
              <Button onClick={() => goTo('spoof')}>
                {t('history.startFirst')}
                <ArrowRight />
              </Button>
            }
          />
        </Panel>
      ) : visible.length === 0 ? (
        <Panel>
          <EmptyState
            icon={<Search size={20} />}
            title={t('history.noMatch')}
            description={t('history.noMatchHelp')}
            action={
              <Button
                variant="outline"
                onClick={() => {
                  setQuery('');
                  setFilter('all');
                  setSort('newest');
                }}
              >
                {t('history.clearFilters')}
              </Button>
            }
          />
        </Panel>
      ) : (
        <div className="flex flex-col gap-2.5 pb-6">
          {visible.map(({ job, rows }) => (
            <JobCard
              key={job.id}
              job={job}
              visibleResults={rows}
              open={openId === job.id}
              onToggle={toggleJob}
              onDelete={handleDelete}
            />
          ))}
        </div>
      )}
    </PageShell>
  );
}
