import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

import { SETTINGS_KEY } from "../../lib/settings";
import { useApp } from "../app";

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
  vi.stubGlobal("localStorage", localStorage);
  vi.stubGlobal("window", { dispatchEvent: vi.fn() });
}

function savedSettings() {
  return JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}");
}

describe("SFTP 左侧停靠与侧栏联动", () => {
  beforeEach(() => {
    installBrowserStubs();
    useApp.setState({
      sftpPanelPosition: "bottom",
      sftpCollapsed: false,
      sidebarCollapsed: false,
      sidebarBeforeSftpLeft: null,
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("停靠左侧自动收起侧栏，切回其他位置自动恢复", () => {
    useApp.getState().setSftpPanelPosition("left");
    expect(useApp.getState().sidebarCollapsed).toBe(true);
    expect(useApp.getState().sidebarBeforeSftpLeft).toBe(true);
    expect(savedSettings()).toMatchObject({
      sftpPanelPosition: "left",
      sidebarCollapsed: true,
    });

    useApp.getState().setSftpPanelPosition("right");
    expect(useApp.getState().sidebarCollapsed).toBe(false);
    expect(useApp.getState().sidebarBeforeSftpLeft).toBeNull();
    expect(savedSettings()).toMatchObject({
      sftpPanelPosition: "right",
      sidebarCollapsed: false,
    });
  });

  it("进入左侧前侧栏本就收起时，离开左侧不强行展开", () => {
    useApp.setState({ sidebarCollapsed: true });
    useApp.getState().setSftpPanelPosition("left");
    useApp.getState().setSftpPanelPosition("bottom");
    expect(useApp.getState().sidebarCollapsed).toBe(true);
    expect(useApp.getState().sidebarBeforeSftpLeft).toBeNull();
  });

  it("手动切换过侧栏后不再按旧状态自动恢复", () => {
    useApp.getState().setSftpPanelPosition("left");
    useApp.getState().toggleSidebarCollapsed();
    expect(useApp.getState().sidebarCollapsed).toBe(false);
    expect(useApp.getState().sidebarBeforeSftpLeft).toBeNull();

    useApp.getState().setSftpPanelPosition("bottom");
    expect(useApp.getState().sidebarCollapsed).toBe(false);
  });
});
