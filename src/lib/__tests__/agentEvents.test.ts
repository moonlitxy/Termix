import { describe, expect, it } from "vitest";
import {
  applyAgentToolResult,
  applyAgentToolResultChunk,
  assembleToolOutput,
  toolCallKey,
  upsertAgentToolCall,
  type AgentToolCallView,
} from "../agentEvents";

const callEvent = {
  type: "tool_call" as const,
  sessionId: "s1",
  turnId: "t1",
  callId: "c1",
  name: "get_metrics",
  arguments: { limit: 5 },
};

describe("agentEvents tool aggregation", () => {
  it("tool_call 创建并更新调用，且大输出分片按 seq 去重排序拼接", () => {
    expect(toolCallKey("t1", "c1")).toBe("t1:c1");
    let list = upsertAgentToolCall([], callEvent);
    expect(list).toHaveLength(1);
    expect(list[0]).toMatchObject({
      name: "get_metrics",
      arguments: { limit: 5 },
      status: "running",
    });

    list = applyAgentToolResultChunk(list, {
      type: "tool_result_chunk",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      seq: 2,
      chunk: "C",
    });
    list = applyAgentToolResultChunk(list, {
      type: "tool_result_chunk",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      seq: 0,
      chunk: "A",
    });
    list = applyAgentToolResultChunk(list, {
      type: "tool_result_chunk",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      seq: 2,
      chunk: "C2",
    });
    list = applyAgentToolResultChunk(list, {
      type: "tool_result_chunk",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      seq: 1,
      chunk: "B",
    });
    expect(assembleToolOutput(list[0])).toBe("ABC2");
  });

  it("分片先于 tool_call 到达时建立占位并可在之后补齐元数据", () => {
    let list: AgentToolCallView[] = [];
    list = applyAgentToolResultChunk(list, {
      type: "tool_result_chunk",
      sessionId: "s1",
      turnId: "t2",
      callId: "c2",
      seq: 0,
      chunk: "partial",
    });
    expect(list[0]).toMatchObject({ name: "", status: "running" });
    list = upsertAgentToolCall(list, {
      ...callEvent,
      turnId: "t2",
      callId: "c2",
      name: "inspect_ports",
      arguments: {},
    });
    expect(list[0]).toMatchObject({
      name: "inspect_ports",
      status: "running",
    });
    expect(assembleToolOutput(list[0])).toBe("partial");
  });

  it("tool_result 保存最终输出与状态，空输出回退到分片", () => {
    let list = upsertAgentToolCall([], callEvent);
    list = applyAgentToolResultChunk(list, {
      type: "tool_result_chunk",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      seq: 0,
      chunk: "from chunks",
    });
    list = applyAgentToolResult(list, {
      type: "tool_result",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      status: "ok",
      output: "",
      truncated: true,
      durationMs: 42,
    });
    expect(list[0]).toMatchObject({
      status: "ok",
      truncated: true,
      durationMs: 42,
    });
    expect(assembleToolOutput(list[0])).toBe("from chunks");

    list = applyAgentToolResult(list, {
      type: "tool_result",
      sessionId: "s1",
      turnId: "t1",
      callId: "c1",
      status: "error",
      output: "final",
      error: "exit 1",
    });
    expect(list[0]).toMatchObject({
      status: "error",
      truncated: false,
      error: "exit 1",
    });
    expect(assembleToolOutput(list[0])).toBe("final");
  });

  it("只有 tool_result 时也创建记录，多次 tool_call 保留终态", () => {
    let list = applyAgentToolResult([], {
      type: "tool_result",
      sessionId: "s1",
      turnId: "t3",
      callId: "c3",
      status: "ok",
    });
    expect(list[0]).toMatchObject({ name: "", status: "ok" });
    list = upsertAgentToolCall(list, {
      ...callEvent,
      turnId: "t3",
      callId: "c3",
    });
    expect(list[0].status).toBe("ok");
    expect(assembleToolOutput(list[0])).toBe("");
  });
});
