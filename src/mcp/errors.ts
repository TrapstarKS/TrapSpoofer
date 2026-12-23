/** Standard MCP error shape: `{code, message, action, retryable}`. */
export type McpErrorCode =
  | 'RATE_LIMITED'
  | 'STUDIO_BUSY'
  | 'STUDIO_TARGET_GONE'
  | 'STUDIO_TIMEOUT'
  | 'MODERATION_REJECTED'
  | 'NOT_OWNER'
  | 'AUTH_FAILED'
  | 'NETWORK'
  | 'CANCELLED'
  | 'INVALID_INPUT'
  | 'NOT_FOUND'
  | 'FAILED';

export class McpError extends Error {
  constructor(
    readonly code: McpErrorCode,
    message: string,
    readonly details?: Record<string, unknown>,
  ) {
    super(message);
  }
}

const RULES: Array<[RegExp, McpErrorCode, string, boolean]> = [
  [
    /RATE_LIMITED|HTTP 429|too many requests|rate.?limit/i,
    'RATE_LIMITED',
    'Wait retryAfterSeconds, then retry.',
    true,
  ],
  [
    /STUDIO_BUSY|already in progress|is busy/i,
    'STUDIO_BUSY',
    'Wait for the Studio operation or call cancel_studio_operation.',
    true,
  ],
  [
    /STUDIO_TARGET_GONE|disconnected|not connected|no longer available|stopped responding|Studio session/i,
    'STUDIO_TARGET_GONE',
    'Open the place in Studio with the plugin, then call get_status and pass studioSessionId.',
    true,
  ],
  [
    /STUDIO_TIMEOUT|timed out|did not confirm progress|never picked up/i,
    'STUDIO_TIMEOUT',
    'Call get_status; retry with resume:true or a smaller batchSize.',
    true,
  ],
  [
    /moderat|rejected/i,
    'MODERATION_REJECTED',
    'Replace the rejected source file; re-uploading the same file will be rejected again.',
    false,
  ],
  [
    /NOT_OWNER|does not have permission|forbidden|HTTP 403/i,
    'NOT_OWNER',
    'Use an asset owned by the active profile/group, or spoof it first.',
    false,
  ],
  [
    /HTTP 401|unauthori[sz]ed|cookie|api key|authenticat|credential/i,
    'AUTH_FAILED',
    'Re-enter the profile credentials in the TrapSpoofer app.',
    false,
  ],
  [
    /network|connection|ECONN|fetch failed|dns|HTTP 5\d\d|timeout/i,
    'NETWORK',
    'Check the connection and retry.',
    true,
  ],
  [/cancel/i, 'CANCELLED', 'Nothing to do; call again to restart.', false],
  [/not found/i, 'NOT_FOUND', 'Check the id with get_status or get_history.', false],
];

function messageOf(error: unknown) {
  if (error instanceof Error) return error.message;
  if (Array.isArray((error as { issues?: unknown })?.issues)) return String(error);
  return typeof error === 'string' ? error : JSON.stringify(error);
}

/** Turn any thrown value into the standard error object. */
export function classifyError(error: unknown) {
  const message = messageOf(error).replace(/^[A-Z_]{6,}:\s*/, '');
  if (error instanceof McpError) {
    const rule = RULES.find(([, code]) => code === error.code);
    return compact({
      code: error.code,
      message,
      action: rule?.[2] ?? 'Check the message and retry.',
      retryable: rule?.[3] ?? false,
      ...error.details,
    });
  }
  if ((error as { name?: string })?.name === 'ZodError')
    return { code: 'INVALID_INPUT', message, action: 'Fix the arguments.', retryable: false };
  const raw = messageOf(error);
  const rule = RULES.find(([pattern]) => pattern.test(raw));
  const retryAfter = /retryAfterSeconds=(\d+)/.exec(raw)?.[1];
  return compact({
    code: rule?.[1] ?? 'FAILED',
    message,
    action: rule?.[2] ?? 'Check the message and retry.',
    retryable: rule?.[3] ?? false,
    retryAfterSeconds: retryAfter ? Number(retryAfter) : undefined,
  });
}

/** `false` values that carry meaning and must survive `compact`. */
const KEEP_FALSE = new Set([
  'done',
  'started',
  'owned',
  'checkable',
  'connected',
  'canUse',
  'permissionGranted',
  'ownerMatches',
  'retryable',
  'success',
  'ok',
  'cancelled',
  'busy',
  'studioBusy',
  'texturePreserved',
  'cacheHit',
  'complete',
  'consistent',
  'running',
  'partial',
]);

const KEEP_NULL = new Set(['absolutePath', 'localPath', 'sha256', 'format', 'textureId']);

/** Drop null/undefined, empty arrays/objects and irrelevant `false` flags. */
export function compact<T>(value: T): T {
  if (Array.isArray(value)) return value.map(compact) as T;
  if (!value || typeof value !== 'object') return value;
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    const item = compact(raw);
    if (
      (item === null && !KEEP_NULL.has(key)) ||
      item === undefined ||
      (item === false && !KEEP_FALSE.has(key))
    )
      continue;
    if (Array.isArray(item) && item.length === 0) continue;
    if (
      item !== null &&
      typeof item === 'object' &&
      !Array.isArray(item) &&
      Object.keys(item).length === 0
    )
      continue;
    out[key] = item;
  }
  return out as T;
}
