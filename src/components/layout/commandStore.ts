import { create } from 'zustand';

interface CommandUiState {
  paletteOpen: boolean;
  helpOpen: boolean;
  setPaletteOpen: (open: boolean) => void;
  setHelpOpen: (open: boolean) => void;
}

/** Open state of the command palette and the keyboard shortcut overlay. */
export const useCommandUi = create<CommandUiState>((set) => ({
  paletteOpen: false,
  helpOpen: false,
  setPaletteOpen: (paletteOpen) =>
    set(paletteOpen ? { paletteOpen, helpOpen: false } : { paletteOpen }),
  setHelpOpen: (helpOpen) => set(helpOpen ? { helpOpen, paletteOpen: false } : { helpOpen }),
}));

export const SIDEBAR_TOGGLE_EVENT = 'trapspoofer:toggle-sidebar';

export function toggleSidebar() {
  window.dispatchEvent(new Event(SIDEBAR_TOGGLE_EVENT));
}
