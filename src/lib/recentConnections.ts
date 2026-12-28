import type { Session } from "../types";
import { getLang } from "./i18n";

/** 所有历史连接过的会话，按最近连接时间倒序（最新在前）。 */
export function recentConnectedSessions(sessions: Session[]): Session[] {
  return sessions
    .filter((session) => (session.lastConnectedAt ?? 0) > 0)
    .slice()
    .sort((a, b) => (b.lastConnectedAt ?? 0) - (a.lastConnectedAt ?? 0));
}

export function formatConnectedTime(ts: number | undefined): string {
  if (!ts) return "";
  const locale = getLang() === "en" ? "en-US" : "zh-CN";
  return new Date(ts).toLocaleString(locale, {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}
