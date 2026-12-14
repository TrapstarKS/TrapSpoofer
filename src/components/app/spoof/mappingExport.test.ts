import { describe, expect, it } from 'vitest';

import { filterMappings, formatMappings, mappingFileName, type MappingRow } from './mappingExport';

const rows: MappingRow[] = [
  { oldId: '1001', newId: '2001', name: 'Walk' },
  { oldId: '1002', newId: '2002', name: '=HYPERLINK("x"), "Run"\nfast' },
];

describe('mapping export', () => {
  it('keeps the plain text format used by earlier exports', () => {
    expect(formatMappings(rows, 'txt')).toBe('1001 -> 2001\n1002 -> 2002');
  });

  it('writes a JSON object from old to new id', () => {
    expect(JSON.parse(formatMappings(rows, 'json'))).toEqual({ '1001': '2001', '1002': '2002' });
  });

  it('quotes CSV names and neutralises formulas', () => {
    expect(formatMappings(rows, 'csv')).toBe(
      'old_id,new_id,name\r\n1001,2001,Walk\r\n1002,2002,"\'=HYPERLINK(""x""), ""Run""\nfast"\r\n',
    );
  });

  it('writes a Luau table with single-line name comments', () => {
    expect(formatMappings(rows, 'luau')).toBe(
      'return {\n\t[1001] = 2001, -- Walk\n\t[1002] = 2002, -- =HYPERLINK("x"), "Run" fast\n}\n',
    );
    expect(formatMappings([{ oldId: '5', newId: '6', name: '' }], 'luau')).toBe(
      'return {\n\t[5] = 6,\n}\n',
    );
  });

  it('names files by date and format', () => {
    expect(mappingFileName('luau', new Date('2026-12-14T10:00:00Z'))).toBe(
      'trapspoofer-ids-2026-12-14.luau',
    );
  });

  it('filters by id or name', () => {
    expect(filterMappings(rows, ' walk ')).toEqual([rows[0]]);
    expect(filterMappings(rows, '2002')).toEqual([rows[1]]);
    expect(filterMappings(rows, '')).toBe(rows);
  });
});
