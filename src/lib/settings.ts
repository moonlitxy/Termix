// 共享应用设置（localStorage 持久化）
// 修改后统一派发 termix-settings-change 事件，供轮询组件动态调整。

import type { Lang } from "./i18n";
import type { AgentDockPosition, AgentMode } from "../types";
import {
  clampAgentRatio,
  defaultAgentRatio,
} from "./agentLayout";

export type FontFamilyId = "system" | "pingfang" | "sourceHan" | "wenkai" | "song" | "mono";
export type SftpPanelPosition = "left" | "bottom" | "right";

export const FONT_FAMILIES: { id: FontFamilyId; labelKey: string }[] = [
  { id: "system", labelKey: "st.font.system" },
  { id: "pingfang", labelKey: "st.font.pingfang" },
  { id: "sourceHan", labelKey: "st.font.sourceHan" },
  { id: "wenkai", labelKey: "st.font.wenkai" },
  { id: "song", labelKey: "st.font.song" },
  { id: "mono", labelKey: "st.font.mono" },
];

const FONT_STACKS: Record<FontFamilyId, string> = {
  system:
    '-apple-system, BlinkMacSystemFont, "SF Pro Text", "SF Pro Display", "Helvetica Neue", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Segoe UI", sans-serif',
  pingfang:
    '"PingFang SC", "Microsoft YaHei", "Hiragino Sans GB", "Segoe UI", -apple-system, BlinkMacSystemFont, sans-serif',
  sourceHan:
    '"Source Han Sans SC", "Noto Sans CJK SC", "Noto Sans SC", "PingFang SC", "Microsoft YaHei", sans-serif',
  wenkai:
    '"LXGW WenKai", "LXGW WenKai Screen", "Kaiti SC", "KaiTi", "STKaiti", "PingFang SC", "Microsoft YaHei", sans-serif',
  song:
    '"Songti SC", "Noto Serif SC", "Noto Serif CJK SC", "SimSun", "PingFang SC", serif',
  mono:
    'ui-monospace, "SF Mono", Menlo, Monaco, Consolas, "Cascadia Code", "JetBrains Mono", monospace',
};

export interface Settings {
  theme: "dark" | "light";
  /** 界面字体：默认沿用当前系统字体栈 */
  fontFamily: FontFamilyId;
  fontSize: number;
  cursorStyle: "block" | "underline" | "bar";
  scrollback: number;
  monitorInterval: number; // 监控刷新间隔（毫秒）
  sftpPanelPosition: SftpPanelPosition; // 文件面板停靠位置
  sftpPanelRatio: number; // 底部停靠时文件面板占工作区高度的比例（0-1）
  sftpPanelSideRatio: number; // 左右停靠时文件面板占工作区宽度的比例（0-1）
  rightPanelExpanded: boolean;
  /** 悬浮传输窗口是否展开（用户手动开关的持久偏好） */
  transferWindowOpen: boolean;
  /** 启动后是否默认展开底部命令输入框 */
  commandInputDefaultOpen: boolean;
  /** 左侧会话/监控面板是否收起 */
  sidebarCollapsed: boolean;
  sftpCollapsed: boolean;
  lastLocalPath: string;
  /** 软件更新通道：direct 直连（默认）/ mirror 镜像加速 / proxy 代理 */
  updateMode: "direct" | "mirror" | "proxy";
  /** 选中的内置镜像 id，或 "custom" 走自定义镜像 */
  updateMirror: string;
  /** 自定义镜像基址，如 https://gh-proxy.com/ */
  customMirror: string;
  /** 代理地址，如 http://127.0.0.1:7890（代理模式必填） */
  updateProxy: string;
  /** 同步输入：终端输入同时写到其他已连接标签（含分屏） */
  broadcastInput: boolean;
  /** Agent 停靠面板可见性与布局 */
  agentPanelOpen: boolean;
  agentDockPosition: AgentDockPosition;
  agentLeftRatio: number;
  agentRightRatio: number;
  agentBottomRatio: number;
  /** 默认选中的 Harness 插件 */
  agentHarnessId: string;
  /** 默认对话模式：ask 纯问答 / agent 只读工具 */
  agentMode: AgentMode;
  /** 会话空闲自动关闭时间（分钟），0 表示不自动关闭 */
  agentIdleTimeoutMinutes: number;
  /** 界面语言：zh 中文（默认）/ en English */
  lang: Lang;
}

export const SETTINGS_KEY = "termix.settings";
export const SETTINGS_CHANGE_EVENT = "termix-settings-change";

export const DEFAULT_SETTINGS: Settings = {
  theme: "light",
  fontFamily: "system",
  fontSize: 13,
  cursorStyle: "block",
  scrollback: 5000,
  monitorInterval: 2000,
  sftpPanelPosition: "bottom",
  sftpPanelRatio: 0.32,
  sftpPanelSideRatio: 0.32,
  rightPanelExpanded: false,
  transferWindowOpen: false,
  commandInputDefaultOpen: true,
  sidebarCollapsed: false,
  sftpCollapsed: false,
  lastLocalPath: "",
  updateMode: "direct",
  updateMirror: "gh-proxy",
  customMirror: "",
  updateProxy: "",
  broadcastInput: false,
  agentPanelOpen: false,
  agentDockPosition: "right",
  agentLeftRatio: 0.28,
  agentRightRatio: 0.235,
  agentBottomRatio: 0.4,
  agentHarnessId: "opencode",
  agentMode: "agent",
  agentIdleTimeoutMinutes: 30,
  lang: "zh",
};

