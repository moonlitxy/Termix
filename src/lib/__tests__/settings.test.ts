import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_SETTINGS,
  SETTINGS_CHANGE_EVENT,
  SETTINGS_KEY,
  applyAppearance,
  loadSettings,
  saveSettings,
} from "../settings";

function installBrowserStubs() {
  const values = new Map<string, string>();
  const localStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
    removeItem: (key: string) => values.delete(key),
    clear: () => values.clear(),
    key: (index: number) => Array.from(values.keys())[index] ?? null,
    get length() {
      return values.size;
    },
  };
  const setProperty = vi.fn();
  const documentElement = {
    dataset: {} as Record<string, string>,
    style: {
      setProperty,
    },
  };
  const shell = { style: { colorScheme: "" } };
  const dispatchEvent = vi.fn();
  const matchMedia = vi.fn(() => ({
    matches: false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));

  vi.stubGlobal("localStorage", localStorage);
  vi.stubGlobal("window", { dispatchEvent, matchMedia });
  vi.stubGlobal("document", {
    documentElement,
    getElementById: (id: string) => (id === "root" ? shell : null),
  });
  return { values, setProperty, documentElement, shell, dispatchEvent, matchMedia };
}

describe("settings", () => {
  beforeEach(() => {
    installBrowserStubs();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("无本地设置时返回默认值", () => {
    expect(loadSettings()).toEqual(DEFAULT_SETTINGS);
  });

  it("部分设置与默认值合并", () => {
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ theme: "light", fontSize: 16 })
    );
    expect(loadSettings()).toMatchObject({
      ...DEFAULT_SETTINGS,
      theme: "light",
      fontSize: 16,
    });
  });

  it("损坏的 JSON 回退默认值", () => {
    localStorage.setItem(SETTINGS_KEY, "{broken");
    expect(loadSettings()).toEqual(DEFAULT_SETTINGS);
  });

  it("保存设置并派发变更事件", () => {
    const { dispatchEvent } = installBrowserStubs();
    saveSettings({ ...DEFAULT_SETTINGS, fontSize: 15 });
    expect(JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}").fontSize).toBe(
      15
    );
    expect(dispatchEvent).toHaveBeenCalledWith(
      expect.objectContaining({ type: SETTINGS_CHANGE_EVENT })
    );
  });

  it("应用浅色主题和字号变量", () => {
    const { documentElement, shell, setProperty } = installBrowserStubs();
    applyAppearance({
      ...DEFAULT_SETTINGS,
      theme: "light",
      fontSize: 15,
    });
    expect(documentElement.dataset.theme).toBe("light");
    expect(shell.style.colorScheme).toBe("light");
    expect(setProperty).toHaveBeenCalledWith(
      "--code-terminal-font-size",
      expect.stringContaining("14px")
    );
  });

  it("应用界面字体变量", () => {
    const { setProperty } = installBrowserStubs();
    applyAppearance({ ...DEFAULT_SETTINGS, fontFamily: "wenkai" });
    expect(setProperty).toHaveBeenCalledWith(
      "--font-family-default",
      expect.stringContaining("LXGW WenKai")
    );
    expect(setProperty).toHaveBeenCalledWith(
      "--font-family-heading",
      expect.stringContaining("LXGW WenKai")
    );
  });

  it("旧版跟随系统设置迁移为默认浅色", () => {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify({ theme: "system" }));
    expect(loadSettings().theme).toBe("light");
  });

  it("用户选择浅色后下次启动仍为浅色", () => {
    const { documentElement } = installBrowserStubs();
    saveSettings({ ...DEFAULT_SETTINGS, theme: "light" });
    applyAppearance(loadSettings());
    expect(loadSettings().theme).toBe("light");
    expect(documentElement.dataset.theme).toBe("light");
  });

  it("SFTP 停靠位置和左右面板比例可持久化", () => {
    saveSettings({
      ...DEFAULT_SETTINGS,
      sftpPanelPosition: "left",
      sftpPanelSideRatio: 0.33,
    });
    expect(loadSettings()).toMatchObject({
      sftpPanelPosition: "left",
      sftpPanelSideRatio: 0.33,
    });
  });

  it("无效的 SFTP 停靠位置回退到底部", () => {
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ sftpPanelPosition: "top" })
    );
    expect(loadSettings().sftpPanelPosition).toBe("bottom");
  });

  it("旧版默认 SFTP 比例迁移到新默认值，自定义比例保留", () => {
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ sftpPanelRatio: 0.22, sftpPanelSideRatio: 0.28 })
    );
    expect(loadSettings()).toMatchObject({
      sftpPanelRatio: DEFAULT_SETTINGS.sftpPanelRatio,
      sftpPanelSideRatio: DEFAULT_SETTINGS.sftpPanelSideRatio,
    });
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ sftpPanelRatio: 0.41, sftpPanelSideRatio: 0.36 })
    );
    expect(loadSettings()).toMatchObject({
      sftpPanelRatio: 0.41,
      sftpPanelSideRatio: 0.36,
    });
  });

  it("Agent 停靠、比例、Harness 与模式可持久化并 clamp", () => {
    saveSettings({
      ...DEFAULT_SETTINGS,
      agentPanelOpen: true,
      agentDockPosition: "left",
      agentLeftRatio: 0.01,
      agentRightRatio: 9,
      agentBottomRatio: 0.4,
      agentHarnessId: "codex",
      agentMode: "ask",
    });
    expect(loadSettings()).toMatchObject({
      agentPanelOpen: true,
      agentDockPosition: "left",
      agentLeftRatio: 0.15,
      agentRightRatio: 0.65,
      agentBottomRatio: 0.4,
      agentHarnessId: "codex",
      agentMode: "ask",
    });
  });

  it("无效的 Agent 停靠与模式回退默认，非法比例不再透传", () => {
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({
        agentPanelOpen: "yes",
        agentDockPosition: "top",
        agentLeftRatio: "wide",
        agentRightRatio: 0.33,
        agentBottomRatio: Number.NaN,
        agentHarnessId: "  ",
        agentMode: "write",
      })
    );
    const loaded = loadSettings();
    expect(loaded).toMatchObject({
      agentPanelOpen: false,
      agentDockPosition: "right",
      agentLeftRatio: 0.28,
      agentRightRatio: 0.33,
      agentBottomRatio: 0.4,
      agentHarnessId: "opencode",
      agentMode: "agent",
    });
  });

  it("合法 Agent Harness 标识会去除首尾空白", () => {
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({
        agentDockPosition: "bottom",
        agentHarnessId: "  codex  ",
        agentLeftRatio: 0.2,
        agentRightRatio: 0.3,
        agentBottomRatio: 0.45,
      })
    );
    expect(loadSettings()).toMatchObject({
      agentDockPosition: "bottom",
      agentHarnessId: "codex",
      agentLeftRatio: 0.2,
      agentRightRatio: 0.3,
      agentBottomRatio: 0.45,
    });
  });

  it("会话空闲超时默认 30 分钟并限制在 0..240", () => {
    expect(DEFAULT_SETTINGS.agentIdleTimeoutMinutes).toBe(30);
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ agentIdleTimeoutMinutes: 999 })
    );
    expect(loadSettings().agentIdleTimeoutMinutes).toBe(240);
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ agentIdleTimeoutMinutes: -5 })
    );
    expect(loadSettings().agentIdleTimeoutMinutes).toBe(0);
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({ agentIdleTimeoutMinutes: null })
    );
    expect(loadSettings().agentIdleTimeoutMinutes).toBe(30);
    const loaded = loadSettings();
    loaded.agentIdleTimeoutMinutes = 120;
    saveSettings(loaded);
    expect(loadSettings().agentIdleTimeoutMinutes).toBe(120);
  });
});
