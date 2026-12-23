import { describe, expect, it } from 'vitest';

import type { SpoofJob } from '../../../utils/jobTypes';
import { csvCell, indexJobs, jobReportCsv, replayableRows, selectJobs } from './jobReport';

const makeJob = (id: string, startTime: string, name: string, results: SpoofJob['assetResults']) =>
  ({
    id,
    status: 'successful',
    startTime,
    endTime: startTime,
    durationMs: 1000,
    account: { id, name, avatarUrl: '' },
    assetResults: results,
    config: { assets: '[]', spoofSounds: false, downloadOnly: false },
  }) as SpoofJob;

const older = makeJob('a', '2026-01-01T10:00:00Z', 'Alice', [
  { id: '1', name: 'Walk', success: true, newId: '10' },
  { id: '2', name: 'Run', success: false, errorReason: 'Private' },
  { id: '3', name: 'Jump', success: false, errorReason: 'Moderated' },
]);
const newer = makeJob('b', '2026-02-01T10:00:00Z', 'Bob', [
  { id: '4', name: 'Idle', success: true, newId: '40' },
  { id: '5', name: 'Wave', success: false, cancelled: true },
]);
const indexed = indexJobs([newer, older]);

describe('replayableRows', () => {
  it('keeps only complete numeric asset IDs and deduplicates retries independently', () => {
    const published = { id: '123456', success: true };
    const failed = { id: '123456', success: false };
    const numericPath = { id: '765432', path: '765432', success: false };
    const cancelled = { id: '654321', success: false, cancelled: true };
    const rows = replayableRows([
      { id: '/Update4/123456.mesh', success: false },
      { id: 'C:\\assets\\987654.mesh', success: true },
      { id: 'rbxassetid://456789', success: false },
      { id: '0', success: false },
      { id: '01234', success: false },
      { id: '1'.repeat(21), success: false },
      numericPath,
      published,
      failed,
      failed,
      cancelled,
    ]);
    expect(rows.all).toEqual([published, cancelled]);
    expect(rows.failed).toEqual([failed]);
  });
});

describe('selectJobs', () => {
  it('returns every job, newest first, when nothing filters', () => {
    const visible = selectJobs(indexed, '', 'all', 'newest');
    expect(visible.map((v) => v.job.id)).toEqual(['b', 'a']);
    expect(visible[0].rows).toBe(newer.assetResults);
  });

  it('sorts by age or by failures', () => {
    expect(selectJobs(indexed, '', 'all', 'oldest').map((v) => v.job.id)).toEqual(['a', 'b']);
    expect(selectJobs(indexed, '', 'all', 'failures').map((v) => v.job.id)).toEqual(['a', 'b']);
  });

  it('keeps only rows of the chosen result kind', () => {
    const failed = selectJobs(indexed, '', 'failed', 'newest');
    expect(failed.map((v) => v.job.id)).toEqual(['a']);
    expect(failed[0].rows.map((r) => r.id)).toEqual(['2', '3']);
    const uploaded = selectJobs(indexed, '', 'uploaded', 'newest');
    expect(uploaded.flatMap((v) => v.rows.map((r) => r.id))).toEqual(['4', '1']);
  });

  it('searches account names, asset names and ids', () => {
    expect(selectJobs(indexed, 'BOB', 'all', 'newest').map((v) => v.job.id)).toEqual(['b']);
    const byAsset = selectJobs(indexed, 'jump', 'all', 'newest');
    expect(byAsset).toHaveLength(1);
    expect(byAsset[0].rows.map((r) => r.id)).toEqual(['3']);
    expect(selectJobs(indexed, '40', 'all', 'newest')[0].rows.map((r) => r.id)).toEqual(['4']);
  });
});

describe('csv report', () => {
  it('quotes cells and defuses formulas', () => {
    expect(csvCell('plain')).toBe('plain');
    expect(csvCell('a,b')).toBe('"a,b"');
    expect(csvCell('say "hi"')).toBe('"say ""hi"""');
    expect(csvCell('=HYPERLINK("x")')).toBe(`"'=HYPERLINK(""x"")"`);
    expect(csvCell(undefined)).toBe('');
  });

  it('writes one line per result with its outcome', () => {
    const csv = jobReportCsv(older.assetResults);
    expect(csv.split('\r\n')).toEqual([
      'asset_id,name,type,result,new_id,reason',
      '1,Walk,,uploaded,10,',
      '2,Run,,failed,,Private',
      '3,Jump,,failed,,Moderated',
      '',
    ]);
  });
});
