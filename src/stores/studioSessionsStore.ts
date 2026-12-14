import { create } from 'zustand';

export interface StudioSession {
  sessionId: string;
  synced: boolean;
  studioPlaceId: string | null;
  studioPlaceName: string | null;
  studioCreatorType?: 'User' | 'Group' | null;
  studioCreatorId?: string | null;
  scanStatus: { scanning: boolean; current_service: string; scanned: number; total: number } | null;
  completedScanId?: string | null;
}

interface StudioSessionsState {
  sessions: StudioSession[];
  selectedSessionId: string | null;
  updateSessions: (sessions: StudioSession[]) => void;
  selectSession: (sessionId: string) => void;
}

function sameScanStatus(a: StudioSession['scanStatus'], b: StudioSession['scanStatus']): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.scanning === b.scanning &&
    a.current_service === b.current_service &&
    a.scanned === b.scanned &&
    a.total === b.total
  );
}

export function sameStudioSession(a: StudioSession, b: StudioSession): boolean {
  const keys = Object.keys(a) as (keyof StudioSession)[];
  if (keys.length !== Object.keys(b).length) return false;
  return keys.every((key) =>
    key === 'scanStatus'
      ? Object.hasOwn(b, key) && sameScanStatus(a.scanStatus, b.scanStatus)
      : Object.hasOwn(b, key) && Object.is(a[key], b[key]),
  );
}

/**
 * Keeps the previous array (and unchanged entries) when a health poll reports
 * the same windows, so subscribers do not re-render every second.
 */
export function reuseStudioSessions(
  previous: StudioSession[],
  next: StudioSession[],
): StudioSession[] {
  let changed = previous.length !== next.length;
  const merged = next.map((session, index) => {
    const old = previous[index];
    if (old && sameStudioSession(old, session)) return old;
    changed = true;
    return session;
  });
  return changed ? merged : previous;
}

export const useStudioSessionsStore = create<StudioSessionsState>((set) => ({
  sessions: [],
  selectedSessionId: null,
  updateSessions: (incoming) =>
    set((state) => {
      const sessions = reuseStudioSessions(state.sessions, incoming);
      const connected = sessions.filter(
        (session) => session.synced && session.sessionId !== 'legacy',
      );
      const selectedSessionId =
        state.selectedSessionId ?? (connected.length === 1 ? connected[0].sessionId : null);
      if (sessions === state.sessions && selectedSessionId === state.selectedSessionId) {
        return state;
      }
      return { sessions, selectedSessionId };
    }),
  selectSession: (sessionId) =>
    set((state) =>
      state.sessions.some(
        (session) =>
          session.sessionId === sessionId && session.synced && session.sessionId !== 'legacy',
      )
        ? { selectedSessionId: sessionId }
        : state,
    ),
}));

export function requireStudioSession(
  sessionId = useStudioSessionsStore.getState().selectedSessionId,
): string {
  const state = useStudioSessionsStore.getState();
  if (!sessionId) throw new Error('Select a connected Studio window before continuing.');
  const session = state.sessions.find((item) => item.sessionId === sessionId);
  if (!session?.synced)
    throw new Error(
      'The selected Studio window disconnected. Select or reconnect it before continuing.',
    );
  if (sessionId === 'legacy')
    throw new Error('Update the TrapSpoofer Studio plugin before continuing.');
  return sessionId;
}
