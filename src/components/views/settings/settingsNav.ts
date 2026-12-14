import { create } from 'zustand';

export type SettingsSectionId = 'general' | 'uploads' | 'advanced';

export const SETTINGS_SECTIONS: readonly SettingsSectionId[] = ['general', 'uploads', 'advanced'];

interface SettingsNavState {
  section: SettingsSectionId;
  setSection: (section: SettingsSectionId) => void;
}

/** Which settings section is open; shared so other places can deep-link into it. */
export const useSettingsNav = create<SettingsNavState>((set) => ({
  section: 'general',
  setSection: (section) => set({ section }),
}));
