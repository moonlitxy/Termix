import { ipc } from "./ipc";
import type { ServerRegion } from "../types";

/**
 * 主机区域缓存。
 *
 * 区域需要通过 SSH 测公网 IP 再查归属地，耗时较长；按连接缓存，
 * 首次打开主机面板时自动识别，点击刷新可强制重取。
 */
const cache = new Map<string, ServerRegion>();
const inflight = new Map<string, Promise<ServerRegion>>();
const tokens = new Map<string, object>();

function cacheKey(connectionId: string, lang: string): string {
  return `${connectionId}:${lang}`;
}

export function cachedServerRegion(
  connectionId: string,
  lang = "zh"
): ServerRegion | null {
  return cache.get(cacheKey(connectionId, lang)) ?? null;
}

export function ensureServerRegion(
  connectionId: string,
  sessionId?: string,
  lang = "zh"
): Promise<ServerRegion> {
  const hit = cachedServerRegion(connectionId, lang);
  if (hit) return Promise.resolve(hit);
  return request(connectionId, sessionId, lang, false);
}

export function refreshServerRegion(
  connectionId: string,
  sessionId?: string,
  lang = "zh"
): Promise<ServerRegion> {
  return request(connectionId, sessionId, lang, true);
}

function request(
  connectionId: string,
  sessionId: string | undefined,
  lang: string,
  force: boolean
): Promise<ServerRegion> {
  const key = cacheKey(connectionId, lang);
  const pending = inflight.get(key);
  if (pending) return pending;

  const token = {};
  tokens.set(key, token);
  const task = ipc
    .serverRegion(connectionId, sessionId, lang, force)
    .then((value) => {
      if (tokens.get(key) === token) {
        cache.set(key, value);
      }
      return value;
    })
    .finally(() => {
      if (tokens.get(key) === token) {
        tokens.delete(key);
        inflight.delete(key);
      }
    });
  inflight.set(key, task);
  return task;
}

export function retainServerRegions(connectionIds: Iterable<string>): void {
  const keep = new Set(connectionIds);
  const keys = new Set([...cache.keys(), ...inflight.keys()]);
  for (const key of keys) {
    const owner = key.split(":")[0];
    if (!keep.has(owner)) invalidateServerRegion(owner);
  }
}

export function invalidateServerRegion(connectionId: string): void {
  for (const map of [cache, inflight, tokens] as Map<string, unknown>[]) {
    for (const key of [...map.keys()]) {
      if (key.split(":")[0] === connectionId) map.delete(key);
    }
  }
}

/** 测试用：清空全部状态。 */
export function resetServerRegionCache(): void {
  cache.clear();
  inflight.clear();
  tokens.clear();
}
