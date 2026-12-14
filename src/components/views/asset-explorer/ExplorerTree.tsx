import {
  AlertCircle,
  Check,
  ChevronRight,
  Download,
  Ghost,
  Inbox,
  Loader2,
  Lock,
  SearchX,
  SkipForward,
  Upload,
} from 'lucide-react';
import {
  type KeyboardEvent,
  memo,
  type MouseEvent,
  type ReactNode,
  type SyntheticEvent,
  useCallback,
  useMemo,
  useState,
} from 'react';

import { useLanguage } from '../../../contexts/LanguageContext';
import { cn } from '../../../lib/utils';
import { type AssetStage, useSpooferStore } from '../../../stores/spooferStore';
import type { ParsedAssetRef, RbxInstance } from '../../../utils/robloxPlaceParser/types';
import { VirtualList } from '../../app/VirtualList';
import { Checkbox } from '../../ui/checkbox';
import { Tooltip, TooltipContent, TooltipTrigger } from '../../ui/tooltip';
import {
  buildTreeIndex,
  countSelection,
  flattenTree,
  getAssetId,
  isFullySelected,
  leafIsInspected,
  normalizeQuery,
  type TreeRow,
} from './treeModel';

export { getAssetId, getAssetKey } from './treeModel';

const ROW_HEIGHT = 28;
const EMPTY_REPLACEMENTS: Record<string, string> = {};

/** Click-and-drag across checkboxes paints the same checked state on every row it passes. */
const drag = { active: false, checked: true };

if (typeof window !== 'undefined') {
  window.addEventListener('mouseup', () => {
    drag.active = false;
  });
}

export function getBrightPlaceIdColor(placeId: string): string {
  let hash = 0;
  for (let i = 0; i < placeId.length; i++) {
    hash = (hash << 5) - hash + placeId.charCodeAt(i);
    hash |= 0;
  }
  const hue = Math.abs(hash) % 360;
  return `hsl(${hue}, 85%, 65%)`;
}

export function formatShortId(id: string): string {
  if (!id || id.length <= 16) return id;
  return `${id.slice(0, 8)}...${id.slice(-6)}`;
}

const STAGES: Partial<Record<AssetStage, { icon: ReactNode; color: string; labelKey: string }>> = {
  resolving_location: {
    icon: <Loader2 size={10} className="animate-spin" />,
    color: 'text-blue-400',
    labelKey: 'explorer.tree.stage.resolving',
  },
  discovering_usage: {
    icon: <Loader2 size={10} className="animate-spin" />,
    color: 'text-purple-400',
    labelKey: 'explorer.tree.stage.discoveringUsage',
  },
  discovering_graph: {
    icon: <Loader2 size={10} className="animate-spin" />,
    color: 'text-indigo-400',
    labelKey: 'explorer.tree.stage.discoveringGraph',
  },
  downloading: {
    icon: <Download size={10} />,
    color: 'text-cyan-400',
    labelKey: 'explorer.tree.stage.downloading',
  },
  uploading: {
    icon: <Upload size={10} />,
    color: 'text-amber-400',
    labelKey: 'explorer.tree.stage.uploading',
  },
  done: {
    icon: <Check size={10} />,
    color: 'text-green-400',
    labelKey: 'explorer.tree.stage.done',
  },
  error: {
    icon: <AlertCircle size={10} />,
    color: 'text-red-400',
    labelKey: 'explorer.tree.stage.error',
  },
  skipped: {
    icon: <SkipForward size={10} />,
    color: 'text-muted-foreground',
    labelKey: 'explorer.tree.stage.skipped',
  },
};

function typeIconSrc(type: ParsedAssetRef['type']): string {
  if (type === 'animation' || type === 'raw_keyframe_sequence') return '/icons/Animation.png';
  if (type === 'audio') return '/icons/Sound.png';
  if (type === 'mesh') return '/icons/MeshPart.png';
  if (type === 'image') return '/icons/Decal.png';
  return '/icons/Object.png';
}

const TITLE_PROPS_CLASSES = new Set([
  'Sky',
  'SurfaceAppearance',
  'MaterialVariant',
  'HumanoidDescription',
]);
const HIDDEN_TITLE_PROPS = new Set([
  'Unknown',
  'Value',
  'AnimationContent',
  'AudioContent',
  'MeshContent',
]);

