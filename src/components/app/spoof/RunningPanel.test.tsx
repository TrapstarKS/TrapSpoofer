import { emit, listen } from '@tauri-apps/api/event';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ConfigProvider } from '../../../contexts/ConfigContext';
import { useLanguage } from '../../../contexts/LanguageContext';
import { useConfigStore } from '../../../stores/configStore';
import { useSpooferStore } from '../../../stores/spooferStore';
import type { SessionUploadPacingPayload } from '../../../types/tauriEvents';
import RunningPanel from './RunningPanel';

vi.mock('../../../utils/tauriRuntime', () => ({ isTauriRuntime: () => true }));

async function mountJob() {
  useConfigStore.setState({ loadSecrets: vi.fn() });
  useSpooferStore.setState({
    jobStatus: 'running',
    spoofStartTime: Date.now() - 2000,
    showToast: vi.fn(),
  });
  render(
    <ConfigProvider>
      <RunningPanel />
    </ConfigProvider>,
  );
  await waitFor(() =>
    expect(listen).toHaveBeenCalledWith('session-upload-pacing', expect.any(Function)),
  );
}

async function emitPacing(
  mode: SessionUploadPacingPayload['mode'],
  targetPerSecond: number | null,
  jobId = 'job',
) {
  await act(async () => {
    await emit('session-upload-pacing', { jobId, mode, targetPerSecond });
  });
}

