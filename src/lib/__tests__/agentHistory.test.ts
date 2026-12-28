import { describe, expect, it } from "vitest";
import {
  buildAgentHistorySaveInput,
  buildHistoryTitle,
  historyRecordToUi,
  historySnapshotKey,
} from "../agentHistory";
import type { AgentHistoryRecord } from "../../types";

describe("agentHistory", () => {
  it("builds a compact title from the first user message", () => {
    expect(
      buildHistoryTitle(
        [
          {
            role: "assistant",
            content: "欢迎",
            pending: false,
          },
          {
            role: "user",
            content: "  检查\n生产服务器的磁盘和端口  ",
            pending: false,
          },
        ],
        "未命名对话"
      )
    ).toBe("检查 生产服务器的磁盘和端口");
    expect(buildHistoryTitle([], "未命名对话")).toBe("未命名对话");
    const longTitle = buildHistoryTitle(
      [{ role: "user", content: "检".repeat(60) }],
      "未命名对话"
    );
    expect(longTitle.endsWith("…")).toBe(true);
    expect(longTitle.length).toBeLessThanOrEqual(40);
  });

  it("assembles save payload without pending or empty messages", () => {
    const payload = buildAgentHistorySaveInput({
      id: "history-1",
      connectionId: "conn-1",
      harnessId: "opencode",
      fallbackTitle: "未命名对话",
      messages: [
        { id: "u1", role: "user", content: "检查磁盘", pending: false },
        { id: "a1", role: "assistant", content: "", pending: true },
        {
          id: "a2",
          role: "assistant",
          content: "磁盘正常",
          pending: false,
          durationMs: 1830,
        },
      ],
      toolCalls: [
        {
          key: "t1:c1",
          turnId: "t1",
          callId: "c1",
          name: "termix__get_system_info",
          arguments: {},
          status: "ok",
          chunks: { 0: "hello", 1: " world" },
          durationMs: 12,
        },
      ],
    });
    expect(payload).not.toBeNull();
    expect(payload?.title).toBe("检查磁盘");
    expect(payload?.messages).toEqual([
      { role: "user", content: "检查磁盘" },
      { role: "assistant", content: "磁盘正常", durationMs: 1830 },
    ]);
    expect(payload?.toolCalls[0].output).toBe("hello world");
    expect(payload?.toolCalls[0].durationMs).toBe(12);
    expect(historySnapshotKey(payload!)).toContain("检查磁盘");
  });

  it("returns null when there is nothing persistable", () => {
    expect(
      buildAgentHistorySaveInput({
        id: "history-empty",
        connectionId: "conn",
        harnessId: "opencode",
        messages: [{ role: "assistant", content: "", pending: true }],
        toolCalls: [],
        fallbackTitle: "未命名对话",
      })
    ).toBeNull();
  });

  it("maps a loaded history record back to UI messages and tool cards", () => {
    const record: AgentHistoryRecord = {
      id: "history-1",
      connectionId: "conn",
      harnessId: "opencode",
      title: "检查服务器",
      createdAt: 1,
      updatedAt: 2,
      messageCount: 2,
      messages: [
        { role: "user", content: "检查服务器", createdAt: 1 },
        { role: "assistant", content: "一切正常", createdAt: 2 },
      ],
      toolCalls: [
        {
          turnId: "turn-1",
          callId: "call-1",
          name: "termix__get_metrics",
          arguments: {},
          status: "ok",
          output: "load 0.1",
        },
      ],
    };
    const ui = historyRecordToUi(record);
    expect(ui.messages).toHaveLength(2);
    expect(ui.messages[0]).toMatchObject({
      role: "user",
      content: "检查服务器",
      pending: false,
    });
    expect(ui.toolCalls[0]).toMatchObject({
      key: "turn-1:call-1",
      name: "termix__get_metrics",
      output: "load 0.1",
      status: "ok",
    });
  });

  it("preserves message turnId so history tool calls stay before their answers", () => {
    const payload = buildAgentHistorySaveInput({
      id: "history-turn",
      connectionId: "conn",
      harnessId: "opencode",
      fallbackTitle: "未命名对话",
      messages: [
        { role: "user", content: "检查", turnId: "t1", pending: false },
        { role: "assistant", content: "正常", turnId: "t1", pending: false },
      ],
      toolCalls: [],
    });
    expect(payload?.messages).toEqual([
      { role: "user", content: "检查", turnId: "t1" },
      { role: "assistant", content: "正常", turnId: "t1" },
    ]);

    const ui = historyRecordToUi({
      id: "history-turn",
      connectionId: "conn",
      harnessId: "opencode",
      title: "检查",
      createdAt: 1,
      updatedAt: 2,
      messageCount: 1,
      messages: [
        {
          role: "assistant",
          content: "正常",
          createdAt: 2,
          turnId: "t1",
        },
      ],
      toolCalls: [],
    });
    expect(ui.messages[0].turnId).toBe("t1");
  });
});
