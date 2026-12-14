import { describe, expect, it } from 'vitest';

import { sanitizeMcp } from './sanitize';

describe('sanitizeMcp', () => {
  it('redacts raw and URL-encoded secrets in values and keys', () => {
    const secret = 'synthetic secret/value+1';
    const value = sanitizeMcp(
      {
        message: `failed with ${secret}`,
        url: `https://example.test/?token=${encodeURIComponent(secret)}`,
        [`key-${secret}`]: 'kept',
      },
      [secret],
    );
    const encoded = JSON.stringify(value);
    expect(encoded).not.toContain(secret);
    expect(encoded).not.toContain(encodeURIComponent(secret));
    expect(value).toMatchObject({ message: 'failed with [REDACTED]', 'key-[REDACTED]': 'kept' });
  });

  it('redacts the whole longer secret when another secret is a prefix of it', () => {
    const value = sanitizeMcp({ text: 'value abc123456 end' }, ['abc', 'abc123456']);
    expect(value).toEqual({ text: 'value [REDACTED] end' });
  });

  it('masks credential assignments even without a known secret', () => {
    const value = sanitizeMcp(['.ROBLOSECURITY=abc', 'x-api-key: def', 'Cookie=ghi; next'], []);
    expect(value).toEqual([
      '.ROBLOSECURITY=[REDACTED]',
      'x-api-key: [REDACTED]',
      'Cookie=[REDACTED]; next',
    ]);
  });

  it('drops credential fields and keeps everything else unchanged', () => {
    const input = {
      cookie: 'c',
      nested: [{ apiKey: 'k', assetId: '123', ok: true, count: 2, missing: null }],
      path: 'Workspace.Model.Part',
    };
    expect(sanitizeMcp(input, ['', 'unused-secret'])).toEqual({
      nested: [{ assetId: '123', ok: true, count: 2, missing: null }],
      path: 'Workspace.Model.Part',
    });
  });
});
