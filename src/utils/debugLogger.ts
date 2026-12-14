import { invoke } from '@tauri-apps/api/core';

import { isTauriRuntime } from './tauriRuntime';

type LogLevel = 'info' | 'success' | 'warn' | 'error';
type LogSource = 'console' | 'ism';

export interface LogEntry {
  id: number;
  level: LogLevel;
  source: LogSource;
  message: string;
  payload?: unknown[];
  timestamp: string;
}

let cachedConfigStore: typeof import('../stores/configStore') | null = null;

const MAX_LOGS = 1000;

const timeFormatter = new Intl.DateTimeFormat(undefined, {
  hour: 'numeric',
  minute: 'numeric',
  second: 'numeric',
  hour12: false,
});

type Listener = (logs: LogEntry[]) => void;

interface DebugLoggerState {
  /** Snapshot handed to readers; rebuilt lazily after writes. */
  logs: LogEntry[];
  /** Append-only buffer, trimmed in chunks so each append stays O(1). */
  buffer?: LogEntry[];
  dirty?: boolean;
  notifyScheduled?: boolean;
  counter: number;
  listeners: Set<Listener>;
  patched: boolean;
  originals?: {
    log: typeof console.log;
    info: typeof console.info;
    debug: typeof console.debug;
    warn: typeof console.warn;
    error: typeof console.error;
    success: (...args: unknown[]) => void;
  };
}

declare global {
  interface Window {
    ismLog: (level: LogLevel, message: string, notify?: boolean) => void;
    __ismDebugLogger?: DebugLoggerState;
  }
}

function getState(): DebugLoggerState {
  if (!window.__ismDebugLogger) {
    window.__ismDebugLogger = {
      logs: [],
      buffer: [],
      dirty: false,
      notifyScheduled: false,
      counter: 0,
      listeners: new Set(),
      patched: false,
    };
  }
  return window.__ismDebugLogger;
}

function snapshot(state: DebugLoggerState): LogEntry[] {
  if (state.dirty) {
    const buffer = state.buffer ?? [];
    state.logs = buffer.length > MAX_LOGS ? buffer.slice(-MAX_LOGS) : buffer.slice();
    state.dirty = false;
  }
  return state.logs;
}

function append(state: DebugLoggerState, entry: LogEntry) {
  if (!state.buffer) state.buffer = state.logs.slice();
  state.buffer.push(entry);
  if (state.buffer.length >= MAX_LOGS * 2) state.buffer.splice(0, state.buffer.length - MAX_LOGS);
  state.dirty = true;
}

/** Bursts of logs reach listeners as one update instead of one per entry. */
function scheduleNotify(state: DebugLoggerState) {
  if (state.notifyScheduled || state.listeners.size === 0) return;
  state.notifyScheduled = true;
  setTimeout(() => {
    state.notifyScheduled = false;
    if (state.listeners.size === 0) return;
    const logs = snapshot(state);
    state.listeners.forEach((listener) => listener(logs));
  }, 0);
}

function formatArg(arg: unknown): string {
  if (arg instanceof Error) {
    return arg.stack || arg.message;
  }
  if (typeof arg === 'string') {
    return arg;
  }
  try {
    return typeof arg === 'object' ? JSON.stringify(arg) : String(arg);
  } catch {
    return String(arg);
  }
}

