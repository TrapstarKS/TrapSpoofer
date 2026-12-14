import { createContext, useContext, useEffect, useMemo } from 'react';

import { localPathReplacements } from '../services/spoofer';
import { type AppConfig, useConfigStore } from '../stores/configStore';
import type { AssetStage } from '../stores/spooferStore';
import { applyReplacements, jobEventQueue, useSpooferStore } from '../stores/spooferStore';
import type {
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
      const {
        setIsSpoofing,
        setSpoofingLogs,
        setActiveSpooferJobId,
        setKeyframeWarningCount,
        incrementSpoofCompletionVersion,
        setSpoofStatusText,
      } = useSpooferStore.getState();

      const accepts = (jobId?: string) => {
        const state = useSpooferStore.getState();
        return acceptsJobEvent(state.activeSpooferJobId, state.isSpoofing, jobId);
      };

      const p1 = listen<SpooferStartedPayload>('spoofer-started', (e) => {
        jobEventQueue.flush();
        const jobId = e.payload.job_id ?? e.payload.jobId;
        const state = useSpooferStore.getState();
        if (state.activeSpooferJobId && state.activeSpooferJobId !== jobId) return;
        if (!state.activeSpooferJobId) {
          useSpooferStore.setState({
            assetMetadataMap: {},
            assetStatuses: {},
            lastAssetResults: [],
            jobTarget: null,
            lastJobTarget: null,
            spoofTotalCount: 0,
            isJobPaused: false,
          });
        }
        useSpooferStore.setState({
          isSpoofing: true,
          jobStatus: 'running',
          spoofProgress: 0,
          spoofStatusText: 'Initializing...',
          spoofCurrentCount: 0,
          spoofStartTime: Date.now(),
          activeSpooferJobId: jobId,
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

      const p4 = listen<SpooferResultPayload>('spoofer-result', async (e) => {
        jobEventQueue.flush();
        if (!accepts(e.payload.jobId)) return;
        const state = useSpooferStore.getState();
        const target = state.jobTarget;
        const startTime = state.spoofStartTime;
        const partialResults = new Map(state.lastAssetResults.map((result) => [result.id, result]));
        const batchResults = normalizeJobResults(
          e.payload.assetResults ?? e.payload.results ?? [],
          state.assetMetadataMap,
          e.payload.error || e.payload.output || 'Job stopped before this asset finished',
          e.payload.cancelled,
        ).map((result) => mergeJobResults([partialResults.get(result.id) ?? result], [result])[0]);
        const results = mergeJobResults(
          mergeJobResults(target?.previousResults ?? [], state.lastAssetResults),
          batchResults,
        );
        const counts = countJobResults(batchResults);
        const { total, completed: ok, skipped, errors: failed, cancelled } = counts;
        const durationMs = startTime ? Date.now() - startTime : 0;
        const assetStatuses = { ...state.assetStatuses };
        for (const result of batchResults) {
          if (!result.id) continue;
          assetStatuses[result.id] = {
            stage: stageFromResult(result),
            message: result.errorReason || result.reason,
          };
        }

        setKeyframeWarningCount(e.payload.keyframe_warnings ?? 0);
        useSpooferStore.setState({
          spoofStartTime: null,
          lastAssetResults: results,
          assetStatuses,
          spoofCurrentCount: total,
          spoofTotalCount: total,
          spoofProgress: total ? 100 : 0,
          lastJobStats: startTime ? { durationMs, assets: total } : null,
          isJobPaused: false,
          jobStatus:
            e.payload.error ||
            e.payload.success === false ||
            batchResults.some((result) => stageFromResult(result) === 'error')
              ? 'failed'
              : 'finished',
          lastJobId: e.payload.jobId ?? state.lastJobId,
          jobTarget: null,
          lastJobTarget: target
            ? {
                studioSessionId: target.studioSessionId,
                animationMode: target.animationMode,
                kind: target.kind,
                publishFiles: target.publishFiles,
                studioPathMap: target.studioPathMap,
                grantPermissions: target.grantPermissions,
                userId: target.userId,
                groupId: target.groupId,
              }
            : null,
          lastJobSource: target?.source ?? null,
        });
        incrementSpoofCompletionVersion();
        const durationSec = (durationMs / 1000).toFixed(2);
        const avgMsPerAsset = Math.round(durationMs / Math.max(1, total));
        let level: 'success' | 'error' | 'info';
        let message: string;
        if (e.payload.error) {
          level = 'error';
          message = `Spoofing job stopped: ${e.payload.error}`;
        } else {
          level =
            failed > 0 && ok === 0 ? 'error' : failed > 0 || cancelled > 0 ? 'info' : 'success';
          message = `Job finished: ${ok} completed, ${skipped} skipped, ${failed} failed, ${cancelled} cancelled out of ${total} assets in ${durationSec}s (${avgMsPerAsset}ms/asset).`;
        }
        useSpooferStore.getState().showToast(level, message, 6000);
        setSpoofStatusText(message);
        logIsm(
          level === 'error' ? 'error' : level === 'success' ? 'success' : 'info',
          message,
          false,
        );

        if (e.payload.error) {
          setSpoofingLogs((prev) => appendSpoofingLog(prev, `[ERROR] ${e.payload.error}`));
        } else {
          setSpoofingLogs((prev) => appendSpoofingLog(prev, `[SUCCESS] ${message}`));

          if (e.payload.replacements !== undefined) {
            const newBatchReplacements: Record<string, string> = e.payload.replacements ?? {};
            const existingMappings = useSpooferStore.getState().lastReplacements;
            const mergedReplacements: Record<string, string> = {
              ...existingMappings,
              ...newBatchReplacements,
            };

            useSpooferStore.getState().setLastReplacements(mergedReplacements);

            const toApply =
              target?.kind === 'publish'
                ? localPathReplacements(batchResults, target.studioPathMap)
                : newBatchReplacements;
            const autoApply = target?.autoApply ?? false;
            if (target?.source?.kind === 'file') {
              setSpoofingLogs((prev) =>
                appendSpoofingLog(prev, `[INFO] ${serviceText('fileModeHint')}`),
              );
            } else if (autoApply && target?.studioSessionId && Object.keys(toApply).length > 0) {
              await applyReplacements(
                toApply,
                true,
                target?.studioSessionId ?? undefined,
                target?.animationMode,
              ).catch((error) => {
                useSpooferStore.setState({ studioPushError: String(error) });
                useSpooferStore.getState().showToast('error', String(error), 6000);
              });
            }
          }
        }
        setIsSpoofing(false);
        setActiveSpooferJobId(null);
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
        if (!state.activeSpooferJobId || !state.isSpoofing) return;
        const payload = e.payload;
        if (typeof payload.id !== 'string') return;
        jobEventQueue.push({
          kind: 'transfer',
          id: payload.id,
          originalAssetId: payload.original_asset_id,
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
        useSpooferStore.setState({
          spoofTotalCount: e.payload.total,
          assetMetadataMap: Object.fromEntries(
            e.payload.assets.map((asset) => [
              asset.id,
              { name: asset.name || `Asset ${asset.id}`, type: asset.type },
            ]),
          ),
          assetStatuses: Object.fromEntries(
            e.payload.assets.map((asset) => [asset.id, { stage: 'queued' }]),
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

      const uns = await Promise.all([p1, p2, p3, p4, partial, p5, p6, p8, p9, p10]);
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
