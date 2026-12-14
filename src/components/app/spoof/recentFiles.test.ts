import { beforeEach, describe, expect, it } from 'vitest';

import {
  addRecentFile,
  MAX_RECENT_FILES,
  parseRecentFiles,
  type RecentFile,
  useRecentFiles,
} from './recentFiles';

const file = (path: string, openedAt = 1): RecentFile => ({
  path,
  name: path.split(/[\\/]/).pop() ?? path,
  openedAt,
  assets: 3,
});

describe('recent files', () => {
  beforeEach(() => {
    localStorage.clear();
    useRecentFiles.setState({ files: [] });
  });

  it('moves a reopened file to the top without duplicates', () => {
    const list = [file('/a.rbxl'), file('/b.rbxm')];
    expect(addRecentFile(list, file('/b.rbxm', 9)).map((item) => item.path)).toEqual([
      '/b.rbxm',
      '/a.rbxl',
    ]);
  });

  it('treats Windows paths case-insensitively', () => {
    const list = [file('C:\\Games\\Map.rbxl')];
    expect(addRecentFile(list, file('c:\\games\\map.rbxl'))).toHaveLength(1);
    expect(addRecentFile([file('/Map.rbxl')], file('/map.rbxl'))).toHaveLength(2);
  });

  it('keeps only the newest entries', () => {
    let list: RecentFile[] = [];
    for (let i = 0; i < MAX_RECENT_FILES + 3; i += 1)
      list = addRecentFile(list, file(`/${i}.rbxl`));
    expect(list).toHaveLength(MAX_RECENT_FILES);
    expect(list[0].path).toBe(`/${MAX_RECENT_FILES + 2}.rbxl`);
  });

  it('ignores corrupt storage', () => {
    expect(parseRecentFiles('not json')).toEqual([]);
    expect(parseRecentFiles('{"path":"/a"}')).toEqual([]);
    expect(parseRecentFiles(JSON.stringify([file('/a.rbxl'), { path: 1 }]))).toEqual([
      file('/a.rbxl'),
    ]);
  });

  it('persists remembered and forgotten files', () => {
    useRecentFiles.getState().remember(file('/a.rbxl'));
    useRecentFiles.getState().remember(file('/b.rbxl'));
    useRecentFiles.getState().forget('/a.rbxl');
    expect(parseRecentFiles(localStorage.getItem('TrapSpoofer_RecentFiles'))).toEqual([
      file('/b.rbxl'),
    ]);
  });
});
