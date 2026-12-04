import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

function source(path: string): string {
  return readFileSync(join(process.cwd(), path), "utf-8");
}

describe("命令历史与快捷命令交互回归", () => {
  const commandInput = source("src/components/CommandInput.tsx");
  const sftp = source("src/components/SftpView.tsx");

  it("历史展示完整时间并可添加到当前连接分组", () => {
    expect(commandInput).toContain("formatHistoryTime");
    expect(commandInput).toContain("HISTORY_RETENTION_LIMIT");
    expect(commandInput).toContain("addToSnippets");
    expect(commandInput).toContain("groupId: currentGroupId");
    expect(commandInput).not.toContain("dedupHistory");
  });

  it("两个快捷命令入口都按当前分组加未分组过滤", () => {
    expect(commandInput).toContain("filterQuickSnippets");
    expect(sftp).toContain("filterQuickSnippets");
    expect(sftp).toContain("currentGroupId");
  });
});

describe("终端右键与粘贴回归", () => {
  const terminal = source("src/components/TerminalView.tsx");
  const i18n = source("src/lib/i18n.ts");

  it("复制粘贴显示平台快捷键且阻止原生右键菜单", () => {
    expect(terminal).toContain("copyShortcutKey()");
    expect(terminal).toContain("pasteShortcutKey()");
    expect(terminal).toContain('container.addEventListener("contextmenu", onNativeContextMenu, true)');
    expect(terminal).toContain("terminal-view__ctx-shortcut");
  });

  it("粘贴直接写入且不再渲染二次确认窗口", () => {
    expect(terminal).not.toContain("pastePending");
    expect(terminal).not.toContain("terminal-view__paste-confirm");
    expect(i18n).not.toContain("term.pasteMulti");
  });
});

describe("传输悬浮按钮与空目录回归", () => {
  const transfer = source("src/components/TransferWindow.tsx");
  const sftp = source("src/components/SftpView.tsx");
  const i18n = source("src/lib/i18n.ts");

  it("传输按钮支持拖动、持久化和恢复默认位置", () => {
    expect(transfer).toContain("beginPillDrag");
    expect(transfer).toContain("saveTransferPillPosition");
    expect(transfer).toContain("resetPillPosition");
    expect(transfer).toContain('tr("transfer.open")');
    expect(transfer).toContain('tr("transfer.resetPill")');
  });

  it("空目录只显示暂无文件并隐藏上传提示", () => {
    expect(i18n).toContain('"sftp.emptyDir": "暂无文件"');
    expect(sftp).not.toContain("pickFunLocalized");
    expect(sftp).toContain("{filteredItems.length > 0 && (");
    expect(sftp).toContain("sftp-pane__hint");
  });
});
