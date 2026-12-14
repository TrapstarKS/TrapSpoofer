import { useEffect } from 'react';

import {
  isEditableTarget,
  isMacPlatform,
  resolveShortcut,
  type ShortcutId,
} from '../../lib/shortcuts';
import { useConfigStore } from '../../stores/configStore';
import { goTo, setConsoleOpen, TAB_IDS } from '../app/nav';
import { toggleSidebar, useCommandUi } from './commandStore';

export function runShortcut(id: ShortcutId) {
  const ui = useCommandUi.getState();
  switch (id) {
    case 'palette':
      ui.setPaletteOpen(!ui.paletteOpen);
      return;
    case 'help':
      ui.setHelpOpen(!ui.helpOpen);
      return;
    case 'console':
      setConsoleOpen(!useConfigStore.getState().config.debug.debugMode);
      return;
    case 'sidebar':
      toggleSidebar();
      return;
    case 'settings':
      ui.setPaletteOpen(false);
      goTo('settings');
      return;
    default: {
      const tab = TAB_IDS[Number(id.slice('nav-'.length)) - 1];
      if (!tab) return;
      ui.setPaletteOpen(false);
      goTo(tab);
    }
  }
}

/** Another dialog or popover owns the keyboard; the palette and help overlay are ours. */
function foreignDialogOpen(): boolean {
  const ui = useCommandUi.getState();
  if (ui.paletteOpen || ui.helpOpen) return false;
  return document.querySelector('[role="dialog"], [role="alertdialog"]') !== null;
}

/** App-wide keyboard shortcuts. Mount once. */
export function useGlobalShortcuts() {
  useEffect(() => {
    const isMac = isMacPlatform();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      const id = resolveShortcut(event, isMac, isEditableTarget(event.target));
      if (!id || foreignDialogOpen()) return;
      event.preventDefault();
      runShortcut(id);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);
}
