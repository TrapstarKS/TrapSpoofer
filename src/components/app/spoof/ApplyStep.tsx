import {
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  FileDown,
  FolderOpen,
  Loader2,
  MonitorUp,
  Plus,
  RotateCcw,
  Save,
  Search,
  SkipForward,
  Timer,
  XCircle,
} from 'lucide-react';
import { useId, useMemo, useState } from 'react';

import { useLanguage } from '../../../contexts/LanguageContext';
import { useStudioConnectionState } from '../../../contexts/StudioConnectionContext';
import { cn } from '../../../lib/utils';
import {
  pushToStudio,
  recoverFailed,
  retryFailed,
  writeSpoofedFile,
} from '../../../services/spoofer';
import { useConfigStore } from '../../../stores/configStore';
import { useSessionStore } from '../../../stores/sessionStore';
import { useSpooferStore } from '../../../stores/spooferStore';
import { errorText } from '../../../utils/errorText';
import { countJobResults, groupFailureReasons, jobReplacements } from '../../../utils/jobProgress';
import { isTauriRuntime } from '../../../utils/tauriRuntime';
import SessionUploadSummary from '../../shared/SessionUploadSummary';
import { Button } from '../../ui/button';
import { useCopy } from '../hooks';
import {
  Badge,
  CopyButton,
  EmptyState,
  formatDuration,
  Panel,
  PanelHeader,
  ProgressBar,
  Stat,
} from '../ui';
import { VirtualList } from '../VirtualList';
import { resetFlow } from './actions';
import {
  filterMappings,
  formatMappings,
  MAPPING_FILE,
  MAPPING_FORMATS,
  mappingFileName,
  type MappingFormat,
} from './mappingExport';
import { QuotaDialog, RunFailureAlert, useRunLauncher } from './runLauncher';
import { LiveLog } from './RunningPanel';
import { formatPerMinute } from './runStats';

type Mapping = { oldId: string; newId: string; name: string };

/** Mappings of the last job (falls back to the saved mappings for the current session). */
function useJobMappings(): Mapping[] {
  const results = useSpooferStore((state) => state.lastAssetResults);
  const replacements = useSpooferStore((state) => state.lastReplacements);
  const metadata = useSpooferStore((state) => state.assetMetadataMap);
  const assets = useSessionStore((state) => state.assets);
  return useMemo(() => {
    const names = new Map(
      [...assets, ...results].filter((asset) => asset.id).map((asset) => [asset.id, asset.name]),
    );
    return Object.entries(
      jobReplacements(
        results,
        replacements,
        assets.map((asset) => asset.id),
      ),
    ).map(([oldId, newId]) => ({
      oldId,
      newId,
      name: names.get(oldId) || metadata[oldId]?.name || `Asset ${oldId}`,
    }));
  }, [results, replacements, metadata, assets]);
}

function RunHeadline({ stats }: { stats: ReturnType<typeof countJobResults> }) {
  const { t, lang } = useLanguage();
  const run = useSpooferStore((s) => s.lastJobStats);
  const locale = lang === 'pt' ? 'pt-BR' : lang;
  const nothingWorked = stats.completed === 0 && stats.errors > 0;
  const headline =
    stats.errors === 0
      ? t('flow.apply.headlineOk')
      : nothingWorked
        ? t('flow.apply.headlineFailed')
        : t('flow.apply.headlinePartial').replace('{count}', String(stats.errors));
  const rate =
    run && run.durationMs > 0 && run.assets > 0
      ? formatPerMinute(run.assets / run.durationMs, locale)
      : null;

  return (
    <div
      role="status"
      className={cn(
        'flex items-start gap-3 rounded-xl border px-4 py-3.5',
        stats.errors === 0
          ? 'border-success/25 bg-success/[0.06]'
          : nothingWorked
            ? 'border-danger/30 bg-danger/[0.06]'
            : 'border-warning/30 bg-warning/[0.06]',
      )}
    >
      {stats.errors === 0 ? (
        <CheckCircle2 size={18} className="mt-0.5 shrink-0 text-success" />
      ) : (
        <AlertTriangle
          size={18}
          className={cn('mt-0.5 shrink-0', nothingWorked ? 'text-danger' : 'text-warning')}
        />
      )}
      <div className="min-w-0 space-y-0.5">
        <p className="text-sm font-semibold text-text-primary">{headline}</p>
        {run && run.assets > 0 && (
          <p className="flex flex-wrap items-center gap-x-1.5 text-[12.5px] text-text-muted">
            <Timer size={12} aria-hidden />
            {t('flow.apply.runDetail')
              .replace('{count}', run.assets.toLocaleString(locale))
              .replace('{duration}', formatDuration(run.durationMs))}
            {rate !== null && <span>· {t('flow.run.rate').replace('{rate}', rate)}</span>}
          </p>
        )}
      </div>
    </div>
  );
}

