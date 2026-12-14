import { useConfigStore } from '../stores/configStore';

const secretKey =
  /^(?:cookie|cookies|fallbackCookies|apiKey|groupApiKey|api_key|group_api_key|x-api-key|authorization|\.ROBLOSECURITY)$/i;

/** Any text the credential patterns below could match contains one of these words. */
const credentialHint = /roblosecurity|api[_ -]?key|cookie|authorization/i;

export function currentSecrets(): string[] {
  const { config, accountSecrets } = useConfigStore.getState();
  return [
    ...new Set(
      [
        config.spoofing.cookie,
        config.spoofing.apiKey,
        config.spoofing.groupApiKey,
        ...Object.values(accountSecrets).flatMap((value) => [
          value.cookie,
          value.apiKey,
          value.groupApiKey,
        ]),
      ].filter((value): value is string => Boolean(value)),
    ),
  ];
}

/** Every exact text to redact: each secret and its URL-encoded form, longest first. */
function secretNeedles(secrets: readonly string[]): string[] {
  const needles = new Set<string>();
  for (const secret of secrets) {
    if (!secret) continue;
    needles.add(secret);
    needles.add(encodeURIComponent(secret));
  }
  return [...needles].sort((a, b) => b.length - a.length);
}

function redactText(value: string, needles: readonly string[]): string {
  let text = value;
  for (const needle of needles) {
    if (text.includes(needle)) text = text.split(needle).join('[REDACTED]');
  }
  if (!credentialHint.test(text)) return text;
  return text
    .replace(/(\.ROBLOSECURITY\s*[=:]\s*)[^\s,;"']+/gi, '$1[REDACTED]')
    .replace(
      /((?:x-api-key|api[_ -]?key|cookie|authorization)\s*[=:]\s*)[^\s,;"']+/gi,
      '$1[REDACTED]',
    );
}

function sanitizeWith(value: unknown, needles: readonly string[]): unknown {
  if (typeof value === 'string') return redactText(value, needles);
  if (Array.isArray(value)) return value.map((item) => sanitizeWith(item, needles));
  if (value && typeof value === 'object') {
    const entries: Array<[string, unknown]> = [];
    for (const [key, item] of Object.entries(value)) {
      if (secretKey.test(key)) continue;
      entries.push([redactText(key, needles), sanitizeWith(item, needles)]);
    }
    return Object.fromEntries(entries);
  }
  return value;
}

/**
 * Removes credential fields and every occurrence of a known secret. Strings
 * that hold no secret and no credential keyword are returned untouched, so
 * large tool results are cheap to sanitize.
 */
export function sanitizeMcp(value: unknown, secrets = currentSecrets()): unknown {
  return sanitizeWith(value, secretNeedles(secrets));
}
