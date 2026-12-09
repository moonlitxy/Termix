import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../ipc", () => ({
  ipc: {
    serverIpAddresses: vi.fn(),
  },
}));

import { ipc } from "../ipc";
import {
  cachedServerIps,
  ensureServerIps,
  invalidateServerIps,
  refreshServerIps,
  resetServerIpCache,
  retainServerIps,
} from "../serverIpCache";
import type { ServerIpAddresses } from "../../types";

const mockIpc = vi.mocked(ipc);

function addresses(host: string): ServerIpAddresses {
  return {
    private: [{ address: host, family: "inet", interface: "eth0", scope: "global" }],
    public: [],
  };
}

describe("serverIpCache", () => {
  beforeEach(() => {
    resetServerIpCache();
    mockIpc.serverIpAddresses.mockReset();
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("自动加载命中缓存，不重复请求", async () => {
    mockIpc.serverIpAddresses.mockResolvedValue(addresses("10.0.0.1"));

    expect(cachedServerIps("conn-a")).toBeNull();
    await ensureServerIps("conn-a");
    await ensureServerIps("conn-a");

    expect(mockIpc.serverIpAddresses).toHaveBeenCalledTimes(1);
    expect(cachedServerIps("conn-a")?.private[0].address).toBe("10.0.0.1");
  });

  it("并发调用复用同一个请求", async () => {
    mockIpc.serverIpAddresses.mockResolvedValue(addresses("10.0.0.1"));

    await Promise.all([
      ensureServerIps("conn-a"),
      ensureServerIps("conn-a"),
    ]);

    expect(mockIpc.serverIpAddresses).toHaveBeenCalledTimes(1);
  });

  it("缓存不会定时过期，打开监控页不再重复查询", async () => {
    mockIpc.serverIpAddresses.mockResolvedValue(addresses("10.0.0.1"));
    await ensureServerIps("conn-a");

    vi.advanceTimersByTime(24 * 60 * 60_000);

    expect(cachedServerIps("conn-a")?.private[0].address).toBe("10.0.0.1");
    await ensureServerIps("conn-a");
    expect(mockIpc.serverIpAddresses).toHaveBeenCalledTimes(1);
  });

  it("手动刷新强制重取并更新缓存", async () => {
    mockIpc.serverIpAddresses
      .mockResolvedValueOnce(addresses("10.0.0.1"))
      .mockResolvedValueOnce(addresses("10.0.0.2"));
    await ensureServerIps("conn-a");

    await refreshServerIps("conn-a");
    expect(mockIpc.serverIpAddresses).toHaveBeenCalledTimes(2);
    expect(cachedServerIps("conn-a")?.private[0].address).toBe("10.0.0.2");
  });

  it("retain 只清理已断开连接的缓存", async () => {
    mockIpc.serverIpAddresses.mockImplementation(async () => addresses("10.0.0.1"));
    await ensureServerIps("conn-a");
    await ensureServerIps("conn-b");

    retainServerIps(["conn-a"]);

    expect(cachedServerIps("conn-a")).not.toBeNull();
    expect(cachedServerIps("conn-b")).toBeNull();
  });

  it("失效后旧请求的结果不会写回缓存", async () => {
    let resolveRequest: (value: ServerIpAddresses) => void = () => {};
    mockIpc.serverIpAddresses.mockReturnValueOnce(
      new Promise<ServerIpAddresses>((resolve) => {
        resolveRequest = resolve;
      })
    );

    const task = ensureServerIps("conn-a");
    invalidateServerIps("conn-a");
    resolveRequest(addresses("10.0.0.1"));
    await task;

    expect(cachedServerIps("conn-a")).toBeNull();
  });
});
