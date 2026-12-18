import { describe, expect, it } from "vitest";
import {
  AGENT_PANEL_MAX_WIDTH,
  AGENT_PANEL_MIN_HEIGHT,
  AGENT_PANEL_MIN_WIDTH,
  DEFAULT_AGENT_RATIOS,
  agentBottomRatioFromDrag,
  agentSideRatioFromDrag,
  clampAgentRatio,
  defaultAgentRatio,
  resolveParallelTargets,
  toggleParallelTarget,
} from "../agentLayout";

describe("agentLayout", () => {
  it("左右拖拽按停靠方向调整并限制在最小/最大宽度与终端最小宽度内", () => {
    expect(agentSideRatioFromDrag(300, 700, 100, "left")).toBeCloseTo(0.4);
    expect(agentSideRatioFromDrag(400, 800, -100, "right")).toBeCloseTo(
      500 / 1200
    );
    expect(agentSideRatioFromDrag(200, 800, -500, "left")).toBeCloseTo(0.3);
    expect(agentSideRatioFromDrag(500, 900, 900, "left")).toBeCloseTo(
      AGENT_PANEL_MAX_WIDTH / 1400
    );
    expect(agentSideRatioFromDrag(500, 420, -900, "right")).toBeCloseTo(
      (920 - 420) / 920
    );
  });

  it("左右空间不足以满足面板与终端最小宽度时回退默认比例", () => {
    expect(agentSideRatioFromDrag(0, 0, 100, "right")).toBe(
      DEFAULT_AGENT_RATIOS.right
    );
    expect(agentSideRatioFromDrag(200, 300, 100, "left")).toBe(
      DEFAULT_AGENT_RATIOS.left
    );
  });

  it("底部拖拽向上放大、向下缩小并应用尺寸边界", () => {
    expect(agentBottomRatioFromDrag(300, 700, -100)).toBeCloseTo(0.4);
    expect(agentBottomRatioFromDrag(250, 700, 500)).toBeCloseTo(220 / 950);
    expect(agentBottomRatioFromDrag(500, 800, -900)).toBeCloseTo(560 / 1300);
    expect(agentBottomRatioFromDrag(500, 100, -900)).toBeCloseTo(0.65);
    expect(agentBottomRatioFromDrag(200, 100, -100)).toBe(
      DEFAULT_AGENT_RATIOS.bottom
    );
    expect(agentBottomRatioFromDrag(0, 0, 0)).toBe(
      DEFAULT_AGENT_RATIOS.bottom
    );
  });

  it("比例 clamp 与默认值在非法输入下稳定", () => {
    expect(defaultAgentRatio("left")).toBe(DEFAULT_AGENT_RATIOS.left);
    expect(clampAgentRatio("right", 0.01)).toBe(0.15);
    expect(clampAgentRatio("right", 2)).toBe(0.65);
    expect(clampAgentRatio("bottom", Number.NaN)).toBe(
      DEFAULT_AGENT_RATIOS.bottom
    );
    expect(AGENT_PANEL_MIN_WIDTH).toBe(300);
    expect(AGENT_PANEL_MIN_HEIGHT).toBe(220);
    expect(AGENT_PANEL_MAX_WIDTH).toBe(560);
  });

  it("并行巡检目标去重、过滤已断开连接并回退到激活连接", () => {
    const connected = [
      { connectionId: "a", name: "web-1" },
      { connectionId: "b", name: "web-2" },
    ];
    expect(resolveParallelTargets(connected, [], "a")).toEqual([
      { connectionId: "a", name: "web-1" },
    ]);
    expect(resolveParallelTargets(connected, [], null)).toEqual([]);
    expect(resolveParallelTargets(connected, ["b", "b", "gone"], "a")).toEqual([
      { connectionId: "b", name: "web-2" },
    ]);
  });

  it("切换并行目标会在已固定列表中添加或移除", () => {
    expect(toggleParallelTarget([], "a")).toEqual(["a"]);
    expect(toggleParallelTarget(["a"], "b")).toEqual(["a", "b"]);
    expect(toggleParallelTarget(["a", "b"], "a")).toEqual(["b"]);
  });
});
