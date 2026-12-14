import type { PluginAsset } from '../../../utils/pluginBridge';
import type { ParsedAssetRef, RbxInstance } from '../../../utils/robloxPlaceParser/types';

const ROOT_SERVICE_CLASSES = new Set([
  'Workspace',
  'ReplicatedStorage',
  'Lighting',
  'ServerScriptService',
  'ServerStorage',
  'StarterGui',
  'StarterPack',
  'StarterPlayer',
  'SoundService',
  'MaterialService',
  'StudioSession',
  'Place',
]);

const ROOT_SERVICE_NAMES = new Set([
  'Workspace',
  'ReplicatedStorage',
  'Lighting',
  'ReplicatedFirst',
  'Studio Session',
]);

const ALIAS_OF: Record<string, string> = {
  AnimationContent: 'AnimationId',
  AudioContent: 'SoundId',
  MeshContent: 'MeshId',
};

/** Folds chains of asset-less single-child folders into one `A / B` row. */
export function compactSingleChildFolders(nodes: RbxInstance[]): RbxInstance[] {
  return nodes.map((node) => {
    let current = node;
    const isRootService =
      ROOT_SERVICE_CLASSES.has(current.className) || ROOT_SERVICE_NAMES.has(current.name);

    if (!isRootService) {
      while (current.assets.length === 0 && current.children.length === 1) {
        const onlyChild = current.children[0];
        current = {
          ...onlyChild,
          referent: `${current.referent}->${onlyChild.referent}`,
          name: `${current.name} / ${onlyChild.name}`,
        };
      }
    }

    return {
      ...current,
      children: compactSingleChildFolders(current.children),
    };
  });
}

export type TypedPluginAsset = { asset: PluginAsset; type: ParsedAssetRef['type'] };

/** Builds the DataModel tree shown in the explorer from a Studio scan. */
export function buildDataModelTree(allAssets: readonly TypedPluginAsset[]): RbxInstance[] {
  const nodeMap = new Map<string, RbxInstance>();
  const seenRefs = new Map<RbxInstance, Set<string>>();
  const seenProps = new Map<RbxInstance, Set<string>>();
  const rootNodes: RbxInstance[] = [];

  const getOrCreateNode = (pathParts: string[], className?: string): RbxInstance => {
    const fullPath = pathParts.join('.');
    const existing = nodeMap.get(fullPath);
    if (existing) {
      if (className && (existing.className === 'Folder' || existing.className === 'Instance')) {
        existing.className = className;
      }
      return existing;
    }

    const name = pathParts[pathParts.length - 1];
    const newNode: RbxInstance = {
      referent: `datamodel-${fullPath}`,
      className: pathParts.length === 1 ? name : className || 'Folder',
      name,
      assets: [],
      children: [],
    };
    nodeMap.set(fullPath, newNode);

    if (pathParts.length === 1) {
      rootNodes.push(newNode);
    } else {
      getOrCreateNode(pathParts.slice(0, -1)).children.push(newNode);
    }

    return newNode;
  };

  for (const item of allAssets) {
    const a = item.asset;
    const rawPath = a.fullName || a.script || a.name || 'Workspace';
    const parts = rawPath.split('.').filter(Boolean);
    if (parts.length === 0) continue;

    const targetNode =
      item.type === 'script_ref'
        ? getOrCreateNode(parts.length > 1 ? parts.slice(0, -1) : parts, 'Script')
        : getOrCreateNode(parts, a.kind || undefined);

    const assetId = a.assetId ?? '';
    const propName = a.property ?? a.callType ?? a.sourceHint ?? '';

    let refs = seenRefs.get(targetNode);
    if (!refs) {
      refs = new Set();
      seenRefs.set(targetNode, refs);
    }
    let props = seenProps.get(targetNode);
    if (!props) {
      props = new Set();
      seenProps.set(targetNode, props);
    }

    const refKey = `${item.type}\u0000${propName}\u0000${assetId}`;
    if (refs.has(refKey)) continue;

    const aliasOf = ALIAS_OF[propName];
    if (aliasOf && props.has(aliasOf)) continue;

    refs.add(refKey);
    props.add(propName);
    targetNode.assets.push({
      type: item.type,
      assetId,
      rawValue: `rbxassetid://${assetId}`,
      className: a.kind ?? targetNode.className,
      instanceName: a.name ?? parts[parts.length - 1] ?? assetId,
      propertyName: propName,
      path: rawPath,
    });
  }

  return compactSingleChildFolders(rootNodes);
}
