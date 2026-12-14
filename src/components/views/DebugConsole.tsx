import {
  ArrowDown,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  FileDown,
  Pause,
  Play,
  Search,
  Terminal,
  Trash2,
  X,
} from 'lucide-react';
import {
  memo,
  type ReactNode,
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

import { useLanguage } from '../../contexts/LanguageContext';
import { saveTextFile, timestampedFileName } from '../../lib/saveText';
import { cn } from '../../lib/utils';
import {
  clearDebugLogs,
  getDebugLogs,
  type LogEntry,
  subscribeDebugLogs,
} from '../../utils/debugLogger';
import { Button } from '../ui/button';
import { JsonViewer } from '../ui/JsonViewer';
import { Tooltip, TooltipContent, TooltipTrigger } from '../ui/tooltip';
import { countNewer, filterLogs, formatLogLines, groupLogs } from './debugConsoleModel';

function nextFrame(callback: () => void): number {
  if (typeof requestAnimationFrame === 'function') return requestAnimationFrame(() => callback());
  return window.setTimeout(callback, 16);
}

function cancelFrame(id: number) {
  if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(id);
  else window.clearTimeout(id);
}

/** Live log list, applied at most once per frame and only while the console is visible. */
function useLogs(enabled: boolean) {
  const [logs, setLogs] = useState<LogEntry[]>(() => getDebugLogs());
  useEffect(() => {
    if (!enabled) return;
    let frame: number | null = null;
    let pending: LogEntry[] | null = null;
    const unsubscribe = subscribeDebugLogs((next) => {
      pending = next;
      if (frame !== null) return;
      frame = nextFrame(() => {
        frame = null;
        if (pending) setLogs(pending);
        pending = null;
      });
    });
    return () => {
      unsubscribe();
      if (frame !== null) cancelFrame(frame);
    };
  }, [enabled]);
  return logs;
}

interface DebugConsoleProps {
  isOpen: boolean;
  onClose: () => void;

  fill?: boolean;
}

const LEVEL_CONFIG: Record<string, { color: string; bg: string; border: string; dot: string }> = {
  error: {
    color: 'text-red-400',
    bg: 'bg-red-500/5',
    border: 'border-red-500/10',
    dot: 'bg-red-500',
  },
  warn: {
    color: 'text-yellow-400',
    bg: 'bg-yellow-500/5',
    border: 'border-yellow-500/10',
    dot: 'bg-yellow-500',
  },
  success: {
    color: 'text-green-400',
    bg: 'bg-green-500/5',
    border: 'border-green-500/10',
    dot: 'bg-green-500',
  },
  info: {
    color: 'text-blue-400',
    bg: 'bg-blue-500/5',
    border: 'border-blue-500/10',
    dot: 'bg-blue-500',
  },
};

const SOURCE_CONFIG: Record<string, { label: string; tag: string }> = {
  ism: { label: 'ISM', tag: 'text-primary/60' },
  console: { label: 'DEV', tag: 'text-muted-foreground/60' },
};

const ALL_LEVELS = ['info', 'success', 'warn', 'error'];

const LogRow = memo(function LogRow({
  rowKey,
  level,
  source,
  message,
  payload,
  count,
  timestamp,
  expanded,
  onToggle,
}: {
  rowKey: string;
  level: string;
  source: string;
  message: string;
  payload: unknown[] | undefined;
  count: number;
  timestamp: string;
  expanded: boolean;
  onToggle: (key: string) => void;
}) {
  const config = LEVEL_CONFIG[level] ?? LEVEL_CONFIG.info;
  const sourceCfg = SOURCE_CONFIG[source] ?? {
    label: source.toUpperCase(),
    tag: 'text-muted-foreground/60',
  };
  const firstLine = message ? message.split('\n')[0] : '';
  const hasMultipleLines = message.includes('\n');
  const hasPayload = Boolean(payload && payload.length > 0);
  const isExpandable = hasMultipleLines || hasPayload;

  return (
    <div
      className={cn(
        'rounded border transition-colors cursor-default [contain-intrinsic-size:auto_28px] [content-visibility:auto]',
        config.bg,
        config.border,
        'hover:bg-bg-elevated/40',
        expanded ? 'py-1 px-2' : 'h-7 py-0 px-2',
        isExpandable && 'cursor-pointer',
      )}
      onClick={() => isExpandable && onToggle(rowKey)}
    >
      <div className="flex items-center gap-1.5 h-7 min-w-0">
        {isExpandable &&
          (expanded ? (
            <ChevronDown size={11} className="shrink-0 text-muted-foreground/60" />
          ) : (
            <ChevronRight size={11} className="shrink-0 text-muted-foreground/40" />
          ))}
        <span className={cn('uppercase shrink-0 font-bold select-none', config.color)}>
          {level}
        </span>
        <span className={cn('shrink-0 font-bold select-none opacity-50', sourceCfg.tag)}>
          [{sourceCfg.label}]
        </span>
        {count > 1 && (
          <span className="shrink-0 bg-border/40 text-foreground px-1 rounded font-bold text-[9px] select-none">
            ×{count}
          </span>
        )}
        <span className="text-text-primary/90 truncate flex-1 min-w-0">{firstLine}</span>
        <span className="text-muted-foreground/40 shrink-0 select-none tabular-nums text-[9px]">
          {timestamp}
        </span>
      </div>

      {expanded && (
        <div className="flex flex-col gap-1 pl-4 pt-1">
          {hasMultipleLines && (
            <span className="text-text-primary/90 whitespace-pre-wrap leading-relaxed break-words">
              {message
                .split('\n')
                .slice(1)
                .map((line, i) => {
                  if (/^\s*at\s+/.test(line)) {
                    return (
                      <div key={i} className="text-muted-foreground/70 pl-4">
                        ↳ at {line.replace(/^\s*at\s+/, '')}
                      </div>
                    );
                  }
                  return <div key={i}>{line}</div>;
                })}
            </span>
          )}
          {hasPayload && (
            <div className="flex flex-col gap-1.5 mt-1">
              {(payload ?? []).map((p, i) => (
                <div
                  key={i}
                  className="bg-bg-base/40 rounded-md p-1.5 border border-border-subtle/30 overflow-x-auto"
                >
                  <JsonViewer data={p} defaultExpanded={level === 'error'} />
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
});

function HeaderButton({
  label,
  onClick,
  className,
  pressed,
  children,
}: {
  label: string;
  onClick: () => void;
  className?: string;
  pressed?: boolean;
  children: ReactNode;
}) {
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <Button
            variant="ghost"
            size="icon"
            className={cn('h-7 w-7 text-muted-foreground', className)}
            onClick={onClick}
            aria-label={label}
            aria-pressed={pressed}
          >
            {children}
          </Button>
        }
      />
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

export default function DebugConsole({ isOpen, onClose, fill = false }: DebugConsoleProps) {
  const { t } = useLanguage();
  const logs = useLogs(isOpen);
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const [filterSource, setFilterSource] = useState<string>('all');
  const [filterLevels, setFilterLevels] = useState<string[]>(ALL_LEVELS);
  const [query, setQuery] = useState('');
  const deferredQuery = useDeferredValue(query);
  const [frozen, setFrozen] = useState<LogEntry[] | null>(null);
  const [isCopied, setIsCopied] = useState(false);
  const [showGoToBottom, setShowGoToBottom] = useState(false);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const isAutoScrollEnabled = useRef(true);

  const paused = frozen !== null;
  const shownLogs = frozen ?? logs;

  const handleScroll = () => {
    if (scrollContainerRef.current) {
      const { scrollTop, scrollHeight, clientHeight } = scrollContainerRef.current;
      const atBottom = scrollHeight - scrollTop - clientHeight < 50;
      isAutoScrollEnabled.current = atBottom;
      setShowGoToBottom(!atBottom);
    }
  };

  const scrollToBottom = () => {
    if (scrollContainerRef.current) {
      requestAnimationFrame(() => {
        if (scrollContainerRef.current) {
          scrollContainerRef.current.scrollTo({
            top: scrollContainerRef.current.scrollHeight,
            behavior: 'smooth',
          });
        }
      });
      isAutoScrollEnabled.current = true;
      setShowGoToBottom(false);
    }
  };

  const filteredLogs = useMemo(
    () =>
      filterLogs(shownLogs, { source: filterSource, levels: filterLevels, query: deferredQuery }),
    [shownLogs, filterSource, filterLevels, deferredQuery],
  );
  const groupedLogs = useMemo(() => groupLogs(filteredLogs), [filteredLogs]);
  const newWhilePaused = frozen ? countNewer(logs, frozen[frozen.length - 1]) : 0;

  useEffect(() => {
    if (isOpen && scrollContainerRef.current && isAutoScrollEnabled.current) {
      const container = scrollContainerRef.current;
      container.scrollTop = container.scrollHeight;
    }
  }, [groupedLogs, isOpen]);

  const handleCopy = () => {
    const text = formatLogLines(filteredLogs);
    void Promise.resolve(navigator.clipboard.writeText(text)).catch(() => undefined);
    setIsCopied(true);
    window.setTimeout(() => setIsCopied(false), 2000);
  };

  const handleExport = async () => {
    try {
      await saveTextFile(
        timestampedFileName('trapspoofer-console', 'log'),
        formatLogLines(filteredLogs),
        { name: 'Log', extensions: ['log', 'txt'] },
      );
    } catch (error) {
      console.error(t('debug.exportFailed'), error);
    }
  };

  const togglePause = () => {
    if (paused) {
      const container = scrollContainerRef.current;
      if (container) container.scrollTop = container.scrollHeight;
      isAutoScrollEnabled.current = true;
      setShowGoToBottom(false);
      setFrozen(null);
    } else {
      setFrozen(logs);
    }
  };

  const toggleLevel = (val: string) => {
    setFilterLevels((prev) =>
      prev.includes(val) ? prev.filter((v) => v !== val) : [...prev, val],
    );
  };

  const toggleExpanded = useCallback((id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const resetFilters = () => {
    setQuery('');
    setFilterSource('all');
    setFilterLevels(ALL_LEVELS);
  };

  const sources = [
    { value: 'all', label: t('debug.all') },
    { value: 'ism', label: 'ISM' },
    { value: 'console', label: 'DEV' },
  ];

  const levels = [
    { value: 'info', label: t('debug.info') },
    { value: 'success', label: t('debug.success') },
    { value: 'warn', label: t('debug.warn') },
    { value: 'error', label: t('debug.error') },
  ];

  if (!isOpen) return null;

  return (
    <div
      key="debug-console"
      className={cn(
        'relative w-full bg-bg-base/95 flex flex-col z-40 overflow-hidden border-t border-border-subtle',
        fill ? 'h-full' : 'h-1/3 shadow-[0_-10px_40px_rgba(0,0,0,0.3)]',
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5 px-3 py-2 border-b border-border-subtle bg-bg-surface/50 shrink-0">
        <div className="flex flex-wrap items-center gap-3">
          <div className="flex items-center gap-2 text-muted-foreground text-[11px] font-bold uppercase tracking-widest">
            <Terminal size={14} className="text-primary" />
            {t('debug.title')}
          </div>

          <div className="flex items-center gap-1 bg-bg-base/60 rounded-md p-0.5">
            {sources.map((src) => (
              <button
                key={src.value}
                type="button"
                aria-pressed={filterSource === src.value}
                onClick={() => setFilterSource(src.value)}
                className={cn(
                  'px-2 h-6 rounded text-[10px] font-bold uppercase tracking-wider transition-all outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
                  filterSource === src.value
                    ? 'bg-primary text-primary-foreground shadow-sm'
                    : 'text-muted-foreground hover:text-text-primary',
                )}
              >
                {src.label}
              </button>
            ))}
          </div>

          <div className="flex items-center gap-1">
            {levels.map((lvl) => {
              const active = filterLevels.includes(lvl.value);
              const config = LEVEL_CONFIG[lvl.value];
              return (
                <Tooltip key={lvl.value}>
                  <TooltipTrigger
                    render={
                      <button
                        type="button"
                        aria-pressed={active}
                        onClick={() => toggleLevel(lvl.value)}
                        className={cn(
                          'flex items-center gap-1.5 px-2 h-6 rounded text-[10px] font-semibold transition-all outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
                          active
                            ? `${config.color} bg-bg-base/80 border border-border-subtle`
                            : 'text-muted-foreground/40 hover:text-muted-foreground border border-transparent',
                        )}
                      />
                    }
                  >
                    <span
                      className={cn(
                        'w-1.5 h-1.5 rounded-full shrink-0',
                        active ? config.dot : 'bg-muted-foreground/30',
                      )}
                    />
                    {lvl.label}
                  </TooltipTrigger>
                  <TooltipContent>
                    {t('debug.logLevels')}: {lvl.label}
                  </TooltipContent>
                </Tooltip>
              );
            })}
          </div>

          <div className="relative">
            <Search
              size={12}
              className="pointer-events-none absolute top-1/2 left-2 -translate-y-1/2 text-muted-foreground"
            />
            <input
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Escape' && query) {
                  event.stopPropagation();
                  setQuery('');
                }
              }}
              placeholder={t('debug.search')}
              aria-label={t('debug.search')}
              className="h-6 w-44 rounded-md border border-border-subtle bg-bg-base/60 pr-2 pl-6 font-mono text-[11px] text-text-primary outline-none placeholder:text-muted-foreground/60 focus:border-brand/50 focus:ring-2 focus:ring-brand/15"
            />
          </div>
        </div>

        <div className="flex items-center gap-1">
          {paused && (
            <span className="mr-1 rounded bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-semibold text-amber-500">
              {t('debug.paused')}
              {newWhilePaused > 0 &&
                ` · ${t('debug.newEntries').replace('{count}', String(newWhilePaused))}`}
            </span>
          )}
          <span className="text-[10px] text-text-muted font-mono mr-2">
            {t('shell.console.entries').replace('{count}', String(filteredLogs.length))}
          </span>

          <HeaderButton
            label={paused ? t('debug.resume') : t('debug.pause')}
            onClick={togglePause}
            pressed={paused}
            className={paused ? 'text-amber-500 hover:text-amber-400' : 'hover:text-foreground'}
          >
            {paused ? <Play size={14} /> : <Pause size={14} />}
          </HeaderButton>

          <HeaderButton
            label={t('debug.copyLogs')}
            onClick={handleCopy}
            className="hover:text-primary"
          >
            {isCopied ? <Check size={14} className="text-primary" /> : <Copy size={14} />}
          </HeaderButton>

          <HeaderButton
            label={t('debug.export')}
            onClick={() => void handleExport()}
            className="hover:text-primary"
          >
            <FileDown size={14} />
          </HeaderButton>

          <HeaderButton
            label={t('debug.clearLogs')}
            onClick={() => {
              clearDebugLogs();
              if (paused) setFrozen([]);
            }}
            className="hover:text-destructive"
          >
            <Trash2 size={14} />
          </HeaderButton>

          <HeaderButton
            label={t('debug.hideConsole')}
            onClick={onClose}
            className="hover:text-foreground"
          >
            <X size={14} />
          </HeaderButton>
        </div>
      </div>

      {showGoToBottom && (
        <button
          type="button"
          onClick={scrollToBottom}
          className="absolute bottom-4 right-6 bg-bg-surface text-foreground border border-border-subtle px-2.5 py-1.5 rounded-full text-[10px] font-semibold flex items-center gap-1.5 shadow-lg hover:bg-bg-elevated hover:text-primary transition-colors z-50"
        >
          <ArrowDown size={12} /> {t('debug.goToBottom')}
        </button>
      )}

      <div
        ref={scrollContainerRef}
        onScroll={handleScroll}
        role="log"
        aria-live="off"
        className="flex-1 overflow-y-auto px-2 py-2 font-mono text-[11px] flex flex-col gap-0.5 selection:bg-primary/30"
        style={{ overflowAnchor: 'none' }}
      >
        {groupedLogs.length === 0 ? (
          <div className="text-muted-foreground/50 italic flex flex-col items-center justify-center h-full gap-2">
            <Terminal size={32} className="opacity-20" />
            {shownLogs.length > 0 ? (
              <>
                <span>{t('debug.noMatch')}</span>
                <button
                  type="button"
                  onClick={resetFilters}
                  className="not-italic rounded-md border border-border-subtle px-2 py-1 text-[10px] font-semibold text-text-secondary hover:bg-bg-elevated hover:text-text-primary"
                >
                  {t('debug.resetFilters')}
                </button>
              </>
            ) : (
              <span>{t('debug.noLogs')}</span>
            )}
          </div>
        ) : (
          groupedLogs.map((log) => {
            const rowKey = String(log.id);
            return (
              <LogRow
                key={rowKey}
                rowKey={rowKey}
                level={log.level}
                source={log.source}
                message={log.message ?? ''}
                payload={log.payload}
                count={log.count}
                timestamp={log.timestamp}
                expanded={expandedIds.has(rowKey)}
                onToggle={toggleExpanded}
              />
            );
          })
        )}
      </div>
    </div>
  );
}
