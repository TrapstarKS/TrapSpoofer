/** Lowercase and strip accents so "configuracoes" finds "Configurações". */
export function foldText(text: string): string {
  return text
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase();
}

const BOUNDARY = /[\s\-_/.:()·,]/;

function isBoundary(text: string, index: number): boolean {
  return index === 0 || BOUNDARY.test(text[index - 1]);
}

/**
 * Scores one query token against a folded haystack: contiguous matches beat
 * scattered ones, word starts beat word middles. Null when the letters are
 * not all present in order.
 */
function scoreToken(token: string, haystack: string): number | null {
  const direct = haystack.indexOf(token);
  if (direct >= 0) {
    let best = direct;
    for (let at = direct; at >= 0; at = haystack.indexOf(token, at + 1)) {
      if (isBoundary(haystack, at)) {
        best = at;
        break;
      }
    }
    return 100 + token.length * 4 + (isBoundary(haystack, best) ? 40 : 0) - Math.min(best, 30);
  }

  let score = 0;
  let from = 0;
  let previous = -2;
  let streak = 0;
  for (const char of token) {
    const found = haystack.indexOf(char, from);
    if (found < 0) return null;
    if (found === previous + 1) {
      streak += 1;
      score += 3 + streak * 2;
    } else {
      streak = 0;
      score += 1;
    }
    if (isBoundary(haystack, found)) score += 6;
    score -= Math.min(found - from, 10) * 0.5;
    previous = found;
    from = found + 1;
  }
  return score;
}

/** Every whitespace-separated token of `query` must match somewhere in `text`. */
export function fuzzyScore(query: string, text: string): number | null {
  const tokens = foldText(query).split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return 0;
  const haystack = foldText(text);
  let total = 0;
  for (const token of tokens) {
    const score = scoreToken(token, haystack);
    if (score === null) return null;
    total += score;
  }
  return total;
}

/** Items that match `query`, best first; ties keep their original order. */
export function rankByQuery<T>(items: readonly T[], query: string, text: (item: T) => string): T[] {
  if (!query.trim()) return [...items];
  const scored: { item: T; score: number; index: number }[] = [];
  items.forEach((item, index) => {
    const score = fuzzyScore(query, text(item));
    if (score !== null) scored.push({ item, score, index });
  });
  scored.sort((a, b) => b.score - a.score || a.index - b.index);
  return scored.map((entry) => entry.item);
}