function Summary() {
  const { t } = useLanguage();
  const results = useSpooferStore((s) => s.lastAssetResults);
  const sessionStats = useSpooferStore((s) =>
    !s.isSpoofing && s.lastSessionUploadStats?.jobId === s.lastJobId
      ? s.lastSessionUploadStats
      : null,
  );
  const stats = useMemo(() => countJobResults(results), [results]);
  if (results.length === 0) return null;
  return (
    <>
      <RunHeadline stats={stats} />
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <Stat
          label={
            <span className="flex items-center gap-1.5">
              <CheckCircle2 size={13} className="text-success" />
              {t('flow.apply.succeeded')}
            </span>
          }
          value={stats.completed}
        />
        <Stat
          label={
            <span className="flex items-center gap-1.5">
              <SkipForward size={13} className="text-warning" />
              {t('flow.apply.skipped')}
            </span>
          }
          value={stats.skipped}
        />
        <Stat
          label={
            <span className="flex items-center gap-1.5">
              <XCircle size={13} className="text-danger" />
              {t('flow.apply.failed')}
            </span>
          }
          value={stats.errors}
        />
        <Stat label={t('flow.apply.cancelled')} value={stats.cancelled} />
        <SessionUploadSummary stats={sessionStats} className="col-span-full" />
      </div>
    </>
  );
}

/* ------------------------------------------------------------------ */
/* Apply targets                                                       */
/* ------------------------------------------------------------------ */

function StudioApply({ mappings }: { mappings: Mapping[] }) {
  const { t } = useLanguage();
  const { studioConnected } = useStudioConnectionState();
  const isReplacing = useSpooferStore((s) => s.isReplacing);
  const current = useSpooferStore((s) => s.replaceCurrentCount);
  const total = useSpooferStore((s) => s.replaceTotalCount);
  const replaceError = useSpooferStore((s) => s.replaceError);
  const toast = useSpooferStore((s) => s.showToast);
  const [applied, setApplied] = useState(false);

  const apply = async () => {
    try {
      await pushToStudio();
      setApplied(true);
    } catch (e) {
      toast('error', errorText(e));
    }
  };

  const pct = total > 0 ? (current / total) * 100 : undefined;
  const alreadySent = applied;

  return (
    <Panel>
      <PanelHeader
        icon={<MonitorUp size={16} />}
        title={t('flow.apply.studioTitle')}
        description={alreadySent ? t('flow.apply.studioAutoSent') : t('flow.apply.studioHelp')}
      />
      <div className="space-y-4 px-5 pt-4 pb-5">
        {isReplacing && (
          <div className="space-y-2" aria-live="polite">
            <div className="flex items-center justify-between text-[13px] text-text-secondary">
              <span className="flex items-center gap-2">
                <Loader2 size={14} className="animate-spin text-brand" />
                {t('flow.apply.patching')}
              </span>
              {total > 0 && (
                <span className="tabular-nums text-text-muted">
                  {current}/{total}
                </span>
              )}
            </div>
            <ProgressBar value={pct} indeterminate={pct === undefined} />
          </div>
        )}
        {replaceError && !isReplacing && (
          <p className="rounded-lg border border-danger/30 bg-danger/[0.07] px-3 py-2 text-[12.5px] text-text-secondary">
            {t('flow.apply.patchError')}
          </p>
        )}
        {!studioConnected && (
          <p className="rounded-lg border border-warning/30 bg-warning/[0.07] px-3 py-2 text-[12.5px] text-text-secondary">
            {t('flow.apply.studioOffline')}
          </p>
        )}
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="lg"
            className="h-10 px-4"
            variant={alreadySent ? 'outline' : 'default'}
            disabled={isReplacing || mappings.length === 0}
            onClick={() => void apply()}
          >
            {isReplacing ? <Loader2 className="animate-spin" /> : <MonitorUp />}
            {alreadySent ? t('flow.apply.reapply') : t('flow.apply.apply')}
          </Button>
        </div>
        <div className="flex items-start gap-2.5 rounded-lg border border-info/25 bg-info/[0.06] px-3 py-2.5 text-[12.5px] leading-relaxed text-text-secondary">
          <Save size={14} className="mt-0.5 shrink-0 text-info" />
          <span>{t('flow.apply.saveReminder')}</span>
        </div>
      </div>
    </Panel>
  );
}

