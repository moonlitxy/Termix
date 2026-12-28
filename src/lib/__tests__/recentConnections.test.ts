import { describe, expect, it } from "vitest";
import { recentConnectedSessions } from "../recentConnections";
import type { Session } from "../../types";

function session(id: string, lastConnectedAt?: number): Session {
  return {
    id,
    name: id,
    host: "10.0.0.1",
    port: 22,
    username: "root",
    authType: "password",
    encoding: "utf-8",
    agentForward: false,
    createdAt: 1,
    lastConnectedAt,
  };
}

describe("recentConnectedSessions", () => {
  it("过滤从未连接过的会话，并按最近连接时间倒序", () => {
    const list = [
      session("never"),
      session("old", 100),
      session("newest", 300),
      session("middle", 200),
    ];
    const result = recentConnectedSessions(list);
    expect(result.map((item) => item.id)).toEqual(["newest", "middle", "old"]);
    expect(list.map((item) => item.id)).toEqual(["never", "old", "newest", "middle"]);
  });

  it("没有历史连接时返回空数组", () => {
    expect(recentConnectedSessions([session("a"), session("b")])).toEqual([]);
  });
});
