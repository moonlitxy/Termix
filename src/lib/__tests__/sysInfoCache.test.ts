import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../ipc", () => ({
  ipc: {
    systemInfo: vi.fn(),
  },
}));

import { ipc } from "../ipc";
import {
  cachedSysInfo,
  ensureSysInfo,
  extractCpuFreq,
  invalidateSysInfo,
  resetSysInfoCache,
  retainSysInfo,
} from "../sysInfoCache";
import type { SysInfo } from "../../types";

const mockIpc = vi.mocked(ipc);

function sysInfo(osName: string): SysInfo {
  return {
    osName,
    osVersion: "22.04",
    kernel: "5.15.0",
    arch: "x86_64",
    cpuCores: 64,
    cpuModel: "Intel(R) Xeon(R) Silver 4314 CPU @ 2.40GHz",
    memTotal: 528_000_000_000,
    memUsed: 209_000_000_000,
    disks: [],
  };
}

describe("sysInfoCache", () => {
  beforeEach(() => {
    resetSysInfoCache();
    mockIpc.systemInfo.mockReset();
  });

  it("未缓存时返回 null，加载后命中缓存只请求一次", async () => {
    mockIpc.systemInfo.mockResolvedValue(sysInfo("Ubuntu"));

    expect(cachedSysInfo("conn-a")).toBeNull();
    const first = await ensureSysInfo("conn-a");
    expect(first?.osName).toBe("Ubuntu");
    expect(cachedSysInfo("conn-a")?.kernel).toBe("5.15.0");

    await ensureSysInfo("conn-a");
    expect(mockIpc.systemInfo).toHaveBeenCalledTimes(1);
  });

  it("并发调用复用同一个请求", async () => {
    mockIpc.systemInfo.mockResolvedValue(sysInfo("Ubuntu"));

    await Promise.all([
      ensureSysInfo("conn-a"),
      ensureSysInfo("conn-a"),
      ensureSysInfo("conn-a"),
    ]);

    expect(mockIpc.systemInfo).toHaveBeenCalledTimes(1);
  });

  it("请求失败不写缓存，下次调用会重试", async () => {
    mockIpc.systemInfo
      .mockRejectedValueOnce(new Error("ssh closed"))
      .mockResolvedValueOnce(sysInfo("Ubuntu"));

    expect(await ensureSysInfo("conn-a")).toBeNull();
    expect(cachedSysInfo("conn-a")).toBeNull();

    expect((await ensureSysInfo("conn-a"))?.osName).toBe("Ubuntu");
    expect(mockIpc.systemInfo).toHaveBeenCalledTimes(2);
  });

  it("retain 只清理已断开连接的缓存", async () => {
    mockIpc.systemInfo.mockImplementation(async (id: string) => sysInfo(id));

    await ensureSysInfo("conn-a");
    await ensureSysInfo("conn-b");

    retainSysInfo(["conn-a"]);

    expect(cachedSysInfo("conn-a")?.osName).toBe("conn-a");
    expect(cachedSysInfo("conn-b")).toBeNull();

    await ensureSysInfo("conn-b");
    expect(mockIpc.systemInfo).toHaveBeenCalledTimes(3);
  });

  it("失效后旧请求的结果不会写回缓存", async () => {
    let resolveRequest: (info: SysInfo) => void = () => {};
    mockIpc.systemInfo.mockReturnValueOnce(
      new Promise<SysInfo>((resolve) => {
        resolveRequest = resolve;
      })
    );

    const task = ensureSysInfo("conn-a");
    invalidateSysInfo("conn-a");
    resolveRequest(sysInfo("Ubuntu"));
    await task;

    expect(cachedSysInfo("conn-a")).toBeNull();
  });
});

describe("extractCpuFreq", () => {
  it("从型号里提取 GHz 主频", () => {
    expect(
      extractCpuFreq("Intel(R) Xeon(R) Silver 4314 CPU @ 2.40GHz")
    ).toBe("2.40 GHz");
    expect(extractCpuFreq("AMD EPYC 7B13 64-Core Processor")).toBe("");
  });
});
