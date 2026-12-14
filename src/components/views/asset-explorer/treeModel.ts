import type { ParsedAssetRef, RbxInstance } from '../../../utils/robloxPlaceParser/types';

export const getAssetId = (
  asset: ParsedAssetRef | { id?: string; assetId?: string; name?: string },
) => {
  if ('assetId' in asset && asset.assetId) return asset.assetId;
  if ('id' in asset && asset.id) return asset.id;
  return '';
};

export const getAssetKey = (
  asset:
    | ParsedAssetRef
    | {
        id?: string;
        assetId?: string;
        name?: string;
        path?: string;
        propertyName?: string;
        type?: string;
      },
): string => {
  const type = 'type' in asset && asset.type ? asset.type : 'asset';
  const path = 'path' in asset && asset.path ? asset.path : '';
  const prop = 'propertyName' in asset && asset.propertyName ? asset.propertyName : '';
  const id = 'assetId' in asset && asset.assetId ? asset.assetId : ((asset as any).id ?? '');
  if (path || prop) {
    return `${type}:${path}:${prop}:${id}`;
  }
  return id;
};

/** The asset id stored at the end of a selection key (`type:path:prop:id` or a bare id). */
export function idOfKey(key: string): string {
  return key.slice(key.lastIndexOf(':') + 1);
}

export function normalizeQuery(query: string | null | undefined): string {
  return (query ?? '').trim().toLowerCase();
}

export function makeTypeFilter(activeFilters: readonly string[]): (type: string) => boolean {
  if (activeFilters.length === 0) return () => true;
  const allowed = new Set(activeFilters);
  return (type) => type === 'ghost' || allowed.has(type);
}

const includes = (value: unknown, query: string) =>
  String(value ?? '')
    .toLowerCase()
    .includes(query);

/** `query` must already be normalized with {@link normalizeQuery}. */
export function assetMatchesQuery(
  asset: ParsedAssetRef,
  query: string,
  replacements: Readonly<Record<string, string>>,
): boolean {
  if (!query) return true;
  const id = asset.assetId || '';
  return (
    includes(id, query) ||
    (id !== '' && includes(replacements[id], query)) ||
    includes(asset.instanceName, query) ||
    includes(asset.path, query) ||
    includes(asset.propertyName, query) ||
    includes(asset.rawValue, query)
  );
}

export interface TreeIndex {
  /** Assets of each node that pass the type filter and the search query. */
  readonly assets: ReadonlyMap<RbxInstance, ParsedAssetRef[]>;
  /** Nodes worth showing: everything when nothing filters, else nodes with a match below them. */
  readonly visible: ReadonlySet<RbxInstance>;
  /** Number of assets that pass the filters, across the whole tree. */
  readonly matchCount: number;
}

export function buildTreeIndex(
  roots: readonly RbxInstance[],
  activeFilters: readonly string[],
  query: string,
  replacements: Readonly<Record<string, string>>,
): TreeIndex {
  const typeOk = makeTypeFilter(activeFilters);
  const q = normalizeQuery(query);
  const filtering = q.length > 0 || activeFilters.length > 0;
  const assets = new Map<RbxInstance, ParsedAssetRef[]>();
  const visible = new Set<RbxInstance>();
  let matchCount = 0;

  const visit = (node: RbxInstance): boolean => {
    const nodeMatches = q.length > 0 && includes(node.name, q);
    const own = (node.assets ?? []).filter(
      (asset) =>
        typeOk(asset?.type || '') && (nodeMatches || assetMatchesQuery(asset, q, replacements)),
    );
    assets.set(node, own);
    matchCount += own.length;
    let hasMatch = own.length > 0;
    for (const child of node.children ?? []) {
      if (visit(child)) hasMatch = true;
    }
    if (hasMatch || !filtering) visible.add(node);
    return hasMatch;
  };

  for (const root of roots) visit(root);
  return { assets, visible, matchCount };
}

export interface SelectionCount {
  total: number;
  selected: number;
}

/** Per node: how many selectable asset keys sit below it and how many of those are selected. */
export function countSelection(
  roots: readonly RbxInstance[],
  activeFilters: readonly string[],
  selectedKeys: ReadonlySet<string>,
): Map<RbxInstance, SelectionCount> {
  const typeOk = makeTypeFilter(activeFilters);
  const counts = new Map<RbxInstance, SelectionCount>();

  const visit = (node: RbxInstance): SelectionCount => {
    const count: SelectionCount = { total: 0, selected: 0 };
    for (const asset of node.assets ?? []) {
      if (!typeOk(asset?.type || '')) continue;
      const key = getAssetKey(asset);
      if (!key) continue;
      count.total += 1;
      if (selectedKeys.has(key)) count.selected += 1;
    }
    for (const child of node.children ?? []) {
      const sub = visit(child);
      count.total += sub.total;
      count.selected += sub.selected;
    }
    counts.set(node, count);
    return count;
  };

  for (const root of roots) visit(root);
  return counts;
}