function FileApply({ hasMappings }: { hasMappings: boolean }) {
  const { t } = useLanguage();
  const sessionSource = useSessionStore((s) => s.source);
  const jobSource = useSpooferStore((s) => s.lastJobSource);
  const source = jobSource ?? sessionSource;
  const lastWrite = useSessionStore((s) => s.lastFileWrite);
  const toast = useSpooferStore((s) => s.showToast);
  const { copy } = useCopy();
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState('');
  const warnings = lastWrite?.warnings ?? [];

  const save = async () => {
    if (saving || !source?.filePath) return;
    setSaving(true);
    setSaveError('');
    try {
      let outputPath: string | undefined;
      if (isTauriRuntime()) {
        const job = useSpooferStore.getState();
        const { save: saveDialog } = await import('@tauri-apps/plugin-dialog');
        const ext = source.filePath.split('.').pop() ?? 'rbxl';
        const picked = await saveDialog({
          defaultPath: source.filePath.replace(/(\.[^.\\/]+)$/, '_spoofed$1'),
          filters: [{ name: 'Roblox', extensions: [ext] }],
        });
        if (!picked) return;
        const current = useSpooferStore.getState();
        if (
          (current.lastJobSource ?? useSessionStore.getState().source) !== source ||
          current.lastJobId !== job.lastJobId ||
          current.lastAssetResults !== job.lastAssetResults ||
          current.lastReplacements !== job.lastReplacements
        ) {
          throw new Error(t('flow.apply.resultsChanged'));
        }
        outputPath = picked;
      }
      const result = await writeSpoofedFile({ outputPath });
      toast(
        result.patchesFailed > 0 || result.patchesApplied === 0 ? 'info' : 'success',
        result.patchesFailed > 0
          ? t('flow.apply.fileDone')
              .replace('{applied}', String(result.patchesApplied))
              .replace('{failed}', String(result.patchesFailed))
          : t('flow.apply.fileSaved').replace('{count}', String(result.patchesApplied)),
      );
    } catch (e) {
      setSaveError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  const openFolder = async (path: string) => {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      if (!(await invoke<boolean>('reveal_in_folder', { path }))) {
        toast('error', t('flow.apply.fileMissing'));
      }
    } catch {
      if (await copy(path)) toast('info', t('flow.apply.pathCopied'));
      else toast('error', t('flow.apply.revealFailed'));
    }
  };

  return (
    <Panel>
      <PanelHeader
        icon={<FileDown size={16} />}
        title={t('flow.apply.fileTitle')}
        description={t('flow.apply.fileHelp').replace('{file}', source?.label ?? '')}
      />
      <div className="space-y-4 px-5 pt-4 pb-5">
        <Button
          size="lg"
          className="h-10 px-4"
          disabled={saving || !hasMappings || !source?.filePath}
          onClick={() => void save()}
        >
          {saving ? <Loader2 className="animate-spin" /> : <Save />}
          {saving ? t('flow.apply.fileSaving') : t('flow.apply.fileSave')}
        </Button>
        {saveError && (
          <p role="alert" className="break-words text-[13px] text-danger">
            {t('flow.apply.fileFailed')} {saveError}
          </p>
        )}
        {lastWrite && (
          <div
            className={cn(
              'space-y-2 rounded-xl border px-4 py-3',
              lastWrite.patchesFailed > 0 || lastWrite.patchesApplied === 0
                ? 'border-warning/25 bg-warning/[0.06]'
                : 'border-success/25 bg-success/[0.06]',
            )}
          >
            <p className="flex items-center gap-2 text-[13px] font-semibold text-text-primary">
              {lastWrite.patchesFailed > 0 || lastWrite.patchesApplied === 0 ? (
                <XCircle size={15} className="text-warning" />
              ) : (
                <CheckCircle2 size={15} className="text-success" />
              )}
              {t('flow.apply.fileDone')
                .replace('{applied}', String(lastWrite.patchesApplied))
                .replace('{failed}', String(lastWrite.patchesFailed))}
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <code
                dir="auto"
                className="min-w-0 flex-[1_1_12rem] select-text break-all rounded-md bg-bg-base/60 px-2 py-1 font-mono text-[12px] text-text-secondary"
              >
                {lastWrite.outputPath}
              </code>
              <CopyButton text={lastWrite.outputPath} />
              <Button
                size="sm"
                variant="outline"
                onClick={() => void openFolder(lastWrite.outputPath)}
              >
                <FolderOpen />
                {t('flow.apply.openFolder')}
              </Button>
            </div>
            {warnings.length > 0 && (
              <ul className="list-disc space-y-0.5 break-words pl-5 text-[12px] text-warning">
                {warnings.slice(0, 5).map((w, i) => (
                  <li key={i}>{w}</li>
                ))}
              </ul>
            )}
            {warnings.length > 5 && (
              <details key={lastWrite.outputPath} className="text-[12px] text-warning">
                <summary className="w-fit cursor-pointer rounded-md py-2.5 font-medium focus-visible:outline-2 focus-visible:outline-ring">
                  {t('flow.apply.moreWarnings').replace('{count}', String(warnings.length - 5))}
                </summary>
                <ul className="list-disc space-y-0.5 break-words pl-5">
                  {warnings.slice(5).map((warning, i) => (
                    <li key={i}>{warning}</li>
                  ))}
                </ul>
              </details>
            )}
          </div>
        )}
      </div>
    </Panel>
  );
}

/* ------------------------------------------------------------------ */
/* Results + failures                                                  */
/* ------------------------------------------------------------------ */

function ResultsTable({ mappings }: { mappings: Mapping[] }) {
  const { t } = useLanguage();
  const toast = useSpooferStore((s) => s.showToast);
  const { copied, copy } = useCopy();
  const [format, setFormat] = useState<MappingFormat>('txt');
  const [query, setQuery] = useState('');
  const shown = useMemo(() => filterMappings(mappings, query), [mappings, query]);
  const file = MAPPING_FILE[format];

  const exportFile = async () => {
    const text = formatMappings(mappings, format);
    try {
      if (isTauriRuntime()) {
        const { save } = await import('@tauri-apps/plugin-dialog');
        const path = await save({
          defaultPath: mappingFileName(format),
          filters: [{ name: file.label, extensions: [file.extension] }],
        });
        if (!path) return;
        const { writeTextFile } = await import('@tauri-apps/plugin-fs');
        await writeTextFile(path, text);
        toast('success', t('flow.apply.exported'));
      } else {
        const url = URL.createObjectURL(new Blob([text], { type: file.mime }));
        const a = document.createElement('a');
        a.href = url;
        a.download = mappingFileName(format);
        a.click();
        URL.revokeObjectURL(url);
      }
    } catch (e) {
      toast('error', errorText(e));
    }
  };

  const copyAll = async () => {
    if (!(await copy(formatMappings(mappings, format), 'mappings'))) {
      toast('error', t('flow.apply.copyFailed'));
    }
  };

  return (
    <Panel className="flex flex-col overflow-hidden">
      <PanelHeader
        title={t('flow.apply.resultsTitle')}
        description={t('flow.apply.resultsHelp').replace('{count}', String(mappings.length))}
      />
      {mappings.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 px-5 pt-3">
          <div
            role="group"
            aria-label={t('flow.apply.format')}
            className="flex items-center gap-0.5 rounded-lg border border-border-subtle bg-bg-base/40 p-0.5"
          >
            {MAPPING_FORMATS.map((option) => (
              <button
                key={option}
                type="button"
                aria-pressed={format === option}
                onClick={() => setFormat(option)}
                className={cn(
                  'h-6 cursor-pointer rounded-md px-2 text-[11.5px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
                  format === option
                    ? 'bg-bg-elevated text-text-primary'
                    : 'text-text-muted hover:text-text-primary',
                )}
              >
                {MAPPING_FILE[option].label}
              </button>
            ))}
          </div>
          <Button size="sm" variant="outline" onClick={() => void copyAll()}>
            {copied === 'mappings' ? <Check /> : <Copy />}
            {copied === 'mappings' ? t('shell.common.copied') : t('flow.apply.copyAll')}
          </Button>
          <Button size="sm" variant="outline" onClick={() => void exportFile()}>
            <FileDown />
            {t('flow.apply.exportAs').replace('{ext}', file.extension)}
          </Button>
          {mappings.length > 8 && (
            <div className="relative ml-auto min-w-[180px] flex-1 sm:max-w-[240px]">
              <Search
                size={13}
                className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-text-muted"
              />
              <input
                type="search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('flow.apply.filterResults')}
                aria-label={t('flow.apply.filterResults')}
                className="h-7 w-full rounded-md border border-border-strong bg-bg-base/50 pr-2 pl-7 text-[12.5px] text-text-primary outline-none placeholder:text-text-muted/70 focus:border-brand/50 focus:ring-2 focus:ring-brand/15"
              />
            </div>
          )}
        </div>
      )}
      <div className="mt-4 border-t border-border-subtle/70">
        {mappings.length === 0 ? (
          <EmptyState
            className="py-8"
            title={t('flow.apply.noResults')}
            description={t('flow.apply.noResultsHelp')}
          />
        ) : (
          <VirtualList
            className={cn('py-1', shown.length > 8 ? 'h-[320px]' : '')}
            items={shown}
            rowHeight={40}
            getKey={(m) => m.oldId}
            ariaLabel={t('flow.apply.resultsTitle')}
            empty={
              <p className="px-5 py-6 text-center text-[13px] text-text-muted">
                {t('flow.review.noMatch')}
              </p>
            }
            renderRow={(m) => (
              <div className="group mx-2 flex h-[40px] items-center gap-3 rounded-lg px-3 hover:bg-bg-elevated/40">
                <span className="min-w-0 flex-1 truncate text-[12.5px] text-text-primary">
                  {m.name}
                </span>
                <span className="font-mono text-[12px] tabular-nums text-text-muted">
                  {m.oldId}
                </span>
                <ArrowRight size={13} className="shrink-0 text-text-muted" />
                <span className="font-mono text-[12px] font-medium tabular-nums text-success">
                  {m.newId}
                </span>
                <span className="opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
                  <CopyButton text={m.newId} size="xs" />
                </span>
              </div>
            )}
          />
        )}
      </div>
    </Panel>
  );
}

