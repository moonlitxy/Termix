import { describe, expect, it } from "vitest";
import {
  contextUsagePercent,
  formatDuration,
  formatTokenCount,
} from "../agentMetrics";

describe("agentMetrics", () => {
  it("formats durations with adaptive units", () => {
    expect(formatDuration(420)).toBe("420ms");
    expect(formatDuration(1250)).toBe("1.3s");
    expect(formatDuration(12_400)).toBe("12s");
    expect(formatDuration(59_900)).toBe("1m");
    expect(formatDuration(61_000)).toBe("1m 1s");
    expect(formatDuration(3_661_000)).toBe("1h 1m");
  });

  it("formats compact token counts", () => {
    expect(formatTokenCount(860)).toBe("860");
    expect(formatTokenCount(1977)).toBe("2K");
    expect(formatTokenCount(24_000)).toBe("24K");
    expect(formatTokenCount(200_000)).toBe("200K");
    expect(formatTokenCount(1_250_000)).toBe("1.3M");
  });

  it("calculates context occupancy safely", () => {
    expect(contextUsagePercent(24_000, 200_000)).toBe(12);
    expect(contextUsagePercent(250_000, 200_000)).toBe(100);
    expect(contextUsagePercent(24_000, undefined)).toBeNull();
    expect(contextUsagePercent(24_000, 0)).toBeNull();
  });
});
