import { describe, expect, it } from "vitest";
import {
  appendCpuBucket,
  CPU_BUCKET_MS,
  clearCpuHistory,
  loadCpuHistory,
  MONITOR_RANGE_MS,
  recordCpuSample,
  selectCpuRange,
} from "../monitorHistory";

describe("monitorHistory", () => {
  it("30 秒桶内合并平均，跨桶按时间排序", () => {
    let buckets = appendCpuBucket([], 1_000, 20);
    buckets = appendCpuBucket(buckets, 15_000, 40);
    buckets = appendCpuBucket(buckets, 31_000, 60);
    expect(buckets).toEqual([
      { ts: 0, cpu: 30, n: 2 },
      { ts: CPU_BUCKET_MS, cpu: 60, n: 1 },
    ]);
    expect(appendCpuBucket(buckets, Number.NaN, 10)).toEqual(buckets);
  });

  it("乱序样本插入正确桶并裁剪 24 小时以前的数据", () => {
    let buckets = appendCpuBucket([], 120_000, 10);
    buckets = appendCpuBucket(buckets, 0, 20);
    buckets = appendCpuBucket(buckets, 60_000, 30);
    expect(buckets.map((bucket) => bucket.ts)).toEqual([0, 60_000, 120_000]);

    const later = 24 * 60 * 60 * 1000 + 180_000;
    buckets = appendCpuBucket(buckets, later, 50);
    expect(buckets.some((bucket) => bucket.ts === 0)).toBe(false);
    expect(buckets.some((bucket) => bucket.ts === later)).toBe(true);
  });

  it("按 1h/6h/24h 截取并聚合到 maxPoints 以内", () => {
    const now = 2_000_000_000;
    const history = Array.from({ length: 600 }, (_, index) => ({
      ts: now - 600_000 + index * 1000,
      cpu: index % 100,
    }));
    const oneHour = selectCpuRange(history, "1h", now, 60);
    expect(oneHour.length).toBeLessThanOrEqual(60);
    expect(oneHour.length).toBeGreaterThan(0);
    expect(oneHour.every((point) => point.ts >= now - MONITOR_RANGE_MS["1h"])).toBe(true);

    const older = selectCpuRange(
      [
        { ts: now - MONITOR_RANGE_MS["6h"] - 1, cpu: 10 },
        { ts: now - 1000, cpu: 20 },
      ],
      "6h",
      now,
      60
    );
    expect(older).toHaveLength(1);
    expect(older[0].cpu).toBe(20);
  });

  it("记录、读取与清空连接级 CPU 历史", () => {
    const connectionId = "test-monitor-history-conn";
    clearCpuHistory(connectionId);
    const base = Math.floor(Date.now() / CPU_BUCKET_MS) * CPU_BUCKET_MS;
    recordCpuSample(connectionId, base + 1_000, 25);
    const next = recordCpuSample(connectionId, base + 2_000, 75);
    expect(next.length).toBeGreaterThan(0);
    expect(next[next.length - 1].cpu).toBe(50);
    expect(loadCpuHistory(connectionId)).toEqual(next);
    clearCpuHistory(connectionId);
    expect(loadCpuHistory(connectionId)).toEqual([]);
  });
});
