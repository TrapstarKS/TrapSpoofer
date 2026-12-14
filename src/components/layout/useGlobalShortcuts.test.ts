import { fireEvent, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { isMacPlatform } from '../../lib/shortcuts';
import { SIDEBAR_TOGGLE_EVENT, useCommandUi } from './commandStore';
import { runShortcut, useGlobalShortcuts } from './useGlobalShortcuts';

const { navMocks, configState } = vi.hoisted(() => ({
  navMocks: { goTo: vi.fn(), setConsoleOpen: vi.fn() },
  configState: { config: { debug: { debugMode: false } } },
}));

vi.mock('../app/nav', () => ({
  TAB_IDS: ['home', 'spoof', 'accounts', 'history', 'mcp', 'settings'],
  goTo: navMocks.goTo,
  setConsoleOpen: navMocks.setConsoleOpen,
}));

vi.mock('../../stores/configStore', () => ({
  useConfigStore: { getState: () => configState },
}));

describe('runShortcut', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useCommandUi.setState({ paletteOpen: false, helpOpen: false });
    configState.config.debug.debugMode = false;
  });

  it('toggles the palette and the help overlay, never both at once', () => {
    runShortcut('palette');
    expect(useCommandUi.getState()).toMatchObject({ paletteOpen: true, helpOpen: false });
    runShortcut('help');
    expect(useCommandUi.getState()).toMatchObject({ paletteOpen: false, helpOpen: true });
    runShortcut('help');
    expect(useCommandUi.getState().helpOpen).toBe(false);
  });

  it('navigates to pages by position and closes the palette', () => {
    useCommandUi.setState({ paletteOpen: true });
    runShortcut('nav-4');
    expect(navMocks.goTo).toHaveBeenCalledWith('history');
    expect(useCommandUi.getState().paletteOpen).toBe(false);
    runShortcut('settings');
    expect(navMocks.goTo).toHaveBeenLastCalledWith('settings');
  });

  it('flips the console and asks the sidebar to toggle', () => {
    configState.config.debug.debugMode = true;
    runShortcut('console');
    expect(navMocks.setConsoleOpen).toHaveBeenCalledWith(false);

    const listener = vi.fn();
    window.addEventListener(SIDEBAR_TOGGLE_EVENT, listener);
    runShortcut('sidebar');
    window.removeEventListener(SIDEBAR_TOGGLE_EVENT, listener);
    expect(listener).toHaveBeenCalledTimes(1);
  });
});

describe('useGlobalShortcuts', () => {
  beforeEach(() => {
    useCommandUi.setState({ paletteOpen: false, helpOpen: false });
  });

  it('opens the palette from the keyboard and leaves other keys alone', () => {
    const mod = isMacPlatform() ? { metaKey: true } : { ctrlKey: true };
    const { unmount } = renderHook(() => useGlobalShortcuts());
    fireEvent.keyDown(window, { code: 'KeyK', key: 'k', ...mod });
    expect(useCommandUi.getState().paletteOpen).toBe(true);
    fireEvent.keyDown(window, { code: 'KeyA', key: 'a', ...mod });
    expect(useCommandUi.getState().paletteOpen).toBe(true);
    unmount();
    fireEvent.keyDown(window, { code: 'KeyK', key: 'k', ...mod });
    expect(useCommandUi.getState().paletteOpen).toBe(true);
  });

  it('stays out of the way while another dialog is open', () => {
    const mod = isMacPlatform() ? { metaKey: true } : { ctrlKey: true };
    const dialog = document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    document.body.appendChild(dialog);
    const { unmount } = renderHook(() => useGlobalShortcuts());
    fireEvent.keyDown(window, { code: 'KeyK', key: 'k', ...mod });
    expect(useCommandUi.getState().paletteOpen).toBe(false);
    unmount();
    dialog.remove();
  });
});
