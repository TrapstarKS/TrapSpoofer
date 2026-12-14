import { useLanguage } from '../../../contexts/LanguageContext';
import { useSpooferStore } from '../../../stores/spooferStore';
import { useNow } from '../../app/hooks';

/** Remaining time from the average rate so far, or null while there is not enough data. */
export function formatEta(
  startTime: number | null,
  current: number,
  total: number,
  now: number,
): string | null {
  if (!startTime || total <= 0 || current <= 0) return null;
  const elapsedMs = now - startTime;
  if (elapsedMs < 1000) return null;
  const rate = current / (elapsedMs / 1000);
  if (rate <= 0) return null;
  const remaining = Math.max(0, total - current);
  if (remaining === 0) return null;
  const remainingSec = Math.ceil(remaining / rate);
  if (remainingSec < 60) return `${remainingSec}s`;
  if (remainingSec < 3600) {
    const mins = Math.floor(remainingSec / 60);
    const secs = remainingSec % 60;
    return `${mins}m ${secs.toString().padStart(2, '0')}s`;
  }
  const hrs = Math.floor(remainingSec / 3600);
  const mins = Math.floor((remainingSec % 3600) / 60);
  return `${hrs}h ${mins}m`;
}

function percent(current: number, total: number): number {
  if (total <= 0) return 50;
  return Math.min(100, Math.max(5, (current / total) * 100));
}

/**
 * Thin progress strip over the explorer. It owns the job progress
 * subscriptions so that progress ticks do not re-render the whole explorer.
 */
export function ExplorerProgress() {
  const { t, tf } = useLanguage();
  const isSpoofing = useSpooferStore((s) => s.isSpoofing);
  const isReplacing = useSpooferStore((s) => s.isReplacing);
  const isGrantingPermissions = useSpooferStore((s) => s.isGrantingPermissions);
  const spoofProgress = useSpooferStore((s) => s.spoofProgress);
  const spoofStatusText = useSpooferStore((s) => s.spoofStatusText);
  const spoofCurrentCount = useSpooferStore((s) => s.spoofCurrentCount);
  const spoofTotalCount = useSpooferStore((s) => s.spoofTotalCount);
  const spoofStartTime = useSpooferStore((s) => s.spoofStartTime);
  const replaceCurrentCount = useSpooferStore((s) => s.replaceCurrentCount);
  const replaceTotalCount = useSpooferStore((s) => s.replaceTotalCount);
  const replaceStartTime = useSpooferStore((s) => s.replaceStartTime);
  const permissionsCurrentCount = useSpooferStore((s) => s.permissionsCurrentCount);
  const permissionsTotalCount = useSpooferStore((s) => s.permissionsTotalCount);
  const permissionsStartTime = useSpooferStore((s) => s.permissionsStartTime);
  const active = isSpoofing || isReplacing || isGrantingPermissions;
  const now = useNow(active);

  if (!active) return null;

  const eta = isSpoofing
    ? formatEta(spoofStartTime, spoofCurrentCount, spoofTotalCount, now)
    : isReplacing
      ? formatEta(replaceStartTime, replaceCurrentCount, replaceTotalCount, now)
      : formatEta(permissionsStartTime, permissionsCurrentCount, permissionsTotalCount, now);
  const etaText = eta ? ` · ${tf('explorer.progress.eta', { time: eta })}` : '';

  const width = isSpoofing
    ? spoofProgress
    : isReplacing
      ? percent(replaceCurrentCount, replaceTotalCount)
      : percent(permissionsCurrentCount, permissionsTotalCount);

  const label = isSpoofing
    ? `${spoofStatusText || t('explorer.progress.initializing')}${
        spoofTotalCount > 0 ? ` · ${spoofCurrentCount}/${spoofTotalCount}` : ''
      }${etaText}`
    : isReplacing
      ? `${t('explorer.progress.replacing')}${
          replaceTotalCount > 0 ? ` · ${replaceCurrentCount}/${replaceTotalCount}` : '…'
        }${etaText}`
      : `${t('explorer.progress.permissions')}${
          permissionsTotalCount > 0 ? ` · ${permissionsCurrentCount}/${permissionsTotalCount}` : '…'
        }${etaText}`;

  return (
    <div className="pointer-events-none absolute top-0 right-0 left-0 z-50">
      <div className="h-1 w-full overflow-hidden bg-bg-base shadow-md">
        <div
          className="h-full bg-primary transition-all duration-300"
          style={{ width: `${width}%` }}
        />
      </div>
      <div
        role="status"
        className="pointer-events-auto absolute top-1.5 right-3 flex items-center gap-1.5 rounded border border-border-subtle bg-bg-surface/90 px-2.5 py-0.5 font-mono text-[10px] text-text-primary shadow-sm"
      >
        <span className="size-1.5 rounded-full bg-primary" />
        <span>{label}</span>
      </div>
    </div>
  );
}
