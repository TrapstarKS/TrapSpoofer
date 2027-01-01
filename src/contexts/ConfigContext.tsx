import { createContext, useContext, useEffect, useMemo } from 'react';

import { lastJobTarget, localPathReplacements } from '../services/spoofer';
import { type AppConfig, useConfigStore } from '../stores/configStore';
import type { AssetStage } from '../stores/spooferStore';
import {
  applyReplacements,
  jobEventQueue,
  selectConfirmedUploads,
  useSpooferStore,
} from '../stores/spooferStore';
import type {
  SessionUploadPacingPayload,
  SpooferAssetResult,
  SpooferLogPayload,
  SpooferProgressPayload,
  SpooferResultPayload,
  SpooferStartedPayload,
} from '../types/tauriEvents';
import { serviceText } from '../utils/i18n/serviceText';
import {
  acceptsJobEvent,
  countJobResults,
  mergeJobResults,
  normalizeJobResults,
  stageFromResult,
} from '../utils/jobProgress';
import { logIsm } from '../utils/robloxProfiles';
import { appendSpoofingLog, stampLogLine } from '../utils/spoofingLogs';
import { isTauriRuntime } from '../utils/tauriRuntime';

export type { AppConfig };

interface ConfigContextType {
  config: AppConfig;
  updateConfig: <C extends keyof AppConfig, K extends keyof AppConfig[C]>(
    c: C,
    k: K,
    v: AppConfig[C][K],
  ) => void;
  updateCategory: <C extends keyof AppConfig>(c: C, vals: Partial<AppConfig[C]>) => void;
  resetConfig: () => void;
}

const Context = createContext<ConfigContextType | undefined>(undefined);

