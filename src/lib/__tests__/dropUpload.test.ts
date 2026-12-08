import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../ipc", () => ({
  ipc: {
    dropStageBegin: vi.fn(),
    dropStageEnsureDir: vi.fn(),
    dropStageFileBegin: vi.fn(),
    dropStageFileWrite: vi.fn(),
    dropStageFileFinish: vi.fn(),
    dropStageEnd: vi.fn(),
    dropStageCleanup: vi.fn(),
  },
}));

import { ipc } from "../ipc";
import {
  DROP_CHUNK_SIZE,
  collectDroppedTree,
  hasExternalFiles,
  readDropEntries,
  splitTopLevel,
  stageDroppedTree,
} from "../dropUpload";

const mockIpc = vi.mocked(ipc);

function fakeFile(name: string, content: string): File {
  return {
    name,
    size: content.length,
    slice: (start: number, end: number) => ({
      arrayBuffer: async () => new TextEncoder().encode(content.slice(start, end)).buffer,
    }),
  } as unknown as File;
}

function fileEntry(name: string, file: File): FileSystemFileEntry {
  return {
    name,
    isFile: true,
    isDirectory: false,
    file: (resolve: (file: File) => void) => resolve(file),
  } as unknown as FileSystemFileEntry;
}

function dirEntry(name: string, batches: FileSystemEntry[][]): FileSystemDirectoryEntry {
  let index = 0;
  return {
    name,
    isFile: false,
    isDirectory: true,
    createReader: () => ({
      readEntries: (resolve: (entries: FileSystemEntry[]) => void) => {
        resolve(batches[index++] ?? []);
      },
    }),
  } as unknown as FileSystemDirectoryEntry;
}

describe("dropUpload", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("识别系统文件拖拽", () => {
    expect(hasExternalFiles(null)).toBe(false);
    expect(
      hasExternalFiles({ types: ["text/plain"] } as unknown as DataTransfer)
    ).toBe(false);
    expect(
      hasExternalFiles({ types: ["Files"] } as unknown as DataTransfer)
    ).toBe(true);
  });

  it("优先使用 entry，缺失时回退到 files", () => {
    const entry = fileEntry("a.txt", fakeFile("a.txt", "a"));
    const withEntries = readDropEntries({
      items: [{ kind: "file", webkitGetAsEntry: () => entry }],
      files: [],
    } as unknown as DataTransfer);
    expect(withEntries.entries).toEqual([entry]);
    expect(withEntries.files).toEqual([]);

    const file = fakeFile("b.txt", "b");
    const fallback = readDropEntries({
      items: [],
      files: [file],
    } as unknown as DataTransfer);
    expect(fallback.entries).toEqual([]);
    expect(fallback.files).toEqual([file]);
  });

  it("递归收集目录与文件，并支持分批读取", async () => {
    const nested = dirEntry("src", [
      [fileEntry("main.ts", fakeFile("main.ts", "x"))],
      [fileEntry("util.ts", fakeFile("util.ts", "y"))],
    ]);
    const root = dirEntry("project", [
      [fileEntry("README.md", fakeFile("README.md", "z")), nested],
      [],
    ]);

    const tree = await collectDroppedTree([root], []);
    expect(tree.dirs).toEqual(["project", "project/src"]);
    expect(tree.files.map((item) => item.relPath)).toEqual([
      "project/README.md",
      "project/src/main.ts",
      "project/src/util.ts",
    ]);

    expect(splitTopLevel(tree)).toEqual({
      files: [],
      dirs: ["project"],
    });
  });

  it("按块写入暂存目录并返回根路径", async () => {
    mockIpc.dropStageBegin.mockResolvedValue("stage-1");
    mockIpc.dropStageFileBegin.mockResolvedValue("file-1");
    mockIpc.dropStageFileWrite.mockResolvedValue(undefined);
    mockIpc.dropStageFileFinish.mockResolvedValue("/tmp/stage-1/big.bin");
    mockIpc.dropStageEnd.mockResolvedValue("/tmp/stage-1");

    const file = {
      name: "big.bin",
      size: DROP_CHUNK_SIZE * 2 + 1,
      slice: () => ({
        arrayBuffer: async () => new ArrayBuffer(1),
      }),
    } as unknown as File;

    const staged = await stageDroppedTree({
      files: [{ relPath: "big.bin", file }],
      dirs: [],
    });

    expect(staged).toEqual({ stageId: "stage-1", root: "/tmp/stage-1" });
    expect(mockIpc.dropStageFileWrite).toHaveBeenCalledTimes(3);
    expect(mockIpc.dropStageFileWrite.mock.calls[0][1]).toBeInstanceOf(Uint8Array);
    expect(mockIpc.dropStageCleanup).not.toHaveBeenCalled();
  });

  it("暂存失败时清理 stage", async () => {
    mockIpc.dropStageBegin.mockResolvedValue("stage-2");
    mockIpc.dropStageFileBegin.mockRejectedValue(new Error("disk full"));
    mockIpc.dropStageCleanup.mockResolvedValue(undefined);

    await expect(
      stageDroppedTree({
        files: [{ relPath: "a.txt", file: fakeFile("a.txt", "a") }],
        dirs: ["empty"],
      })
    ).rejects.toThrow("disk full");
    expect(mockIpc.dropStageCleanup).toHaveBeenCalledWith("stage-2");
  });
});