export function isFullySelected(count: SelectionCount | undefined): boolean {
  return count !== undefined && count.total > 0 && count.selected === count.total;
}

/** Every selectable key and id under `node` (type filters apply, the search does not). */
export function collectSubtree(
  node: RbxInstance,
  activeFilters: readonly string[],
): { keys: string[]; ids: string[] } {
  const typeOk = makeTypeFilter(activeFilters);
  const keys: string[] = [];
  const ids: string[] = [];
  const stack: RbxInstance[] = [node];
  while (stack.length > 0) {
    const current = stack.pop();
    if (!current) break;
    for (const asset of current.assets ?? []) {
      if (!typeOk(asset?.type || '')) continue;
      const key = getAssetKey(asset);
      if (key) keys.push(key);
      const id = getAssetId(asset);
      if (id) ids.push(id);
    }
    const children = current.children ?? [];
    for (let i = children.length - 1; i >= 0; i -= 1) stack.push(children[i]);
  }
  return { keys, ids };
}

/**
 * Adds or removes keys from the selection. An id leaves the id selection only
 * when no other selected key still points at it.
 */
export function applySelection(
  prevKeys: ReadonlySet<string>,
  prevIds: ReadonlySet<string>,
  keys: readonly string[],
  ids: readonly string[],
  checked: boolean,
): { keys: Set<string>; ids: Set<string> } {
  const nextKeys = new Set(prevKeys);
  const nextIds = new Set(prevIds);
  if (checked) {
    for (const key of keys) nextKeys.add(key);
    for (const id of ids) if (id) nextIds.add(id);
    return { keys: nextKeys, ids: nextIds };
  }
  for (const key of keys) nextKeys.delete(key);
  const stillSelected = new Set<string>();
  for (const key of nextKeys) stillSelected.add(idOfKey(key));
  for (const id of ids) {
    if (id && !stillSelected.has(id)) nextIds.delete(id);
  }
  return { keys: nextKeys, ids: nextIds };
}

export type TreeRow =
  | { kind: 'node'; key: string; node: RbxInstance; level: number; expanded: boolean }
  | { kind: 'asset'; key: string; asset: ParsedAssetRef; assetKey: string; level: number };

export function isNodeExpanded(
  node: RbxInstance,
  level: number,
  overrides: ReadonlyMap<string, boolean>,
  forceExpand: boolean,
): boolean {
  if (forceExpand) return true;
  return overrides.get(node.referent) ?? level === 0;
}

/**
 * Turns the visible part of the tree into the rows a flat virtual list renders.
 * A node lists its own assets as rows only when it also has children; a leaf
 * node stands for its assets itself.
 */
export function flattenTree(
  roots: readonly RbxInstance[],
  index: TreeIndex,
  overrides: ReadonlyMap<string, boolean>,
  forceExpand: boolean,
): TreeRow[] {
  const rows: TreeRow[] = [];
  const used = new Set<string>();
  const uniqueKey = (base: string) => {
    let key = base;
    let suffix = 1;
    while (used.has(key)) {
      key = `${base}~${suffix}`;
      suffix += 1;
    }
    used.add(key);
    return key;
  };

  const visit = (node: RbxInstance, level: number) => {
    if (!index.visible.has(node)) return;
    const expanded = isNodeExpanded(node, level, overrides, forceExpand);
    rows.push({ kind: 'node', key: uniqueKey(`n:${node.referent}`), node, level, expanded });
    if (!expanded) return;
    const children = node.children ?? [];
    if (children.length > 0) {
      for (const asset of index.assets.get(node) ?? []) {
        const assetKey = getAssetKey(asset);
        rows.push({
          kind: 'asset',
          key: uniqueKey(`a:${node.referent}:${assetKey}`),
          asset,
          assetKey,
          level,
        });
      }
    }
    for (const child of children) visit(child, level + 1);
  };

  for (const root of roots) visit(root, 0);
  return rows;
}

/** Whether a leaf node stands for the asset currently open in the inspector. */
export function leafIsInspected(node: RbxInstance, active: ParsedAssetRef | null): boolean {
  if (!active) return false;
  const activeId = getAssetId(active);
  const referentPath = node.referent.replace(/^datamodel-/, '');
  return (node.assets ?? []).some(
    (asset) =>
      activeId === getAssetId(asset) || active.path === asset.path || active.path === referentPath,
  );
}
