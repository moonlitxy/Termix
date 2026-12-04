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
    expect(commandInput).toContain(
      "groupIds: currentGroupId ? [currentGroupId] : []"
    );
    expect(commandInput).not.toContain("dedupHistory");
    expect(commandInput).toContain("findSnippetByCommand");
    expect(commandInput).toContain("addingSnippetRef");
    expect(commandInput).toContain("snippetsPopoverRef");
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
    expect(terminal).toContain("ipc.clipboardReadText()");
    expect(terminal).toContain("shortcutDisplayLabel(appShortcutKey(\"F\"))");
    expect(terminal).not.toContain("保存日志");
    expect(source("src-tauri/src/commands.rs")).toContain("clipboard_read_text");
  });

  it("粘贴直接写入且不再渲染二次确认窗口", () => {
    expect(terminal).not.toContain("pastePending");
    expect(terminal).not.toContain("terminal-view__paste-confirm");
    expect(terminal.match(/pastedTextExecutes\(text\)/g)).toHaveLength(2);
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
    expect(sftp).toContain("{selectedPaths.length > 0 && (");
    expect(sftp).toContain("sftp-pane__hint");
    expect(sftp).not.toContain('tr("sftp.clearScreen")');
  });
});

describe("标题栏与窗口边缘菜单回归", () => {
  const css = source("src/styles/global.css");

  it("标题栏禁止文本选择，头像菜单输入框仍可选择", () => {
    expect(css).toMatch(/\.titlebar \{[\s\S]*user-select: none;/);
    expect(css).toMatch(
      /\.titlebar__avatar-name-input \{[\s\S]*user-select: text;/
    );
  });

  it("新建菜单向左侧展开，避免贴右边缘时被裁切", () => {
    expect(css).toMatch(
      /\.ctx-menu\.sftp-new-menu \{[\s\S]*right: 0;[\s\S]*left: auto;/
    );
  });
});
