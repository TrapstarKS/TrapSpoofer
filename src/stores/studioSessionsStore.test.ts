import { beforeEach, describe, expect, it, vi } from 'vitest';

import {
  requireStudioSession,
  reuseStudioSessions,
  type StudioSession,
  useStudioSessionsStore,
} from './studioSessionsStore';

const session = (sessionId: string): StudioSession => ({
  sessionId,
  synced: true,
  studioPlaceId: '123',
  studioPlaceName: 'Same place',
  scanStatus: null,
});

describe('Studio window selection', () => {
  beforeEach(() => useStudioSessionsStore.setState({ sessions: [], selectedSessionId: null }));

  it('requires a choice when several windows open the same place', () => {
    useStudioSessionsStore.getState().updateSessions([session('one'), session('two')]);
    expect(() => requireStudioSession()).toThrow(/Select/);
    useStudioSessionsStore.getState().selectSession('two');
    expect(requireStudioSession()).toBe('two');
  });

  it('keeps a disconnected target instead of moving its commands to the remaining window', () => {
    useStudioSessionsStore.getState().updateSessions([session('one')]);
    expect(requireStudioSession()).toBe('one');
    useStudioSessionsStore.getState().updateSessions([session('two')]);
    expect(useStudioSessionsStore.getState().selectedSessionId).toBe('one');
    expect(() => requireStudioSession()).toThrow(/disconnected/);
  });
});

describe('Studio health polling', () => {
  beforeEach(() => useStudioSessionsStore.setState({ sessions: [], selectedSessionId: null }));

  it('does not notify subscribers when a poll reports the same windows', () => {
    useStudioSessionsStore.getState().updateSessions([session('one')]);
    const before = useStudioSessionsStore.getState().sessions;
    const listener = vi.fn();
    const unsubscribe = useStudioSessionsStore.subscribe(listener);
    useStudioSessionsStore.getState().updateSessions([session('one')]);
    unsubscribe();
    expect(listener).not.toHaveBeenCalled();
    expect(useStudioSessionsStore.getState().sessions).toBe(before);
  });

  it('replaces only the windows that changed', () => {
    const previous = [session('one'), session('two')];
    const status = { scanning: true, current_service: 'Workspace', scanned: 3, total: 9 };
    const scanning: StudioSession = { ...session('two'), scanStatus: status };
    const next = reuseStudioSessions(previous, [session('one'), scanning]);
    expect(next).not.toBe(previous);
    expect(next[0]).toBe(previous[0]);
    expect(next[1]).toBe(scanning);
    const samePoll = [session('one'), { ...scanning, scanStatus: { ...status } }];
    expect(reuseStudioSessions(next, samePoll)).toBe(next);
    expect(reuseStudioSessions(next, [session('one')])).toEqual([previous[0]]);
  });
});
