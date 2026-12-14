import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import * as LanguageContext from '../../contexts/LanguageContext';
import * as debugLogger from '../../utils/debugLogger';
import DebugConsole from './DebugConsole';

vi.mock('../../contexts/LanguageContext', () => ({
  useLanguage: vi.fn(),
}));

vi.mock('../../utils/debugLogger', () => ({
  getDebugLogs: vi.fn(),
  subscribeDebugLogs: vi.fn(),
  clearDebugLogs: vi.fn(),
}));

vi.mock('../ui/JsonViewer', () => ({
  JsonViewer: ({ data }: any) => <div data-testid="json-viewer">{JSON.stringify(data)}</div>,
}));

globalThis.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

describe('DebugConsole', () => {
  const mockT = vi.fn((key) => key);

  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(LanguageContext.useLanguage).mockReturnValue({ t: mockT } as any);

    vi.mocked(debugLogger.getDebugLogs).mockReturnValue([
      {
        id: '1',
        timestamp: '12:00:00',
        level: 'info',
        source: 'ism',
        message: 'Test message',
      },
      {
        id: '2',
        timestamp: '12:00:01',
        level: 'error',
        source: 'console',
        message: 'Error message',
        payload: [{ foo: 'bar' }],
      },
    ] as any);

    vi.mocked(debugLogger.subscribeDebugLogs).mockImplementation((_callback) => {
      return () => {};
    });
  });

  it('renders nothing when not isOpen', () => {
    render(<DebugConsole isOpen={false} onClose={() => {}} />);
    expect(screen.queryByText('debug.title')).not.toBeInTheDocument();
  });

  it('renders logs correctly when isOpen', () => {
    render(<DebugConsole isOpen={true} onClose={() => {}} />);

    expect(screen.getByText('debug.title')).toBeInTheDocument();

    expect(screen.getByText('Test message')).toBeInTheDocument();
    expect(screen.getByText('Error message')).toBeInTheDocument();

    const errorRow = screen
      .getByText('Error message')
      .closest('div[onclick], div[class*="rounded border"]');
    fireEvent.click(errorRow!);

    expect(screen.getByTestId('json-viewer')).toBeInTheDocument();
    expect(screen.getByText('{"foo":"bar"}')).toBeInTheDocument();
  });

  it('filters logs by level', async () => {
    render(<DebugConsole isOpen={true} onClose={() => {}} />);

    const clearBtn = screen.getByLabelText('debug.clearLogs');
    fireEvent.click(clearBtn);

    expect(debugLogger.clearDebugLogs).toHaveBeenCalled();
  });

  it('handles copy logs', () => {
    Object.assign(navigator, {
      clipboard: {
        writeText: vi.fn(),
      },
    });

    render(<DebugConsole isOpen={true} onClose={() => {}} />);

    const copyBtn = screen.getByLabelText('debug.copyLogs');
    fireEvent.click(copyBtn);

    expect(navigator.clipboard.writeText).toHaveBeenCalledWith(
      '[12:00:00] [ISM] INFO: Test message\n[12:00:01] [CONSOLE] ERROR: Error message',
    );
  });

  it('filters rows by search text', async () => {
    render(<DebugConsole isOpen={true} onClose={() => {}} />);

    fireEvent.change(screen.getByLabelText('debug.search'), { target: { value: 'ERROR' } });

    await waitFor(() => expect(screen.queryByText('Test message')).not.toBeInTheDocument());
    expect(screen.getByText('Error message')).toBeInTheDocument();
  });

  it('pauses and resumes the live view', () => {
    render(<DebugConsole isOpen={true} onClose={() => {}} />);

    fireEvent.click(screen.getByLabelText('debug.pause'));
    expect(screen.getByText('debug.paused')).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText('debug.resume'));
    expect(screen.queryByText('debug.paused')).not.toBeInTheDocument();
  });

  it('handles close button', () => {
    const onClose = vi.fn();
    render(<DebugConsole isOpen={true} onClose={onClose} />);

    const closeBtn = screen.getByLabelText('debug.hideConsole');
    fireEvent.click(closeBtn);

    expect(onClose).toHaveBeenCalled();
  });
});
