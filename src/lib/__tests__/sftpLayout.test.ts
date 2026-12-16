import { describe, expect, it } from "vitest";
import {
  shouldAutoFit,
  sftpRatioFromDrag,
  sftpSideRatioFromDrag,
} from "../sftpLayout";

describe("sftpLayout 列表稳定性", () => {
  it("同目录后台补充时不再重算列宽", () => {
    const key = "conn-1|/tmp";
    // 首次快速列表到达：需要自适应
    expect(shouldAutoFit(null, key, false, true)).toBe(true);
    // 同 key 的 enrich 二次到达：跳过，避免列抖动
    expect(shouldAutoFit(key, key, false, true)).toBe(false);
    // 切换目录：重新自适应
    expect(shouldAutoFit(key, "conn-1|/var", false, true)).toBe(true);
  });

  it("用户手动调整列宽后不再覆盖", () => {
    expect(shouldAutoFit(null, "k", true, true)).toBe(false);
    expect(shouldAutoFit(null, "k", false, false)).toBe(false);
  });
});

describe("sftpRatioFromDrag", () => {
  it("按真实高度 1:1 跟随指针", () => {
    expect(sftpRatioFromDrag(320, 480, 0, 176, 120)).toBe(0.4);
    expect(sftpRatioFromDrag(320, 480, 100, 176, 120)).toBe(0.275);
    expect(sftpRatioFromDrag(320, 480, -200, 176, 120)).toBe(0.65);
  });

  it("按最小高度收敛，不产生拖动死区", () => {
    expect(sftpRatioFromDrag(320, 480, 500, 176, 120)).toBe(176 / 800);
    expect(sftpRatioFromDrag(176, 624, 80, 176, 120)).toBe(176 / 800);
    expect(sftpRatioFromDrag(320, 480, -500, 176, 120)).toBe(0.8);
  });

  it("没有可用高度时返回默认占比", () => {
    expect(sftpRatioFromDrag(0, 0, 20, 176, 120)).toBe(0.4);
  });
});

describe("sftpSideRatioFromDrag", () => {
  it("左侧停靠向右拖拽放大面板，右侧停靠方向相反", () => {
    expect(sftpSideRatioFromDrag(300, 700, 100, 260, 280, "left")).toBe(0.4);
    expect(sftpSideRatioFromDrag(300, 700, 100, 260, 280, "right")).toBe(0.26);
    expect(sftpSideRatioFromDrag(300, 700, -100, 260, 280, "right")).toBe(0.4);
  });

  it("按左右最小宽度收敛并限制最大占比", () => {
    expect(sftpSideRatioFromDrag(300, 700, 1000, 260, 280, "left")).toBe(0.65);
    expect(sftpSideRatioFromDrag(300, 700, -1000, 260, 280, "left")).toBe(0.26);
  });

  it("没有可用宽度时返回默认侧栏占比", () => {
    expect(sftpSideRatioFromDrag(0, 0, 100, 260, 280, "left")).toBe(0.28);
  });
});
