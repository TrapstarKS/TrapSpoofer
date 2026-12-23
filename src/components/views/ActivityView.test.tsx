import { invoke } from '@tauri-apps/api/core';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import * as LanguageContext from '../../contexts/LanguageContext';
import ActivityView from './ActivityView';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

vi.mock('../../contexts/LanguageContext', () => ({
  useLanguage: vi.fn(),
}));

vi.mock('../../stores/spooferStore', () => ({
  useSpooferStore: (selector: (s: { spoofCompletionVersion: number }) => unknown) =>
    selector({ spoofCompletionVersion: 0 }),
}));

const job = {
  id: '1',
  status: 'partially_finished',
  startTime: '2026-09-20T12:00:00Z',
  endTime: '2026-09-20T12:01:00Z',
  durationMs: 60000,
  account: { id: '1', name: 'TestUser', avatarUrl: '' },
  assetResults: [
    { id: '123456', name: 'Walk', success: true, newId: '999999' },
    { id: '654321', name: 'Run', success: false, errorReason: 'Private asset' },
  ],
  config: { assets: '[]', spoofSounds: false, downloadOnly: false },
  logFilePath: '',
};

const cancelledJob = {
  ...job,
  id: '2',
  account: { id: '2', name: 'CancelledUser', avatarUrl: '' },
  assetResults: [{ id: '777777', name: 'Cancelled', success: false, cancelled: true }],
};

describe('ActivityView', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(LanguageContext.useLanguage).mockReturnValue({
      t: (key: string) => key,
      lang: 'en',
    } as any);
  });

  it('renders the job list and expands a job', async () => {
    vi.mocked(invoke).mockResolvedValue([job]);
    render(<ActivityView />);

    const header = await screen.findByText('history.to');
    fireEvent.click(header);

    expect(await screen.findByText('Walk')).toBeInTheDocument();
    expect(screen.getByText('Private asset')).toBeInTheDocument();
    expect(screen.getByText('history.redo')).toBeInTheDocument();
    expect(screen.getByText('history.retryFailed')).toBeInTheDocument();
  });

  it('keeps local mesh reports available without offering ID replay', async () => {
    const assetResults = [
      { id: '/Update4/123456.mesh', name: 'Hair', success: true, newId: '999999' },
      { id: '/Update4/654321.mesh', name: 'Coat', success: false },
    ];
    vi.mocked(invoke).mockResolvedValue([{ ...job, assetResults }]);
    render(<ActivityView />);
    fireEvent.click(await screen.findByText('history.to'));

    expect(screen.getByText('Hair')).toBeInTheDocument();
    expect(screen.getByText('Coat')).toBeInTheDocument();
    expect(screen.getByText('history.exportCsv')).toBeInTheDocument();
    expect(screen.queryByText('history.redo')).not.toBeInTheDocument();
    expect(screen.queryByText('history.retryFailed')).not.toBeInTheDocument();
  });

  it('offers redo but no retry when only local files failed in a mixed job', async () => {
    const assetResults = [job.assetResults[0], { id: '654321.mesh', success: false }];
    vi.mocked(invoke).mockResolvedValue([{ ...job, assetResults }]);
    render(<ActivityView />);
    fireEvent.click(await screen.findByText('history.to'));

    expect(screen.getByText('history.redo')).toBeInTheDocument();
    expect(screen.queryByText('history.retryFailed')).not.toBeInTheDocument();
  });

  it('shows the empty state', async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    render(<ActivityView />);
    expect(await screen.findByText('history.empty')).toBeInTheDocument();
  });

  it('recovers from a failed history read without presenting the empty state', async () => {
    vi.mocked(invoke)
      .mockRejectedValueOnce(
        JSON.stringify({ message: 'Disk unavailable', debug: 'private context' }),
      )
      .mockResolvedValueOnce([job]);
    render(<ActivityView />);
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Disk unavailable');
    expect(alert).not.toHaveTextContent('private context');
    expect(screen.queryByText('history.empty')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'history.reload' }));
    expect(await screen.findByText('history.to')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('shows only matching rows and copies their published ID pairs without repeating the job', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
    vi.mocked(invoke).mockResolvedValue([job]);
    render(<ActivityView />);
    fireEvent.click(await screen.findByText('history.to'));
    const search = screen.getByRole('textbox');
    fireEvent.change(search, { target: { value: '999999' } });
    expect(screen.queryByText('Run')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'history.copyPairs' }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('123456 -> 999999'));
    fireEvent.change(search, { target: { value: 'Walk' } });
    fireEvent.click(screen.getByRole('button', { name: 'history.filter.failed' }));
    expect(screen.getByText('history.noMatch')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'history.clearFilters' }));
    expect(screen.getByText('Run')).toBeInTheDocument();
    expect(search).toHaveValue('');
    expect(invoke).toHaveBeenCalledExactlyOnceWith('get_jobs');
  });

  it('requires confirmation to delete and keeps the entry available on failure', async () => {
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === 'delete_job') throw new Error('Read only');
      return [job];
    });
    render(<ActivityView />);
    fireEvent.click(await screen.findByText('history.to'));
    fireEvent.click(screen.getByRole('button', { name: 'history.delete' }));
    let dialog = await screen.findByRole('dialog');
    expect(invoke).not.toHaveBeenCalledWith('delete_job', expect.anything());
    fireEvent.click(within(dialog).getByRole('button', { name: 'common.cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: 'history.delete' }));
    dialog = await screen.findByRole('dialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'history.delete' }));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent('Read only');
    vi.mocked(invoke).mockResolvedValueOnce(true);
    fireEvent.click(within(dialog).getByRole('button', { name: 'history.delete' }));
    expect(await screen.findByText('history.empty')).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith('delete_job', { jobId: '1' });
  });

  it('does not include cancelled jobs in the failed-only filter', async () => {
    vi.mocked(invoke).mockResolvedValue([cancelledJob]);
    render(<ActivityView />);

    await screen.findByText('history.to');
    fireEvent.click(screen.getByText('history.filter.failed'));

    expect(await screen.findByText('history.noMatch')).toBeInTheDocument();
  });
});
