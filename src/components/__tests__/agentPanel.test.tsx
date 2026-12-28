import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { existsSync, readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

describe("AgentPanel 停靠与协议接入回归", () => {
  const read = (path: string) =>
    readFileSync(join(process.cwd(), path), "utf-8");
  const panel = read("src/components/AgentPanel.tsx");
  const app = read("src/App.tsx");
  const rail = read("src/components/ActivityRail.tsx");
  const settings = read("src/components/SettingsView.tsx");
  const ipc = read("src/lib/ipc.ts");
  const i18n = read("src/lib/i18n.ts");
  const css = read("src/styles/global.css");
  const types = read("src/types.ts");

  it("Agent 作为 workspace 级常驻停靠面板，不再是全屏 Activity", () => {
    expect(app).toContain("AgentPanel");
    expect(app).toContain("<AgentPanel visible={agentVisible} />");
    expect(app).toContain('activity !== "settings" && activity !== "help"');
    expect(app).toContain("workspace-agent-layout");
    expect(app).toContain("workspace-agent-resizer");
    expect(app).not.toContain("AgentView");
    expect(existsSync(join(process.cwd(), "src/components/AgentView.tsx"))).toBe(
      false
    );
  });

  it("Activity Rail 只开关面板并展示运行指示", () => {
    expect(rail).toContain("toggleAgentPanel");
    expect(rail).toContain("onToggleAgent");
    expect(rail).toContain("agentRunning");
    expect(rail).toContain("activity-rail__agent-dot");
  });

  it("Agent 按钮位于主导航区，右侧面板独立开关而不再切换主机/Agent 页签", () => {
    expect(rail.indexOf('t("rail.agent")')).toBeLessThan(
      rail.indexOf("activity-rail__spacer")
    );
    expect(rail).not.toContain("inspectorTab");
    expect(app).toContain("inspectorMode");
    expect(app).toContain("onToggleAgent={handleToggleAgent}");
    expect(app).not.toContain("inspector-reopen");
    expect(app).toContain("onToggleHostInspector={toggleHostInspector}");
    expect(app).not.toContain("inspectorTab");
    const statusBar = read("src/components/StatusBar.tsx");
    expect(statusBar).toContain("onToggleHostInspector");
    const inspector = read("src/components/RightInspector.tsx");
    expect(inspector).not.toContain("insp-tabs");
    expect(inspector).not.toContain('<Icon name="terminal" size={13} />');
  });

  it("Agent 面板按标签页保活独立会话，切换标签不重置对话", () => {
    expect(panel).toContain("function AgentPanelTab");
    expect(panel).toContain("visitedRef");
    expect(panel).toContain("active={id === activeId}");
    expect(panel).toContain("panelExposed");
  });

  it("面板消费统一 Agent 事件并实现取消、审批、清理与 IME 安全发送", () => {
    expect(panel).toContain("onAgentEvent");
    expect(panel).toContain("ipc.agentSessionStart");
    expect(panel).toContain("ipc.agentPrompt");
    expect(panel).toContain("ipc.agentCancel");
    expect(panel).toContain("ipc.agentApprove");
    expect(panel).toContain("agent-approval-card__risk");
    expect(panel).toContain("agent.approval.riskWrite");
    expect(panel).toContain("ipc.agentSessionClose");
    expect(panel).toContain("applyAgentToolResultChunk");
    expect(panel).toContain("!event.shiftKey");
    expect(panel).toContain("event.nativeEvent.isComposing");
    expect(panel).toContain("event.keyCode !== 229");
    expect(panel).toContain("agent.connectionLost");
    expect(ipc).toContain('listen<AgentEvent>("agent-event"');
    expect(ipc).not.toContain("agent_config_get");
    expect(ipc).not.toContain("agent_chat");
  });

  it("工具调用在回答前展示并合并连续成功调用", () => {
    expect(panel).toContain("buildAgentTimeline");
    expect(panel).toContain("AgentToolGroup");
    expect(panel).toContain("groupAgentToolCalls");
    expect(panel).toContain("agent.tools.groupSummary");
  });

  it("支持会话历史列表、恢复、防抖保存与删除", () => {
    expect(panel).toContain("ipc.agentHistoryList");
    expect(panel).toContain("ipc.agentHistoryLoad");
    expect(panel).toContain("ipc.agentHistorySave");
    expect(panel).toContain("ipc.agentHistoryDelete");
    expect(panel).toContain("loadHistorySession");
    expect(panel).toContain("buildAgentHistorySaveInput");
    expect(panel).toContain("agent-history-menu");
    expect(ipc).toContain('invoke<AgentHistorySession[]>("agent_history_list"');
    expect(ipc).toContain('invoke<AgentHistoryRecord | null>("agent_history_load"');
    expect(ipc).toContain('invoke<void>("agent_history_save"');
    expect(ipc).toContain('invoke<void>("agent_history_delete"');
  });

  it("设置页改为 Harness 管理，不再保存自研模型 API Key", () => {
    expect(settings).toContain("harnessSettingsGet");
    expect(settings).toContain("harnessSetPath");
    expect(settings).toContain("harnessRefresh");
    expect(settings).toContain("harnessPluginImportZip");
    expect(settings).toContain("st.agent.importZip");
    expect(settings).toContain("st.agent.installDir");
    expect(settings).toContain("st.agent.manualPath");
    expect(settings).not.toContain("agentConfigGet");
    expect(settings).not.toContain("agentApiKey");
    expect(settings).not.toContain("st.agentApiKey");
  });

  it("重新检测给出结果提示并区分插件安装与本地 CLI 检测", () => {
    expect(settings).toContain("summarizeDetectedHarnesses");
    expect(settings).toContain('t("st.agent.detectFound"');
    expect(settings).toContain('t("st.agent.detectNone")');
    expect(settings).toContain('t("st.agent.localDetected")');
    expect(settings).toContain('t("st.agent.localNotDetected")');
    expect(i18n).toContain('"st.agent.installed": "插件已安装"');
    expect(i18n).toContain('"st.agent.notInstalled": "插件未安装"');
  });

  it("支持在设置页一键安装随应用打包的 Harness 插件", () => {
    expect(settings).toContain("harnessPluginInstallBundled");
    expect(settings).toContain('t("st.agent.installPlugin")');
    expect(ipc).toContain('invoke<HarnessPluginView[]>("harness_plugin_install_bundled"');
  });

  it("检查器布局保持终端最小宽度并支持拖拽、双击复位", () => {
    expect(css).toContain(".workspace-agent-layout");
    expect(css).toContain("min-width: 420px");
    expect(css).toContain("min-width: 300px");
    expect(css).toContain("max-width: 560px");
    expect(css).toContain("calc(100% - 423px)");
    expect(css).toContain("min-height: 220px");
    expect(css).toContain("max-height: 560px");
    expect(app).toContain("onDoubleClick={resetAgentRatio}");
    expect(app).toContain("agentSideRatioFromDrag");
    expect(app).toContain('setAgentRatio("right"');
  });

  it("支持多服务器并行巡检与只读模型徽标", () => {
    expect(panel).toContain("sendParallel");
    expect(panel).toContain("resolveParallelTargets");
    expect(panel).toContain("toggleParallelTarget");
    expect(panel).toContain("pinnedConnectionIds");
    expect(panel).toContain("agent-model-badge");
    expect(panel).toContain("modelInfo");
  });

  it("支持 Harness 模型选择与直接 API 配置入口", () => {
    expect(panel).toContain('"direct-api"');
    expect(panel).toContain("termix.agentModelByHarness");
    expect(panel).toContain("agent-inline-select--model");
    expect(panel).toContain("AgentDropdown");
    expect(panel).toContain("modelId:");
    expect(panel).toContain("harnessModelsList");
    expect(panel).not.toContain("AGENT_MODEL_PRESETS");
    expect(panel).not.toContain("agent-model-presets");
    expect(types).toContain("HarnessModelOption");
    expect(types).toContain("DirectApiSettingsView");
    const settingsView = read("src/components/SettingsView.tsx");
    expect(settingsView).toContain("st-direct-api");
    expect(settingsView).toContain("directApi:");
    expect(settingsView).toContain("termix-harness-settings-changed");
  });

  it("对话框移除 Ask / Agent 切换并固定使用 Agent 会话模式", () => {
    expect(panel).not.toContain("className=\"agent-mode-switch\"");
    expect(panel).not.toMatch(/\bchooseMode\b/);
    expect(panel).not.toContain("setMode(");
    expect(panel).toContain('const mode = "agent" as const;');
    expect(settings).not.toContain('id="agent-default-mode"');
  });

  it("模型列表按当前接入 AI 动态拉取，不提供手动模型输入且无硬编码预设", () => {
    expect(panel).not.toContain('"gpt-5-codex"');
    expect(panel).not.toContain('"sonnet", "opus", "haiku"');
    expect(panel).toContain("fetchedModelsByHarness");
    expect(panel).toContain("sessionModelsByHarness");
    expect(panel).not.toContain("agent-inline-input");
    expect(panel).not.toContain("agent-inline-select--input");
    expect(panel).toContain('t("agent.modelEmpty")');
    expect(panel).toContain('t("agent.refreshModels")');
    expect(panel).toContain("termix-harness-settings-changed");
  });

  it("Harness 下拉与徽标只显示名称，不拼接版本号", () => {
    const nameStart = panel.indexOf("function harnessDisplayName");
    const nameBody = panel.slice(nameStart, nameStart + 220);
    expect(nameBody).not.toContain("detectedVersion");
    expect(nameBody).not.toContain("pluginVersion");
    const badgeStart = panel.indexOf("const harnessBadge");
    const badgeBody = panel.slice(badgeStart, badgeStart + 240);
    expect(badgeBody).not.toContain("detectedVersion");
    expect(badgeBody).not.toContain("pluginVersion");
  });

  it("assistant 消息支持段落、列表、代码块与行内代码渲染", () => {
    expect(panel).toContain("parseAgentMarkdown");
    expect(panel).toContain("parseAgentInline");
    expect(panel).toContain("agent-md__codeblock");
    expect(panel).toContain("agent-md__heading");
    expect(panel).toContain("agent-md__table");
    expect(panel).toContain("agent-md__code");
    expect(panel).toContain("agent-md__inline-code");
    expect(css).toContain(".agent-md__list");
  });

  it("主机检查器移除无后端作用的巡检摘要卡片", () => {
    const inspector = read("src/components/RightInspector.tsx");
    const daylight = read("src/styles/daylight.css");
    expect(inspector).not.toContain("insp-summary");
    expect(inspector).not.toContain("generateReport");
    expect(daylight).not.toContain(".insp-summary");
  });

  it("错误提示提供重试上次提问与打开设置", () => {
    expect(panel).toContain("agent.retry");
    expect(panel).toContain("agent.openSettings");
    expect(panel).toContain("lastPromptRef");
  });
});
