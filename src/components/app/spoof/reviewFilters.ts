import { ASSET_TYPES, type SpoofAsset, type SpoofAssetType } from '../../../services/assets';

export type Ownership = 'own' | 'third' | 'checking' | 'unknown';

export const QUICK_FILTERS = ['all', 'selected', 'unselected', 'notOwn', 'own', 'script'] as const;
export type QuickFilter = (typeof QUICK_FILTERS)[number];
export type QuickCounts = Record<QuickFilter, number>;

export const REVIEW_SORTS = ['found', 'name', 'type', 'usage', 'id'] as const;
export type ReviewSort = (typeof REVIEW_SORTS)[number];

export interface ReviewFilter {
  types: ReadonlySet<SpoofAssetType>;
  query: string;
  quick: QuickFilter;
  selected: ReadonlySet<string>;
  ownership: ReadonlyMap<string, Ownership>;
}

export function parseReviewSort(value: string): ReviewSort {
  return (REVIEW_SORTS as readonly string[]).includes(value) ? (value as ReviewSort) : 'found';
}

/** Whether the quick filter reads the selection or the ownership (so callers can skip re-filtering). */
export const quickUsesSelection = (quick: QuickFilter) =>
  quick === 'selected' || quick === 'unselected';
export const quickUsesOwnership = (quick: QuickFilter) => quick === 'own' || quick === 'notOwn';

export function matchesQuery(asset: SpoofAsset, query: string): boolean {
  if (!query) return true;
  return (
    asset.id.includes(query) ||
    asset.name.toLowerCase().includes(query) ||
    asset.usages.some((usage) => usage.path.toLowerCase().includes(query))
  );
}

function matchesQuick(asset: SpoofAsset, filter: ReviewFilter): boolean {
  switch (filter.quick) {
    case 'all':
      return true;
    case 'selected':
      return filter.selected.has(asset.id);
    case 'unselected':
      return !filter.selected.has(asset.id);
    case 'notOwn':
      return filter.ownership.get(asset.id) !== 'own';
    case 'own':
      return filter.ownership.get(asset.id) === 'own';
    case 'script':
      return asset.fromScript;
  }
}

export function filterReviewAssets(
  assets: readonly SpoofAsset[],
  filter: ReviewFilter,
): SpoofAsset[] {
  const query = filter.query.trim().toLowerCase();
  const out: SpoofAsset[] = [];
  for (const asset of assets) {
    if (!filter.types.has(asset.type)) continue;
    if (!matchesQuick(asset, filter)) continue;
    if (!matchesQuery(asset, query)) continue;
    out.push(asset);
  }
  return out;
}

/** Counts per quick filter among the assets of the enabled types (search is ignored). */
export function countQuickFilters(
  assets: readonly SpoofAsset[],
  types: ReadonlySet<SpoofAssetType>,
  selected: ReadonlySet<string>,
  ownership: ReadonlyMap<string, Ownership>,
): QuickCounts {
  const counts: QuickCounts = { all: 0, selected: 0, unselected: 0, notOwn: 0, own: 0, script: 0 };
  for (const asset of assets) {
    if (!types.has(asset.type)) continue;
    counts.all += 1;
    if (selected.has(asset.id)) counts.selected += 1;
    else counts.unselected += 1;
    if (ownership.get(asset.id) === 'own') counts.own += 1;
    else counts.notOwn += 1;
    if (asset.fromScript) counts.script += 1;
  }
  return counts;
}

const TYPE_RANK = new Map<SpoofAssetType, number>(ASSET_TYPES.map((type, index) => [type, index]));
const typeRank = (type: SpoofAssetType) => TYPE_RANK.get(type) ?? ASSET_TYPES.length;
const nameCollator = new Intl.Collator(undefined, { sensitivity: 'base', numeric: true });

/** Numeric ids compared without overflowing: shorter is smaller, then digit by digit. */
function compareIds(a: string, b: string): number {
  if (a.length !== b.length) return a.length - b.length;
  return a < b ? -1 : a > b ? 1 : 0;
}

/** Returns the same array for "found" order; otherwise a sorted copy (stable). */
export function sortReviewAssets(assets: SpoofAsset[], sort: ReviewSort): SpoofAsset[] {
  if (sort === 'found' || assets.length < 2) return assets;
  const sorted = assets.slice();
  switch (sort) {
    case 'name':
      sorted.sort((a, b) => nameCollator.compare(a.name, b.name) || compareIds(a.id, b.id));
      break;
    case 'type':
      sorted.sort(
        (a, b) => typeRank(a.type) - typeRank(b.type) || nameCollator.compare(a.name, b.name),
      );
      break;
    case 'usage':
      sorted.sort((a, b) => b.usages.length - a.usages.length);
      break;
    case 'id':
      sorted.sort((a, b) => compareIds(a.id, b.id));
      break;
  }
  return sorted;
}

export interface TypeSelection {
  type: SpoofAssetType;
  total: number;
  selected: number;
}

export function typeSelection(
  assets: readonly SpoofAsset[],
  selected: ReadonlySet<string>,
): TypeSelection[] {
  const byType = new Map<SpoofAssetType, TypeSelection>();
  for (const asset of assets) {
    let entry = byType.get(asset.type);
    if (!entry) {
      entry = { type: asset.type, total: 0, selected: 0 };
      byType.set(asset.type, entry);
    }
    entry.total += 1;
    if (selected.has(asset.id)) entry.selected += 1;
  }
  return ASSET_TYPES.flatMap((type) => {
    const entry = byType.get(type);
    return entry ? [entry] : [];
  });
}

/** New selection with every asset of `type` added (`on`) or removed. */
export function selectType(
  assets: readonly SpoofAsset[],
  selected: ReadonlySet<string>,
  type: SpoofAssetType,
  on: boolean,
): Set<string> {
  const next = new Set(selected);
  for (const asset of assets) {
    if (asset.type !== type) continue;
    if (on) next.add(asset.id);
    else next.delete(asset.id);
  }
  return next;
}
