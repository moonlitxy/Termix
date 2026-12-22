import type {
  AgentToolCallEvent,
  AgentToolResultChunkEvent,
  AgentToolResultEvent,
} from "../types";

export interface AgentToolCallView {
  key: string;
  turnId: string;
  callId: string;
  name: string;
  arguments: Record<string, unknown>;
  status: "running" | "ok" | "error";
  chunks: Record<number, string>;
  output?: string;
  truncated?: boolean;
  durationMs?: number;
  error?: string;
}

export function toolCallKey(turnId: string, callId: string): string {
  return `${turnId}:${callId}`;
}

function ensureTool(
  list: AgentToolCallView[],
  turnId: string,
  callId: string
): AgentToolCallView {
  return (
    list.find((item) => item.key === toolCallKey(turnId, callId)) ?? {
      key: toolCallKey(turnId, callId),
      turnId,
      callId,
      name: "",
      arguments: {},
      status: "running",
      chunks: {},
    }
  );
}

function replaceTool(
  list: AgentToolCallView[],
  next: AgentToolCallView
): AgentToolCallView[] {
  const index = list.findIndex((item) => item.key === next.key);
  if (index < 0) return [...list, next];
  return list.map((item, i) => (i === index ? next : item));
}

export function upsertAgentToolCall(
  list: AgentToolCallView[],
  event: AgentToolCallEvent
): AgentToolCallView[] {
  const current = ensureTool(list, event.turnId, event.callId);
  return replaceTool(list, {
    ...current,
    name: event.name,
    arguments: event.arguments,
    status: current.status === "running" ? "running" : current.status,
  });
}

export function applyAgentToolResultChunk(
  list: AgentToolCallView[],
  event: AgentToolResultChunkEvent
): AgentToolCallView[] {
  const current = ensureTool(list, event.turnId, event.callId);
  return replaceTool(list, {
    ...current,
    chunks: { ...current.chunks, [event.seq]: event.chunk },
  });
}

export function applyAgentToolResult(
  list: AgentToolCallView[],
  event: AgentToolResultEvent
): AgentToolCallView[] {
  const current = ensureTool(list, event.turnId, event.callId);
  return replaceTool(list, {
    ...current,
    status: event.status,
    output: event.output,
    truncated: event.truncated ?? false,
    durationMs: event.durationMs,
    error: event.error,
  });
}

export function assembleToolOutput(tool: AgentToolCallView): string {
  if (tool.output !== undefined && tool.output.length > 0) return tool.output;
  return Object.keys(tool.chunks)
    .map(Number)
    .sort((a, b) => a - b)
    .map((seq) => tool.chunks[seq])
    .join("");
}

export type AgentToolDisplayGroup =
  | { kind: "group"; tools: AgentToolCallView[] }
  | { kind: "single"; tool: AgentToolCallView };

/** 连续成功的工具调用合并成一组；错误与运行中的调用保持单独展示。 */
export function groupAgentToolCalls(
  tools: AgentToolCallView[]
): AgentToolDisplayGroup[] {
  const groups: AgentToolDisplayGroup[] = [];
  let run: AgentToolCallView[] = [];
  const flush = () => {
    if (run.length === 0) return;
    if (run.length > 1) {
      groups.push({ kind: "group", tools: run });
    } else {
      groups.push({ kind: "single", tool: run[0] });
    }
    run = [];
  };
  for (const tool of tools) {
    if (tool.status === "ok") {
      run.push(tool);
    } else {
      flush();
      groups.push({ kind: "single", tool });
    }
  }
  flush();
  return groups;
}

export interface AgentTimelineMessage {
  id: string;
  role: "user" | "assistant";
  turnId?: string;
}

export type AgentTimelineItem<T extends AgentTimelineMessage> =
  | { kind: "message"; message: T }
  | {
      kind: "tools";
      id: string;
      turnId: string;
      tools: AgentToolCallView[];
    };

/**
 * 将工具调用插到对应助手回答之前。实时消息有 turnId 时精确归属；
 * 旧历史消息没有 turnId 时按工具组出现顺序匹配助手消息。
 */
export function buildAgentTimeline<T extends AgentTimelineMessage>(
  messages: T[],
  toolCalls: AgentToolCallView[]
): AgentTimelineItem<T>[] {
  const byTurn = new Map<string, AgentToolCallView[]>();
  for (const tool of toolCalls) {
    const existing = byTurn.get(tool.turnId);
    if (existing) {
      existing.push(tool);
    } else {
      byTurn.set(tool.turnId, [tool]);
    }
  }
  const items: AgentTimelineItem<T>[] = [];
  const renderedTurns = new Set<string>();
  const turnOrder = Array.from(byTurn.keys());
  let fallbackIndex = 0;
  for (const message of messages) {
    if (message.role === "assistant") {
      let turnId = message.turnId;
      if (!turnId) {
        while (
          fallbackIndex < turnOrder.length &&
          renderedTurns.has(turnOrder[fallbackIndex])
        ) {
          fallbackIndex += 1;
        }
        turnId = turnOrder[fallbackIndex];
      }
      if (turnId && !renderedTurns.has(turnId)) {
        const tools = byTurn.get(turnId);
        if (tools && tools.length > 0) {
          renderedTurns.add(turnId);
          items.push({
            kind: "tools",
            id: `tools-${turnId}`,
            turnId,
            tools,
          });
        }
      }
    }
    items.push({ kind: "message", message });
  }
  for (const [turnId, tools] of byTurn) {
    if (renderedTurns.has(turnId)) continue;
    items.push({
      kind: "tools",
      id: `tools-${turnId}`,
      turnId,
      tools,
    });
  }
  return items;
}
