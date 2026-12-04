import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: mocks.listen }));

import { useApp } from "../app";

describe("SFTP 连接启动", () => {
  beforeEach(() => {
    mocks.invoke.mockReset();
    mocks.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "sftp_list") return [];
      if (cmd === "sftp_list_enriched") return [];
      throw new Error(`unexpected invoke: ${cmd}`);
    });
    useApp.setState({
      sftpContext: null,
      remotePath: "/",
      remotePaths: {},
      remoteHomes: {},
      remoteItems: [],
      remoteCache: {},
      remoteLoading: false,
      remoteError: null,
      remoteSelected: null,
    });
  });

  it("首次绑定从根目录加载", async () => {
    await useApp.getState().setSftpContext("session-1", "conn-1");

    expect(useApp.getState().sftpContext).toEqual({
      sessionId: "session-1",
      connectionId: "conn-1",
    });
    expect(useApp.getState().remotePath).toBe("/");
    expect(mocks.invoke).toHaveBeenCalledWith("sftp_list", {
      connectionId: "conn-1",
      path: "/",
    });
  });
});
