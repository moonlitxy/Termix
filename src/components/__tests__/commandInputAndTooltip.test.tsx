import { describe, expect, it } from "vitest";
// @ts-ignore vitest node 环境提供 fs / path
import { readFileSync } from "node:fs";
// @ts-ignore vitest node 环境提供 fs / path
import { join } from "node:path";

declare const process: { cwd: () => string };

describe("GlobalTooltip 与 CommandInput 交互回归", () => {
  const tooltipSrc = readFileSync(
    join(process.cwd(), "src/components/GlobalTooltip.tsx"),
    "utf-8"
  );
  const cmdInputSrc = readFileSync(
    join(process.cwd(), "src/components/CommandInput.tsx"),
    "utf-8"
  );
  const cssSrc = readFileSync(
    join(process.cwd(), "src/styles/global.css"),
    "utf-8"
  );
  const railSrc = readFileSync(
    join(process.cwd(), "src/components/ActivityRail.tsx"),
    "utf-8"
  );
  const tabsSrc = readFileSync(
    join(process.cwd(), "src/components/EditorTabs.tsx"),
    "utf-8"
  );
  const settingsSrc = readFileSync(
    join(process.cwd(), "src/components/SettingsView.tsx"),
    "utf-8"
  );
  const titlebarSrc = readFileSync(
    join(process.cwd(), "src/components/TitleBar.tsx"),
    "utf-8"
  );
  const userAvatarSrc = readFileSync(
    join(process.cwd(), "src/components/UserAvatarMenu.tsx"),
    "utf-8"
  );
  const statusbarSrc = readFileSync(
    join(process.cwd(), "src/components/StatusBar.tsx"),
    "utf-8"
  );
  const monitorSrc = readFileSync(
    join(process.cwd(), "src/components/MonitorView.tsx"),
    "utf-8"
  );
  const sidebarStatsSrc = readFileSync(
    join(process.cwd(), "src/components/SidebarStats.tsx"),
    "utf-8"
  );
  const appSrc = readFileSync(join(process.cwd(), "src/App.tsx"), "utf-8");
  const sftpSrc = readFileSync(
    join(process.cwd(), "src/components/SftpView.tsx"),
    "utf-8"
  );
  const terminalSrc = readFileSync(
    join(process.cwd(), "src/components/TerminalView.tsx"),
    "utf-8"
  );

  it("GlobalTooltip 不再渲染指向触发元素的箭头", () => {
    expect(tooltipSrc).not.toContain("--tooltip-arrow-x");
    expect(tooltipSrc).not.toContain("rawArrowX");
    expect(cssSrc).not.toContain(".global-tooltip::before");
    expect(cssSrc).not.toContain(".global-tooltip::after");
    expect(cssSrc).toContain(".global-tooltip.is-above");
  });

  it("CommandInput 历史项包含独立的复制按钮与执行按钮", () => {
    expect(cmdInputSrc).toContain("copyCommand");
    expect(cmdInputSrc).toContain("executeFromHistory");
    expect(cmdInputSrc).toContain("command-input__history-actions");
    expect(cmdInputSrc).toContain("command-input__history-action-btn");
    expect(cmdInputSrc).toContain("cmdinput.copied");
    expect(cmdInputSrc).toContain("cmdinput.copyTitle");
    expect(cmdInputSrc).toContain("cmdinput.execCmdTitle");
  });

  it("命令输入条使用原型布局与焦点终端目标状态", () => {
    expect(cmdInputSrc).toContain('className="command-input__input"');
    expect(cmdInputSrc).toContain("command-input__reconnect");
    expect(cmdInputSrc).toContain('id="command-input"');
    expect(cmdInputSrc).toContain("selectWorkspaceTargetTab");
  });

  it("命令输入条默认关闭，由设置项控制启动展示", () => {
    const appStoreSrc = readFileSync(join(process.cwd(), "src/store/app.ts"), "utf-8");
    expect(appStoreSrc).toContain("commandInputOpen: false");
    const appSrc = readFileSync(join(process.cwd(), "src/App.tsx"), "utf-8");
    expect(appSrc).toContain("commandInputOpen: loadSettings().commandInputDefaultOpen");
    const settingsSrc = readFileSync(join(process.cwd(), "src/components/SettingsView.tsx"), "utf-8");
    expect(settingsSrc).toContain("commandInputDefaultOpen");
    expect(settingsSrc).toContain('<label className="ds-switch"');
    expect(settingsSrc).toContain('className="ds-switch__slider"');
    expect(settingsSrc).toContain("setCommandInputOpen(enabled)");
  });

  it("未连接空态隐藏命令输入条且图标使用品牌色", () => {
    expect(appSrc).toContain("{hasTabs && <CommandInput />}");
    expect(terminalSrc).not.toContain('name="terminal" size={28}');
  });

  it("命令输入条使用居中悬浮胶囊样式", () => {
    expect(cssSrc).toContain(".command-input-slot.has-terminal");
    expect(cssSrc).toContain("width: min(1080px, calc(100% - 32px));");
    expect(cssSrc).toContain("height: 32px;");
    expect(cssSrc).toContain("border-radius: var(--radius-full);");
    expect(cssSrc).toContain("backdrop-filter: blur(14px);");
    expect(cssSrc).not.toContain("inset 0 -2px 0 var(--border-brand)");
    expect(cssSrc).not.toContain("border-bottom-color: var(--border-brand)");
    expect(cmdInputSrc).toContain('name="chevron-down"');
    expect(tabsSrc).toContain("ds-editortab__dot");
  });

  it("命令输入条提供快捷命令入口且移除主机芯片与提示符", () => {
    expect(cmdInputSrc).toContain("command-input__snippet");
    expect(cmdInputSrc).toContain('t("sftp.quickCmdTitle")');
    expect(cmdInputSrc).toContain("toggleSnippets");
    expect(cmdInputSrc).toContain('t("sftp.searchCmdPh")');
    expect(cmdInputSrc).not.toContain("command-input__target");
    expect(cmdInputSrc).not.toContain("command-input__prompt");
    expect(cssSrc).toContain("width: min(680px, calc(100% - 16px));");
  });

  it("快捷命令与历史按钮重复点击可交替开关弹窗", () => {
    expect(cmdInputSrc).toContain("const next = !histOpen;");
    expect(cmdInputSrc).toContain("const next = !snippetsOpen;");
    expect(cmdInputSrc).toContain("!historyBtnRef.current?.contains(target)");
    expect(cmdInputSrc).toContain("!snippetsBtnRef.current?.contains(target)");
    expect(cmdInputSrc).toContain("ref={snippetsBtnRef}");
  });

  it("断线状态不再使用红色视觉污染命令输入条", () => {
    expect(cssSrc).toContain(".command-input.is-offline");
    expect(cssSrc).toContain("border-color: var(--border-neutral-l2)");
    expect(cssSrc).not.toContain(
      "border-bottom-color: color-mix(in srgb, var(--status-error-default)"
    );
    expect(cmdInputSrc).toContain("cmdinput.offlineShort");
    expect(cmdInputSrc).toContain("command-input__offline-label");
  });

  it("英文资源标签和 SFTP 工具栏留白保持可读布局", () => {
    expect(cssSrc).toContain(
      "grid-template-columns: 28px minmax(0, 1fr) 38px;"
    );
    expect(cssSrc).toContain(
      "grid-template-columns: minmax(38px, max-content) minmax(0, 1fr);"
    );
    expect(cssSrc).toContain("padding: 0 10px 0 4px;");
    expect(cssSrc).toContain(".sftp-pathbar {\n  gap: 4px;\n  margin: 0;\n}");
  });

  it("输入框提示使用回车符号而不是 Enter 文案", () => {
    const i18nSrc = readFileSync(join(process.cwd(), "src/lib/i18n.ts"), "utf-8");
    expect(i18nSrc).toContain('"cmdinput.enterHint": "⏎ 执行"');
    expect(i18nSrc).toContain('"cmdinput.enterHint": "⏎ to run"');
    expect(i18nSrc).not.toContain('"cmdinput.enterHint": "Enter 执行"');
    expect(i18nSrc).not.toContain('"cmdinput.enterHint": "Enter to run"');
  });

  it("历史键序与键盘可访问性对齐终端行为", () => {
    expect(cmdInputSrc).toContain("histIdx < 0 ? 0 : Math.min(histIdx + 1");
    expect(cmdInputSrc).toContain('role="listbox"');
    expect(cmdInputSrc).toContain('role="option"');
    expect(cmdInputSrc).toContain('tabIndex={0}');
  });

  it("CommandInput 挂载时立即拉取历史且支持事件冒泡", () => {
    expect(cmdInputSrc).toContain("void reload();");
    expect(cmdInputSrc).toContain("{ bubbles: true }");
  });

  it("历史弹层宽度适配动作按钮", () => {
    expect(cssSrc).toContain("width: 440px;");
  });

  it("首页活动栏不再保留左下角设置/帮助入口", () => {
    expect(railSrc).not.toContain("BOTTOM_ITEMS");
    expect(railSrc).not.toContain('id: "settings"');
    expect(railSrc).not.toContain('id: "help"');
  });

  it("标签栏提供 + 新建入口与最近连接菜单", () => {
    expect(tabsSrc).toContain("editor-tabs__add-btn");
    expect(tabsSrc).toContain("recentSessions");
    expect(tabsSrc).toContain('tr("tab.recentConnections")');
    expect(tabsSrc).toContain("openSessionTab");
  });

  it("标签栏提供命令输入条开关入口", () => {
    expect(tabsSrc).toContain("commandInputOpen");
    expect(tabsSrc).toContain("setCommandInputOpen");
    expect(tabsSrc).toContain("tab.commandInput");
  });

  it("设置页使用左侧分类导航与右侧内容布局", () => {
    expect(settingsSrc).toContain("st-view--split");
    expect(settingsSrc).toContain("st-nav__list");
    expect(settingsSrc).toContain("filteredCategories");
    expect(settingsSrc).toContain("data-active-cat");
    expect(settingsSrc).toContain("FONT_FAMILIES");
    expect(settingsSrc).toContain("st.fontFamily");
  });

  it("状态栏不再重复显示当前目录路径", () => {
    expect(statusbarSrc).not.toContain("remotePath");
    expect(statusbarSrc).not.toContain("status-bar__center");
  });

  it("SFTP 收起后终端吃掉剩余高度，折叠条只保留工具栏", () => {
    expect(appSrc).toContain("sftpCollapsed ? 1 : 1 - sftpRatio");
    expect(cssSrc).toContain("flex-basis: 37px;");
  });

  it("SFTP 文件名列吸收剩余宽度，修改时间列保证完整显示", () => {
    expect(cssSrc).toContain(
      "grid-template-columns: minmax(var(--sftp-name), 1fr)"
    );
    expect(sftpSrc).toContain("mtime: 136");
  });

  it("静态系统信息连接时采集一次，监控页打开时复用 store 数据", () => {
    expect(monitorSrc).toContain("s.sysInfo");
    expect(monitorSrc).not.toContain("ipc.systemInfo");
    expect(monitorSrc).toContain("aria-busy");
    expect(monitorSrc).toContain("ensureServerIps");
    expect(appSrc).toContain("ensureSysInfo");
    expect(appSrc).toContain("retainSysInfo");
    expect(appSrc).toContain("retainServerIps");
  });

  it("终端断开后不自动重连，右键菜单不弹悬浮提示", () => {
    expect(terminalSrc).not.toContain("doReconnect");
    expect(terminalSrc).not.toContain("term.copySel");
    expect(terminalSrc).toMatch(
      /status: "disconnected",[\s\S]{0,80}connectionId: undefined/
    );
  });

  it("左侧资源占用改为细轨道与右侧百分比", () => {
    expect(sidebarStatsSrc).toContain("sidebar-stat__track");
    expect(sidebarStatsSrc).toContain("sidebar-stat__pct");
    expect(sidebarStatsSrc).not.toContain("sidebar-stat__meter");
    expect(cssSrc).toContain(".sidebar-stat__track");
    expect(cssSrc).toContain("grid-template-rows: 18px auto;");
  });

  it("头像位于左侧图标轨底部，下拉包含用户卡片、主题语言和退出入口", () => {
    expect(railSrc).toContain("<UserAvatarMenu />");
    expect(titlebarSrc).not.toContain("user-avatar");
    expect(titlebarSrc).not.toContain("avatarOpen");
    expect(userAvatarSrc).toContain("user-avatar__card");
    expect(userAvatarSrc).toContain("avatar.switchAvatar");
    expect(userAvatarSrc).toContain("avatar.theme");
    expect(userAvatarSrc).toContain("avatar.quitApp");
    expect(userAvatarSrc).not.toContain("avatar.freeBadge");
    expect(userAvatarSrc).not.toContain("avatar.shortcutsHelp");
    expect(userAvatarSrc).not.toContain('openSettingsCategory("general")');
    expect(userAvatarSrc).toContain('setActivity("help")');
  });

  it("头像卡片可直接打开选择器且移除重复更换头像栏目", () => {
    expect(userAvatarSrc).toContain('className="user-avatar__badge"');
    expect(userAvatarSrc).toContain("const toggleAvatarPicker");
    expect(userAvatarSrc).toContain("onClick={toggleAvatarPicker}");
    expect(userAvatarSrc).toContain('type="file"');
    expect(userAvatarSrc).toContain("readAvatarFile");
    expect(userAvatarSrc).toContain('setPickAvatarOpen(false)');
    expect(userAvatarSrc).toContain("user-avatar__pick--default");
    expect(userAvatarSrc).toContain("DEFAULT_AVATAR_ID");
    expect(userAvatarSrc).not.toContain("titlebar__avatar-toggle");
    expect(cssSrc).not.toContain(".titlebar__avatar-toggle");
  });

  it("关闭头像弹窗后再次打开不保留头像列表", () => {
    expect(userAvatarSrc).toMatch(
      /if \(!avatarOpen\) \{[\s\S]{0,120}setPickAvatarOpen\(false\);/
    );
  });
});
