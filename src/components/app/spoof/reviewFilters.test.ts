import { describe, expect, it } from 'vitest';

import type { SpoofAsset, SpoofAssetType } from '../../../services/assets';
import {
  countQuickFilters,
  filterReviewAssets,
  type Ownership,
  parseReviewSort,
  type ReviewFilter,
  selectType,
  sortReviewAssets,
  typeSelection,
} from './reviewFilters';

function asset(
  id: string,
  type: SpoofAssetType,
  name: string,
  paths: string[] = [],
  fromScript = false,
): SpoofAsset {
  return {
    id,
    type,
    name,
    usages: paths.map((path) => ({ path, className: 'Animation', property: 'AnimationId' })),
    fromScript,
  };
}

const assets = [
  asset('500', 'audio', 'Theme', ['Workspace.Music']),
  asset('20', 'animation', 'Run 10', ['StarterPlayer.Run', 'Workspace.Npc.Run']),
  asset('1000', 'animation', 'run 2', [], true),
  asset('30', 'image', 'Logo', ['StarterGui.Logo', 'StarterGui.Menu', 'StarterGui.Shop']),
];
const allTypes = new Set<SpoofAssetType>(['animation', 'audio', 'image', 'mesh', 'video']);
const ownership = new Map<string, Ownership>([
  ['500', 'own'],
  ['20', 'third'],
  ['1000', 'checking'],
  ['30', 'unknown'],
]);

function filter(patch: Partial<ReviewFilter> = {}): ReviewFilter {
  return {
    types: allTypes,
    query: '',
    quick: 'all',
    selected: new Set(['20', '30']),
    ownership,
    ...patch,
  };
}

const ids = (list: SpoofAsset[]) => list.map((a) => a.id);

describe('filterReviewAssets', () => {
  it('combines the type filter, quick filter and search', () => {
    expect(ids(filterReviewAssets(assets, filter()))).toEqual(['500', '20', '1000', '30']);
    expect(ids(filterReviewAssets(assets, filter({ quick: 'selected' })))).toEqual(['20', '30']);
    expect(ids(filterReviewAssets(assets, filter({ quick: 'unselected' })))).toEqual([
      '500',
      '1000',
    ]);
    expect(ids(filterReviewAssets(assets, filter({ quick: 'own' })))).toEqual(['500']);
    expect(ids(filterReviewAssets(assets, filter({ quick: 'notOwn' })))).toEqual([
      '20',
      '1000',
      '30',
    ]);
    expect(ids(filterReviewAssets(assets, filter({ quick: 'script' })))).toEqual(['1000']);
    expect(
      ids(filterReviewAssets(assets, filter({ types: new Set<SpoofAssetType>(['animation']) }))),
    ).toEqual(['20', '1000']);
    expect(ids(filterReviewAssets(assets, filter({ query: '  NPC ' })))).toEqual(['20']);
    expect(ids(filterReviewAssets(assets, filter({ query: 'run', quick: 'selected' })))).toEqual([
      '20',
    ]);
  });

  it('counts every quick filter for the enabled types only', () => {
    expect(countQuickFilters(assets, allTypes, new Set(['20', '30']), ownership)).toEqual({
      all: 4,
      selected: 2,
      unselected: 2,
      notOwn: 3,
      own: 1,
      script: 1,
    });
    expect(
      countQuickFilters(assets, new Set<SpoofAssetType>(['audio']), new Set(['20']), ownership),
    ).toEqual({ all: 1, selected: 0, unselected: 1, notOwn: 0, own: 1, script: 0 });
  });
});

describe('sortReviewAssets', () => {
  it('keeps the found order without copying', () => {
    expect(sortReviewAssets(assets, 'found')).toBe(assets);
  });

  it('sorts by name naturally, type, usage count and numeric id', () => {
    expect(ids(sortReviewAssets(assets, 'name'))).toEqual(['30', '1000', '20', '500']);
    expect(ids(sortReviewAssets(assets, 'type'))).toEqual(['1000', '20', '500', '30']);
    expect(ids(sortReviewAssets(assets, 'usage'))).toEqual(['30', '20', '500', '1000']);
    expect(ids(sortReviewAssets(assets, 'id'))).toEqual(['20', '30', '500', '1000']);
    expect(ids(assets)).toEqual(['500', '20', '1000', '30']);
  });

  it('falls back to the found order for unknown sort values', () => {
    expect(parseReviewSort('usage')).toBe('usage');
    expect(parseReviewSort('bogus')).toBe('found');
  });
});

describe('per-type selection', () => {
  it('reports selected and total per type in the standard order', () => {
    expect(typeSelection(assets, new Set(['20']))).toEqual([
      { type: 'animation', total: 2, selected: 1 },
      { type: 'audio', total: 1, selected: 0 },
      { type: 'image', total: 1, selected: 0 },
    ]);
  });

  it('adds or removes only the assets of one type', () => {
    const selected = new Set(['500']);
    expect([...selectType(assets, selected, 'animation', true)].sort()).toEqual([
      '1000',
      '20',
      '500',
    ]);
    expect([...selectType(assets, new Set(['20', '1000', '500']), 'animation', false)]).toEqual([
      '500',
    ]);
    expect([...selected]).toEqual(['500']);
  });
});
