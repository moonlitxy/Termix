import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

describe("终端首页与 + 菜单最近连接回归", () => {
  const home = readFileSync(
    join(process.cwd(), "src/components/TerminalHome.tsx"),
    "utf-8"
  );
  const tabs = readFileSync(
    join(process.cwd(), "src/components/EditorTabs.tsx"),
    "utf-8"
  );
  const lib = readFileSync(
    join(process.cwd(), "src/lib/recentConnections.ts"),
    "utf-8"
  );

  it("共享排序只保留历史连接过的会话并按时间倒序", () => {
    expect(lib).toContain("lastConnectedAt");
    expect(lib).toContain(".sort(");
    expect(lib).toContain("(b.lastConnectedAt ?? 0) - (a.lastConnectedAt ?? 0)");
  });

  it("终端空页面展示历史连接列表，点击即可连接", () => {
    expect(home).toContain("recentConnectedSessions");
    expect(home).toContain("terminal-recent");
    expect(home).toContain('t("app.recentConnections")');
    expect(home).toContain("addTab(");
    expect(home).toContain('status: "connecting"');
  });

  it("标签栏 + 菜单同样展示全部历史连接，不再限制 5 条或展示未连接项", () => {
    expect(tabs).toContain("recentConnectedSessions(sessions)");
    expect(tabs).not.toContain("otherSessions");
    expect(tabs).not.toContain("slice(0, 5)");
    expect(tabs).toContain('tr("tab.recentConnections")');
  });
});
