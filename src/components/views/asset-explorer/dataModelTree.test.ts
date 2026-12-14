import { describe, expect, it } from 'vitest';

import { buildDataModelTree, compactSingleChildFolders } from './dataModelTree';

describe('buildDataModelTree', () => {
  it('nests assets by their full name and folds single-child folder chains', () => {
    const roots = buildDataModelTree([
      {
        type: 'animation',
        asset: {
          fullName: 'Workspace.Model.Part.Anim',
          kind: 'Animation',
          assetId: '1',
          property: 'AnimationId',
        },
      },
    ]);

    expect(roots).toHaveLength(1);
    const [workspace] = roots;
    expect(workspace.name).toBe('Workspace');
    expect(workspace.className).toBe('Workspace');
    expect(workspace.children).toHaveLength(1);

    const folded = workspace.children[0];
    expect(folded.name).toBe('Model / Part / Anim');
    expect(folded.className).toBe('Animation');
    expect(folded.assets).toEqual([
      {
        type: 'animation',
        assetId: '1',
        rawValue: 'rbxassetid://1',
        className: 'Animation',
        instanceName: 'Anim',
        propertyName: 'AnimationId',
        path: 'Workspace.Model.Part.Anim',
      },
    ]);
  });

  it('drops duplicates and content aliases of an id property already listed', () => {
    const anim = { fullName: 'Workspace.Anim', kind: 'Animation', assetId: '7' };
    const roots = buildDataModelTree([
      { type: 'animation', asset: { ...anim, property: 'AnimationId' } },
      { type: 'animation', asset: { ...anim, property: 'AnimationId' } },
      { type: 'animation', asset: { ...anim, property: 'AnimationContent' } },
      { type: 'audio', asset: { ...anim, property: 'AnimationId' } },
    ]);

    const node = roots[0].children[0];
    expect(node.assets.map((a) => `${a.type}:${a.propertyName}`)).toEqual([
      'animation:AnimationId',
      'audio:AnimationId',
    ]);
  });

  it('keeps a content property when its id property is missing', () => {
    const roots = buildDataModelTree([
      {
        type: 'audio',
        asset: {
          fullName: 'Workspace.Sound',
          kind: 'Sound',
          assetId: '9',
          property: 'AudioContent',
        },
      },
    ]);
    expect(roots[0].children[0].assets.map((a) => a.propertyName)).toEqual(['AudioContent']);
  });
});

describe('compactSingleChildFolders', () => {
  it('never folds root services', () => {
    const leaf = { referent: 'leaf', className: 'Part', name: 'Leaf', assets: [], children: [] };
    const roots = compactSingleChildFolders([
      { referent: 'ws', className: 'Workspace', name: 'Workspace', assets: [], children: [leaf] },
    ]);
    expect(roots[0].name).toBe('Workspace');
    expect(roots[0].children[0].name).toBe('Leaf');
  });
});
