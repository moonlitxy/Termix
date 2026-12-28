import { describe, expect, it } from "vitest";
import {
  compactMessagesToWindow,
  estimateMessagesTokens,
  estimateTextTokens,
} from "../contextWindow";
import type { AgentPromptMessage } from "../../types";

describe("contextWindow", () => {
  it("estimates tokens for ASCII and Chinese content", () => {
    expect(estimateTextTokens("hello world")).toBeGreaterThan(2);
    expect(estimateTextTokens("检查服务器")).toBeGreaterThanOrEqual(5);
  });

  it("keeps history unchanged when it fits the model window", () => {
    const messages: AgentPromptMessage[] = [
      { role: "user", content: "检查磁盘" },
      { role: "assistant", content: "磁盘正常" },
      { role: "user", content: "继续" },
    ];
    const result = compactMessagesToWindow(messages, 200_000, 100);
    expect(result.removed).toBe(0);
    expect(result.messages).toBe(messages);
  });

  it("drops older turns first and preserves the latest user request", () => {
    const messages: AgentPromptMessage[] = Array.from(
      { length: 12 },
      (_, index) => ({
        role: index % 2 === 0 ? "user" : "assistant",
        content: `${index}: ${"上下文内容".repeat(40)}`,
      })
    );
    messages.push({ role: "user", content: "最新问题" });
    const result = compactMessagesToWindow(messages, 600, 50_000);
    expect(result.removed).toBeGreaterThan(0);
    expect(result.messages[0]?.role).toBe("user");
    expect(result.messages[result.messages.length - 1]?.content).toBe(
      "最新问题"
    );
    expect(estimateMessagesTokens(result.messages)).toBeLessThanOrEqual(450);
  });
});