describe('running job progress', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useConfigStore.setState(useConfigStore.getInitialState(), true);
    useSpooferStore.setState(
      {
        ...useSpooferStore.getInitialState(),
        isSpoofing: true,
        activeSpooferJobId: 'job',
        assetStatuses: {
          '10001': { stage: 'recovering', message: 'recovering' },
          '10002': { stage: 'queued' },
          '10003': { stage: 'done' },
        },
        assetMetadataMap: {
          '10001': { name: 'Failed animation', type: 'animation' },
          '10002': { name: 'Queued animation', type: 'animation' },
          '10003': { name: 'Completed animation', type: 'animation' },
        },
      },
      true,
    );
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it('separates the automatic POST target from confirmed uploads and explains each mode', async () => {
    useLanguage.getState().setLang('en');
    await mountJob();
    expect(screen.queryByText(/Automatic/)).not.toBeInTheDocument();
    await emitPacing('learning', null);
    expect(screen.getByText('Automatic pacing · Waiting for Roblox to respond')).toBeVisible();
    await emitPacing('reported', 4.5);
    expect(screen.getByText('Automatic target · 4.50 POST/s (Roblox quota)')).toBeVisible();
    expect(screen.getByText('Avg. 0.00 confirmed uploads/s')).toBeVisible();
    const previous = useSpooferStore.getState();
    await emitPacing('reported', 4.5);
    expect(useSpooferStore.getState()).toBe(previous);
    await emitPacing('estimated', 1.25);
    expect(screen.getByText('Automatic target · 1.25 POST/s (estimated)')).toBeVisible();
    act(() => useLanguage.getState().setLang('pt'));
    expect(screen.getByText('Meta automática · 1,25 POST/s (estimativa)')).toBeVisible();
    await emitPacing('reported', 0.001);
    expect(screen.getByText('Meta automática · <0,01 POST/s (cota do Roblox)')).toBeVisible();
    await emitPacing('cooldown', null);
    expect(screen.getByText('Ajuste automático · Pausa solicitada pelo Roblox')).toBeVisible();
    expect(screen.queryByText(/POST\/s/)).not.toBeInTheDocument();
  });

  it('drops stale pacing events and hides the target during replacement and after completion', async () => {
    useLanguage.getState().setLang('en');
    await mountJob();
    await emitPacing('reported', 3);
    await emitPacing('cooldown', null, 'unrelated');
    expect(screen.getByText(/3\.00 POST\/s/)).toBeVisible();
    act(() => useSpooferStore.setState({ isReplacing: true }));
    expect(screen.queryByText(/Automatic/)).not.toBeInTheDocument();
    act(() => useSpooferStore.setState({ isReplacing: false, activeSpooferJobId: 'next' }));
    await emitPacing('reported', 5);
    expect(screen.queryByText(/Automatic/)).not.toBeInTheDocument();
    await emitPacing('estimated', 2, 'next');
    expect(screen.getByText(/2\.00 POST\/s/)).toBeVisible();
    await act(async () => {
      await emit('spoofer-result', { jobId: 'next', cancelled: true });
    });
    await emitPacing('learning', null, 'next');
    expect(useSpooferStore.getState().sessionUploadPacing).toBeNull();
    expect(screen.queryByText(/Automatic/)).not.toBeInTheDocument();
  });

  it('averages confirmed uploads over wall time, including quiet periods and pauses', () => {
    vi.useFakeTimers();
    useLanguage.getState().setLang('en');
    useSpooferStore.setState({
      spoofStartTime: Date.now(),
      spoofCurrentCount: 3,
      lastAssetResults: [
        { id: '10001', success: true, newId: '20001', skipped: true },
        { id: '10002', success: false },
      ],
    });
    render(<RunningPanel />);
    expect(screen.getByText('Avg. — confirmed uploads/s')).toBeVisible();

    act(() => void vi.advanceTimersByTime(2000));
    expect(screen.getByText('90/min')).toBeVisible();
    expect(screen.getByText('Avg. 0.00 confirmed uploads/s')).toBeVisible();

    act(() => {
      vi.advanceTimersByTime(500);
      useSpooferStore.setState((s) => ({
        lastAssetResults: [...s.lastAssetResults, { id: '10003', success: true, newId: '20003' }],
      }));
    });
    expect(screen.getByText('Avg. 0.40 confirmed uploads/s')).toBeVisible();

    act(() => useSpooferStore.getState().setIsJobPaused(true));
    act(() => void vi.advanceTimersByTime(2500));
    expect(screen.getByText('Avg. 0.20 confirmed uploads/s')).toBeVisible();
    act(() => useLanguage.getState().setLang('pt'));
    expect(screen.getByText('Média de 0,20 envios confirmados/s')).toBeVisible();

    act(() => void vi.advanceTimersByTime(300_000));
    expect(screen.getByText('Média de <0,01 envios confirmados/s')).toBeVisible();
  });

  it.each(['download', 'permissions', 'publish'] as const)(
    'ignores session pacing for %s jobs without session uploads',
    async (kind) => {
      useLanguage.getState().setLang('en');
      useSpooferStore.setState({
        jobTarget: {
          kind,
          source: null,
          studioSessionId: null,
          animationMode: 'animation',
          autoApply: false,
          userId: '',
          groupId: '',
          cookie: '',
          apiKey: kind === 'publish' ? 'fixture' : '',
          permissions: useConfigStore.getState().config.permissions,
        },
      });
      await mountJob();
      await emitPacing('reported', 2);
      expect(screen.queryByText(/POST\/s/)).not.toBeInTheDocument();
      if (kind === 'publish') expect(screen.getByText(/uploads\/s/)).toBeVisible();
      else expect(screen.queryByText(/uploads\/s/)).not.toBeInTheDocument();
    },
  );

  it.each([
    ['en', 'Recovering…', 'In progress', 'Downloading…', 'Done'],
    ['pt', 'Recuperando…', 'Em andamento', 'Baixando…', 'Concluídos'],
  ])('shows recovery in the active list in %s', (language, recovery, active, download, done) => {
    useLanguage.getState().setLang(language);
    render(<RunningPanel />);
    expect(screen.getByText(recovery)).toBeVisible();
    fireEvent.click(screen.getByRole('tab', { name: `${active}1` }));
    expect(screen.getByText('Failed animation')).toBeVisible();
    expect(screen.getByText(recovery)).toBeVisible();
    expect(screen.queryByText('Queued animation')).not.toBeInTheDocument();
    expect(screen.queryByText('Completed animation')).not.toBeInTheDocument();

    act(() => useSpooferStore.getState().setAssetStatus('10001', { stage: 'downloading' }));
    expect(screen.getByText(download)).toBeVisible();
    expect(screen.queryByText(recovery)).not.toBeInTheDocument();

    act(() => useSpooferStore.getState().setAssetStatus('10001', { stage: 'done' }));
    expect(screen.queryByText('Failed animation')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('tab', { name: `${done}2` }));
    expect(screen.getByText('Failed animation')).toBeVisible();
    expect(screen.getByText('Completed animation')).toBeVisible();
  });
});
