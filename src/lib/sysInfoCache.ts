import { ipc } from "./ipc";
import type { SysInfo } from "../types";

/**
 * 静态系统信息缓存（OS/内核/架构/CPU 型号）。
 *
 * 这些字段在连接生命周期内不会变化：连接建立时取一次，之后复用。
 * 实时 CPU / 内存占用由 monitor store 按设置间隔轮询，不在这里刷新。
 */

const cache = new Map<string, SysInfo>();
const inflight = new Map<string, Promise<SysInfo | null>>();
/** 每次请求的令牌：失效后旧请求的结果不再写回缓存。 */
const tokens = new Map<string, object>();

/** 从 CPU 型号中提取主频（如 "... CPU @ 2.50GHz" → "2.50 GHz"）。 */
export function extractCpuFreq(model: string): string {
  const match = model.match(/@\s*([\d.]+)\s*GHz/i);
  return match ? `${match[1]} GHz` : "";
}

/** 已缓存的系统信息；没有则返回 null，便于首帧直接渲染。 */
export function cachedSysInfo(connectionId: string): SysInfo | null {
  return cache.get(connectionId) ?? null;
}

/** 取系统信息：命中缓存直接返回，并发调用复用同一个请求；失败不缓存，下次重试。 */
export function ensureSysInfo(connectionId: string): Promise<SysInfo | null> {
  const hit = cache.get(connectionId);
  if (hit) return Promise.resolve(hit);
  const pending = inflight.get(connectionId);
  if (pending) return pending;

  const token = {};
  tokens.set(connectionId, token);
  const task = ipc
    .systemInfo(connectionId)
    .then((info) => {
      if (tokens.get(connectionId) === token) cache.set(connectionId, info);
      return info;
    })
    .catch((): SysInfo | null => null)
    .finally(() => {
      if (tokens.get(connectionId) === token) {
        tokens.delete(connectionId);
        inflight.delete(connectionId);
      }
    });
  inflight.set(connectionId, task);
  return task;
}

/** 只保留仍处于连接状态的缓存；断开或关闭后重连会重新采集。 */
export function retainSysInfo(connectionIds: Iterable<string>): void {
  const keep = new Set(connectionIds);
  for (const id of [...cache.keys()]) {
    if (!keep.has(id)) invalidateSysInfo(id);
  }
  for (const id of [...inflight.keys()]) {
    if (!keep.has(id)) invalidateSysInfo(id);
  }
}

export function invalidateSysInfo(connectionId: string): void {
  cache.delete(connectionId);
  inflight.delete(connectionId);
  tokens.delete(connectionId);
}

/** 测试用：清空全部状态。 */
export function resetSysInfoCache(): void {
  cache.clear();
  inflight.clear();
  tokens.clear();
}