export const ConfigProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const config = useConfigStore((state) => state.config);
  const updateConfig = useConfigStore((state) => state.updateConfig);
  const updateCategory = useConfigStore((state) => state.updateCategory);
  const resetConfig = useConfigStore((state) => state.resetConfig);

  useEffect(() => {
    void useConfigStore.getState().loadSecrets();
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;

    let isMounted = true;
    const unlisteners: Array<() => void> = [];

    const setup = async () => {
      const { listen } = await import('@tauri-apps/api/event');
      if (!isMounted) return;
      const { setSpoofingLogs } = useSpooferStore.getState();

      const accepts = (jobId?: string) => {
        const state = useSpooferStore.getState();
        // Auto-apply keeps the job busy after its final report has been received.
        return (
          (state.jobStatus === 'queued' || state.jobStatus === 'running') &&
          acceptsJobEvent(state.activeSpooferJobId, state.isSpoofing, jobId)
        );
      };

      const p1 = listen<SpooferStartedPayload>('spoofer-started', (e) => {
        jobEventQueue.flush();
        const jobId = e.payload.job_id ?? e.payload.jobId;
        if (!accepts(jobId) || useSpooferStore.getState().jobStatus !== 'queued') return;
        useSpooferStore.setState({
          jobStatus: 'running',
          spoofStatusText: 'Initializing...',
          spoofStartTime: Date.now(),
        });
      });

      const p2 = listen<SpooferLogPayload>('spoofer-log', (e) => {
        const jobId = e.payload.jobId;
        if (jobId && !accepts(jobId)) return;
        const msg = e.payload.message ?? '';
        const rawLevel = (e.payload.level || 'info').toUpperCase();
        const line = stampLogLine(msg.startsWith('[') ? msg : `[${rawLevel}] ${msg}`);
        if (line !== null) jobEventQueue.push({ kind: 'log', jobId, line });
      });

      const p3 = listen<SpooferProgressPayload>('spoofer-progress', (e) => {
        if (!accepts(e.payload.jobId)) return;
        jobEventQueue.push({ kind: 'progress', payload: e.payload });
      });

      const pacing = listen<SessionUploadPacingPayload>('session-upload-pacing', ({ payload }) => {
        if (!accepts(payload.jobId)) return;
        const { jobTarget, sessionUploadPacing: previous } = useSpooferStore.getState();
        if (
          jobTarget?.apiKey ||
          jobTarget?.kind === 'download' ||
          jobTarget?.kind === 'permissions'
        )
          return;
        if (
          previous?.jobId === payload.jobId &&
          previous.mode === payload.mode &&
          previous.targetPerSecond === payload.targetPerSecond
        )
          return;
        useSpooferStore.setState({ sessionUploadPacing: payload });
      });

      const p4 = listen<SpooferResultPayload>('spoofer-result', async (e) => {
        jobEventQueue.flush();
        const { jobId, sessionUploadStats } = e.payload;
        if (!jobId || !accepts(jobId)) return;
        const state = useSpooferStore.getState();
        const target = state.jobTarget;
        const startTime = state.spoofStartTime;
        const finalResults = e.payload.assetResults ?? e.payload.results ?? [];
        const fatalError =
          e.payload.error ||
          (e.payload.success === false && !e.payload.cancelled && !finalResults.length
            ? e.payload.output
            : undefined);
        // A fatal error or cancellation can omit already reported uploads. Only
        // synthesize failures for assets missing from both reports.
        const batchResults = normalizeJobResults(
          mergeJobResults(state.lastAssetResults, finalResults),
          state.assetMetadataMap,
          e.payload.error || e.payload.output || 'Job stopped before this asset finished',
          e.payload.cancelled,
        );
        const results = target?.previousResults
          ? mergeJobResults(target.previousResults, [...state.lastAssetResults, ...batchResults])
          : batchResults;

        const assetStatuses = { ...state.assetStatuses };
        for (const result of batchResults) {
          if (!result.id) continue;
          assetStatuses[result.id] = {
            stage: stageFromResult(result),
            message: result.errorReason || result.reason,
          };
        }
        const counts = countJobResults(batchResults);
        const { total, completed: ok, skipped, errors: failed, cancelled } = counts;
        const durationMs = startTime ? Date.now() - startTime : 0;
        const durationSec = (durationMs / 1000).toFixed(2);
        const avgMsPerAsset = Math.round(durationMs / Math.max(1, total));
        let level: 'success' | 'error' | 'info';
        let message: string;
        if (fatalError) {
          level = 'error';
          message = `Spoofing job stopped: ${fatalError}`;
        } else {
          level =
            failed > 0 && ok === 0 ? 'error' : failed > 0 || cancelled > 0 ? 'info' : 'success';
          const uploads = selectConfirmedUploads({ ...state, lastAssetResults: batchResults });
          const rate =
            uploads && durationMs > 0
              ? ` ${((1000 * uploads) / durationMs).toFixed(2)} confirmed uploads/s.`
              : '';
          message = `Job finished: ${ok} completed, ${skipped} skipped, ${failed} failed, ${cancelled} cancelled out of ${total} assets in ${durationSec}s (${avgMsPerAsset}ms/asset).${rate}`;
        }
        useSpooferStore.setState({
          assetStatuses,
          lastAssetResults: results,
          keyframeWarningCount: e.payload.keyframe_warnings ?? 0,
          spoofCompletionVersion: state.spoofCompletionVersion + 1,
          spoofStartTime: null,
          spoofCurrentCount: total,
          spoofTotalCount: total,
          spoofProgress: total ? 100 : 0,
          lastJobStats: startTime ? { durationMs, assets: total } : null,
          spoofStatusText: message,
          isJobPaused: false,
          jobStatus:
            fatalError || e.payload.success === false || failed > 0 ? 'failed' : 'finished',
          lastJobId: jobId,
          sessionUploadPacing: null,
          lastSessionUploadStats: sessionUploadStats ? { ...sessionUploadStats, jobId } : null,
          jobTarget: null,
          lastJobTarget: lastJobTarget(target),
          lastJobSource: target?.source ?? null,
        });
        state.showToast(level, message, 6000);
        logIsm(level, message, false);
        setSpoofingLogs((prev) => appendSpoofingLog(prev, `[${level.toUpperCase()}] ${message}`));

        const replacements = e.payload.replacements;
        if (!fatalError && replacements) {
          if (Object.keys(replacements).length > 0) {
            state.setLastReplacements((existing) => ({ ...existing, ...replacements }));
          }
          if (target?.source?.kind === 'file') {
            setSpoofingLogs((prev) =>
              appendSpoofingLog(prev, `[INFO] ${serviceText('fileModeHint')}`),
            );
          } else if (target?.autoApply && target.studioSessionId) {
            const toApply =
              target.kind === 'publish'
                ? localPathReplacements(batchResults, target.studioPathMap)
                : replacements;
            if (Object.keys(toApply).length > 0) {
              await applyReplacements(
                toApply,
                true,
                target.studioSessionId,
                target.animationMode,
              ).catch((error) => {
                if (useSpooferStore.getState().activeSpooferJobId !== jobId) return;
                useSpooferStore.setState({ studioPushError: String(error) });
                useSpooferStore.getState().showToast('error', String(error), 6000);
              });
            }
          }
        }
        if (useSpooferStore.getState().activeSpooferJobId === jobId) {
          useSpooferStore.setState({ isSpoofing: false, activeSpooferJobId: null });
        }
      });

      const partial = listen<{ jobId: string; result: SpooferAssetResult }>(
        'spoofer-asset-result',
        (e) => {
          const result = e.payload.result;
          if (!result?.id || !accepts(e.payload.jobId)) return;
          jobEventQueue.push({ kind: 'asset-result', jobId: e.payload.jobId, result });
        },
      );

      const p5 = listen<{
        id: string;
        original_asset_id?: string;
        status?: string;
        error?: string;
      }>('transfer-update', (e) => {
        const state = useSpooferStore.getState();
        const jobId = state.activeSpooferJobId;
        if (!jobId || !accepts(jobId)) return;
        const payload = e.payload;
        if (typeof payload.id !== 'string') return;
        // Local transfer IDs carry the full path, including Windows drive letters.
        const prefix = `${jobId}:local:`;
        jobEventQueue.push({
          kind: 'transfer',
          id: payload.id,
          originalAssetId: payload.id.startsWith(prefix)
            ? payload.id.slice(prefix.length)
            : payload.original_asset_id,
          status: payload.status,
          error: payload.error,
        });
      });

      const p9 = listen<{ jobId: string; id: string; stage: AssetStage; message?: string }>(
        'spoofer-asset-status',
        (e) => {
          if (!accepts(e.payload.jobId)) return;
          jobEventQueue.push({
            kind: 'asset-status',
            jobId: e.payload.jobId,
            id: e.payload.id,
            stage: e.payload.stage,
            message: e.payload.message,
          });
        },
      );

      const p10 = listen<{
        jobId: string;
        total: number;
        assets: { id: string; name?: string; type: string }[];
      }>('spoofer-queued', (e) => {
        jobEventQueue.flush();
        if (!accepts(e.payload.jobId)) return;
        const { assetStatuses } = useSpooferStore.getState();
        useSpooferStore.setState({
          spoofTotalCount: e.payload.total,
          assetMetadataMap: Object.fromEntries(
            e.payload.assets.map((asset) => [
              asset.id,
              { name: asset.name || `Asset ${asset.id}`, type: asset.type },
            ]),
          ),
          assetStatuses: Object.fromEntries(
            e.payload.assets.map((asset) => [
              asset.id,
              assetStatuses[asset.id] ?? { stage: 'queued' },
            ]),
          ),
        });
      });

      const p6 = listen<{
        sessionId?: string;
        operationId?: string;
        current?: number;
        total?: number;
      }>('patch-progress', (e) => {
        const state = useSpooferStore.getState();
        if (
          !state.isReplacing ||
          e.payload.sessionId !== state.replacingSessionId ||
          e.payload.operationId !== state.replacementOperationId
        )
          return;
        const { current, total } = e.payload;
        if (typeof current === 'number') {
          useSpooferStore
            .getState()
            .setReplaceCurrentCount(Math.max(state.replaceCurrentCount, current));
        }
        if (typeof total === 'number') {
          useSpooferStore.getState().setReplaceTotalCount(total);
        }
      });

      const p8 = listen<{ current?: number; total?: number; assetId?: number }>(
        'asset-permissions-progress',
        (e) => {
          const { current, total } = e.payload;
          if (typeof current === 'number') {
            useSpooferStore.getState().setPermissionsCurrentCount(current);
          }
          if (typeof total === 'number') {
            useSpooferStore.getState().setPermissionsTotalCount(total);
          }
        },
      );

      import('@tauri-apps/api/core').then(({ invoke }) => {
        const currentBatch = useConfigStore.getState().config.advanced.batchSize ?? 50;
        invoke('set_plugin_batch_size', { batchSize: currentBatch }).catch(() => {});
      });

      const uns = await Promise.all([p1, p2, p3, pacing, p4, partial, p5, p6, p8, p9, p10]);
      if (!isMounted) {
        uns.forEach((u) => u());
      } else {
        unlisteners.push(...uns);
      }
    };

    setup();
    return () => {
      isMounted = false;
      unlisteners.forEach((u) => u());
      jobEventQueue.clear();
    };
  }, []);

  const contextValue = useMemo<ConfigContextType>(
    () => ({ config, updateConfig, updateCategory, resetConfig }),
    [config, updateConfig, updateCategory, resetConfig],
  );

  return <Context.Provider value={contextValue}>{children}</Context.Provider>;
};

export const useConfig = () => {
  const ctx = useContext(Context);
  if (!ctx) throw new Error('useConfig must be used within ConfigProvider');
  return ctx;
};
