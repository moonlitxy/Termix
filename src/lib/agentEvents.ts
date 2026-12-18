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
