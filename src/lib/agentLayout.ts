import type { AgentDockPosition } from "../types";

export const AGENT_PANEL_MIN_WIDTH = 300;
export const AGENT_PANEL_MAX_WIDTH = 560;
export const AGENT_PANEL_MIN_HEIGHT = 220;
export const AGENT_PANEL_MAX_HEIGHT = 560;
export const AGENT_TERMINAL_MIN_WIDTH = 420;
const AGENT_TERMINAL_MIN_HEIGHT = 180;
const AGENT_RATIO_MIN = 0.15;
const AGENT_RATIO_MAX = 0.65;

export const DEFAULT_AGENT_RATIOS: Record<AgentDockPosition, number> = {
  right: 0.235,
  left: 0.28,
  bottom: 0.4,
};

export function defaultAgentRatio(position: AgentDockPosition): number {
  return DEFAULT_AGENT_RATIOS[position];
}

export function clampAgentRatio(
  position: AgentDockPosition,
  value: number
): number {
  if (!Number.isFinite(value)) return defaultAgentRatio(position);
  return Math.min(AGENT_RATIO_MAX, Math.max(AGENT_RATIO_MIN, value));
}

function fitPanelSize(
  startPanel: number,
  startMain: number,
  desired: number,
  minPanel: number,
  maxPanel: number,
  minMain: number
): { available: number; size: number } | null {
  const available = startPanel + startMain;
  if (!(available > 0) || available < minPanel + minMain) return null;
  const maxSize = Math.max(
    0,
    Math.min(maxPanel, available - Math.max(0, minMain))
  );
  const minSize = Math.min(Math.max(0, minPanel), maxSize);
  return {
    available,
    size: Math.min(maxSize, Math.max(minSize, desired)),
  };
}

/** 左右停靠：左侧向右拖、右侧向左拖会放大 Agent 面板。 */
export function agentSideRatioFromDrag(
  startPanelWidth: number,
  startMainWidth: number,
  deltaX: number,
  side: "left" | "right"
): number {
  const desired =
    startPanelWidth + (side === "left" ? deltaX : -deltaX);
  const fitted = fitPanelSize(
    startPanelWidth,
    startMainWidth,
    desired,
    AGENT_PANEL_MIN_WIDTH,
    AGENT_PANEL_MAX_WIDTH,
    AGENT_TERMINAL_MIN_WIDTH
  );
  if (!fitted) return defaultAgentRatio(side);
  return clampAgentRatio(side, fitted.size / fitted.available);
}

/** 底部停靠：向上拖会放大 Agent 面板。 */
export function agentBottomRatioFromDrag(
  startPanelHeight: number,
  startMainHeight: number,
  deltaY: number
): number {
  const desired = startPanelHeight - deltaY;
  const fitted = fitPanelSize(
    startPanelHeight,
    startMainHeight,
    desired,
    AGENT_PANEL_MIN_HEIGHT,
    AGENT_PANEL_MAX_HEIGHT,
    AGENT_TERMINAL_MIN_HEIGHT
  );
  if (!fitted) return defaultAgentRatio("bottom");
  return clampAgentRatio("bottom", fitted.size / fitted.available);
}

/** 并行巡检的一个目标连接。 */
export interface AgentParallelTarget {
  connectionId: string;
  name: string;
}

/**
 * 解析并行巡检目标：对固定的连接去重并过滤已断开项，保持用户选择顺序。
 * 未固定任何连接时回退到当前激活连接（单选跟随模式）。
 */
export function resolveParallelTargets(
  connected: AgentParallelTarget[],
  pinnedIds: string[],
  activeId: string | null
): AgentParallelTarget[] {
  if (pinnedIds.length === 0) {
    if (!activeId) return [];
    const match = connected.find((item) => item.connectionId === activeId);
    return match ? [match] : [];
  }
  const seen = new Set<string>();
  const result: AgentParallelTarget[] = [];
  for (const id of pinnedIds) {
    if (seen.has(id)) continue;
    const match = connected.find((item) => item.connectionId === id);
    if (!match) continue;
    seen.add(id);
    result.push(match);
  }
  return result;
}

/** 切换一个固定目标：已固定则移除，否则追加到末尾。 */
export function toggleParallelTarget(
  pinnedIds: string[],
  connectionId: string
): string[] {
  if (pinnedIds.includes(connectionId)) {
    return pinnedIds.filter((id) => id !== connectionId);
  }
  return [...pinnedIds, connectionId];
}
