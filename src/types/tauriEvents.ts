export type MeshVector = { x: number; y: number; z: number };
export type MeshBounds = { min: MeshVector; max: MeshVector; center: MeshVector; size: MeshVector };

export type TauriEventPayload<T> = {
  payload: T;
};

export type SpooferProgressPayload = {
  jobId?: string;
  progress?: number;
  message?: string;
  current?: number;
  total?: number;
};

export type SpooferLogPayload = {
  jobId?: string;
  level?: string;
  message?: string;
};

export type SpooferAssetResult = {
  status?: 'downloaded' | 'error' | 'cancelled';
  format?: string;
  absolutePath?: string;
  byteLength?: number;
  error?: string;
  id?: string;
  type?: string;
  assetType?: string;
  name?: string;
  success?: boolean;
  newId?: string;
  newAssetId?: string;
  new_asset_id?: string;
  stage?: string;
  errorReason?: string;
  skipped?: boolean;
  cancelled?: boolean;
  localPath?: string;
  path?: string;
  assetId?: string;
  meshId?: string;
  meshes?: { name: string; meshId: string; textureId: string | null }[];
  imageId?: string;
  moderation?: 'approved' | 'pending' | 'rejected';
  moderationText?: string | null;
  sha256?: string;
  cacheHit?: boolean;
  bounds?: MeshBounds | null;
  sourceBounds?: MeshBounds | null;
  meshVersion?: string | null;
  axisConversion?: string | null;
  normalizeCenter?: boolean;
  meshMetadataError?: string | null;
  warnings?: string[];
  permission?: {
    status: 'granted' | 'failed' | 'not_requested';
    reason?: string;
    code?: string;
    retryAfterSeconds?: number;
    failedAssetIds?: string[];
  };
  reason?: string;
};

export type SessionUploadPacingPayload = {
  jobId: string;
  mode: 'learning' | 'reported' | 'estimated' | 'cooldown';
  targetPerSecond: number | null;
};

export type SessionUploadStats = {
  attempts: number;
  accepted: number;
  confirmed: number;
  throttled: number;
  observedSeconds?: number;
  peakConfirmedPerSecond: number;
  bestConfirmedPerSecond60s: number | null;
  limits: { requests: number; windowSeconds: number }[];
  unspecifiedLimit?: number | null;
};

export type SpooferResultPayload = {
  jobId?: string;
  success?: boolean;
  partial?: boolean;
  cancelled?: boolean;
  error?: string;
  output?: string;
  assetResults?: SpooferAssetResult[];
  results?: SpooferAssetResult[];
  replacements?: Record<string, string>;
  keyframe_warnings?: number;
  sessionUploadStats?: SessionUploadStats | null;
};

export type SpooferStartedPayload = {
  jobId: string;
  job_id?: string;
  logFilePath?: string;
};

export type ScriptRefProgressPayload = {
  resolved?: number;
  total?: number;
};
