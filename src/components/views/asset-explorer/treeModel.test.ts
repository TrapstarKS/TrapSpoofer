import { describe, expect, it } from 'vitest';

import type { ParsedAssetRef, RbxInstance } from '../../../utils/robloxPlaceParser/types';
import {
  applySelection,
  buildTreeIndex,
  collectSubtree,
  countSelection,
  flattenTree,
  getAssetKey,
  idOfKey,
  isFullySelected,
  leafIsInspected,
} from './treeModel';

const asset = (
  assetId: string,
  type: ParsedAssetRef['type'],
  path: string,
  propertyName = 'AnimationId',
): ParsedAssetRef => ({
  type,
  assetId,
  rawValue: `rbxassetid://${assetId}`,
  className: 'Animation',
  instanceName: path.split('.').pop() ?? assetId,
  propertyName,
  path,
});

const node = (
  referent: string,
  name: string,
  assets: ParsedAssetRef[] = [],
  children: RbxInstance[] = [],
): RbxInstance => ({ referent, className: 'Folder', name, assets, children });

function sampleTree() {
  const walk = asset('111', 'animation', 'Workspace.Anims.Walk');
  const run = asset('222', 'animation', 'Workspace.Anims.Run');
  const music = asset('333', 'audio', 'Workspace.Music', 'SoundId');
  const walkNode = node('walk', 'Walk', [walk]);
  const runNode = node('run', 'Run', [run]);
  const anims = node('anims', 'Anims', [], [walkNode, runNode]);
  const workspace = node('ws', 'Workspace', [music], [anims]);
  return { walk, run, music, walkNode, runNode, anims, workspace, roots: [workspace] };
}

describe('idOfKey', () => {
  it('reads the id at the end of a selection key', () => {
    expect(idOfKey('animation:Workspace.Walk:AnimationId:123')).toBe('123');
    expect(idOfKey('456')).toBe('456');
  });
});

describe('buildTreeIndex', () => {
  it('shows every node when nothing filters', () => {
    const tree = sampleTree();
    const index = buildTreeIndex(tree.roots, [], '', {});
    expect(index.matchCount).toBe(3);
    expect(index.visible.has(tree.workspace)).toBe(true);
    expect(index.visible.has(tree.runNode)).toBe(true);
  });

  it('keeps only branches with assets of the filtered types', () => {
    const tree = sampleTree();
    const index = buildTreeIndex(tree.roots, ['audio'], '', {});
    expect(index.assets.get(tree.workspace)).toEqual([tree.music]);
    expect(index.visible.has(tree.workspace)).toBe(true);
    expect(index.visible.has(tree.anims)).toBe(false);
    expect(index.matchCount).toBe(1);
  });

  it('matches the search against names, ids and spoofed ids', () => {
    const tree = sampleTree();
    const byName = buildTreeIndex(tree.roots, [], '  WALK ', {});
    expect(byName.visible.has(tree.walkNode)).toBe(true);
    expect(byName.visible.has(tree.runNode)).toBe(false);
    expect(byName.visible.has(tree.workspace)).toBe(true);

    const byReplacement = buildTreeIndex(tree.roots, [], '999', { '222': '999' });
    expect(byReplacement.visible.has(tree.runNode)).toBe(true);
    expect(byReplacement.visible.has(tree.walkNode)).toBe(false);
  });
});

describe('flattenTree', () => {
  it('opens roots by default and lists their own assets before child folders', () => {
    const tree = sampleTree();
    const index = buildTreeIndex(tree.roots, [], '', {});
    const rows = flattenTree(tree.roots, index, new Map(), false);
    expect(rows.map((row) => row.kind)).toEqual(['node', 'asset', 'node']);
    expect(rows[2]).toMatchObject({ kind: 'node', node: tree.anims, expanded: false, level: 1 });
  });

  it('follows expand overrides and forced expansion', () => {
    const tree = sampleTree();
    const index = buildTreeIndex(tree.roots, [], '', {});
    const opened = flattenTree(tree.roots, index, new Map([['anims', true]]), false);
    expect(opened).toHaveLength(5);
    const closed = flattenTree(tree.roots, index, new Map([['ws', false]]), false);
    expect(closed).toHaveLength(1);
    const forced = flattenTree(tree.roots, index, new Map([['ws', false]]), true);
    expect(forced).toHaveLength(5);
  });

  it('gives every row a unique key even when referents repeat', () => {
    const a = node('dup', 'A', [asset('1', 'image', 'A')]);
    const b = node('dup', 'B', [asset('2', 'image', 'B')]);
    const root = node('root', 'Root', [], [a, b]);
    const index = buildTreeIndex([root], [], '', {});
    const rows = flattenTree([root], index, new Map(), false);
    expect(new Set(rows.map((row) => row.key)).size).toBe(rows.length);
  });
});

describe('selection helpers', () => {
  it('counts selected keys per subtree', () => {
    const tree = sampleTree();
    const counts = countSelection(tree.roots, [], new Set([getAssetKey(tree.walk)]));
    expect(counts.get(tree.anims)).toEqual({ total: 2, selected: 1 });
    expect(counts.get(tree.workspace)).toEqual({ total: 3, selected: 1 });
    expect(isFullySelected(counts.get(tree.walkNode))).toBe(true);
    expect(isFullySelected(counts.get(tree.anims))).toBe(false);
    expect(isFullySelected(undefined)).toBe(false);
  });

  it('collects the keys and ids under a node, honouring type filters', () => {
    const tree = sampleTree();
    expect(collectSubtree(tree.anims, [])).toEqual({
      keys: [getAssetKey(tree.walk), getAssetKey(tree.run)],
      ids: ['111', '222'],
    });
    expect(collectSubtree(tree.anims, ['audio'])).toEqual({ keys: [], ids: [] });
  });

  it('keeps an id selected while another key still uses it', () => {
    const first = 'animation:A:AnimationId:111';
    const second = 'animation:B:AnimationId:111';
    const added = applySelection(new Set(), new Set(), [first, second], ['111', '111'], true);
    expect([...added.keys]).toEqual([first, second]);
    expect([...added.ids]).toEqual(['111']);

    const partly = applySelection(added.keys, added.ids, [first], ['111'], false);
    expect(partly.ids.has('111')).toBe(true);

    const cleared = applySelection(partly.keys, partly.ids, [second], ['111'], false);
    expect(cleared.keys.size).toBe(0);
    expect(cleared.ids.size).toBe(0);
  });
});

describe('leafIsInspected', () => {
  it('matches the inspected asset by id or path', () => {
    const tree = sampleTree();
    expect(leafIsInspected(tree.walkNode, null)).toBe(false);
    expect(leafIsInspected(tree.walkNode, tree.walk)).toBe(true);
    expect(leafIsInspected(tree.walkNode, tree.run)).toBe(false);
  });
});
