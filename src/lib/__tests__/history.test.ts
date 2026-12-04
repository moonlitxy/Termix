import { describe, expect, it } from "vitest";
import {
  formatHistoryTime,
  HISTORY_RETENTION_LIMIT,
  sortHistoryDesc,
} from "../history";
import type { CommandHistory } from "../../types";

function history(id: string, executedAt: number): CommandHistory {
  return { id, sessionId: "s1", command: id, executedAt };
}

describe("history helpers", () => {
  it("formats timestamps down to the second", () => {
    const ts = new Date(2026, 11, 4, 9, 8, 7).getTime();
    expect(formatHistoryTime(ts)).toBe("2026-12-04 09:08:07");
  });

  it("keeps all retained rows and sorts newest first", () => {
    const input = [history("old", 1), history("new", 3), history("mid", 2)];
    expect(sortHistoryDesc(input).map((item) => item.id)).toEqual([
      "new",
      "mid",
      "old",
    ]);
    expect(input.map((item) => item.id)).toEqual(["old", "new", "mid"]);
  });

  it("matches the backend retention cap", () => {
    expect(HISTORY_RETENTION_LIMIT).toBe(50);
  });
});