export function clampAgentIdleTimeout(value: number): number {
  if (!Number.isFinite(value)) {
    return DEFAULT_SETTINGS.agentIdleTimeoutMinutes;
  }
  return Math.min(240, Math.max(0, Math.round(value)));
}

export function loadSettings(): Settings {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    if (!raw) return DEFAULT_SETTINGS;
    const parsed = JSON.parse(raw) as Partial<Settings> & { theme?: string };
    // 旧版本曾提供「跟随系统」；无明确主题时回退到默认主题（浅色）。
    const theme: Settings["theme"] =
      parsed.theme === "dark" || parsed.theme === "light"
        ? parsed.theme
        : DEFAULT_SETTINGS.theme;
    const sftpPanelPosition: SftpPanelPosition =
      parsed.sftpPanelPosition === "left" || parsed.sftpPanelPosition === "right"
        ? parsed.sftpPanelPosition
        : "bottom";
    const agentDockPosition: AgentDockPosition =
      parsed.agentDockPosition === "left" || parsed.agentDockPosition === "bottom"
        ? parsed.agentDockPosition
        : "right";
    const agentMode: AgentMode = parsed.agentMode === "ask" ? "ask" : "agent";
    const agentHarnessId =
      typeof parsed.agentHarnessId === "string" && parsed.agentHarnessId.trim()
        ? parsed.agentHarnessId.trim()
        : DEFAULT_SETTINGS.agentHarnessId;
    const agentIdleTimeoutMinutes =
      typeof parsed.agentIdleTimeoutMinutes === "number"
        ? clampAgentIdleTimeout(parsed.agentIdleTimeoutMinutes)
        : DEFAULT_SETTINGS.agentIdleTimeoutMinutes;
    // 旧版默认 SFTP 占比偏小（0.22 / 0.28），迁移到新默认；用户手动调过的比例保持不动。
    const sftpPanelRatio =
      typeof parsed.sftpPanelRatio !== "number" ||
      parsed.sftpPanelRatio === 0.22
        ? DEFAULT_SETTINGS.sftpPanelRatio
        : parsed.sftpPanelRatio;
    const sftpPanelSideRatio =
      typeof parsed.sftpPanelSideRatio !== "number" ||
      parsed.sftpPanelSideRatio === 0.28
        ? DEFAULT_SETTINGS.sftpPanelSideRatio
        : parsed.sftpPanelSideRatio;
    return {
      ...DEFAULT_SETTINGS,
      ...parsed,
      theme,
      sftpPanelPosition,
      sftpPanelRatio,
      sftpPanelSideRatio,
      agentPanelOpen: parsed.agentPanelOpen === true,
      agentDockPosition,
      agentLeftRatio: clampAgentRatio(
        "left",
        typeof parsed.agentLeftRatio === "number"
          ? parsed.agentLeftRatio
          : defaultAgentRatio("left")
      ),
      agentRightRatio: clampAgentRatio(
        "right",
        typeof parsed.agentRightRatio === "number"
          ? parsed.agentRightRatio
          : defaultAgentRatio("right")
      ),
      agentBottomRatio: clampAgentRatio(
        "bottom",
        typeof parsed.agentBottomRatio === "number"
          ? parsed.agentBottomRatio
          : defaultAgentRatio("bottom")
      ),
      agentHarnessId,
      agentMode,
      agentIdleTimeoutMinutes,
    };
  } catch {
    return DEFAULT_SETTINGS;
  }
}

export function saveSettings(settings: Settings) {
  const normalized: Settings = {
    ...settings,
    agentLeftRatio: clampAgentRatio("left", settings.agentLeftRatio),
    agentRightRatio: clampAgentRatio("right", settings.agentRightRatio),
    agentBottomRatio: clampAgentRatio("bottom", settings.agentBottomRatio),
    agentIdleTimeoutMinutes: clampAgentIdleTimeout(
      settings.agentIdleTimeoutMinutes
    ),
  };
  localStorage.setItem(SETTINGS_KEY, JSON.stringify(normalized));
  window.dispatchEvent(new Event(SETTINGS_CHANGE_EVENT));
}

/** Apply startup-safe appearance before React mounts, then reuse for live setting changes. */
export function applyAppearance(settings: Settings = loadSettings()) {
  const root = document.documentElement;
  root.dataset.theme = settings.theme;
  // color-scheme 不能设在 <html> 上：WebView 会给透明画布铺上主题默认底色，
  // 窗口四角的透明区域会变成不透明方块（切到浅色主题时最明显）。
  // 放到应用容器上同样能让控件/滚动条跟随主题，但不影响画布。
  const shell = document.getElementById("root");
  if (shell) shell.style.colorScheme = settings.theme;

  const ui = (n: number) => `clamp(${n}px, calc(${n}px + 0.15vw), ${n + 4}px)`;
  root.style.setProperty("--body-xs-font-size", ui(settings.fontSize - 3));
  root.style.setProperty("--body-sm-font-size", ui(settings.fontSize - 2));
  root.style.setProperty("--body-md-font-size", ui(settings.fontSize - 1));
  root.style.setProperty("--body-base-font-size", ui(settings.fontSize));
  root.style.setProperty("--code-terminal-font-size", ui(settings.fontSize - 1));
  const fontStack = FONT_STACKS[settings.fontFamily] ?? FONT_STACKS.system;
  root.style.setProperty("--font-family-default", fontStack);
  root.style.setProperty("--font-family-heading", fontStack);
}
