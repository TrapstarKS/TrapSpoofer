import { invoke } from '@tauri-apps/api/core';

import { isTauriRuntime } from './tauriRuntime';

/** The OS owns this setting (Windows Task Manager can turn it off), so always ask it. */
export async function isAutostartEnabled(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return (await invoke<boolean | null>('plugin:autostart|is_enabled')) === true;
}

/** Applies the change, then returns what the OS reports afterwards. */
export async function setAutostart(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return (await invoke<boolean | null>('set_autostart', { enabled })) === true;
}
