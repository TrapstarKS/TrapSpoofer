import { describe, expect, it } from 'vitest';

import { foldText, fuzzyScore, rankByQuery } from './fuzzy';

describe('foldText', () => {
  it('lowercases and strips accents', () => {
    expect(foldText('Configurações')).toBe('configuracoes');
    expect(foldText('Français')).toBe('francais');
  });
});

describe('fuzzyScore', () => {
  it('returns 0 for an empty query and null when letters are missing', () => {
    expect(fuzzyScore('', 'Settings')).toBe(0);
    expect(fuzzyScore('xyz', 'Settings')).toBeNull();
  });

  it('prefers contiguous matches over scattered ones', () => {
    const contiguous = fuzzyScore('set', 'Settings');
    const scattered = fuzzyScore('stg', 'Settings');
    expect(contiguous).not.toBeNull();
    expect(scattered).not.toBeNull();
    expect(contiguous ?? 0).toBeGreaterThan(scattered ?? 0);
  });

  it('prefers matches at the start of a word', () => {
    expect(fuzzyScore('hist', 'Go to History') ?? 0).toBeGreaterThan(
      fuzzyScore('hist', 'Phistory') ?? 0,
    );
  });

  it('needs every word of the query to match', () => {
    expect(fuzzyScore('go hist', 'Go to History')).not.toBeNull();
    expect(fuzzyScore('go zzz', 'Go to History')).toBeNull();
  });

  it('ignores accents on both sides', () => {
    expect(fuzzyScore('configuracoes', 'Abrir Configurações')).not.toBeNull();
    expect(fuzzyScore('ações', 'Acoes rapidas')).not.toBeNull();
  });
});

describe('rankByQuery', () => {
  const items = ['Go to Home', 'Go to History', 'Switch to dark theme', 'Show history'];

  it('keeps the original order without a query', () => {
    const ranked = rankByQuery(items, '  ', (item) => item);
    expect(ranked).toEqual(items);
    expect(ranked).not.toBe(items);
  });

  it('drops non-matches and sorts the best match first', () => {
    expect(rankByQuery(items, 'hist', (item) => item)).toHaveLength(2);
    expect(rankByQuery(items, 'dark', (item) => item)).toEqual(['Switch to dark theme']);
    expect(rankByQuery(['Phistory', 'Go to History'], 'hist', (item) => item)).toEqual([
      'Go to History',
      'Phistory',
    ]);
  });
});
