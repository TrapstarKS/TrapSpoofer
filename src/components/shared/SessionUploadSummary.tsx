import { Gauge } from 'lucide-react';

import { useLanguage } from '../../contexts/LanguageContext';
import { cn } from '../../lib/utils';
import type { SessionUploadStats } from '../../types/tauriEvents';
import { Panel } from '../app/ui';

export default function SessionUploadSummary({
  stats,
  className,
}: {
  stats?: SessionUploadStats | null;
  className?: string;
}) {
  const { lang, t, tf } = useLanguage();
  if (!stats?.attempts) return null;
  const format = new Intl.NumberFormat(lang, { maximumFractionDigits: 2 });
  let limits = stats.limits
    .filter(({ requests, windowSeconds }) => requests >= 0 && windowSeconds > 0)
    .map(({ requests, windowSeconds }) => {
      const rate = requests / windowSeconds;
      if (windowSeconds === 1) return `${format.format(rate)} req/s`;
      return tf('flow.apply.sessionWindow', {
        requests: format.format(requests),
        seconds: format.format(windowSeconds),
        rate: rate > 0 && rate < 0.01 ? `<${format.format(0.01)}` : format.format(rate),
      });
    })
    .join(' · ');
  if (!limits && stats.unspecifiedLimit != null) {
    limits = tf('flow.apply.sessionUnknownWindow', {
      count: format.format(stats.unspecifiedLimit),
    });
  }
  return (
    <Panel
      aria-label={t('uploadAuth.session')}
      className={cn('space-y-1.5 px-4 py-3 text-[12.5px] tabular-nums', className)}
    >
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-text-secondary">
        <span className="inline-flex items-center gap-1.5 font-medium text-text-primary">
          <Gauge size={14} />
          {t('uploadAuth.session')}
        </span>
        {stats.observedSeconds != null && stats.observedSeconds >= 1 && (
          <span>
            {tf('flow.apply.sessionAverage', {
              count: format.format(stats.confirmed),
              seconds: format.format(stats.observedSeconds),
              rate: format.format(stats.confirmed / stats.observedSeconds),
            })}
          </span>
        )}
        <span>
          {tf('flow.apply.sessionPeak', { rate: format.format(stats.peakConfirmedPerSecond) })}
        </span>
        {stats.bestConfirmedPerSecond60s !== null && (
          <span>
            {tf('flow.apply.sessionBestMinute', {
              rate: format.format(stats.bestConfirmedPerSecond60s),
            })}
          </span>
        )}
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-text-muted">
        <span>
          {tf('flow.apply.sessionAccepted', {
            accepted: format.format(stats.accepted),
            attempts: format.format(stats.attempts),
          })}
        </span>
        <span className={stats.throttled ? 'text-warning' : undefined}>
          {tf('flow.apply.sessionThrottled', { count: format.format(stats.throttled) })}
        </span>
        <span>
          {limits ? tf('flow.apply.sessionLimits', { limits }) : t('flow.apply.sessionNoLimit')}
        </span>
      </div>
    </Panel>
  );
}
