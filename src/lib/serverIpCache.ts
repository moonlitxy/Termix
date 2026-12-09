import { ipc } from "./ipc";
import type { ServerIpAddresses } from "../types";

/**
 * 服务器 IP 缓存。
 *
 * 公网 IP 极少变化，而查询脚本要依次尝试多个外部服务（每个最多 3 秒），
 * 因此每个连接只在首次打开时自动查询一次，之后一律用缓存；
 * 需要最新结果时使用卡片上的“刷新”按钮强制重取。
 */
const cache = new Map<string, ServerIpAddresses>();
const inflight = new Map<string, Promise<ServerIpAddresses>>();
const tokens = new Map<string, object>();

/** 已缓存的 IP；不存在返回 null。 */
export function cachedServerIps(connectionId: string): ServerIpAddresses | null {
  return cache.get(connectionId) ?? null;
}

/** 自动加载：命中缓存直接返回，并发调用复用同一个请求。 */
export function ensureServerIps(connectionId: string): Promise<ServerIpAddresses> {
  const hit = cachedServerIps(connectionId);
  if (hit) return Promise.resolve(hit);
  return request(connectionId);
}

/** 手动刷新：忽略缓存强制重取。 */
export function refreshServerIps(connectionId: string): Promise<ServerIpAddresses> {
  return request(connectionId);
}

function request(connectionId: string): Promise<ServerIpAddresses> {
  const pending = inflight.get(connectionId);
  if (pending) return pending;

  const token = {};
  tokens.set(connectionId, token);
  const task = ipc
    .serverIpAddresses(connectionId)
    .then((value) => {
      if (tokens.get(connectionId) === token) {
        cache.set(connectionId, value);
      }
      return value;
    })
    .finally(() => {
      if (tokens.get(connectionId) === token) {
        tokens.delete(connectionId);
        inflight.delete(connectionId);
      }
    });
  inflight.set(connectionId, task);
  return task;
}

/** 只保留仍处于连接状态的缓存；断开或关闭后重新连接会重新查询。 */
export function retainServerIps(connectionIds: Iterable<string>): void {
  const keep = new Set(connectionIds);
  for (const id of [...cache.keys()]) {
    if (!keep.has(id)) invalidateServerIps(id);
  }
  for (const id of [...inflight.keys()]) {
    if (!keep.has(id)) invalidateServerIps(id);
  }
}

export function invalidateServerIps(connectionId: string): void {
  cache.delete(connectionId);
  inflight.delete(connectionId);
  tokens.delete(connectionId);
}

/** 测试用：清空全部状态。 */
export function resetServerIpCache(): void {
  cache.clear();
  inflight.clear();
  tokens.clear();
}
