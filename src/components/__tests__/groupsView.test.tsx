import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

describe("ActivityRail 分组导航回归", () => {
  const rail = readFileSync(
    join(process.cwd(), "src/components/ActivityRail.tsx"),
    "utf-8"
  );
  const app = readFileSync(join(process.cwd(), "src/App.tsx"), "utf-8");
  const view = readFileSync(
    join(process.cwd(), "src/components/GroupsView.tsx"),
    "utf-8"
  );
  const css = readFileSync(
    join(process.cwd(), "src/styles/daylight.css"),
    "utf-8"
  );

  it("左侧导航栏新增分组入口并接入主视图", () => {
    expect(rail).toContain('id: "groups"');
    expect(rail).toContain('icon: "groups"');
    expect(rail).toContain('labelKey: "rail.groups"');
    expect(app).toContain("GroupsView");
    expect(app).toContain('activity === "groups"');
  });

  it("分组页按分组展示主机，点击主机发起连接或重连", () => {
    expect(view).toContain('t("groups.title")');
    expect(view).toContain("groups-card");
    expect(view).toContain("connect(session)");
    expect(view).toContain("addTab(");
    expect(view).toContain("setActivity(\"terminal\")");
    expect(view).toContain("requestReconnect(existing.id)");
    expect(css).toContain(".groups-card");
    expect(css).toContain(".groups-host");
  });
});
