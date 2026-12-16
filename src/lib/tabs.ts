import type { Tab } from "../types";

export type TabDropPosition = "before" | "after";

/** 返回当前激活标签所属的会话，用于侧栏等位置同步“当前 SSH 标签”。 */
export function activeSessionIdForTabs(
  tabs: Pick<Tab, "id" | "sessionId" | "hidden">[],
  activeTabId: string | null
): string | null {
  if (!activeTabId) return null;
  return (
    tabs.find((tab) => tab.id === activeTabId && !tab.hidden)?.sessionId ?? null
  );
}

/**
 * 重排可见主标签；隐藏的分屏 pane 始终跟随所属主标签一起移动。
 * sourceId / targetId 必须是可见主标签，否则返回原数组。
 */
export function reorderMainTabs(
  tabs: Tab[],
  sourceId: string,
  targetId: string,
  position: TabDropPosition
): Tab[] {
  if (sourceId === targetId) return tabs;
  const source = tabs.find((tab) => tab.id === sourceId && !tab.hidden);
  const target = tabs.find((tab) => tab.id === targetId && !tab.hidden);
  if (!source || !target) return tabs;

  const mainIds = tabs.filter((tab) => !tab.hidden).map((tab) => tab.id);
  const fromIndex = mainIds.indexOf(sourceId);
  if (fromIndex < 0) return tabs;
  mainIds.splice(fromIndex, 1);
  const targetIndex = mainIds.indexOf(targetId);
  if (targetIndex < 0) return tabs;
  mainIds.splice(position === "after" ? targetIndex + 1 : targetIndex, 0, sourceId);

  const groups = new Map<string, Tab[]>();
  for (const tab of tabs) {
    const rootId = tab.splitOf ?? tab.id;
    const group = groups.get(rootId);
    if (group) group.push(tab);
    else groups.set(rootId, [tab]);
  }

  const ordered: Tab[] = [];
  const consumed = new Set<string>();
  for (const id of mainIds) {
    const group = groups.get(id);
    if (!group) continue;
    for (const tab of group) {
      ordered.push(tab);
      consumed.add(tab.id);
    }
  }
  for (const tab of tabs) {
    if (!consumed.has(tab.id)) ordered.push(tab);
  }
  return ordered;
}

/** 基于主标签创建一个隐藏的分屏 pane 标签。 */
export function createSplitTab(
  parent: Pick<Tab, "id" | "kind" | "sessionId" | "title">,
  id: string
): Tab {
  return {
    id,
    kind: parent.kind,
    sessionId: parent.sessionId,
    title: parent.title,
    status: "connecting",
    hidden: true,
    splitOf: parent.id,
  };
}
