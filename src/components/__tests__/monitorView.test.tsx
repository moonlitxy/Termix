import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";
import { topMonitorItems } from "../MonitorView";
import type { ProcInfo } from "../../types";

declare const process: { cwd: () => string };

describe("MonitorView 卡片顺序与 Top 10 展示", () => {
  const src = readFileSync(
    join(process.cwd(), "src/components/MonitorView.tsx"),
    "utf-8"
  );

  it("服务器 IP 卡片渲染在磁盘分区卡片上方", () => {
    const ipIdx = src.indexOf('{t("mon.serverIp")}');
    const disksIdx = src.indexOf('{t("mon.disks")}');
    expect(ipIdx).toBeGreaterThan(-1);
    expect(disksIdx).toBeGreaterThan(ipIdx);
  });

  it("进程轮询请求与渲染都限制为 Top 10", () => {
    expect(src).toContain("ipc.monitorProcesses(connectionId, 10)");
    expect(src).toContain("topMonitorItems(procs, 10)");
    expect(src).toContain("{visibleProcs.map(");
  });

  it("磁盘分区渲染最多 10 条，空态判断与切片结果一致", () => {
    expect(src).toContain("topMonitorItems(metrics?.disks ?? [], 10)");
    expect(src).toContain("{visibleDisks.map(");
    expect(src).toContain("visibleDisks.length === 0");
    expect(src).not.toContain("{(metrics?.disks ?? []).map(");
  });

  it("topMonitorItems 只保留前 10 条并保持原顺序", () => {
    const procs: ProcInfo[] = Array.from({ length: 20 }, (_, i) => ({
      pid: 1000 + i,
      user: "root",
      cpu: 99 - i,
      mem: 1,
      cmd: `proc-${i}`,
    }));
    const top = topMonitorItems(procs, 10);
    expect(top).toHaveLength(10);
    expect(top[0].cmd).toBe("proc-0");
    expect(top[9].cmd).toBe("proc-9");
    expect(topMonitorItems([], 10)).toEqual([]);
  });
});
