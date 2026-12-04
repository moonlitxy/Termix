import type { CommandHistory } from "../types";

/** 与 Rust 端 command_history 的保留上限保持一致。 */
export const HISTORY_RETENTION_LIMIT = 50;

export function formatHistoryTime(ts: number): string {
  const date = new Date(ts);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(
    date.getHours()
  )}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

/** 历史按最近执行时间降序展示，不改变 IPC 返回的原始数组。 */
export function sortHistoryDesc(history: CommandHistory[]): CommandHistory[] {
  return [...history].sort((a, b) => b.executedAt - a.executedAt);
}