function assetTitle(asset: ParsedAssetRef): string {
  const baseName =
    asset.instanceName || (asset.path ?? '').split('.').pop() || `${asset.type} ${asset.assetId}`;
  const prop = asset.propertyName;
  if (prop && !HIDDEN_TITLE_PROPS.has(prop) && prop !== baseName) {
    if (
      TITLE_PROPS_CLASSES.has(asset.className) ||
      (asset.className === 'MeshPart' && (prop === 'TextureID' || prop === 'MeshId'))
    ) {
      return `${baseName} (${prop})`;
    }
  }
  return baseName;
}

function hideBrokenIcon(event: SyntheticEvent<HTMLImageElement>) {
  event.currentTarget.style.display = 'none';
}

function fallbackClassIcon(event: SyntheticEvent<HTMLImageElement>) {
  const target = event.currentTarget;
  if (!target.src.endsWith('Object.png')) {
    target.src = '/icons/Object.png';
  } else {
    target.style.display = 'none';
  }
}

function StatusBadge({ assetId, className }: { assetId: string; className?: string }) {
  const { t } = useLanguage();
  const status = useSpooferStore((s) => (assetId ? s.assetStatuses?.[assetId] : undefined));
  if (!status || status.stage === 'idle') return null;
  const cfg = STAGES[status.stage];
  if (!cfg) return null;
  const fullMessage = status.message || t(cfg.labelKey);
  const badgeText =
    status.stage === 'error'
      ? status.message?.toLowerCase().includes('no place id')
        ? t('explorer.tree.discoveryFailed')
        : t('explorer.tree.downloadFailed')
      : fullMessage;
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <div
            className={cn(
              'flex shrink-0 items-center gap-1 whitespace-nowrap rounded px-1.5 py-0.5 text-[10px] font-semibold',
              cfg.color,
              className,
            )}
          >
            {cfg.icon}
            <span>{badgeText}</span>
          </div>
        }
      />
      <TooltipContent className="max-w-xs break-words text-xs">{fullMessage}</TooltipContent>
    </Tooltip>
  );
}

function PinBadge({ assetId }: { assetId: string }) {
  const { tf } = useLanguage();
  const pinned = useSpooferStore((s) => (assetId ? s.assetForcePlaceIds?.[assetId] : undefined));
  if (!pinned) return null;
  const color = getBrightPlaceIdColor(pinned);
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <div
            className="flex h-5 w-6 shrink-0 cursor-help items-center justify-center rounded border"
            style={{ color, backgroundColor: `${color}18`, borderColor: `${color}50` }}
          >
            <Lock size={11} style={{ color }} />
          </div>
        }
      />
      <TooltipContent className="whitespace-nowrap font-mono text-xs">
        {tf('explorer.tree.placeId', { id: formatShortId(pinned) })}
      </TooltipContent>
    </Tooltip>
  );
}

function ReplacementBadge({ assetId, className }: { assetId: string; className?: string }) {
  const { tf } = useLanguage();
  const replacement = useSpooferStore((s) => (assetId ? s.lastReplacements?.[assetId] : undefined));
  if (!replacement) return null;
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <div
            className={cn(
              'flex h-5 w-6 shrink-0 cursor-help items-center justify-center rounded border border-emerald-500/30 bg-emerald-500/10 text-emerald-400',
              className,
            )}
          >
            <Inbox size={11} />
          </div>
        }
      />
      <TooltipContent className="whitespace-nowrap font-mono text-xs">
        {tf('explorer.tree.spoofedAs', { id: replacement })}
      </TooltipContent>
    </Tooltip>
  );
}

function GhostBadge() {
  const { t } = useLanguage();
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <div className="ml-1 flex h-5 shrink-0 items-center justify-center gap-1 rounded border border-purple-500/30 bg-purple-500/10 px-1.5 text-[10px] font-bold text-purple-400">
            <Ghost size={11} />
            <span>{t('explorer.tree.ghostId')}</span>
          </div>
        }
      />
      <TooltipContent className="whitespace-nowrap text-xs">
        {t('explorer.tree.ghostHelp')}
      </TooltipContent>
    </Tooltip>
  );
}

function stopClick(event: MouseEvent) {
  event.stopPropagation();
}

const rowClass =
  'group flex h-7 cursor-pointer select-none items-center rounded-sm pr-2 outline-none transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50';

