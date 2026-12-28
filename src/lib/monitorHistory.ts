export type MonitorRange = "1h" | "6h" | "24h";

export interface CpuSample {
  ts: number;
  cpu: number;
}

interface StoredBucket extends CpuSample {
  n: number;
}

export const MONITOR_RANGES: MonitorRange[] = ["1h", "6h", "24h"];

export const MONITOR_RANGE_MS: Record<MonitorRange, number> = {
  "1h": 60 * 60 * 1000,
  "6h": 6 * 60 * 60 * 1000,
  "24h": 24 * 60 * 60 * 1000,
};

/** 历史采样按 30 秒对齐分桶，避免每 2 秒写一次 localStorage。 */
export const CPU_BUCKET_MS = 30 * 1000;
const MAX_HISTORY_AGE_MS = MONITOR_RANGE_MS["24h"] + CPU_BUCKET_MS * 2;
const STORAGE_PREFIX = "termix.monitorCpuHistory.";
const memory = new Map<string, StoredBucket[]>();
const lastPersistedBucket = new Map<string, number>();

function storageKey(connectionId: string): string {
  return `${STORAGE_PREFIX}${connectionId}`;
}

function sanitizeBucket(value: unknown): StoredBucket | null {
  if (!value || typeof value !== "object") return null;
  const record = value as Partial<StoredBucket>;
  if (
    typeof record.ts !== "number" ||
    !Number.isFinite(record.ts) ||
    typeof record.cpu !== "number" ||
    !Number.isFinite(record.cpu)
  ) {
    return null;
  }
  const count =
    typeof record.n === "number" && Number.isFinite(record.n) && record.n >= 1
      ? record.n
      : 1;
  return {
    ts: Math.floor(record.ts / CPU_BUCKET_MS) * CPU_BUCKET_MS,
    cpu: Math.min(100, Math.max(0, record.cpu)),
    n: count,
  };
}

function readStorage(connectionId: string): StoredBucket[] {
  try {
    const raw = localStorage.getItem(storageKey(connectionId));
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const cutoff = Date.now() - MAX_HISTORY_AGE_MS;
    const byTs = new Map<number, StoredBucket>();
    for (const item of parsed) {
      const bucket = sanitizeBucket(item);
      if (!bucket || bucket.ts < cutoff) continue;
      const previous = byTs.get(bucket.ts);
      if (previous) {
        const n = previous.n + bucket.n;
        byTs.set(bucket.ts, {
          ts: bucket.ts,
          cpu: (previous.cpu * previous.n + bucket.cpu * bucket.n) / n,
          n,
        });
      } else {
        byTs.set(bucket.ts, bucket);
      }
    }
    return [...byTs.values()].sort((a, b) => a.ts - b.ts);
  } catch {
    return [];
  }
}

function writeStorage(connectionId: string, buckets: StoredBucket[]): void {
  try {
    localStorage.setItem(storageKey(connectionId), JSON.stringify(buckets));
  } catch {
    /* localStorage 满或不可用时保留内存历史 */
  }
}

function toSamples(buckets: StoredBucket[]): CpuSample[] {
  return buckets.map(({ ts, cpu }) => ({ ts, cpu }));
}

/**
 * 把一次 CPU 采样合并到 30 秒桶：
 * - 同桶取加权平均，不增加历史长度；
 * - 新桶按时间插入，最多保留 24h；
 * - 非法输入原样返回（浅拷贝），便于纯函数测试。
 */
export function appendCpuBucket(
  buckets: StoredBucket[],
  ts: number,
  cpu: number
): StoredBucket[] {
  if (!Number.isFinite(ts) || !Number.isFinite(cpu)) {
    return buckets.map((bucket) => ({ ...bucket }));
  }
  const bucketTs = Math.floor(ts / CPU_BUCKET_MS) * CPU_BUCKET_MS;
  const value = Math.min(100, Math.max(0, cpu));
  const next = buckets.map((bucket) => ({ ...bucket }));
  const same = next.find((bucket) => bucket.ts === bucketTs);
  if (same) {
    const n = same.n + 1;
    same.cpu = (same.cpu * same.n + value) / n;
    same.n = n;
  } else {
    let index = next.length;
    while (index > 0 && next[index - 1].ts > bucketTs) index -= 1;
    next.splice(index, 0, { ts: bucketTs, cpu: value, n: 1 });
  }
  const cutoff = bucketTs - MAX_HISTORY_AGE_MS;
  return next.filter((bucket) => bucket.ts >= cutoff);
}

