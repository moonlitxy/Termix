import type { AgentPromptMessage } from "../types";

export function estimateTextTokens(text: string): number {
  if (!text) return 0;
  let ascii = 0;
  let nonAscii = 0;
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    if (code <= 0x7f) ascii += 1;
    else nonAscii += 1;
  }
  return Math.max(1, Math.ceil(ascii / 4 + nonAscii * 1.1));
}

export function estimateMessagesTokens(
  messages: Array<Pick<AgentPromptMessage, "content">>
): number {
  return messages.reduce(
    (total, message) => total + estimateTextTokens(message.content) + 6,
    0
  );
}

export interface CompactedMessages {
  messages: AgentPromptMessage[];
  removed: number;
  estimatedTokens: number;
}

export function compactMessagesToWindow(
  messages: AgentPromptMessage[],
  contextWindow?: number | null,
  currentTokens?: number | null
): CompactedMessages {
  const estimated = Math.max(
    estimateMessagesTokens(messages),
    currentTokens && currentTokens > 0 ? currentTokens : 0
  );
  if (!contextWindow || contextWindow <= 0) {
    return {
      messages,
      removed: 0,
      estimatedTokens: estimated,
    };
  }

  const budget = Math.max(1, Math.floor(contextWindow * 0.75));
  if (estimated <= budget) {
    return {
      messages,
      removed: 0,
      estimatedTokens: estimated,
    };
  }

  let keepFrom = messages.length;
  let keptTokens = 0;
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const cost = estimateTextTokens(messages[index].content) + 6;
    if (keepFrom < messages.length && keptTokens + cost > budget) {
      break;
    }
    keepFrom = index;
    keptTokens += cost;
  }
  while (
    keepFrom < messages.length &&
    messages[keepFrom]?.role !== "user"
  ) {
    keepFrom += 1;
  }
  if (keepFrom >= messages.length) {
    keepFrom = Math.max(0, messages.length - 1);
  }
  const kept = messages.slice(keepFrom);
  return {
    messages: kept,
    removed: keepFrom,
    estimatedTokens: estimateMessagesTokens(kept),
  };
}