export function addDebugLog(
  level: LogLevel,
  args: unknown[],
  source: LogSource = 'console',
  notify: boolean = false,
) {
  const state = getState();
  const messageArgs = args.filter((arg) => typeof arg === 'string' || arg instanceof Error);
  const payloadArgs = args.filter((arg) => typeof arg !== 'string' && !(arg instanceof Error));

  const entry: LogEntry = {
    id: state.counter++,
    level,
    source,
    message: messageArgs.length > 0 ? messageArgs.map(formatArg).join(' ') : '',
    payload: payloadArgs.length > 0 ? payloadArgs : undefined,
    timestamp: timeFormatter.format(new Date()),
  };

  if (!entry.message && entry.payload) {
    entry.message = 'Object logged';
  }

  append(state, entry);
  scheduleNotify(state);

  if (isTauriRuntime()) {
    try {
      invoke('append_debug_log', {
        level: entry.level,
        source: entry.source,
        message: entry.message,
      }).catch((err) => {
        console.error('Failed to emit active debug logs update:', err);
      });
    } catch (e) {
      console.error('Synchronous emit failure:', e);
    }
  }

  if (
    notify &&
    (level === 'success' || level === 'error' || level === 'warn') &&
    isTauriRuntime()
  ) {
    try {
      if (!cachedConfigStore) {
        import('../stores/configStore').then((mod) => {
          cachedConfigStore = mod;
        });
      }

      if (cachedConfigStore) {
        const config = cachedConfigStore.useConfigStore.getState().config;
        if (config?.general?.desktopNotifications) {
          const title =
            level === 'success'
              ? 'TrapSpoofer - Success'
              : level === 'error'
                ? 'TrapSpoofer - Error'
                : 'TrapSpoofer - Warning';
          invoke('show_notification', {
            options: { title, body: entry.message },
          }).catch((err) => {
            console.error('Failed to emit batch active debug logs update:', err);
          });
        }
      }
    } catch (e) {
      console.error('Synchronous batch emit failure:', e);
    }
  }
}

export function subscribeDebugLogs(listener: Listener) {
  const state = getState();
  state.listeners.add(listener);
  listener(snapshot(state));
  return () => {
    state.listeners.delete(listener);
  };
}

export function getDebugLogs() {
  return snapshot(getState());
}

export function clearDebugLogs() {
  const state = getState();
  state.logs = [];
  state.buffer = [];
  state.dirty = false;
  state.listeners.forEach((listener) => listener([]));
}

function installDebugLogger() {
  const state = getState();
  if (state.patched) return;

  const originals = {
    log: Reflect.get(console, 'log').bind(console),
    info: Reflect.get(console, 'info').bind(console),
    debug: Reflect.get(console, 'debug').bind(console),
    warn: console.warn.bind(console),
    error: console.error.bind(console),
    success: (Reflect.get(console, 'success') || Reflect.get(console, 'info')).bind(console),
  };
  state.originals = originals;
  state.patched = true;

  Reflect.set(console, 'log', (...args: unknown[]) => {
    originals.log(...args);
    addDebugLog('info', args, 'console');
  });
  Reflect.set(console, 'info', (...args: unknown[]) => {
    originals.info(...args);
    addDebugLog('info', args, 'console');
  });
  Reflect.set(console, 'debug', (...args: unknown[]) => {
    originals.debug(...args);
    addDebugLog('info', args, 'console');
  });
  Reflect.set(console, 'success', (...args: unknown[]) => {
    originals.success(...args);
    addDebugLog('success', args, 'console');
  });
  console.warn = (...args) => {
    originals.warn(...args);
    addDebugLog('warn', args, 'console');
  };
  console.error = (...args) => {
    originals.error(...args);
    addDebugLog('error', args, 'console');
  };

  window.addEventListener('error', (event) => {
    addDebugLog('error', [event.error || event.message || 'Unhandled window error'], 'console');
  });
  window.addEventListener('unhandledrejection', (event) => {
    addDebugLog('error', [event.reason || 'Unhandled promise rejection'], 'console');
  });

  window.ismLog = (level: LogLevel, message: string, notify?: boolean) => {
    addDebugLog(level, [message], 'ism', notify);
  };

  if (isTauriRuntime()) {
    import('@tauri-apps/api/event')
      .then(({ listen }) => {
        listen('log://log', (event: any) => {
          const payload = event.payload;
          if (!payload) return;

          let level: LogLevel = 'info';
          if (payload.level === 1) level = 'error';
          else if (payload.level === 2) level = 'warn';
          else if (payload.level === 3 || payload.level === 4 || payload.level === 5)
            level = 'info';

          const message = payload.message || JSON.stringify(payload);

          if (typeof message === 'string' && message.includes('[ui]')) return;
          if (typeof message === 'string' && message.includes('[ism]')) return;
          if (typeof message === 'string' && message.includes('[console]')) return;

          addDebugLog(level, [message], 'ism');
        }).catch((e) => {
          console.error('Failed to listen to tauri-plugin-log:', e);
        });
      })
      .catch((e) => console.error('Failed to load tauri events', e));
  }
}

installDebugLogger();
