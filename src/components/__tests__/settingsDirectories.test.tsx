import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

function source(path: string): string {
  return readFileSync(join(process.cwd(), path), "utf-8");
}

describe("窗口启动与目录设置回归", () => {
  it("启动窗口默认最大化", () => {
    expect(source("src-tauri/tauri.conf.json")).toContain('"maximized": true');
  });

  it("数据目录和下载目录都可通过原生目录选择器选择", () => {
    const settings = source("src/components/SettingsView.tsx");
    const ipc = source("src/lib/ipc.ts");
    expect(settings).toContain("chooseDataDir");
    expect(settings).toContain("chooseDownloadDir");
    expect(settings).toContain("ipc.pickDirectory");
    expect(settings).toContain("ipc.dataDirSet");
    expect(settings).toContain("localOpenPath(shownDataDir)");
    expect(ipc).toContain('invoke<string | null>("pick_directory"');
    expect(ipc).toContain('invoke<DataDirChange>("data_dir_set"');
  });
});
