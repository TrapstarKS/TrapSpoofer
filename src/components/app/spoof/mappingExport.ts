export type MappingFormat = 'txt' | 'json' | 'csv' | 'luau';

export const MAPPING_FORMATS: readonly MappingFormat[] = ['txt', 'json', 'csv', 'luau'];

export interface MappingRow {
  oldId: string;
  newId: string;
  name: string;
}

export const MAPPING_FILE: Record<
  MappingFormat,
  { extension: string; mime: string; label: string }
> = {
  txt: { extension: 'txt', mime: 'text/plain', label: 'TXT' },
  json: { extension: 'json', mime: 'application/json', label: 'JSON' },
  csv: { extension: 'csv', mime: 'text/csv', label: 'CSV' },
  luau: { extension: 'luau', mime: 'text/plain', label: 'Luau' },
};

/** Quotes a CSV cell and neutralises spreadsheet formulas. */
function csvCell(value: string): string {
  const safe = /^[=+\-@\t\r]/.test(value) ? `'${value}` : value;
  return /[",\r\n]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}

function luauComment(value: string): string {
  return value.replace(/[\r\n]+/g, ' ').trim();
}

export function formatMappings(rows: readonly MappingRow[], format: MappingFormat): string {
  switch (format) {
    case 'json':
      return `${JSON.stringify(Object.fromEntries(rows.map((row) => [row.oldId, row.newId])), null, 2)}\n`;
    case 'csv':
      return `${['old_id,new_id,name', ...rows.map((row) => `${row.oldId},${row.newId},${csvCell(row.name)}`)].join('\r\n')}\r\n`;
    case 'luau':
      return `${[
        'return {',
        ...rows.map((row) => {
          const comment = luauComment(row.name);
          return `\t[${row.oldId}] = ${row.newId},${comment ? ` -- ${comment}` : ''}`;
        }),
        '}',
      ].join('\n')}\n`;
    case 'txt':
      return rows.map((row) => `${row.oldId} -> ${row.newId}`).join('\n');
  }
}

export function mappingFileName(format: MappingFormat, date = new Date()): string {
  return `trapspoofer-ids-${date.toISOString().slice(0, 10)}.${MAPPING_FILE[format].extension}`;
}

/** Case-insensitive match on name, old id or new id. */
export function filterMappings(rows: MappingRow[], query: string): MappingRow[] {
  const q = query.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter(
    (row) => row.oldId.includes(q) || row.newId.includes(q) || row.name.toLowerCase().includes(q),
  );
}
