import type { AppConfig } from '../stores/configStore';

export type UploadAuthMode = 'auto' | 'session';
export type UploadAuthMethod = 'session' | 'personal_key' | 'group_key';

interface SavedUploadKeys {
  apiKey?: string;
  groupApiKey?: string;
}

export function resolveUploadAuth(
  options: SavedUploadKeys & { groupId?: string | null; mode?: UploadAuthMode },
): { method: UploadAuthMethod; apiKey: string; isGroup: boolean } {
  const isGroup = Boolean(options.groupId && options.groupId !== 'none');
  if (options.mode !== 'session') {
    const group = isGroup && options.groupApiKey?.trim();
    if (group) return { method: 'group_key', apiKey: group, isGroup };
    const personal = options.apiKey?.trim();
    if (personal) return { method: 'personal_key', apiKey: personal, isGroup };
  }
  return { method: 'session', apiKey: '', isGroup };
}

export function profileUploadAuth(
  config: AppConfig,
  accountSecrets: Record<string, SavedUploadKeys>,
  accountId: string,
  groupId: string | null = 'none',
) {
  const profile = config.accounts.find((account) => account.id === accountId);
  if (profile?.uploadAuthMode === 'session') return resolveUploadAuth({ groupId, mode: 'session' });
  const stored = accountSecrets[accountId] ?? {};
  const active = config.spoofing.selectedUser === accountId ? config.spoofing : undefined;
  // A cleared vault entry takes precedence over a stale active-profile copy.
  return resolveUploadAuth({
    groupId,
    apiKey: stored.apiKey ?? active?.apiKey,
    groupApiKey: stored.groupApiKey ?? active?.groupApiKey,
  });
}

export function uploadAuthNoticeKey(auth: ReturnType<typeof resolveUploadAuth>) {
  if (auth.method === 'session') return auth.isGroup ? 'sessionGroup' : 'sessionPersonal';
  if (auth.method === 'group_key') return 'groupKey';
  return auth.isGroup ? 'personalKeyForGroup' : 'personalKey';
}
