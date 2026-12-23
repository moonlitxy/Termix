import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SftpItem } from "../../types";

const mocks = vi.hoisted(() => ({
  sftpCwd: vi.fn(),
  sftpCanonicalDir: vi.fn(),
  sftpList: vi.fn(),
  sftpEnrich: vi.fn(),
}));

vi.mock("../ipc", () => ({
  ipc: {
    sftpCwd: mocks.sftpCwd,
    sftpCanonicalDir: mocks.sftpCanonicalDir,
    sftpList: mocks.sftpList,
    sftpEnrich: mocks.sftpEnrich,
  },
}));

import { useApp } from "../../store/app";

function item(name: string): SftpItem {
  return {
    name,
    path: `/srv/app/${name}`,
    size: 1,
    mtime: 1,
    ctime: 1,
    perms: 0o644,
    isDir: false,
  };
}

describe("SFTP 强制刷新", () => {
  beforeEach(() => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    mocks.sftpList.mockReset();
    mocks.sftpEnrich.mockReset().mockRejectedValue(new Error("skip enrich"));
    mocks.sftpCwd.mockReset().mockResolvedValue("/home/user");
    mocks.sftpCanonicalDir.mockReset().mockResolvedValue("/srv/app");
    useApp.setState({
      sftpContext: { sessionId: "s1", connectionId: "c1" },
      remotePath: "/srv/app",
      remotePaths: {},
      remoteHomes: {},
      shellCwds: {},
      remoteCache: {},
      remoteItems: [],
      remoteLoading: false,
      remoteError: null,
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("加载在途时请求刷新，会在旧请求结束后再强制加载一次", async () => {
    let resolveFirst: (items: SftpItem[]) => void = () => {};
    let resolveSecond: (items: SftpItem[]) => void = () => {};
    mocks.sftpList
      .mockImplementationOnce(
        () =>
          new Promise<SftpItem[]>((resolve) => {
            resolveFirst = resolve;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise<SftpItem[]>((resolve) => {
            resolveSecond = resolve;
          })
      );

    const first = useApp.getState().loadRemote();
    await vi.waitFor(() => expect(mocks.sftpList).toHaveBeenCalledTimes(1));
    await useApp.getState().refreshRemote();

    resolveFirst([item("old.txt")]);
    await first;
    await vi.waitFor(() => expect(mocks.sftpList).toHaveBeenCalledTimes(2));

    resolveSecond([item("new.txt")]);
    await vi.waitFor(() =>
      expect(useApp.getState().remoteItems.map((entry) => entry.name)).toEqual([
        "new.txt",
      ])
    );
  });

  it("只刷新匹配的连接与当前目录", async () => {
    mocks.sftpList.mockResolvedValue([item("visible.txt")]);

    await useApp.getState().refreshRemote("other", "/srv/app");
    await useApp.getState().refreshRemote("c1", "/srv/other");
    expect(mocks.sftpList).not.toHaveBeenCalled();

    await useApp.getState().refreshRemote("c1", "/srv/app");
    expect(mocks.sftpList).toHaveBeenCalledTimes(1);
    expect(mocks.sftpList).toHaveBeenCalledWith("c1", "/srv/app");
    expect(useApp.getState().remoteItems.map((entry) => entry.name)).toEqual([
      "visible.txt",
    ]);
  });
});