function FailedList() {
  const { t } = useLanguage();
  const results = useSpooferStore((s) => s.lastAssetResults);
  const busy = useSpooferStore((s) => s.isPreparingJob || s.isSpoofing || s.isReplacing);
  const runner = useRunLauncher();
  const recoveryHelpId = useId();
  const failed = useMemo(
    () => results.filter((r) => !r.success && !r.skipped && !r.cancelled),
    [results],
  );
  const fallbackReason = t('flow.apply.unknownError');
  const groups = useMemo(
    () => groupFailureReasons(failed, fallbackReason),
    [failed, fallbackReason],
  );
  const failedIds = useMemo(
    () =>
      failed
        .map((r) => String(r.id ?? ''))
        .filter(Boolean)
        .join('\n'),
    [failed],
  );
  const disabled = busy || runner.launching;
  if (failed.length === 0) return null;

  return (
    <Panel className="overflow-hidden border-danger/25">
      <PanelHeader
        icon={<XCircle size={16} className="text-danger" />}
        title={t('flow.apply.failedTitle').replace('{count}', String(failed.length))}
        description={t('flow.apply.failedHelp')}
        actions={
          <>
            {failedIds && (
              <CopyButton
                text={failedIds}
                label={t('flow.apply.copyFailedIds')}
                className="hidden border border-border-subtle sm:inline-flex"
              />
            )}
            <Button onClick={() => void runner.launch(retryFailed)} disabled={disabled}>
              {runner.launching ? (
                <Loader2 className="animate-spin motion-reduce:animate-none" />
              ) : (
                <RotateCcw />
              )}
              {t('flow.apply.retry')}
            </Button>
          </>
        }
      />
      {groups.length < failed.length && (
        <div className="mt-3 space-y-1.5 px-5">
          <p className="text-[12px] font-medium text-text-muted">{t('flow.apply.reasonsTitle')}</p>
          <div className="flex flex-col gap-1">
            {groups.slice(0, 5).map((group) => (
              <p
                key={group.reason}
                className="flex items-baseline gap-2 text-[12.5px] text-text-secondary"
              >
                <span className="shrink-0 rounded-md bg-danger/10 px-1.5 font-semibold tabular-nums text-danger">
                  {group.count}×
                </span>
                <span className="min-w-0 break-words">{group.reason}</span>
              </p>
            ))}
          </div>
        </div>
      )}
      <div className="mt-4 space-y-3 border-t border-border-subtle/70 px-2 py-2">
        {runner.failure && (
          <div className="px-3 pt-2">
            <RunFailureAlert failure={runner.failure} onDismiss={runner.dismissFailure} />
          </div>
        )}
        <ul className="max-h-[260px] overflow-y-auto">
          {failed.slice(0, 500).map((r, i) => (
            <li
              key={`${r.id}-${i}`}
              className="flex items-center gap-3 rounded-lg px-3 py-2 hover:bg-bg-elevated/40"
            >
              <XCircle size={14} className="shrink-0 text-danger" />
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[12.5px] text-text-primary">
                  {r.name || `Asset ${r.id}`}{' '}
                  <span className="font-mono text-text-muted">{r.id}</span>
                </span>
                <span className="block truncate text-[12px] text-danger/90">
                  {r.errorReason || r.reason || t('flow.apply.unknownError')}
                </span>
              </span>
            </li>
          ))}
        </ul>
      </div>
      <div className="space-y-2 border-t border-border-subtle/70 px-5 py-4">
        <Button
          variant="outline"
          disabled={disabled}
          aria-describedby={recoveryHelpId}
          onClick={() => void runner.launch(recoverFailed)}
        >
          <RotateCcw />
          {t('flow.apply.recoverFailed')}
        </Button>
        <p id={recoveryHelpId} className="text-[12.5px] leading-relaxed text-text-muted">
          {t('flow.apply.recoveryHelp')}
        </p>
      </div>
      <QuotaDialog
        quota={runner.quota}
        onConfirm={() => void runner.confirmQuota()}
        onCancel={runner.cancelQuota}
      />
    </Panel>
  );
}

