import {
  lazy,
  Suspense,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";
import { useApp } from "./store/app";
import { t as translate, useT } from "./lib/i18n";
import { useMonitor, selectMonitorConnection } from "./store/monitor";
import { ensureSysInfo, retainSysInfo } from "./lib/sysInfoCache";
import { retainServerIps } from "./lib/serverIpCache";
import { retainServerRegions } from "./lib/serverRegionCache";
import { watchMaximized } from "./lib/windowControls";
import { ActivityRail } from "./components/ActivityRail";
import { TitleBar } from "./components/TitleBar";
import { SessionSidebar } from "./components/SessionSidebar";
import { EditorTabs } from "./components/EditorTabs";
import { TerminalView } from "./components/TerminalView";
import { CommandInput } from "./components/CommandInput";
import { TerminalHome } from "./components/TerminalHome";
import { TransferWindow } from "./components/TransferWindow";
import { StatusBar } from "./components/StatusBar";
import { NewConnectionDialog } from "./components/NewConnectionDialog";
import { UpdateDialog } from "./components/UpdateDialog";
import { GlobalTooltip } from "./components/GlobalTooltip";
import { FeedbackHost } from "./components/FeedbackHost";
import { CommandPalette } from "./components/CommandPalette";
import { AuthPromptHost } from "./components/AuthPromptHost";
import { AgentPanel } from "./components/AgentPanel";
import { RightInspector } from "./components/RightInspector";
import { Icon } from "./components/Icon";
import {
  ipc,
  onTransferProgress,
  onUpdateDownloadDone,
  onUpdateDownloadError,
  onUpdateDownloadProgress,
} from "./lib/ipc";
import {
  TERMINAL_FOCUS_CHANGED_EVENT,
  terminalRegistry,
} from "./lib/terminalRegistry";
import { isAppShortcut, isZoomShortcut } from "./lib/shortcuts";
import { useUpdate } from "./store/update";
import { confirmDialog, toast } from "./store/feedback";
import { selectWorkspaceTargetTab } from "./lib/workspaceTarget";
import { sftpRatioFromDrag, sftpSideRatioFromDrag } from "./lib/sftpLayout";
import { agentSideRatioFromDrag, defaultAgentRatio } from "./lib/agentLayout";
import {
  applyAppearance,
  loadSettings,
  saveSettings,
  SETTINGS_CHANGE_EVENT,
} from "./lib/settings";

// 非终端视图按需加载（首屏不下载，减小初始 bundle）
// 组件为命名导出，转换为 default 供 lazy 使用
const SftpView = lazy(() => import("./components/SftpView").then((m) => ({ default: m.SftpView })));
const OverviewView = lazy(() =>
  import("./components/OverviewView").then((m) => ({ default: m.OverviewView }))
);
const GroupsView = lazy(() =>
  import("./components/GroupsView").then((m) => ({ default: m.GroupsView }))
);
const ForwardView = lazy(() =>
  import("./components/ForwardView").then((m) => ({ default: m.ForwardView }))
);
const SnippetsView = lazy(() =>
  import("./components/SnippetsView").then((m) => ({ default: m.SnippetsView }))
);
const MonitorView = lazy(() =>
  import("./components/MonitorView").then((m) => ({ default: m.MonitorView }))
);
const SettingsView = lazy(() =>
  import("./components/SettingsView").then((m) => ({ default: m.SettingsView }))
);
const HelpView = lazy(() =>
  import("./components/HelpView").then((m) => ({ default: m.HelpView }))
);

const PLACEHOLDERS: Record<string, { icon: string; title: string }> = {
  plugins: { icon: "grid-2x2", title: "插件" },
};

function adjustFontSize(delta: number) {
  try {
    const settings = loadSettings();
    const fontSize = Math.min(18, Math.max(11, settings.fontSize + delta));
    saveSettings({ ...settings, fontSize });
  } catch {
    // ignore
  }
}

function cssMinHeight(element: HTMLElement): number {
  const value = parseFloat(getComputedStyle(element).minHeight);
  return Number.isFinite(value) ? value : 0;
}

function cssMinWidth(element: HTMLElement): number {
  const value = parseFloat(getComputedStyle(element).minWidth);
  return Number.isFinite(value) ? value : 0;
}

function Placeholder({ id }: { id: string }) {
  const t = useT();
  const p = PLACEHOLDERS[id] ?? { icon: "terminal", title: id };
  const title = id === "plugins" ? t("app.plugins") : p.title;
  return (
    <div className="workspace__empty">
      <span className="workspace__empty-logo">
        <Icon name={p.icon} size={24} />
      </span>
      <div className="workspace__empty-text">{title}</div>
      <div className="workspace__empty-sub">{t("app.comingSoon")}</div>
    </div>
  );
}

/** 懒加载视图的加载占位 */
function ViewLoading() {
  const t = useT();
  return (
    <div className="view-skeleton" role="status" aria-label={t("app.loading")}>
      <div className="view-skeleton__toolbar" />
      <div className="view-skeleton__grid">
        {[0, 1, 2, 3].map((item) => (
          <div className="view-skeleton__card" key={item}>
            <span className="view-skeleton__line view-skeleton__line--short" />
            <span className="view-skeleton__line" />
            <span className="view-skeleton__line view-skeleton__line--medium" />
          </div>
        ))}
      </div>
    </div>
  );
}

export default function App() {
  const t = useT();
  const tabs = useApp((s) => s.tabs);
  const transfers = useApp((s) => s.transfers);
  const activeTabId = useApp((s) => s.activeTabId);
  const activity = useApp((s) => s.activity);
  const sftpCollapsed = useApp((s) => s.sftpCollapsed);
  const sftpPanelPosition = useApp((s) => s.sftpPanelPosition);
  const sidebarCollapsed = useApp((s) => s.sidebarCollapsed);
  const sftpContext = useApp((s) => s.sftpContext);
  const agentPanelOpen = useApp((s) => s.agentPanelOpen);
  const agentRightRatio = useApp((s) => s.agentRightRatio);
  const setAgentRatio = useApp((s) => s.setAgentRatio);
  const [inspectorOpen, setInspectorOpen] = useState(
    () => useApp.getState().agentPanelOpen
  );
  const [inspectorMode, setInspectorMode] = useState<"host" | "agent">(
    () => (useApp.getState().agentPanelOpen ? "agent" : "host")
  );
  const [quickSettingsOpen, setQuickSettingsOpen] = useState(false);
  const [quickTheme, setQuickTheme] = useState<"light" | "dark">(
    () => loadSettings().theme
  );
  const [quickFont, setQuickFont] = useState(() => loadSettings().fontSize);
  const [quickRefresh, setQuickRefresh] = useState(
    () => loadSettings().monitorInterval
  );
  const stackRef = useRef<HTMLDivElement>(null);
  const agentLayoutRef = useRef<HTMLDivElement>(null);
  const closePromptRef = useRef(false);
  const dragStateRef = useRef<
    | {
        orientation: "horizontal";
        startY: number;
        startSftpHeight: number;
        startMainHeight: number;
        minSftpHeight: number;
        minMainHeight: number;
      }
    | {
        orientation: "vertical";
        startX: number;
        startSftpWidth: number;
        startMainWidth: number;
        minSftpWidth: number;
        minMainWidth: number;
        side: "left" | "right";
      }
    | null
  >(null);
  const [panelResizing, setPanelResizing] = useState(false);
  const [agentResizing, setAgentResizing] = useState(false);
  const [agentDragRatio, setAgentDragRatio] = useState<number | null>(null);
  const agentDragRatioRef = useRef<number | null>(null);
  const agentDragRef = useRef<
    | {
        orientation: "vertical";
        startPanelWidth: number;
        startMainWidth: number;
        startX: number;
        side: "left" | "right";
      }
    | {
        orientation: "horizontal";
        startPanelHeight: number;
        startMainHeight: number;
        startY: number;
      }
    | null
  >(null);
  const [windowMaximized, setWindowMaximized] = useState(false);
  const [sftpRatio, setSftpRatio] = useState(() =>
    Math.min(0.78, Math.max(0.18, loadSettings().sftpPanelRatio || 0.32))
  );
  const [sftpSideRatio, setSftpSideRatio] = useState(() =>
    Math.min(0.65, Math.max(0.18, loadSettings().sftpPanelSideRatio || 0.32))
  );

  // 窗口最大化/全屏时去掉圆角，避免四角露出透明缝隙。
  useEffect(() => {
    let dispose: (() => void) | undefined;
    let cancelled = false;
    void watchMaximized((value) => setWindowMaximized(value)).then(
      (fn) => {
        if (cancelled) fn();
        else dispose = fn;
      },
      () => {}
    );
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);

  const startSftpResize = (e: React.PointerEvent) => {
    const stack = stackRef.current;
    if (sftpCollapsed || !stack) return;
    if (sftpPanelPosition !== "bottom") {
      const sftpEl = stack.querySelector<HTMLElement>(".workspace__sftp");
      const mainEl = stack.querySelector<HTMLElement>(".workspace__dock-terminal");
      if (!sftpEl || !mainEl) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      setPanelResizing(true);
      dragStateRef.current = {
        orientation: "vertical",
        startX: e.clientX,
        startSftpWidth: sftpEl.getBoundingClientRect().width,
        startMainWidth: mainEl.getBoundingClientRect().width,
        minSftpWidth: cssMinWidth(sftpEl),
        minMainWidth: cssMinWidth(mainEl),
        side: sftpPanelPosition,
      };
      return;
    }
    const sftpEl = stack.querySelector<HTMLElement>(".workspace__sftp");
    const mainEl = stack.querySelector<HTMLElement>(".workspace__dock-terminal");
    if (!sftpEl || !mainEl) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    setPanelResizing(true);
    dragStateRef.current = {
      orientation: "horizontal",
      startY: e.clientY,
      startSftpHeight: sftpEl.getBoundingClientRect().height,
      startMainHeight: mainEl.getBoundingClientRect().height,
      minSftpHeight: cssMinHeight(sftpEl),
      minMainHeight: cssMinHeight(mainEl),
    };
  };

  const moveSftpResize = (e: React.PointerEvent) => {
    const drag = dragStateRef.current;
    if (!drag) return;
    if (drag.orientation === "vertical") {
      setSftpSideRatio(
        sftpSideRatioFromDrag(
          drag.startSftpWidth,
          drag.startMainWidth,
          e.clientX - drag.startX,
          drag.minSftpWidth,
          drag.minMainWidth,
          drag.side
        )
      );
      return;
    }
    // 用实际像素高度换算比例，确保分隔条 1:1 跟随指针且不会在最小高度处卡住。
    setSftpRatio(
      sftpRatioFromDrag(
        drag.startSftpHeight,
        drag.startMainHeight,
        e.clientY - drag.startY,
        drag.minSftpHeight,
        drag.minMainHeight
      )
    );
  };

  const endSftpResize = () => {
    const drag = dragStateRef.current;
    if (!drag) return;
    dragStateRef.current = null;
    setPanelResizing(false);
    if (drag.orientation === "vertical") {
      setSftpSideRatio((ratio) => {
        saveSettings({ ...loadSettings(), sftpPanelSideRatio: ratio });
        return ratio;
      });
      return;
    }
    setSftpRatio((ratio) => {
      saveSettings({ ...loadSettings(), sftpPanelRatio: ratio });
      return ratio;
    });
  };

  const adjustSftpRatio = (delta: number) => {
    setSftpRatio((current) => {
      const ratio = Math.min(0.78, Math.max(0.18, current + delta));
      saveSettings({ ...loadSettings(), sftpPanelRatio: ratio });
      return ratio;
    });
  };

  const adjustSftpSideRatio = (delta: number) => {
    setSftpSideRatio((current) => {
      const ratio = Math.min(0.65, Math.max(0.18, current + delta));
      saveSettings({ ...loadSettings(), sftpPanelSideRatio: ratio });
      return ratio;
    });
  };

  const visibleAgentRatio = agentDragRatio ?? agentRightRatio;

  const startAgentResize = (e: React.PointerEvent) => {
    const layout = agentLayoutRef.current;
    if (!layout || !inspectorOpen) return;
    const panel = layout.querySelector<HTMLElement>(".inspector-column");
    const main = layout.querySelector<HTMLElement>(".workspace");
    if (!panel || !main) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    setAgentResizing(true);
    agentDragRef.current = {
      orientation: "vertical",
      startPanelWidth: panel.getBoundingClientRect().width,
      startMainWidth: main.getBoundingClientRect().width,
      startX: e.clientX,
      side: "right",
    };
  };

  const moveAgentResize = (e: React.PointerEvent) => {
    const drag = agentDragRef.current;
    if (!drag || drag.orientation !== "vertical") return;
    const ratio = agentSideRatioFromDrag(
      drag.startPanelWidth,
      drag.startMainWidth,
      e.clientX - drag.startX,
      drag.side
    );
    agentDragRatioRef.current = ratio;
    setAgentDragRatio(ratio);
  };

  const endAgentResize = () => {
    if (!agentDragRef.current) return;
    agentDragRef.current = null;
    setAgentResizing(false);
    const ratio = agentDragRatioRef.current;
    if (ratio !== null) {
      setAgentRatio("right", ratio);
      agentDragRatioRef.current = null;
      setAgentDragRatio(null);
    }
  };

  const resetAgentRatio = () => {
    const ratio = defaultAgentRatio("right");
    agentDragRatioRef.current = null;
    setAgentDragRatio(null);
    setAgentRatio("right", ratio);
  };

  const adjustAgentRatio = (delta: number) => {
    const ratio = Math.min(0.65, Math.max(0.15, agentRightRatio + delta));
    setAgentRatio("right", ratio);
  };

  // Theme and typography are application-wide; apply saved changes live.
  useEffect(() => {
    const sync = () => {
      const next = loadSettings();
      applyAppearance(next);
      setQuickTheme(next.theme);
      setQuickFont(next.fontSize);
      setQuickRefresh(next.monitorInterval);
    };
    sync();
    window.addEventListener(SETTINGS_CHANGE_EVENT, sync);
    return () => {
      window.removeEventListener(SETTINGS_CHANGE_EVENT, sync);
    };
  }, []);

  // AgentPanel 自身关闭时收起右侧面板；再次查看主机信息由状态栏“主机”入口打开。
  useEffect(() => {
    if (inspectorMode === "agent" && !agentPanelOpen) {
      setInspectorOpen(false);
    }
  }, [agentPanelOpen, inspectorMode]);

  // 设置 / 帮助为整页视图，右侧检查器不再展示 Agent，切回主机详情。
  useEffect(() => {
    if (
      (activity === "settings" || activity === "help") &&
      inspectorMode === "agent"
    ) {
      setInspectorMode("host");
      useApp.getState().setAgentPanelOpen(false);
    }
  }, [activity, inspectorMode]);

  useEffect(() => {
    if (!quickSettingsOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setQuickSettingsOpen(false);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [quickSettingsOpen]);

  // 系统文件拖到非上传区域时阻止 webview 打开本地文件。
  useEffect(() => {
    const isFileDrag = (e: DragEvent) =>
      Array.from(e.dataTransfer?.types ?? []).includes("Files");
    const prevent = (e: DragEvent) => {
      if (isFileDrag(e)) e.preventDefault();
    };
    window.addEventListener("dragover", prevent);
    window.addEventListener("drop", prevent);
    return () => {
      window.removeEventListener("dragover", prevent);
      window.removeEventListener("drop", prevent);
    };
  }, []);

  // 恢复用户上次手动开关的悬浮传输窗状态（自动弹出不会改写这个偏好）
  useEffect(() => {
    useApp.setState({ transferWindowOpen: loadSettings().transferWindowOpen });
  }, []);

  useEffect(() => {
    useApp.setState({ commandInputOpen: loadSettings().commandInputDefaultOpen });
  }, []);

  // 文件面板跟随当前激活标签或分屏中最近聚焦的终端；上下文被清空时也会自动重绑。
  useEffect(() => {
    const syncSftpContext = () => {
      const st = useApp.getState();
      const target = selectWorkspaceTargetTab(
        st.tabs,
        st.activeTabId,
        terminalRegistry.getFocus()
      );
      if (target?.status === "connected" && target.connectionId) {
        if (st.sftpContext?.connectionId !== target.connectionId) {
          void st.setSftpContext(target.sessionId, target.connectionId);
        }
      } else if (st.sftpContext) {
        void st.setSftpContext(st.sftpContext.sessionId, null);
      }
    };
    syncSftpContext();
    window.addEventListener(TERMINAL_FOCUS_CHANGED_EVENT, syncSftpContext);
    return () =>
      window.removeEventListener(TERMINAL_FOCUS_CHANGED_EVENT, syncSftpContext);
  }, [activeTabId, tabs, sftpContext?.connectionId]);

  // 全局唯一监控轮询：跟随连接状态（终端右侧资源监控与「监控」模块共享同一数据源，
  // 由本组件统一驱动 useMonitor.sync，两处展示的数据完全一致）
  const monitorConnId = selectMonitorConnection(sftpContext, tabs, activeTabId);
  useLayoutEffect(() => {
    useMonitor.getState().sync(monitorConnId);
  }, [monitorConnId]);

  // 为其他已连接标签预取一份监控快照，切换时先显示旧数据再刷新。
  useEffect(() => {
    const connIds = tabs
      .filter((tab) => tab.status === "connected" && tab.connectionId)
      .map((tab) => tab.connectionId!);
    useMonitor.getState().prefetch(connIds);
    // 静态系统信息（OS/内核/架构/CPU）连接后只取一次；断开/关闭的缓存随之清理。
    retainSysInfo(connIds);
    retainServerIps(connIds);
    retainServerRegions(connIds);
    connIds.forEach((id) => void ensureSysInfo(id));
  }, [tabs]);

  useEffect(() => {
    const st = useApp.getState();
    void st.loadSessions();
    void st.loadGroups();
    const unlistens: (() => void)[] = [];
    (async () => {
      try {
        const list = await ipc.transferList();
        useApp.getState().setTransfers(list);
      } catch {
        /* browser mode */
      }
      try {
        const un = await onTransferProgress((e) => {
          useApp.getState().upsertTransfer(e);
          if (e.restarted) {
            toast.warning(translate("panel.restarted"));
          }
        });
        unlistens.push(un);
      } catch {
        /* browser mode */
      }
      try {
        const paths = await ipc.appPaths();
        useApp.getState().setAppPaths(paths);
        useApp.setState({ localPath: paths.downloadDir });
      } catch {
        // browser 模式或路径解析失败时回退到 home / 上次目录
        try {
          const home = await ipc.localHome();
          const saved = loadSettings().lastLocalPath;
          let localPath = home;
          if (saved) {
            try {
              await ipc.localList(saved);
              localPath = saved;
            } catch {
              // 保存的目录已失效时回退到 home
            }
          }
          useApp.setState({ localPath });
        } catch {
          /* browser mode */
        }
      }
    })();
    return () => {
      unlistens.forEach((u) => u());
    };
  }, []);

  // 连接中断的传输在会话重连后自动续传（用户主动暂停的任务保持暂停）。
  const resumeAttempts = useRef<Record<string, number>>({});
  const resumeInFlight = useRef(new Set<string>());
  useEffect(() => {
    for (const task of transfers) {
      if (task.status !== "interrupted") {
        delete resumeAttempts.current[task.id];
        continue;
      }
      if (!task.sessionId) continue;
      if (resumeInFlight.current.has(task.id)) continue;
      const tab = tabs.find(
        (candidate) =>
          candidate.sessionId === task.sessionId &&
          candidate.status === "connected" &&
          !!candidate.connectionId
      );
      if (!tab?.connectionId) continue;
      // 必须等到重连产生新的 connectionId，避免在已失效的旧连接上重试
      if (task.connectionId && task.connectionId === tab.connectionId) continue;
      const attempts = resumeAttempts.current[task.id] ?? 0;
      if (attempts >= 3) continue;
      resumeAttempts.current[task.id] = attempts + 1;
      resumeInFlight.current.add(task.id);
      ipc
        .transferResume(task.id, tab.connectionId)
        .catch((e) => console.warn("[transfer] auto resume failed", e))
        .finally(() => {
          window.setTimeout(() => resumeInFlight.current.delete(task.id), 2000);
        });
    }
  }, [tabs, transfers]);

  // 软件更新：启动后延迟自动检查（不打断首次交互），并监听下载进度 / 完成 / 失败事件
  useEffect(() => {
    const t = window.setTimeout(() => {
      void useUpdate.getState().autoCheck();
    }, 4000);
    const unlistens: (() => void)[] = [];
    (async () => {
      try {
        const un = await onUpdateDownloadProgress((e) => {
          useUpdate.getState().setProgress(e);
        });
        unlistens.push(un);
      } catch {
        /* browser mode */
      }
      try {
        const un = await onUpdateDownloadDone((e) => {
          const st = useUpdate.getState();
          st.setDownloadDone(e.path);
          // 下载完成后自动安装：macOS 替换 .app 并重启，Windows 启动 NSIS 覆盖安装
          void ipc.installUpdate(e.path).catch((err) => st.setDownloadError(String(err)));
        });
        unlistens.push(un);
      } catch {
        /* browser mode */
      }
      try {
        const un = await onUpdateDownloadError((e) => {
          useUpdate.getState().setDownloadError(e.error);
        });
        unlistens.push(un);
      } catch {
        /* browser mode */
      }
    })();
    return () => {
      window.clearTimeout(t);
      unlistens.forEach((u) => u());
    };
  }, []);

  // 关闭窗口 / 从程序坞或任务栏退出前，统一走二次确认，避免误触中断正在执行的任务。
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    (async () => {
      try {
        unlisten = await ipc.onAppCloseRequested(async () => {
          if (disposed || closePromptRef.current) return;
          closePromptRef.current = true;
          try {
            const state = useApp.getState();
            const activeSessions = state.tabs.filter(
              (tab) => tab.status === "connected" || tab.status === "connecting"
            ).length;
            const activeTransfers = state.transfers.filter(
              (task) => task.status === "running" || task.status === "paused"
            ).length;
            const confirmed = await confirmDialog({
              title: translate("app.closeConfirmTitle"),
              message:
                activeSessions || activeTransfers
                  ? translate("app.closeConfirmActive", {
                      s: activeSessions,
                      f: activeTransfers,
                    })
                  : translate("app.closeConfirmMsg"),
              confirmText: translate("app.closeConfirmAction"),
              cancelText: translate("common.cancel"),
              danger: true,
            });
            if (confirmed) await ipc.confirmExit();
          } catch (e) {
            toast.error(String(e));
          } finally {
            closePromptRef.current = false;
          }
        });
      } catch {
        /* browser mode */
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const hasTabs = tabs.length > 0;

  // 全局快捷键：macOS Cmd+key，Windows Ctrl+Shift+key，避免抢占终端控制键
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isAppShortcut(e, "k")) {
        e.preventDefault();
        useApp.getState().openPalette();
      } else if (isAppShortcut(e, "t")) {
        e.preventDefault();
        useApp.getState().openNewConnection();
      } else if (isAppShortcut(e, "d")) {
        e.preventDefault();
        const st = useApp.getState();
        const tab = st.tabs.find((t) => t.id === st.activeTabId);
        if (tab?.connectionId && tab.shellId) {
          void ipc.terminalDestroy(tab.connectionId, tab.shellId);
          void ipc.sessionDisconnect(tab.connectionId);
          st.updateTab(tab.id, {
            status: "disconnected",
            connectionId: undefined,
            shellId: undefined,
          });
        }
      } else if (isZoomShortcut(e, "=") || isZoomShortcut(e, "+")) {
        e.preventDefault();
        adjustFontSize(1);
      } else if (isZoomShortcut(e, "-")) {
        e.preventDefault();
        adjustFontSize(-1);
      } else if (isAppShortcut(e, "f")) {
        e.preventDefault();
        document.dispatchEvent(new CustomEvent("termix:search"));
      } else if (isAppShortcut(e, "l")) {
        e.preventDefault();
        useApp.getState().setCommandInputOpen(true);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);

  // 切回终端视图或切换标签时整屏重绘并恢复焦点：
  // 隐藏期间 xterm 的渲染缓存可能与容器尺寸脱节，重绘可避免行错位/重复；
  // 同时让键盘输入与历史命令（↑↓）立即可用
  useEffect(() => {
    if ((activity !== "terminal" && activity !== "sftp") || !activeTabId) return;
    const id = window.setTimeout(() => {
      terminalRegistry.refresh(activeTabId);
      terminalRegistry.focus(activeTabId);
    }, 30);
    return () => window.clearTimeout(id);
  }, [activity, activeTabId]);

  const renderMain = () => {
    // 终端与文件（原 SFTP）已整合为统一模块：SSH 终端窗口与底部输入框常驻，
    // 底部面板（文件）展示远程文件系统，替代原连接信息工具栏。
    // 终端工作区始终挂载：切换到监控/设置等其他模块时仅隐藏（display:none）而不卸载，
    // 避免 xterm 实例被销毁导致切回后 SSH 会话输出与状态丢失。
    const isTerm = activity === "terminal" || activity === "sftp";
    let activityView: ReactNode = null;
    if (activity === "groups") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <GroupsView />
        </Suspense>
      );
    } else if (activity === "overview") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <OverviewView />
        </Suspense>
      );
    } else if (activity === "files") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <SftpView />
        </Suspense>
      );
    } else if (activity === "forward") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <ForwardView />
        </Suspense>
      );
    } else if (activity === "snippets") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <SnippetsView />
        </Suspense>
      );
    } else if (activity === "monitor") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <MonitorView />
        </Suspense>
      );
    } else if (activity === "settings") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <SettingsView />
        </Suspense>
      );
    } else if (activity === "help") {
      activityView = (
        <Suspense fallback={<ViewLoading />}>
          <HelpView />
        </Suspense>
      );
    } else if (!isTerm) {
      activityView = <Placeholder id={activity} />;
    }

    const isSideDock = sftpPanelPosition !== "bottom";
    const bottomTerminalGrow = sftpCollapsed ? 1 : 1 - sftpRatio;
    const sideTerminalGrow = sftpCollapsed ? 1 : 1 - sftpSideRatio;
    const terminalGrow = !hasTabs
      ? 1
      : isSideDock
        ? sideTerminalGrow
        : bottomTerminalGrow;
    const terminalArea = (
      <>
        <EditorTabs />
        {hasTabs ? (
          <div
            className="workspace__main workspace__main--files"
            style={{ flexGrow: 1 }}
          >
            {tabs
              .filter((t) => !t.hidden)
              .map((tab) => {
                // 分屏 pane 标签（兼容历史数据）：主标签 + 其 pane 标签并排渲染
                const panes = tabs.filter((p) => p.splitOf === tab.id);
                const isActive = tab.id === activeTabId;
                if (panes.length === 0) {
                  return (
                    <div
                      key={tab.id}
                      className={
                        "workspace__terminal-slot" + (isActive ? " is-active" : "")
                      }
                    >
                      <TerminalView tab={tab} />
                    </div>
                  );
                }
                return (
                  <div
                    key={tab.id}
                    className={
                      "workspace__terminal-slot" + (isActive ? " is-active" : "")
                    }
                  >
                    <div className="workspace__split">
                      <div className="workspace__split-pane">
                        <TerminalView tab={tab} />
                      </div>
                      {panes.map((p) => (
                        <div className="workspace__split-pane" key={p.id}>
                          <TerminalView tab={p} />
                        </div>
                      ))}
                    </div>
                  </div>
                );
              })}
          </div>
        ) : isTerm ? (
          activity === "sftp" ? (
            <Suspense fallback={<ViewLoading />}>
              <SftpView />
            </Suspense>
          ) : (
            <TerminalHome />
          )
        ) : null}
        {hasTabs && <CommandInput />}
      </>
    );

    const sftpResizer = hasTabs && !sftpCollapsed ? (
      <div
        key="sftp-resizer"
        className={
          "workspace__panel-resizer" +
          (isSideDock ? " workspace__panel-resizer--vertical" : "")
        }
        role="separator"
        aria-orientation={isSideDock ? "vertical" : "horizontal"}
        aria-label={t("app.resizePanel")}
        tabIndex={0}
        aria-valuenow={Math.round((isSideDock ? sftpSideRatio : sftpRatio) * 100)}
        aria-valuemin={18}
        aria-valuemax={isSideDock ? 65 : 78}
        onPointerDown={startSftpResize}
        onPointerMove={moveSftpResize}
        onPointerUp={endSftpResize}
        onPointerCancel={endSftpResize}
        onLostPointerCapture={endSftpResize}
        onKeyDown={(e) => {
          if (!isSideDock) {
            if (e.key === "ArrowUp") {
              e.preventDefault();
              adjustSftpRatio(0.02);
            } else if (e.key === "ArrowDown") {
              e.preventDefault();
              adjustSftpRatio(-0.02);
            }
            return;
          }
          const growKey =
            sftpPanelPosition === "left" ? "ArrowRight" : "ArrowLeft";
          const shrinkKey =
            sftpPanelPosition === "left" ? "ArrowLeft" : "ArrowRight";
          if (e.key === growKey) {
            e.preventDefault();
            adjustSftpSideRatio(0.02);
          } else if (e.key === shrinkKey) {
            e.preventDefault();
            adjustSftpSideRatio(-0.02);
          }
        }}
      />
    ) : null;

    const sftpPanel = hasTabs ? (
      <div
        key="sftp-panel"
        className={
          "workspace__sftp" +
          (isSideDock ? " workspace__sftp--side" : "") +
          (sftpCollapsed
            ? isSideDock
              ? " workspace__sftp--collapsed-side"
              : " workspace__sftp--collapsed"
            : "")
        }
        style={
          sftpCollapsed
            ? undefined
            : {
                flexGrow: isSideDock ? sftpSideRatio : sftpRatio,
                flexShrink: 1,
                flexBasis: 0,
              }
        }
      >
        <Suspense fallback={<ViewLoading />}>
          <SftpView />
        </Suspense>
      </div>
    ) : null;

    return (
      <>
        <div
          ref={stackRef}
          className={
            "workspace__terminal-stack" +
            (isTerm ? "" : " is-hidden") +
            (hasTabs ? " has-tabs" : "") +
            (panelResizing ? " is-panel-resizing" : "") +
            " is-sftp-dock-" +
            sftpPanelPosition
          }
        >
          <div className="workspace__dock-layout">
            <div
              key="terminal"
              className={
                "workspace__dock-terminal" + (hasTabs ? " has-tabs" : "")
              }
              style={{
                flexGrow: terminalGrow,
                flexShrink: 1,
                flexBasis: 0,
              }}
            >
              {terminalArea}
            </div>
            {sftpResizer}
            {sftpPanel}
          </div>
        </div>
        {!isTerm && (
          <div className="workspace__activity" key={activity}>
            {activityView}
          </div>
        )}
      </>
    );
  };

  const agentVisible =
    inspectorOpen &&
    inspectorMode === "agent" &&
    activity !== "settings" && activity !== "help";
  const agentResizer = (
    <div
      className="workspace-agent-resizer is-vertical"
      role="separator"
      aria-orientation="vertical"
      aria-label={t("agent.dock")}
      aria-valuenow={Math.round(visibleAgentRatio * 100)}
      aria-valuemin={15}
      aria-valuemax={65}
      tabIndex={0}
      onPointerDown={startAgentResize}
      onPointerMove={moveAgentResize}
      onPointerUp={endAgentResize}
      onPointerCancel={endAgentResize}
      onLostPointerCapture={endAgentResize}
      onDoubleClick={resetAgentRatio}
      onKeyDown={(e) => {
        if (e.key === "ArrowLeft") {
          e.preventDefault();
          adjustAgentRatio(0.02);
        } else if (e.key === "ArrowRight") {
          e.preventDefault();
          adjustAgentRatio(-0.02);
        }
      }}
    />
  );

  const agentLayoutStyle = {
    "--agent-ratio": String(visibleAgentRatio),
  } as CSSProperties;

  const handleToggleAgent = () => {
    if (activity === "settings" || activity === "help") {
      useApp.getState().setActivity("terminal");
    }
    if (inspectorOpen && inspectorMode === "agent") {
      setInspectorOpen(false);
      useApp.getState().setAgentPanelOpen(false);
      return;
    }
    setInspectorOpen(true);
    setInspectorMode("agent");
    useApp.getState().setAgentPanelOpen(true);
  };

  const toggleHostInspector = () => {
    if (activity === "settings" || activity === "help") {
      useApp.getState().setActivity("terminal");
    }
    if (inspectorOpen && inspectorMode === "host") {
      setInspectorOpen(false);
      return;
    }
    setInspectorMode("host");
    useApp.getState().setAgentPanelOpen(false);
    setInspectorOpen(true);
  };

  const openHostInspector = () => {
    if (activity === "settings" || activity === "help") {
      useApp.getState().setActivity("terminal");
    }
    setInspectorMode("host");
    useApp.getState().setAgentPanelOpen(false);
    setInspectorOpen(true);
  };

  const quickSettings = quickSettingsOpen ? (
    <>
      <div
        className="quick-settings__backdrop"
        onClick={() => setQuickSettingsOpen(false)}
      />
      <div
        className="quick-settings"
        role="dialog"
        aria-label={t("quick.title")}
      >
        <div className="quick-settings__head">
          <strong>{t("quick.title")}</strong>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            aria-label={t("common.close")}
            onClick={() => setQuickSettingsOpen(false)}
          >
            <Icon name="x" size={13} />
          </button>
        </div>
        <div className="quick-settings__row">
          <small>{t("quick.appearance")}</small>
          <div className="quick-settings__seg">
            {(["light", "dark"] as const).map((m) => (
              <button
                key={m}
                type="button"
                className={quickTheme === m ? "is-active" : ""}
                onClick={() => {
                  saveSettings({ ...loadSettings(), theme: m });
                  setQuickTheme(m);
                }}
              >
                <Icon name={m === "light" ? "sun" : "moon"} size={12} />
                {m === "light" ? t("st.theme.light") : t("st.theme.dark")}
              </button>
            ))}
          </div>
        </div>
        <div className="quick-settings__row">
          <small>{t("quick.fontSize")}</small>
          <div className="quick-settings__seg">
            {(
              [
                ["quick.small", 12],
                ["quick.medium", 13],
                ["quick.large", 14],
              ] as const
            ).map(([key, size]) => (
              <button
                key={size}
                type="button"
                className={quickFont === size ? "is-active" : ""}
                onClick={() => {
                  saveSettings({ ...loadSettings(), fontSize: size });
                  setQuickFont(size);
                }}
              >
                {t(key)}
              </button>
            ))}
          </div>
        </div>
        <div className="quick-settings__row">
          <small>{t("quick.refresh")}</small>
          <div className="quick-settings__seg">
            {[1000, 2000, 5000].map((ms) => (
              <button
                key={ms}
                type="button"
                className={quickRefresh === ms ? "is-active" : ""}
                onClick={() => {
                  saveSettings({ ...loadSettings(), monitorInterval: ms });
                  setQuickRefresh(ms);
                }}
              >
                {t("quick.seconds", { n: ms / 1000 })}
              </button>
            ))}
          </div>
        </div>
        <div className="quick-settings__foot">
          <button
            className="link-btn"
            type="button"
            onClick={() => {
              setQuickSettingsOpen(false);
              useApp.getState().setActivity("settings");
            }}
          >
            {t("quick.more")}
          </button>
        </div>
      </div>
    </>
  ) : null;

  return (
    <div className={windowMaximized ? "app is-maximized" : "app"}>
      <div className="app__body">
        <div className="app__main-row">
          <ActivityRail
            agentActive={agentVisible}
            onToggleAgent={handleToggleAgent}
            onOpenQuickSettings={() => setQuickSettingsOpen((v) => !v)}
          />
          <div
            className={
              "app-sidebar" + (sidebarCollapsed ? " is-collapsed" : "")
            }
            aria-hidden={sidebarCollapsed}
          >
            <SessionSidebar />
          </div>
          <div className="workspace-shell">
            <div
              ref={agentLayoutRef}
              className={
                "workspace-agent-layout is-dock-right" +
                (inspectorOpen ? "" : " is-inspector-collapsed") +
                (agentVisible ? " is-agent-open" : "") +
                (agentResizing ? " is-agent-resizing" : "")
              }
              style={agentLayoutStyle}
            >
              <div className="workspace-main-column">
                <TitleBar
                  hostInspectorOpen={inspectorOpen && inspectorMode === "host"}
                  onToggleHostInspector={toggleHostInspector}
                />
                <div className="workspace">
                  {renderMain()}
                  {quickSettings}
                </div>
                <StatusBar
                  hostOpen={inspectorOpen && inspectorMode === "host"}
                  onToggleHostInspector={toggleHostInspector}
                  onShowHostInspector={openHostInspector}
                />
                <TransferWindow />
              </div>
              {inspectorOpen && agentResizer}
              <div
                className={
                  "inspector-column" + (agentVisible ? " is-agent" : "")
                }
              >
                <RightInspector />
                <AgentPanel visible={agentVisible} />
              </div>
            </div>
          </div>
        </div>
      </div>
      <CommandPalette />
      <NewConnectionDialog />
      <UpdateDialog />
      <FeedbackHost />
      <AuthPromptHost />
      <GlobalTooltip />
    </div>
  );
}
