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

  it("右键菜单挂到 body 且遮罩覆盖视口，避免被终端容器裁剪", () => {
    const css = source("src/styles/global.css");
    expect(terminal).toContain("createPortal(");
    expect(terminal).toContain("document.body");
    expect(css).toMatch(
      /\.terminal-view__ctx-backdrop \{[^}]*position: fixed;[^}]*inset: 0;/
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

  it("传输队列悬浮窗按原型展示任务摘要、进度与底部操作", () => {
    expect(transfer).toContain('className="tf-sub"');
    expect(transfer).toContain('className="tf-row__stats"');
    expect(transfer).toContain('tr("transfer.clearDone")');
    expect(transfer).toContain('tr("transfer.openFolder")');
    expect(transfer).not.toContain("tf-path__");
    expect(transfer).not.toContain("clearQueue");
    expect(source("src/components/SessionSidebar.tsx")).toContain(
      't("sidebar.transferCount"'
    );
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
      /\.user-avatar__name-input \{[\s\S]*user-select: text;/
    );
  });

  it("新建菜单向左侧展开，避免贴右边缘时被裁切", () => {
    expect(css).toMatch(
      /\.ctx-menu\.sftp-new-menu \{[\s\S]*right: 0;[\s\S]*left: auto;/
    );
  });

  it("标题栏与状态栏只占主工作区宽度，为右侧检查器让出整列", () => {
    const app = source("src/App.tsx");
    const daylight = source("src/styles/daylight.css");
    expect(app).toContain('className="workspace-main-column"');
    expect(app.indexOf("<TitleBar")).toBeGreaterThan(
      app.indexOf('className="workspace-main-column"')
    );
    expect(app.indexOf("<StatusBar")).toBeGreaterThan(
      app.indexOf('className="workspace-main-column"')
    );
    expect(daylight).toContain(".workspace-main-column > .titlebar");
    expect(daylight).toMatch(
      /\.workspace-main-column \{[\s\S]*flex-direction: column;/
    );
    expect(daylight).toMatch(
      /\.titlebar__center \{[\s\S]*margin-right: 72px;/
    );
    expect(daylight).not.toContain(".inspector-reopen");
    expect(source("src/components/TitleBar.tsx")).not.toContain(
      "titlebar__panel-toggle"
    );
    expect(daylight).not.toContain(".titlebar__panel-toggle");
  });

  it("图标轨顶部不再展示软件 Logo", () => {
    const rail = source("src/components/ActivityRail.tsx");
    const daylight = source("src/styles/daylight.css");
    expect(rail).not.toContain("activity-rail__logo");
    expect(rail).not.toContain("128x128@2x");
    expect(daylight).not.toContain(".activity-rail__logo");
  });

  it("工作台支持最近 24 小时 / 7 天 / 30 天周期切换", () => {
    const overview = source("src/components/OverviewView.tsx");
    expect(overview).toContain('className="chip"');
    expect(overview).not.toContain('className="chip is-static"');
    expect(overview).toContain(
      'const PERIOD_ORDER: OverviewPeriod[] = ["24h", "7d", "30d"]'
    );
    expect(overview).toContain('t("overview.periodTitle")');
    expect(overview).toContain("t(`overview.period.${period}`)");
  });

  it("监控页提供 1 小时 / 6 小时 / 24 小时范围与采样历史", () => {
    const monitor = source("src/components/MonitorView.tsx");
    const history = source("src/lib/monitorHistory.ts");
    expect(monitor).toContain('useState<MonitorRange>("6h")');
    expect(monitor).toContain("MONITOR_RANGES.map");
    expect(monitor).toContain("t(`mon.range.${item}`)");
    expect(monitor).toContain("recordCpuSample");
    expect(history).toContain("MONITOR_RANGE_MS");
    expect(history).toContain("loadCpuHistory");
    expect(history).toContain("selectCpuRange");
  });

  it("浅色模式 Agent 模式选中态使用高对比文字", () => {
    const css = source("src/styles/global.css");
    expect(css).toMatch(
      /\.agent-mode-switch__btn\.is-active \{[\s\S]*color: var\(--text-onbrand\);/
    );
  });

  it("Agent 用户消息隐藏角色标签且输入框支持自适应高度", () => {
    const panel = source("src/components/AgentPanel.tsx");
    expect(panel).toContain('item.message.role === "assistant" && (');
    expect(panel).not.toContain('? t("agent.roleUser")');
    expect(panel).toContain("composerRef");
    expect(panel).toContain("Math.min(180, Math.max(86, el.scrollHeight))");
    expect(source("src/styles/global.css")).toMatch(
      /\.agent-composer textarea \{[\s\S]*min-height: 86px;/
    );
  });

  it("Harness 插件操作按钮按内容宽度横向排列", () => {
    const css = source("src/styles/global.css");
    expect(css).toMatch(
      /\.st-harness-install \{[\s\S]*flex-direction: row;[\s\S]*flex-wrap: wrap;/
    );
    expect(css).toMatch(
      /\.st-harness-install \.ds-btn \{[\s\S]*width: auto;/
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
  const userAvatar = source("src/components/UserAvatarMenu.tsx");

  it("设置入口收进头像菜单，不再占用标题栏独立按钮", () => {
    const avatarMenu = userAvatar.indexOf(
      'className="ctx-menu user-avatar-menu"'
    );
    const settingsEntry = userAvatar.indexOf('setActivity("settings")');
    expect(avatarMenu).toBeGreaterThan(-1);
    expect(settingsEntry).toBeGreaterThan(avatarMenu);
    expect(userAvatar).toContain(
      'className="ctx-menu__item"'
    );
    expect(source("src/components/TitleBar.tsx")).not.toContain(
      '(activity === "settings" ? " is-active" : "")'
    );
    expect(source("src/components/TitleBar.tsx")).not.toContain(
      '<Icon name="settings" size={16} />'
    );
  });
});

describe("终端提示符与 SFTP 面板交互回归", () => {
  const terminal = source("src/components/TerminalView.tsx");
  const sidebar = source("src/components/SessionSidebar.tsx");
  const sftp = source("src/components/SftpView.tsx");
  const app = source("src/App.tsx");
  const css = source("src/styles/global.css");

  it("终端字符间距避免提示符 ]# 粘连", () => {
    expect(terminal).toContain("letterSpacing: 1.5");
  });

  it("会话侧栏选中条跟随当前 SSH 标签", () => {
    expect(sidebar).toContain("activeSessionIdForTabs(tabs, activeTabId)");
    expect(sidebar).toContain("selectedSessionId === s.id");
  });

  it("SFTP 路径栏为右侧按钮预留间距", () => {
    expect(css).toMatch(
      /\.sftp-toolbar \{[^}]*padding: 0 10px 0 4px;[^}]*gap: 8px;/
    );
    expect(css).toMatch(/\.sftp-toolbar__actions \{[^}]*gap: 4px;/);
  });

  it("SFTP 列宽拖动跟手且面板分隔条按真实高度换算", () => {
    expect(sftp).toContain("setPointerCapture");
    expect(sftp).toContain("setManualCols(true)");
    expect(sftp).toContain("suppressSortClickRef");
    expect(sftp).toContain("is-manual-cols");
    expect(css).toMatch(
      /\.sftp-list\.is-manual-cols \.sftp-head,[\s\S]*grid-template-columns: var\(--sftp-name\)/
    );
    expect(app).toContain("sftpRatioFromDrag(");
  });

  it("右侧主机面板默认收起以放大终端，并提供多处重开入口", () => {
    const titleBar = source("src/components/TitleBar.tsx");
    const statusBar = source("src/components/StatusBar.tsx");
    const inspector = source("src/components/RightInspector.tsx");
    const daylight = source("src/styles/daylight.css");
    expect(app).toContain(
      "useState(\n    () => useApp.getState().agentPanelOpen\n  )"
    );
    expect(app).toContain("onToggleHostInspector={toggleHostInspector}");
    expect(app).toContain("onShowHostInspector={openHostInspector}");
    expect(app).toMatch(
      /const toggleHostInspector = \(\) => \{\s*if \(activity === "settings" \|\| activity === "help"\) \{\s*useApp\.getState\(\)\.setActivity\("terminal"\);/
    );
    expect(titleBar).toContain('"titlebar__inspector-toggle"');
    expect(titleBar).toContain('aria-label={t("inspector.host")}');
    expect(titleBar).toContain('name="panel-right"');
    expect(statusBar).toContain("status-bar__host-btn");
    expect(statusBar).toContain("onShowHostInspector");
    expect(inspector).not.toContain("insp-collapse");
    expect(inspector).not.toContain("insp-title");
    expect(titleBar).not.toContain('<span>{t("inspector.host")}</span>');
    expect(daylight).toContain(".titlebar__inspector-toggle");
    expect(daylight).toContain("padding: 0;");
  });
});

describe("终端断线重连历史回归", () => {
  const terminal = source("src/components/TerminalView.tsx");

  it("重连复用 xterm 实例并保留断线前的滚动历史", () => {
    expect(terminal).not.toContain("[tab.id, retryKey, reconnectNonce]");
    expect(terminal).toContain(
      "// eslint-disable-next-line react-hooks/exhaustive-deps\n  }, [tab.id]);"
    );
    expect(terminal).toContain("connectRef.current = connect;");
    expect(terminal).toContain("connectRef.current?.();");
  });

  it("旧 shell 延迟关闭事件不会误清新连接状态", () => {
    expect(terminal).toContain("activeShellIdRef.current");
    expect(terminal).toContain("e.shellId !== activeShellIdRef.current");
  });
});

describe("标签栏拖动排序回归", () => {
  const editorTabs = source("src/components/EditorTabs.tsx");
  const store = source("src/store/app.ts");
  const css = source("src/styles/global.css");

  it("标签栏支持指针拖拽重排且分屏跟随", () => {
    expect(editorTabs).toContain("beginTabDrag");
    expect(editorTabs).toContain("data-tab-id={tab.id}");
    expect(editorTabs).toContain('closest(".ds-editortab__close")');
    expect(store).toContain("reorderMainTabs");
    expect(css).toContain(".ds-editortab.is-dragging");
    expect(css).toContain(".ds-editortab.is-drop-before::after");
  });
});

describe("分组连接双击新开标签回归", () => {
  const sidebar = source("src/components/SessionSidebar.tsx");
  const editorTabs = source("src/components/EditorTabs.tsx");

  it("双击分组下连接每次都新建标签且不复用已有标签", () => {
    expect(sidebar).toContain("onDoubleClick={() => openSession(s)}");
    expect(sidebar).toMatch(
      /const openSession = \(session: Session\) => \{[\s\S]*?addTab\(\{\s*id: nextTabId\(\)/
    );
    expect(sidebar).not.toMatch(
      /const openSession = \(session: Session\) => \{[\s\S]*?setActiveTab/
    );
  });

  it("新开标签后自动滚动到当前标签", () => {
    expect(editorTabs).toContain("tabsBarRef");
    expect(editorTabs).toContain("visibleTabCount");
    expect(editorTabs).toContain("bar.scrollLeft");
  });
});

describe("SFTP 面板停靠位置回归", () => {
  const app = source("src/App.tsx");
  const sftp = source("src/components/SftpView.tsx");
  const store = source("src/store/app.ts");
  const css = source("src/styles/global.css");

  it("SFTP 面板支持左侧、底部、右侧停靠并持久化设置", () => {
    expect(sftp).toContain("SFTP_DOCK_OPTIONS");
    expect(sftp).toContain("setSftpPanelPosition");
    expect(sftp).toContain("sftp-dock-menu");
    expect(store).toContain("sftpPanelPosition: position");
    expect(store).toContain("sftpCollapsed: false");
  });

  it("左右停靠时生成横向布局与可拖拽竖向分隔条", () => {
    expect(app).toContain('"workspace__dock-layout"');
    expect(app).toContain('"workspace__dock-terminal"');
    expect(app).toContain('key="terminal"');
    expect(app).toContain('key="sftp-panel"');
    expect(app).toContain("workspace__panel-resizer--vertical");
    expect(app).toContain("sftpSideRatioFromDrag(");
    expect(app).toContain("is-sftp-dock-");
    expect(css).toMatch(
      /\.workspace__terminal-stack\.is-sftp-dock-left \.workspace__dock-layout \{[^}]*flex-direction: row-reverse;/
    );
    expect(css).toMatch(
      /\.workspace__terminal-stack\.is-sftp-dock-right \.workspace__dock-layout \{[^}]*flex-direction: row;/
    );
    expect(css).toContain(".workspace__dock-layout");
    expect(css).toContain(".workspace__dock-terminal");
    expect(css).toContain(".workspace__sftp--side");
    expect(css).toContain(".workspace__panel-resizer--vertical");
  });

  it("左右停靠使用紧凑三列文件列表并保留完整年份时间", () => {
    expect(sftp).not.toContain("formatCompactMtime");
    expect(sftp).toContain("formatMtime(it.mtime)");
    expect(css).toMatch(
      /\.sftp-view\.is-dock-left \.sftp-list \.sftp-head,[\s\S]*calc\(var\(--body-xs-font-size\) \* 9\.8 \+ 8px\);/
    );
    expect(css).toMatch(
      /\.sftp-view\.is-dock-left \.sftp-list \.sftp-resizer,[\s\S]*display: none;/
    );
  });

  it("SFTP 工具栏和表头区域保持工作区左侧竖线连续", () => {
    expect(css).toMatch(/\.workspace::before \{[\s\S]*z-index: 20;/);
    expect(css).toMatch(/\.sftp-toolbar \{[\s\S]*z-index: 10;/);
    expect(css).toMatch(/\.sftp-head \{[\s\S]*z-index: 5;/);
  });
});

describe("监控布局与更新页 UI 回归", () => {
  const css = source("src/styles/global.css");
  const settings = source("src/components/SettingsView.tsx");
  const updateDialog = source("src/components/UpdateDialog.tsx");
  const i18n = source("src/lib/i18n.ts");

  it("监控系统信息和指标卡片随侧栏折叠铺满可用宽度", () => {
    expect(css).toMatch(
      /\.mon-grid \{[\s\S]*grid-template-columns: repeat\(auto-fit, minmax\(220px, 1fr\)\);/
    );
    expect(css).toMatch(
      /\.sys-grid \{[\s\S]*grid-template-columns: repeat\(auto-fit, minmax\(220px, 1fr\)\);/
    );
  });

  it("更新检查与测试结果使用独立可换行状态条", () => {
    expect(settings).toContain("st-update-notice");
    expect(settings).toContain("detail?: string");
    expect(settings).toContain('tone: "error"');
    expect(settings).toContain('t("st.mirrorCustomUrl")');
    expect(settings).toContain("t(currentCat.descKey)");
    expect(updateDialog).toContain("v{info.currentVersion}");
    expect(updateDialog).toContain("v{info.latestVersion}");
    expect(updateDialog).toContain('t("update.source")');
    expect(css).toMatch(
      /\.st-update-notice \{[\s\S]*overflow-wrap: anywhere;/
    );
    expect(i18n).toContain('"st.cat.updatesDesc": "版本检查、镜像加速与网络代理设置"');
    expect(i18n).toContain(
      '"st.cat.updatesDesc": "Version checks, mirror acceleration, and proxy settings"'
    );
  });
});