export default function ApplyStep() {
  const { t } = useLanguage();
  const sessionSourceKind = useSessionStore((s) => s.source?.kind);
  const jobSourceKind = useSpooferStore((s) => s.lastJobSource?.kind);
  const sourceKind = jobSourceKind ?? sessionSourceKind;
  const downloadOnly = useConfigStore((s) => s.config.spoofing.downloadOnly);
  const mappings = useJobMappings();

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto flex max-w-4xl flex-col gap-5 px-3 py-6 sm:px-6 lg:px-8">
        <div className="flex flex-wrap items-end justify-between gap-3">
          <div className="space-y-1">
            <h1 className="text-xl font-semibold tracking-tight text-text-primary">
              {t('flow.apply.title')}
            </h1>
            <p className="text-sm text-text-muted">
              {downloadOnly ? t('flow.apply.subtitleDownload') : t('flow.apply.subtitle')}
            </p>
          </div>
          <Button variant="outline" onClick={resetFlow}>
            <Plus />
            {t('flow.apply.newSpoof')}
          </Button>
        </div>

        <Summary />

        {!downloadOnly &&
          (sourceKind === 'file' ? (
            <FileApply hasMappings={mappings.length > 0} />
          ) : (
            <StudioApply mappings={mappings} />
          ))}

        <FailedList />
        <ResultsTable mappings={mappings} />
        <LiveLog />

        <div className="flex justify-center pb-4">
          <Badge className="h-6 px-3 text-[12px]">{t('flow.apply.historyHint')}</Badge>
        </div>
      </div>
    </div>
  );
}
