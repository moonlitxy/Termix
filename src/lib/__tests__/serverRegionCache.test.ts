import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../ipc", () => ({
  ipc: {
    serverRegion: vi.fn(),
  },
}));

import { ipc } from "../ipc";
import {
  cachedServerRegion,
  ensureServerRegion,
  invalidateServerRegion,
  refreshServerRegion,
  resetServerRegionCache,
  retainServerRegions,
} from "../serverRegionCache";
import type { ServerRegion } from "../../types";

const mockIpc = vi.mocked(ipc);

function region(label: string): ServerRegion {
  return { region: label, publicIp: "47.98.123.45" };
}

describe("serverRegionCache", () => {
  beforeEach(() => {
    resetServerRegionCache();
    mockIpc.serverRegion.mockReset();
  });

  it("自动加载命中缓存，不重复请求", async () => {
    mockIpc.serverRegion.mockResolvedValue(region("中国 · 重庆"));

    expect(cachedServerRegion("conn-a")).toBeNull();
    await ensureServerRegion("conn-a");
    await ensureServerRegion("conn-a");

    expect(mockIpc.serverRegion).toHaveBeenCalledTimes(1);
    expect(cachedServerRegion("conn-a")?.region).toBe("中国 · 重庆");
  });

  it("手动刷新强制重取并更新缓存", async () => {
    mockIpc.serverRegion
      .mockResolvedValueOnce(region("中国 · 重庆"))
      .mockResolvedValueOnce(region("新加坡"));
    await ensureServerRegion("conn-a");

    await refreshServerRegion("conn-a");
    expect(mockIpc.serverRegion).toHaveBeenCalledTimes(2);
    expect(cachedServerRegion("conn-a")?.region).toBe("新加坡");
  });

  it("retain 只清理已断开连接的缓存", async () => {
    mockIpc.serverRegion.mockImplementation(async () => region("中国 · 重庆"));
    await ensureServerRegion("conn-a");
    await ensureServerRegion("conn-b");

    retainServerRegions(["conn-a"]);

    expect(cachedServerRegion("conn-a")).not.toBeNull();
    expect(cachedServerRegion("conn-b")).toBeNull();
  });

  it("失效后旧请求的结果不会写回缓存", async () => {
    let resolveRequest: (value: ServerRegion) => void = () => {};
    mockIpc.serverRegion.mockReturnValueOnce(
      new Promise<ServerRegion>((resolve) => {
        resolveRequest = resolve;
      })
    );

    const task = ensureServerRegion("conn-a");
    invalidateServerRegion("conn-a");
    resolveRequest(region("中国 · 重庆"));
    await task;

    expect(cachedServerRegion("conn-a")).toBeNull();
  });
});