function readBuckets(connectionId: string): StoredBucket[] {
  const cached = memory.get(connectionId);
  if (cached) return cached;
  const loaded = readStorage(connectionId);
  memory.set(connectionId, loaded);
  return loaded;
}

export function loadCpuHistory(connectionId: string): CpuSample[] {
  if (!connectionId) return [];
  const cutoff = Date.now() - MAX_HISTORY_AGE_MS;
  const buckets = readBuckets(connectionId).filter(
    (bucket) => bucket.ts >= cutoff
  );
  memory.set(connectionId, buckets);
  return toSamples(buckets);
}

export function recordCpuSample(
  connectionId: string,
  ts: number,
  cpu: number
): CpuSample[] {
  if (!connectionId || !Number.isFinite(ts) || !Number.isFinite(cpu)) {
    return loadCpuHistory(connectionId);
  }
  const current = readBuckets(connectionId);
  const next = appendCpuBucket(current, ts, cpu);
  memory.set(connectionId, next);
  const bucketTs = Math.floor(ts / CPU_BUCKET_MS) * CPU_BUCKET_MS;
  if (lastPersistedBucket.get(connectionId) !== bucketTs) {
    writeStorage(connectionId, next);
    lastPersistedBucket.set(connectionId, bucketTs);
  }
  return toSamples(next);
}

/**
 * 截取指定时间窗口的历史，并聚合到最多 maxPoints 个点。
 * 每个输出点使用桶内平均 CPU 与平均时间戳，供按时间映射的折线使用。
 */
export function selectCpuRange(
  history: CpuSample[],
  range: MonitorRange,
  now: number,
  maxPoints = 60
): CpuSample[] {
  if (!Number.isFinite(now) || history.length === 0) return [];
  const start = now - MONITOR_RANGE_MS[range];
  const end = now + CPU_BUCKET_MS;
  const points = history
    .filter(
      (sample) =>
        Number.isFinite(sample.ts) &&
        Number.isFinite(sample.cpu) &&
        sample.ts >= start &&
        sample.ts <= end
    )
    .map((sample) => ({
      ts: sample.ts,
      cpu: Math.min(100, Math.max(0, sample.cpu)),
    }))
    .sort((a, b) => a.ts - b.ts);
  if (points.length <= maxPoints) return points;

  const limit = Math.max(1, Math.floor(maxPoints));
  const aggregated: CpuSample[] = [];
  for (let bin = 0; bin < limit; bin += 1) {
    const from = Math.floor((bin * points.length) / limit);
    const to = Math.max(from + 1, Math.floor(((bin + 1) * points.length) / limit));
    const slice = points.slice(from, to);
    if (slice.length === 0) continue;
    const total = slice.reduce(
      (acc, sample) => ({
        ts: acc.ts + sample.ts,
        cpu: acc.cpu + sample.cpu,
      }),
      { ts: 0, cpu: 0 }
    );
    aggregated.push({
      ts: total.ts / slice.length,
      cpu: total.cpu / slice.length,
    });
  }
  return aggregated;
}

export function clearCpuHistory(connectionId?: string): void {
  if (connectionId) {
    memory.delete(connectionId);
    lastPersistedBucket.delete(connectionId);
    try {
      localStorage.removeItem(storageKey(connectionId));
    } catch {
      /* ignore */
    }
    return;
  }
  for (const id of [...memory.keys()]) {
    memory.delete(id);
  }
  for (const id of [...lastPersistedBucket.keys()]) {
    lastPersistedBucket.delete(id);
  }
  try {
    const keys: string[] = [];
    for (let i = 0; i < localStorage.length; i += 1) {
      const key = localStorage.key(i);
      if (key?.startsWith(STORAGE_PREFIX)) keys.push(key);
    }
    keys.forEach((key) => localStorage.removeItem(key));
  } catch {
    /* ignore */
  }
}
