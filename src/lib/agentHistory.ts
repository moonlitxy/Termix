import type {
  AgentHistoryRecord,
  AgentHistorySaveInput,
  AgentHistoryToolCall,
} from "../types";
import {
  assembleToolOutput,
  toolCallKey,
  type AgentToolCallView,
} from "./agentEvents";

export interface HistoryMessageLike {
  id?: string;
  role: "user" | "assistant";
  content: string;
  turnId?: string;
  pending?: boolean;
  durationMs?: number;
}

export interface HistoryToolCallView extends AgentToolCallView {}

export interface HistoryUiMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  pending: false;
  turnId?: string;
  durationMs?: number;
}

const HISTORY_TITLE_LIMIT = 40;

export function buildHistoryTitle(
  messages: HistoryMessageLike[],
  fallback: string
): string {
  const firstUser = messages.find(
    (message) =>
      message.role === "user" &&
      !message.pending &&
      message.content.trim().length > 0
  );
  if (!firstUser) return fallback;
  const compact = firstUser.content.replace(/\s+/g, " ").trim();
  const chars = Array.from(compact);
  if (chars.length <= HISTORY_TITLE_LIMIT) return compact;
  return `${chars.slice(0, HISTORY_TITLE_LIMIT - 1).join("")}…`;
}

export function historyMessagesForSave(
  messages: HistoryMessageLike[]
): AgentHistorySaveInput["messages"] {
  return messages
    .filter((message) => !message.pending && message.content.trim().length > 0)
    .map((message) => ({
      role: message.role,
      content: message.content,
      ...(message.turnId ? { turnId: message.turnId } : {}),
      ...(message.durationMs !== undefined
        ? { durationMs: message.durationMs }
        : {}),
    }));
}

export function historyToolCallsForSave(
  toolCalls: HistoryToolCallView[]
): AgentHistoryToolCall[] {
  return toolCalls.map((tool) => {
    const output = assembleToolOutput(tool);
    return {
      turnId: tool.turnId,
      callId: tool.callId,
      name: tool.name,
      arguments: tool.arguments,
      status: tool.status,
      ...(output ? { output } : {}),
      ...(tool.truncated !== undefined ? { truncated: tool.truncated } : {}),
      ...(tool.durationMs !== undefined
        ? { durationMs: tool.durationMs }
        : {}),
      ...(tool.error ? { error: tool.error } : {}),
    };
  });
}

export function buildAgentHistorySaveInput(args: {
  id: string;
  connectionId: string;
  harnessId: string;
  messages: HistoryMessageLike[];
  toolCalls: HistoryToolCallView[];
  fallbackTitle: string;
}): AgentHistorySaveInput | null {
  const messages = historyMessagesForSave(args.messages);
  const toolCalls = historyToolCallsForSave(args.toolCalls);
  if (messages.length === 0 && toolCalls.length === 0) return null;
  return {
    id: args.id,
    connectionId: args.connectionId,
    harnessId: args.harnessId,
    title: buildHistoryTitle(args.messages, args.fallbackTitle),
    messages,
    toolCalls,
  };
}

export function historyRecordToUi(record: AgentHistoryRecord): {
  messages: HistoryUiMessage[];
  toolCalls: AgentToolCallView[];
} {
  return {
    messages: record.messages.map((message, index) => ({
      id: `history-${record.id}-msg-${index}`,
      role: message.role,
      content: message.content,
      pending: false,
      ...(message.turnId ? { turnId: message.turnId } : {}),
      ...(message.durationMs !== undefined
        ? { durationMs: message.durationMs }
        : {}),
    })),
    toolCalls: record.toolCalls.map((tool) => ({
      key: toolCallKey(tool.turnId, tool.callId),
      turnId: tool.turnId,
      callId: tool.callId,
      name: tool.name,
      arguments: tool.arguments,
      status: tool.status,
      chunks: {},
      output: tool.output,
      truncated: tool.truncated,
      durationMs: tool.durationMs,
      error: tool.error,
    })),
  };
}

export function historySnapshotKey(input: AgentHistorySaveInput): string {
  return JSON.stringify({
    id: input.id,
    connectionId: input.connectionId,
    harnessId: input.harnessId,
    title: input.title,
    messages: input.messages,
    toolCalls: input.toolCalls,
  });
}
