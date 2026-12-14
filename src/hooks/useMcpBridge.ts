import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useEffect } from 'react';

import { classifyError, compact } from '../mcp/errors';
import { handlers } from '../mcp/handlers';
import { currentSecrets, sanitizeMcp } from '../mcp/sanitize';
import { useConfigStore } from '../stores/configStore';
import { useSessionStore } from '../stores/sessionStore';
import { logIsm } from '../utils/robloxProfiles';
import { isTauriRuntime } from '../utils/tauriRuntime';

interface McpRequest {
  requestId: string;
  tool: string;
  arguments: Record<string, unknown>;
}

function summarize(text: string): string {
  return text.length > 160 ? `${text.slice(0, 157)}...` : text;
}

/** Live progress line for the activity feed while a long tool runs. */
function progressSummary(current: number, total?: number, message?: string): string {
  const count = total ? `${current}/${total}` : String(current);
  return summarize(message ? `${message} (${count})` : count);
}

/** Serves MCP tool calls relayed by the Rust server. Mount once at the app root. */
export function useMcpBridge() {
  const enabled = useConfigStore((s) => s.config.general.mcpEnabled);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke('mcp_set_enabled', { enabled }).catch(() => undefined);
  }, [enabled]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | undefined;
    let disposed = false;

    void listen<McpRequest>('mcp://request', async (event) => {
      const { requestId, tool, arguments: args } = event.payload;
      const requestSecrets = currentSecrets();
      const session = useSessionStore.getState();
      session.pushMcpActivity({ id: requestId, tool, at: Date.now() });
      const handler = handlers[tool];
      let isError = false;
      let payload: unknown;
      try {
        if (!handler) throw new Error(`Tool not implemented: ${tool}`);
        const progress = (current: number, total?: number, message?: string) => {
          const safeMessage = message
            ? String(sanitizeMcp(message, [...requestSecrets, ...currentSecrets()]))
            : undefined;
          useSessionStore.getState().updateMcpActivity(requestId, {
            summary: progressSummary(current, total, safeMessage),
          });
          void invoke('mcp_progress', {
            requestId,
            progress: current,
            total: total ?? null,
            message: safeMessage ?? null,
          }).catch(() => undefined);
        };
        payload = compact((await handler(args ?? {}, { progress })) ?? { ok: true });
      } catch (error) {
        isError = true;
        const details = classifyError(error);
        payload = sanitizeMcp({ error: details }, [...requestSecrets, ...currentSecrets()]);
        logIsm(
          'warn',
          `MCP ${tool}: ${details.code} ${String((payload as { error: { message: string } }).error.message)}`,
          false,
        );
      }
      payload = sanitizeMcp(payload, [...requestSecrets, ...currentSecrets()]);
      // Serialized once: large results are both summarized and sent from this string.
      const serialized = JSON.stringify(payload ?? null);
      useSessionStore.getState().updateMcpActivity(requestId, {
        ok: !isError,
        summary: summarize(typeof payload === 'string' ? payload : serialized),
      });
      await invoke('mcp_respond', { requestId, isError, payload: serialized }).catch(
        () => undefined,
      );
    }).then((fn) => {
      if (disposed) fn();
      else {
        unlisten = fn;
        void invoke('mcp_set_frontend_ready', { ready: true }).catch(() => undefined);
      }
    });

    return () => {
      disposed = true;
      unlisten?.();
      void invoke('mcp_set_frontend_ready', { ready: false }).catch(() => undefined);
    };
  }, []);
}
