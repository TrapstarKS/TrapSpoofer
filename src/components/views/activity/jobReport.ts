import {
  type SpoofJob,
  type SpoofJobAssetResult,
  type SpoofJobResultKind,
  spoofJobResultKind,
} from '../../../utils/jobTypes';

export type JobFilter = 'all' | 'failed' | 'uploaded';
export type JobSort = 'newest' | 'oldest' | 'failures';

/** Local publish jobs use the source file path as the row ID. */
export function replayableRows(rows: readonly SpoofJobAssetResult[]) {
  const all = new Map<string, SpoofJobAssetResult>();
  const failed = new Map<string, SpoofJobAssetResult>();
  for (const row of rows) {
    if ('path' in row && row.path != null) continue;
    const { id } = row;
    if (typeof id !== 'string' || !/^[1-9]\d{0,19}$/.test(id)) continue;
    if (!all.has(id)) all.set(id, row);
    if (!failed.has(id) && spoofJobResultKind(row) === 'failed') failed.set(id, row);
  }
  return { all: [...all.values()], failed: [...failed.values()] };
}

interface IndexedRow {
  row: SpoofJobAssetResult;
  kind: SpoofJobResultKind;
  id: string;
  newId: string;
  name: string;
}

export interface IndexedJob {
  job: SpoofJob;
  /** Lowercased account and group names. */
  who: string;
  rows: IndexedRow[];
  failed: number;
  time: number;
}

/** Precomputes everything the search and filters need, once per history load. */
export function indexJobs(jobs: readonly SpoofJob[]): IndexedJob[] {
  return jobs.map((job) => {
    const rows = (job.assetResults ?? []).map((row) => ({
      row,
      kind: spoofJobResultKind(row),
      id: String(row.id ?? ''),
      newId: String(row.newId ?? ''),
      name: (row.name ?? '').toLowerCase(),
    }));
    const time = new Date(job.startTime).getTime();
    return {
      job,
      who: `${job.account?.name ?? ''}\n${job.group?.name ?? ''}`.toLowerCase(),
      rows,
      failed: rows.reduce((count, row) => count + (row.kind === 'failed' ? 1 : 0), 0),
      time: Number.isFinite(time) ? time : 0,
    };
  });
}

export interface VisibleJob {
  job: SpoofJob;
  rows: SpoofJobAssetResult[];
}

export function selectJobs(
  indexed: readonly IndexedJob[],
  query: string,
  filter: JobFilter,
  sort: JobSort,
): VisibleJob[] {
  const q = query.trim().toLowerCase();
  const picked: { entry: IndexedJob; rows: SpoofJobAssetResult[] }[] = [];
  for (const entry of indexed) {
    const matchJob = !q || entry.who.includes(q);
    if (matchJob && filter === 'all') {
      picked.push({ entry, rows: entry.job.assetResults ?? [] });
      continue;
    }
    const rows: SpoofJobAssetResult[] = [];
    for (const row of entry.rows) {
      if (filter !== 'all' && row.kind !== filter) continue;
      if (matchJob || row.id.includes(q) || row.newId.includes(q) || row.name.includes(q)) {
        rows.push(row.row);
      }
    }
    if (rows.length > 0) picked.push({ entry, rows });
  }

  if (sort === 'oldest') {
    picked.sort((a, b) => a.entry.time - b.entry.time);
  } else if (sort === 'failures') {
    picked.sort((a, b) => b.entry.failed - a.entry.failed || b.entry.time - a.entry.time);
  } else {
    picked.sort((a, b) => b.entry.time - a.entry.time);
  }
  return picked.map(({ entry, rows }) => ({ job: entry.job, rows }));
}

/** Quotes a CSV cell and neutralises leading characters spreadsheets treat as formulas. */
export function csvCell(value: unknown): string {
  let text = value === undefined || value === null ? '' : String(value);
  if (/^[=+\-@\t\r]/.test(text)) text = `'${text}`;
  return /[",\n\r]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

const CSV_HEADER = ['asset_id', 'name', 'type', 'result', 'new_id', 'reason'];

export function jobReportCsv(rows: readonly SpoofJobAssetResult[]): string {
  const lines = [CSV_HEADER.join(',')];
  for (const row of rows) {
    lines.push(
      [
        row.id,
        row.name,
        row.type || row.assetType,
        spoofJobResultKind(row),
        row.newId,
        row.errorReason || row.reason,
      ]
        .map(csvCell)
        .join(','),
    );
  }
  return `${lines.join('\r\n')}\r\n`;
}
