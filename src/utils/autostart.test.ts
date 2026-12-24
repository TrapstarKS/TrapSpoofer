import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { isAutostartEnabled, setAutostart } from './autostart';
import { isTauriRuntime } from './tauriRuntime';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('./tauriRuntime', () => ({ isTauriRuntime: vi.fn() }));

describe('autostart', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(isTauriRuntime).mockReturnValue(true);
  });

  it('reports what the OS says after a change', async () => {
    vi.mocked(invoke).mockResolvedValueOnce(false);
    await expect(setAutostart(true)).resolves.toBe(false);
    expect(invoke).toHaveBeenCalledWith('set_autostart', { enabled: true });
  });

  it('treats the browser mock answer as off', async () => {
    vi.mocked(invoke).mockResolvedValueOnce(null);
    await expect(isAutostartEnabled()).resolves.toBe(false);
  });

  it('never calls Tauri outside the app', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    await expect(setAutostart(true)).resolves.toBe(false);
    expect(invoke).not.toHaveBeenCalled();
  });
});
