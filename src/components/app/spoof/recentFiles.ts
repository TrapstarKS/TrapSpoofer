import { create } from 'zustand';

export interface RecentFile {
  path: string;
  name: string;
  openedAt: number;
  assets: number;
}

const STORAGE_KEY = 'TrapSpoofer_RecentFiles';
export const MAX_RECENT_FILES = 6;

function sameFile(a: string, b: string): boolean {
  return a === b || (/^[a-z]:[\\/]/i.test(a) && a.toLowerCase() === b.toLowerCase());
}

/** Newest first, one entry per path, capped. */
export function addRecentFile(list: readonly RecentFile[], entry: RecentFile): RecentFile[] {
  return [entry, ...list.filter((item) => !sameFile(item.path, entry.path))].slice(
    0,
    MAX_RECENT_FILES,
  );
}

function isRecentFile(value: unknown): value is RecentFile {
  if (!value || typeof value !== 'object') return false;
  const item = value as Record<string, unknown>;
  return (
    typeof item.path === 'string' &&
    item.path.length > 0 &&
    typeof item.name === 'string' &&
    typeof item.openedAt === 'number' &&
    typeof item.assets === 'number'
  );
}

export function parseRecentFiles(raw: string | null): RecentFile[] {
  if (!raw) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter(isRecentFile).slice(0, MAX_RECENT_FILES) : [];
  } catch {
    return [];
  }
}

function load(): RecentFile[] {
  try {
    return parseRecentFiles(localStorage.getItem(STORAGE_KEY));
  } catch {
    return [];
  }
}

function persist(files: RecentFile[]) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(files));
  } catch {}
}

interface RecentFilesState {
  files: RecentFile[];
  remember: (entry: RecentFile) => void;
  forget: (path: string) => void;
  clear: () => void;
}

/** Place and model files opened in the wizard, kept on this computer only. */
export const useRecentFiles = create<RecentFilesState>((set) => ({
  files: load(),
  remember: (entry) =>
    set((state) => {
      const files = addRecentFile(state.files, entry);
      persist(files);
      return { files };
    }),
  forget: (path) =>
    set((state) => {
      const files = state.files.filter((item) => item.path !== path);
      persist(files);
      return { files };
    }),
  clear: () => {
    persist([]);
    set({ files: [] });
  },
}));
