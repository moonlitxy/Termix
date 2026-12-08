import { ipc } from "./ipc";

export const DROP_CHUNK_SIZE = 4 * 1024 * 1024;

export interface DroppedFile {
  relPath: string;
  file: File;
}

export interface DroppedTree {
  files: DroppedFile[];
  dirs: string[];
}

/** 系统拖入（Finder / 资源管理器）会带 Files 类型；应用内拖拽不会。 */
export function hasExternalFiles(dataTransfer: DataTransfer | null): boolean {
  if (!dataTransfer) return false;
  return Array.from(dataTransfer.types ?? []).includes("Files");
}

/**
 * 必须在 drop 事件同步阶段调用：webkitGetAsEntry 返回的 entry 之后仍可异步读取，
 * 但 dataTransfer.items 在事件结束后会失效。
 */
export function readDropEntries(dataTransfer: DataTransfer): {
  entries: FileSystemEntry[];
  files: File[];
} {
  const entries: FileSystemEntry[] = [];
  const items = dataTransfer.items;
  if (items) {
    for (let i = 0; i < items.length; i += 1) {
      const item = items[i];
      if (item.kind !== "file") continue;
      const entry = item.webkitGetAsEntry?.();
      if (entry) entries.push(entry);
    }
  }
  if (entries.length > 0) return { entries, files: [] };
  return { entries: [], files: Array.from(dataTransfer.files ?? []) };
}

function readFileEntry(entry: FileSystemFileEntry): Promise<File> {
  return new Promise((resolve, reject) => entry.file(resolve, reject));
}

function readDirectoryBatch(reader: FileSystemDirectoryReader): Promise<FileSystemEntry[]> {
  return new Promise((resolve, reject) => reader.readEntries(resolve, reject));
}

async function walkEntry(
  entry: FileSystemEntry,
  prefix: string,
  tree: DroppedTree
): Promise<void> {
  const relPath = prefix ? `${prefix}/${entry.name}` : entry.name;
  if (entry.isFile) {
    const file = await readFileEntry(entry as FileSystemFileEntry);
    tree.files.push({ relPath, file });
    return;
  }
  if (!entry.isDirectory) return;
  tree.dirs.push(relPath);
  const reader = (entry as FileSystemDirectoryEntry).createReader();
  for (;;) {
    const batch = await readDirectoryBatch(reader);
    if (batch.length === 0) break;
    for (const child of batch) {
      await walkEntry(child, relPath, tree);
    }
  }
}

export async function collectDroppedTree(
  entries: FileSystemEntry[],
  files: File[]
): Promise<DroppedTree> {
  const tree: DroppedTree = { files: [], dirs: [] };
  if (entries.length === 0) {
    for (const file of files) tree.files.push({ relPath: file.name, file });
    return tree;
  }
  for (const entry of entries) {
    await walkEntry(entry, "", tree);
  }
  return tree;
}

export function splitTopLevel(tree: DroppedTree): { files: DroppedFile[]; dirs: string[] } {
  return {
    files: tree.files.filter((item) => !item.relPath.includes("/")),
    dirs: tree.dirs.filter((item) => !item.includes("/")),
  };
}

/** 把拖入的文件树写入应用临时目录，返回可供现有上传队列读取的本地根路径。 */
export async function stageDroppedTree(
  tree: DroppedTree
): Promise<{ stageId: string; root: string }> {
  const stageId = await ipc.dropStageBegin();
  try {
    for (const dir of tree.dirs) {
      await ipc.dropStageEnsureDir(stageId, dir);
    }
    for (const item of tree.files) {
      const fileId = await ipc.dropStageFileBegin(stageId, item.relPath);
      for (let offset = 0; offset < item.file.size; offset += DROP_CHUNK_SIZE) {
        const buffer = await item.file
          .slice(offset, offset + DROP_CHUNK_SIZE)
          .arrayBuffer();
        await ipc.dropStageFileWrite(fileId, new Uint8Array(buffer));
      }
      await ipc.dropStageFileFinish(fileId);
    }
    const root = await ipc.dropStageEnd(stageId);
    return { stageId, root };
  } catch (error) {
    await ipc.dropStageCleanup(stageId).catch(() => undefined);
    throw error;
  }
}
