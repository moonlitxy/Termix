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

  it("输入法确认候选词的 Enter 不会误发命令", () => {
    const guard = "e.nativeEvent.isComposing || e.keyCode === 229";
    expect(commandInput).toContain(guard);
    expect(source("src/components/CommandPalette.tsx")).toContain(guard);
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

  it("右键菜单随字号自适应宽度并按窗口边界夹取且快捷键不换行", () => {
    const css = source("src/styles/global.css");
    expect(terminal).toContain(
      "useClampedMenuPosition(ctxMenu, ctxMenuRef)"
    );
    expect(terminal).not.toContain("const menuW = 210");
    expect(css).toMatch(
      /\.terminal-view__ctx-menu \{[^}]*position: fixed;[^}]*width: max-content;[^}]*min-width: min\(210px, calc\(100vw - 16px\)\);[^}]*max-width: calc\(100vw - 16px\);/
    );
    expect(css).toMatch(
      /\.terminal-view__ctx-shortcut \{[^}]*flex-shrink: 0;[^}]*white-space: nowrap;/
    );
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
    expect(sftp).not.toContain("selectionHint");
    expect(sftp).not.toContain("sftp-pane__hint");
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

describe("会话侧栏右键与退出确认回归", () => {
  const sidebar = source("src/components/SessionSidebar.tsx");
  const app = source("src/App.tsx");
  const main = source("src-tauri/src/main.rs");

  it("会话行右键阻止冒泡，保留编辑连接菜单", () => {
    expect(sidebar).toMatch(
      /onContextMenu=\{\(e\) => \{\s*e\.preventDefault\(\);\s*e\.stopPropagation\(\);\s*openSessionMenu/
    );
    expect(sidebar).toContain('t("session.editConn")');
  });

  it("分组右键支持重命名并调用后端命令", () => {
    expect(sidebar).toContain("handleRenameGroup");
    expect(sidebar).toContain("ipc.groupUpdate");
    expect(sidebar).toContain('t("session.renameGroup")');
    expect(source("src-tauri/src/commands.rs")).toContain("group_update");
  });

  it("窗口关闭与程序退出都先发事件等待确认", () => {
    expect(main).toContain("WindowEvent::CloseRequested");
    expect(main).toContain("RunEvent::ExitRequested");
    expect(main).toContain('"app-close-requested"');
    expect(main).toContain("commands::confirm_exit");
    expect(app).toContain("ipc.onAppCloseRequested");
    expect(app).toContain("ipc.confirmExit()");
  });
});

describe("设置入口回归", () => {
  const titlebar = source("src/components/TitleBar.tsx");

  it("设置入口收进头像菜单，不再占用标题栏独立按钮", () => {
    const avatarMenu = titlebar.indexOf(
      'className="ctx-menu titlebar__avatar-menu"'
    );
    const settingsEntry = titlebar.indexOf('setActivity("settings")');
    expect(avatarMenu).toBeGreaterThan(-1);
    expect(settingsEntry).toBeGreaterThan(avatarMenu);
    expect(titlebar).not.toContain(
      '(activity === "settings" ? " is-active" : "")'
    );
    expect(titlebar).not.toContain('<Icon name="settings" size={16} />');
  });
});