const AssetRow = memo(function AssetRow({
  asset,
  level,
  selected,
  onToggleAsset,
  onInspect,
}: {
  asset: ParsedAssetRef;
  level: number;
  selected: boolean;
  onToggleAsset: (asset: ParsedAssetRef, checked: boolean) => void;
  onInspect: (asset: ParsedAssetRef) => void;
}) {
  const assetId = getAssetId(asset);
  const inspected = useSpooferStore((s) =>
    s.activeInspectAsset ? getAssetId(s.activeInspectAsset) === assetId : false,
  );
  const instanceCount = (asset as ParsedAssetRef & { instanceCount?: number }).instanceCount;

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      onInspect(asset);
    } else if (event.key === ' ') {
      event.preventDefault();
      onToggleAsset(asset, !selected);
    }
  };

  return (
    <div
      tabIndex={0}
      className={cn(rowClass, 'hover:bg-accent/60', inspected && 'bg-primary/15 font-semibold')}
      style={{ paddingLeft: level * 16 + 20 }}
      onClick={() => onInspect(asset)}
      onKeyDown={onKeyDown}
      onMouseEnter={() => {
        if (drag.active) onToggleAsset(asset, drag.checked);
      }}
    >
      <div
        className="checkbox-trigger mr-2 flex shrink-0 cursor-pointer items-center justify-center"
        onMouseDown={(event) => {
          event.stopPropagation();
          drag.active = true;
          drag.checked = !selected;
          onToggleAsset(asset, drag.checked);
        }}
        onClick={stopClick}
      >
        <Checkbox checked={selected} tabIndex={-1} />
      </div>

      <div className="mr-2 flex size-4 shrink-0 items-center justify-center">
        <img
          src={typeIconSrc(asset.type)}
          alt=""
          className="size-full object-contain"
          onError={hideBrokenIcon}
        />
      </div>

      <div className="mr-2 flex min-w-0 flex-1 items-center gap-1.5">
        <span className="truncate text-xs text-foreground/90">{assetTitle(asset)}</span>
        {(instanceCount ?? 1) > 1 && (
          <span className="shrink-0 rounded border border-border-subtle bg-bg-surface px-1 text-[9px] text-muted-foreground">
            {instanceCount}x
          </span>
        )}
      </div>

      <StatusBadge assetId={assetId} className="mr-1" />
      <PinBadge assetId={assetId} />
      <ReplacementBadge assetId={assetId} className="ml-1" />
      {asset.type === 'ghost' && <GhostBadge />}
    </div>
  );
});

const NodeRow = memo(function NodeRow({
  node,
  level,
  expanded,
  checked,
  onToggleExpand,
  onToggleNode,
  onInspect,
}: {
  node: RbxInstance;
  level: number;
  expanded: boolean;
  checked: boolean;
  onToggleExpand: (referent: string, expanded: boolean) => void;
  onToggleNode: (node: RbxInstance, checked: boolean) => void;
  onInspect: (asset: ParsedAssetRef) => void;
}) {
  const { tf } = useLanguage();
  const children = node.children ?? [];
  const assets = node.assets ?? [];
  const hasChildren = children.length > 0;
  const isLeaf = !hasChildren && assets.length > 0;
  const inspected = useSpooferStore((s) => isLeaf && leafIsInspected(node, s.activeInspectAsset));
  const primaryId = isLeaf ? getAssetId(assets[0]) : '';

  const activate = () => {
    if (isLeaf) onInspect(assets[0]);
    else onToggleExpand(node.referent, expanded);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      activate();
    } else if (event.key === ' ') {
      event.preventDefault();
      onToggleNode(node, !checked);
    } else if (event.key === 'ArrowRight' && hasChildren && !expanded) {
      event.preventDefault();
      onToggleExpand(node.referent, expanded);
    } else if (event.key === 'ArrowLeft' && hasChildren && expanded) {
      event.preventDefault();
      onToggleExpand(node.referent, expanded);
    }
  };

  return (
    <div
      tabIndex={0}
      className={cn(
        rowClass,
        'px-1 hover:bg-accent/40',
        inspected && 'bg-primary/15 font-semibold',
      )}
      style={{ paddingLeft: level * 16 }}
      onClick={activate}
      onKeyDown={onKeyDown}
      onMouseEnter={() => {
        if (drag.active) onToggleNode(node, drag.checked);
      }}
    >
      <div
        className="mr-2 flex shrink-0 cursor-pointer items-center justify-center"
        onMouseDown={(event) => {
          event.stopPropagation();
          drag.active = true;
          drag.checked = !checked;
          onToggleNode(node, drag.checked);
        }}
        onClick={stopClick}
      >
        <Checkbox checked={checked} tabIndex={-1} />
      </div>
      {hasChildren ? (
        <div className="mr-1 flex size-4 shrink-0 items-center justify-center">
          <ChevronRight
            size={12}
            className={cn('text-muted-foreground transition-transform', expanded && 'rotate-90')}
          />
        </div>
      ) : (
        <div className="w-1 shrink-0" />
      )}
      <div className="mr-2 flex size-4 shrink-0 items-center justify-center">
        <img
          src={`/icons/${node.className === 'StudioSession' ? 'Place' : node.className}.png`}
          alt=""
          className="size-full object-contain"
          onError={fallbackClassIcon}
        />
      </div>
      <span className="flex-1 overflow-hidden text-ellipsis whitespace-nowrap text-xs text-foreground">
        {node.name}
      </span>
      {isLeaf && assets.length > 1 && (
        <span className="ml-1 shrink-0 rounded border border-border-subtle bg-bg-surface px-1.5 py-0.5 text-[9px] text-muted-foreground">
          {tf('explorer.tree.assetCount', { count: assets.length })}
        </span>
      )}
      {isLeaf && (
        <div className="ml-1 flex shrink-0 items-center gap-1">
          <StatusBadge assetId={primaryId} />
          <PinBadge assetId={primaryId} />
          <ReplacementBadge assetId={primaryId} />
        </div>
      )}
    </div>
  );
});

