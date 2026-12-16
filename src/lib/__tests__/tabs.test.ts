import { describe, expect, it } from "vitest";
import {
  activeSessionIdForTabs,
  createSplitTab,
  reorderMainTabs,
} from "../tabs";
import type { Tab } from "../../types";

describe("createSplitTab", () => {
  it("创建隐藏且归属主标签的新连接标签", () => {
    expect(
      createSplitTab(
        {
          id: "main",
          kind: "terminal",
          sessionId: "session-1",
          title: "生产服务器",
        },
        "split-1"
      )
    ).toEqual({
      id: "split-1",
      kind: "terminal",
      sessionId: "session-1",
      title: "生产服务器",
      status: "connecting",
      hidden: true,
      splitOf: "main",
    });
  });
});

describe("activeSessionIdForTabs", () => {
  const tabs = [
    { id: "main-a", sessionId: "session-a" },
    { id: "split-b", sessionId: "session-b", hidden: true },
    { id: "main-b", sessionId: "session-b" },
  ];

  it("按当前激活标签返回所属会话", () => {
    expect(activeSessionIdForTabs(tabs, "main-a")).toBe("session-a");
    expect(activeSessionIdForTabs(tabs, "main-b")).toBe("session-b");
  });

  it("忽略隐藏分屏和空激活标签", () => {
    expect(activeSessionIdForTabs(tabs, "split-b")).toBeNull();
    expect(activeSessionIdForTabs(tabs, null)).toBeNull();
    expect(activeSessionIdForTabs(tabs, "missing")).toBeNull();
  });
});

describe("reorderMainTabs", () => {
  const tab = (id: string, extra: Partial<Tab> = {}): Tab => ({
    id,
    kind: "terminal",
    sessionId: "session-1",
    title: id,
    status: "connected",
    ...extra,
  });

  it("按 before/after 重排可见主标签", () => {
    const tabs = [tab("a"), tab("b"), tab("c")];
    expect(reorderMainTabs(tabs, "a", "c", "after").map((t) => t.id)).toEqual([
      "b",
      "c",
      "a",
    ]);
    expect(reorderMainTabs(tabs, "c", "a", "before").map((t) => t.id)).toEqual([
      "c",
      "a",
      "b",
    ]);
    expect(reorderMainTabs(tabs, "a", "b", "after").map((t) => t.id)).toEqual([
      "b",
      "a",
      "c",
    ]);
  });

  it("隐藏分屏 pane 跟随所属主标签一起移动", () => {
    const tabs = [
      tab("a"),
      tab("a-split", { hidden: true, splitOf: "a" }),
      tab("b"),
      tab("c"),
    ];
    expect(reorderMainTabs(tabs, "a", "c", "after").map((t) => t.id)).toEqual([
      "b",
      "c",
      "a",
      "a-split",
    ]);
  });

  it("无效拖拽目标返回原数组", () => {
    const tabs = [tab("a"), tab("b")];
    expect(reorderMainTabs(tabs, "a", "a", "before")).toBe(tabs);
    expect(reorderMainTabs(tabs, "missing", "a", "before")).toBe(tabs);
    expect(reorderMainTabs(tabs, "a", "missing", "before")).toBe(tabs);
  });
});
