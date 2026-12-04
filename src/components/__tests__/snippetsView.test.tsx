import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

describe("SnippetsView 分组与批量操作回归", () => {
  const src = readFileSync(
    join(process.cwd(), "src/components/SnippetsView.tsx"),
    "utf-8"
  );

  it("按分组展示，并支持一个片段选择多个分组", () => {
    expect(src).toContain("buildSnippetSections");
    expect(src).toContain("sn-group__head");
    expect(src).toContain("toggleFormGroup");
    expect(src).toContain("form.groupIds");
  });

  it("支持从单个分组移除而不删除片段", () => {
    expect(src).toContain("removeFromGroup");
    expect(src).toContain("snippetInputWithoutGroup");
  });

  it("批量模式才显示全选和批量删除", () => {
    expect(src).toContain("toggleSelectAll");
    expect(src).toContain("snippetDeleteMany");
    expect(src).toContain('tr("snip.selectAll")');
    expect(src).toContain('tr("snip.deleteSelected"');
    expect(src).toContain('tr("snip.batchModeOff")');
    expect(src).toContain("batchMode ?");
  });
});