const getRowKey = (row: TreeRow) => row.key;

/**
 * The explorer tree as a flat, virtualised list: only the rows on screen are
 * mounted, filtering runs once per change instead of once per node, and each
 * row subscribes to its own asset's status.
 */
export const ExplorerTree = memo(function ExplorerTree({
  roots,
  activeAssetFilters,
  searchQuery,
  selectedAssetKeys,
  onToggleAsset,
  onToggleNode,
  onInspectAsset,
  className,
}: {
  roots: RbxInstance[];
  activeAssetFilters: string[];
  searchQuery: string;
  selectedAssetKeys: Set<string>;
  onToggleAsset: (asset: ParsedAssetRef, checked: boolean) => void;
  onToggleNode: (node: RbxInstance, checked: boolean) => void;
  onInspectAsset: (asset: ParsedAssetRef) => void;
  className?: string;
}) {
  const { t } = useLanguage();
  const query = normalizeQuery(searchQuery);
  const searchReplacements =
    useSpooferStore((s) => (query ? s.lastReplacements : undefined)) ?? EMPTY_REPLACEMENTS;
  const [overrides, setOverrides] = useState<ReadonlyMap<string, boolean>>(() => new Map());

  const index = useMemo(
    () => buildTreeIndex(roots, activeAssetFilters, query, searchReplacements),
    [roots, activeAssetFilters, query, searchReplacements],
  );
  const counts = useMemo(
    () => countSelection(roots, activeAssetFilters, selectedAssetKeys),
    [roots, activeAssetFilters, selectedAssetKeys],
  );
  const rows = useMemo(
    () => flattenTree(roots, index, overrides, query.length > 0),
    [roots, index, overrides, query],
  );

  const toggleExpanded = useCallback((referent: string, expanded: boolean) => {
    setOverrides((prev) => {
      const next = new Map(prev);
      next.set(referent, !expanded);
      return next;
    });
  }, []);

  const renderRow = (row: TreeRow) =>
    row.kind === 'node' ? (
      <NodeRow
        node={row.node}
        level={row.level}
        expanded={row.expanded}
        checked={isFullySelected(counts.get(row.node))}
        onToggleExpand={toggleExpanded}
        onToggleNode={onToggleNode}
        onInspect={onInspectAsset}
      />
    ) : (
      <AssetRow
        asset={row.asset}
        level={row.level}
        selected={selectedAssetKeys.has(row.assetKey)}
        onToggleAsset={onToggleAsset}
        onInspect={onInspectAsset}
      />
    );

  return (
    <VirtualList
      items={rows}
      rowHeight={ROW_HEIGHT}
      getKey={getRowKey}
      renderRow={renderRow}
      overscan={12}
      ariaLabel={t('explorer.tree.label')}
      className={className}
      empty={
        <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-[11px] text-text-muted">
          <SearchX size={22} className="opacity-50" />
          <span>{t('explorer.tree.noMatches')}</span>
        </div>
      }
    />
  );
});
