import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { isWindowsPlatform } from "../lib/windowControls";
import {
  appShortcutKey,
  copyShortcutKey,
  pasteShortcutKey,
  shortcutDisplayLabel,
} from "../lib/shortcuts";
import { ipc, onConnectionStatus, HISTORY_CHANGED_EVENT } from "../lib/ipc";
import {
  ensureTerminalOutputReady,
  subscribeTerminalOutput,
} from "../lib/terminalOutput";
import { highlightPrompt } from "../lib/terminalPrompt";
import { terminalRegistry } from "../lib/terminalRegistry";
import { confirmDialog } from "../store/feedback";
import { loadSettings, SETTINGS_CHANGE_EVENT } from "../lib/settings";
import { useClampedMenuPosition } from "../lib/contextMenu";
import { broadcastTargets } from "../lib/terminalBroadcast";
import {
  noteTerminalOutput,
  scheduleRemoteCommandSync,
} from "../lib/shellCommand";
import { extractCdFromLine } from "../lib/cdPath";
import {
  createTerminalCommandTracker,
  pastedTextExecutes,
} from "../lib/terminalCommand";
import { backendError, useT } from "../lib/i18n";
import type { Tab } from "../types";

/** 正在建立连接的标签集合：防止同一标签并发发起多次 SSH 连接 */
const connectingTabs = new Set<string>();

const TERMINAL_THEME = {
  background: "#0c0c0c",
  foreground: "#e6edf3",
  selectionForeground: "#ffffff",
  cursor: "#56d364",
  cursorAccent: "#0c0c0c",
  selectionBackground: "rgba(88,166,255,0.32)",
  // 纯黑与背景同色时，ANSI black（TUI 里的暗色文字）会直接消失，
  // 抬到 #161b22 保留层次
  black: "#161b22",
  red: "#ff7b72",
  green: "#46d160",
  yellow: "#e3b341",
  blue: "#79c0ff",
  magenta: "#d2a8ff",
  cyan: "#56d4dd",
  white: "#e6edf3",
  brightBlack: "#8b949e",
  brightRed: "#ffa198",
  brightGreen: "#7ee787",
  brightYellow: "#f2cc60",
  brightBlue: "#a5d6ff",
  brightMagenta: "#d2a8ff",
  brightCyan: "#76e3ea",
  brightWhite: "#ffffff",
};

// Windows 缺少 SF Mono/Menlo 时会回退到 Courier New，波浪号会偏上且笔画偏细；
// 优先使用 JetBrains Mono / Cascadia，再退到系统自带的 Consolas。
const TERMINAL_FONT_WINDOWS =
  '"JetBrains Mono", "Cascadia Mono", "Cascadia Code", Consolas, "Courier New", monospace';
const TERMINAL_FONT_MAC =
  '"JetBrains Mono", "SF Mono", Menlo, Monaco, monospace';

// 与 VS Code 终端默认值一致：远端 LS_COLORS 常用深蓝（#0000EE，对比度仅 2.08:1），
// 在深色底上几乎看不清。xterm 会按此下限自动提亮，保证文件名等输出可读。
const MINIMUM_CONTRAST_RATIO = 4.5;

// 终端内搜索配色：普通命中用品牌绿，当前命中用蓝，避免与选区颜色混淆。
// decorations 的底色只接受 #RRGGBB，不能用 rgba。
const TERMINAL_SEARCH_OPTIONS = {
  caseSensitive: false,
  decorations: {
    matchBackground: "#2b6a3c",
    matchBorder: "#3fb950",
    matchOverviewRuler: "#3fb950",
    activeMatchBackground: "#1f4f7d",
    activeMatchBorder: "#79c0ff",
    activeMatchColorOverviewRuler: "#79c0ff",
  },
} as const;

async function readClipboardText(): Promise<string> {
  if ("__TAURI_INTERNALS__" in window) {
    return ipc.clipboardReadText();
  }
  return navigator.clipboard.readText();
}

export function TerminalView({ tab }: { tab: Tab }) {
  const tr = useT();
  const containerRef = useRef<HTMLDivElement>(null);
  const ctxMenuRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const tabRef = useRef<Tab>(tab);
  const activeShellIdRef = useRef<string | null>(tab.shellId ?? null);
  const connectRef = useRef<(() => void) | null>(null);
  const reconnectMountedRef = useRef(false);
  const hasSelectionRef = useRef(false);
  const [retryKey, setRetryKey] = useState(0);
  const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number } | null>(null);
  const ctxMenuPosition = useClampedMenuPosition(ctxMenu, ctxMenuRef);
  // 终端内搜索：浮层固定在终端右上角，不占用 SFTP 面板空间
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchResult, setSearchResult] = useState({ index: -1, count: 0 });
  const searchInputRef = useRef<HTMLInputElement>(null);

  const updateTab = useApp((s) => s.updateTab);
  // 重连请求计数：标题栏/命令栏重连按钮触发后递增，仅重建 SSH 连接并保留终端历史
  const reconnectNonce = useApp((s) => s.reconnectNonce[tab.id] ?? 0);

  // 始终保持 tabRef 指向最新的 tab
  tabRef.current = tab;
  activeShellIdRef.current = tab.shellId ?? null;

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    let cancelled = false;
    const unlisteners: UnlistenFn[] = [];
    let ro: ResizeObserver | null = null;
    let resizeTimer: number | undefined;
    let prefs = loadSettings();

    const windows = isWindowsPlatform();
    const terminal = new Terminal({
      fontFamily: windows ? TERMINAL_FONT_WINDOWS : TERMINAL_FONT_MAC,
      fontSize: Math.max(12, prefs.fontSize),
      fontWeight: windows ? 600 : 500,
      fontWeightBold: 700,
      lineHeight: 1.5,
      // JetBrains Mono 下 "]#" 两个紧邻字形会贴合；xterm 按设备像素取整，
      // 需 1.5px 才能在 Retina 屏上仍留出约 1px 的可见间隙。
      letterSpacing: 1.5,
      cursorBlink: true,
      cursorStyle: prefs.cursorStyle,
      cursorInactiveStyle: "block",
      scrollback: prefs.scrollback,
      theme: TERMINAL_THEME,
      minimumContrastRatio: MINIMUM_CONTRAST_RATIO,
      allowProposedApi: true,
    });
    const fitAddon = new FitAddon();
    terminal.loadAddon(fitAddon);
    const searchAddon = new SearchAddon();
    terminal.loadAddon(searchAddon);
    terminal.open(container);
    termRef.current = terminal;
    fitRef.current = fitAddon;
    terminalRegistry.set(tab.id, terminal);
    terminalRegistry.setSearch(tab.id, searchAddon);

    try {
      fitAddon.fit();
    } catch {
      // 容器可能尚未布局，忽略
    }
    // JetBrains Mono 是异步加载的 Web 字体，加载完成后字高可能变化；
    // 重新 fit 一次，避免底部最后一行被裁切。
    void document.fonts?.ready.then(() => {
      if (cancelled) return;
      try {
        fitAddon.fit();
        terminal.refresh(0, Math.max(0, terminal.rows - 1));
      } catch {
        /* ignore */
      }
    });
    // 进入终端视图时立即聚焦，恢复键盘输入（切换自 SFTP 等模块后无需手动点击）
    terminal.focus();

    const writeClipboardText = async (text: string) => {
      const current = tabRef.current;
      if (!current.connectionId || !current.shellId) return;
      try {
        const runNow = pastedTextExecutes(text);
        // 无换行的粘贴只写入输入缓冲；cwd 同步必须等用户回车后由 onData 跟踪触发。
        await ipc.terminalWrite(current.connectionId, current.shellId, text);
        if (runNow) {
          scheduleRemoteCommandSync(text, current.connectionId, current.shellId);
        }
      } catch (e) {
        console.error("terminal clipboard write failed:", e);
      }
    };
    const copySelection = async () => {
      const selection = terminal.getSelection();
      if (!selection) return;
      try {
        await navigator.clipboard.writeText(selection);
      } catch (e) {
        console.error("terminal copy failed:", e);
      }
      terminal.focus();
    };
    const pasteClipboard = async () => {
      let text = "";
      try {
        text = await readClipboardText();
      } catch (e) {
        console.error("terminal paste read failed:", e);
        return;
      }
      if (!text) return;
      await writeClipboardText(text);
      terminal.focus();
    };
    // 终端内复制/粘贴：macOS 只用 Cmd+C/V，Windows 只用 Ctrl+C/V（含 Ctrl+Shift+C/V）
    const mac = !windows;
    terminal.attachCustomKeyEventHandler((event) => {
      if (event.type !== "keydown") return true;
      const mod = mac ? event.metaKey : event.ctrlKey;
      if (!mod || event.altKey) return true;
      if (mac && event.ctrlKey) return true;
      if (!mac && event.metaKey) return true;
      const key = event.key.toLowerCase();
      if (key === "c" && terminal.hasSelection()) {
        event.preventDefault();
        void copySelection();
        return false;
      }
      if (key === "v") {
        event.preventDefault();
        void pasteClipboard();
        return false;
      }
      return true;
    });

    // SSH 会在任意字节处切包，提示符可能被拆成多段到达；
    // 按 ~1 帧合并后再高亮，避免提示符因分片匹配失败而回落成默认白色。
    let pendingOutput = "";
    let outputTimer: number | undefined;
    const flushOutput = () => {
      outputTimer = undefined;
      if (!pendingOutput) return;
      const chunk = pendingOutput;
      pendingOutput = "";
      const shellId = tabRef.current.shellId;
      if (shellId) noteTerminalOutput(shellId, chunk);
      if (!cancelled) terminal.write(highlightPrompt(chunk));
    };

    // 订阅终端输出：共享订阅按 tabId 分发，避免每个标签都处理全量事件
    unlisteners.push(
      subscribeTerminalOutput(tab.id, (e) => {
        if (cancelled) return;
        pendingOutput += e.data;
        if (outputTimer === undefined) {
          outputTimer = window.setTimeout(flushOutput, 16);
        }
      })
    );

    // 订阅连接状态：被动断开后不自动重连，等待用户手动重连
    onConnectionStatus((e) => {
      if (e.tabId !== tab.id || e.status !== "closed" || cancelled) return;
      // 忽略旧 shell 延迟到达的关闭事件，避免重连后的新连接被误标为断开。
      if (!activeShellIdRef.current || e.shellId !== activeShellIdRef.current) {
        return;
      }
      activeShellIdRef.current = null;
      // 先落盘缓冲输出，保证提示符等残留内容出现在断开提示之前
      flushOutput();
      if (tabRef.current.status !== "disconnected") {
        terminal.write(`\r\n\x1b[33m${tr("term.disconnectedHint")}\x1b[0m\r\n`);
      }
      updateTab(tab.id, {
        status: "disconnected",
        connectionId: undefined,
        shellId: undefined,
      });
    }).then((un) => {
      if (cancelled) un();
      else unlisteners.push(un);
    });

    // 用户输入回传后端；同时跟踪当前命令行，回车时写入历史，
    // 使终端直接输入的命令与底部输入框/历史按钮共用同一份历史（双向同步）
    const bufferCommand = (): string | null => {
      try {
        const buf = terminal.buffer.active;
        const line = buf.getLine(buf.baseY + buf.cursorY);
        if (!line) return null;
        const raw = line.translateToString(true).trim();
        // 匹配常见 shell 提示符如 "# ", "$ ", "> ", "% ", "]# ", "]$ " 之后的内容
        const m = raw.match(/(?:[#$%>]|\]#|\]\$)\s+(.+)$/);
        if (m && m[1].trim()) return m[1].trim();
        // 自定义提示符（如 ➜）没有常见结尾符号时，专门提取 cd/pushd
        return extractCdFromLine(raw);
      } catch {
        return null;
      }
    };
    const commandTracker = createTerminalCommandTracker();
    const dataDisp = terminal.onData((data) => {
      const t = tabRef.current;
      const commands = commandTracker.feed(data, bufferCommand);
      for (const cmd of commands) {
        if (t.sessionId) {
          ipc.historyAdd(t.sessionId, cmd).catch(() => {});
          document.dispatchEvent(new CustomEvent(HISTORY_CHANGED_EVENT, { bubbles: true }));
        }
        // cd/pushd 等命令会改变 shell CWD，让底部文件面板跟随终端。
        if (t.connectionId && t.shellId) {
          scheduleRemoteCommandSync(cmd, t.connectionId, t.shellId);
        }
      }
      if (t.connectionId && t.shellId) {
        ipc.terminalWrite(t.connectionId, t.shellId, data);
      }
      // 同步输入：开启后把同一份输入写到其他已连接标签（含分屏），
      // 各目标独立发送、互不等待，某一路失败不影响其他路
      if (useApp.getState().broadcastInput) {
        const targets = broadcastTargets(useApp.getState().tabs, tab.id);
        for (const target of targets) {
          ipc.terminalWrite(target.connectionId, target.shellId, data).catch(() => {});
        }
      }
    });

    // 记录最近聚焦的终端（分屏 pane 无法被激活，搜索等操作以此为目标）
    const onContainerDown = () => terminalRegistry.setFocus(tab.id);
    const onContainerFocusIn = () => terminalRegistry.setFocus(tab.id);
    const onNativeContextMenu = (event: MouseEvent) => {
      event.preventDefault();
      event.stopPropagation();
      setCtxMenu({
        x: event.clientX,
        y: event.clientY,
      });
    };
    container.addEventListener("pointerdown", onContainerDown);
    container.addEventListener("focusin", onContainerFocusIn);
    container.addEventListener("contextmenu", onNativeContextMenu, true);

    // 跟踪选中状态，供右键菜单判断"复制"是否可用
    const selDisp = terminal.onSelectionChange(() => {
      hasSelectionRef.current = terminal.hasSelection();
    });

    // 统一 fit 入口：容器尺寸、命令输入条开合、文件面板收起都会改变可视高度。
    // fit 后只有在原本贴底时才回底，避免打断用户向上翻看的历史位置。
    const fitTerminal = () => {
      if (cancelled) return;
      if (container.offsetWidth === 0 || container.offsetHeight === 0) return;
      try {
        const active = terminal.buffer.active;
        const atBottom = active.viewportY >= active.baseY;
        fitAddon.fit();
        const t = tabRef.current;
        if (t.connectionId && t.shellId && terminal.cols > 0 && terminal.rows > 0) {
          ipc.terminalResize(t.connectionId, t.shellId, terminal.cols, terminal.rows);
        }
        if (atBottom) terminal.scrollToBottom();
      } catch {
        // 布局尚未稳定时 fit 可能抛错，下一次布局事件会再次触发
      }
    };

    // 容器尺寸变化
    ro = new ResizeObserver(() => {
      if (cancelled) return;
      // 隐藏的 tab 容器尺寸为 0，跳过 fit 避免破坏终端尺寸
      if (container.offsetWidth === 0 || container.offsetHeight === 0) return;
      window.clearTimeout(resizeTimer);
      // 面板折叠/窗口拖动会连续触发尺寸变化，等布局稳定后只 fit 一次
      resizeTimer = window.setTimeout(fitTerminal, 80);
    });
    ro.observe(container);

    // 命令输入条开合 / 文件面板收起会立刻改变布局，
    // ResizeObserver 的防抖可能被后续布局事件重置，这里补一次兜底 fit。
    const unsubLayout = useApp.subscribe((state, prev) => {
      if (
        state.commandInputOpen !== prev.commandInputOpen ||
        state.sftpCollapsed !== prev.sftpCollapsed
      ) {
        window.clearTimeout(resizeTimer);
        resizeTimer = window.setTimeout(fitTerminal, 200);
      }
    });

    const onSettingsChange = () => {
      const next = loadSettings();
      if (
        next.fontSize === prefs.fontSize &&
        next.scrollback === prefs.scrollback &&
        next.cursorStyle === prefs.cursorStyle
      ) {
        return;
      }
      prefs = next;
      terminal.options.fontSize = Math.max(12, next.fontSize);
      terminal.options.scrollback = next.scrollback;
      terminal.options.cursorStyle = next.cursorStyle;
      window.clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(fitTerminal, 50);
    };
    window.addEventListener(SETTINGS_CHANGE_EVENT, onSettingsChange);

    // 连接流程（仅未连接时；同标签并发连接保护）
    const connect = async () => {
      const current = tabRef.current;
      if (current.connectionId) return;
      if (connectingTabs.has(tab.id)) return;
      connectingTabs.add(tab.id);
      updateTab(tab.id, { status: "connecting", error: undefined });
      terminal.write("Connecting to host...\r\n");
      try {
        // 必须先等 Tauri 的 terminal-output 监听注册完成，再创建远端 shell，
        // 否则连接很快时首屏提示符会早于监听到达而被丢弃（终端空白只有光标）。
        await ensureTerminalOutputReady();
        if (cancelled) return;
        try {
          fitAddon.fit();
        } catch {
          /* 布局尚未稳定时忽略 */
        }
        const cols = Math.max(20, terminal.cols || 80);
        const rows = Math.max(5, terminal.rows || 24);
        const { connectionId: connId, shellId } = await ipc.sessionConnectTerminal(
          tab.sessionId,
          tab.id,
          cols,
          rows
        );
        if (cancelled) {
          // 已卸载，清理这条连接和 shell
          try {
            await ipc.terminalDestroy(connId, shellId);
          } catch {
            // ignore
          }
          return;
        }
        updateTab(tab.id, {
          connectionId: connId,
          shellId,
          status: "connected",
        });
        activeShellIdRef.current = shellId;
        void useApp.getState().loadSessions();
      } catch (e) {
        if (cancelled) return;
        const msg = String(e);
        const session = useApp
          .getState()
          .sessions.find((s) => s.id === tab.sessionId);

        // 首次连接：主机密钥未信任，请求用户确认指纹后重试
        const unverified = msg.match(/^HOST_KEY_UNVERIFIED:(.+)$/);
        if (unverified && session) {
          const fingerprint = unverified[1];
          const ok = await confirmDialog({
            title: tr("term.hostKeyTitle"),
            message: tr("term.hostKeyMsg", {
              host: session.host,
              port: session.port,
              fp: fingerprint,
            }),
            confirmText: tr("term.trustConnect"),
          });
          if (ok) {
            try {
              await ipc.hostKeyAccept(session.host, session.port, fingerprint);
              connectingTabs.delete(tab.id);
              void connect();
            } catch (e2) {
              updateTab(tab.id, {
                status: "error",
                error: tr("term.saveHostKeyFailed", { e: String(e2) }),
              });
            }
            return;
          }
          updateTab(tab.id, {
            status: "error",
            error: tr("term.cancelledNoTrust"),
          });
          return;
        }

        // 主机密钥变更：可能中间人攻击，需二次确认才允许覆盖信任
        const changed = msg.match(/^HOST_KEY_CHANGED:(.+):(.+)$/);
        if (changed && session) {
          updateTab(tab.id, { status: "error", error: tr("term.hostKeyChangedBlocked") });
          const warn = await confirmDialog({
            title: tr("term.hostKeyWarnTitle"),
            message: tr("term.hostKeyWarnMsg", {
              host: session.host,
              port: session.port,
              cur: changed[1],
              prev: changed[2],
            }),
            confirmText: tr("term.continueCheck"),
            danger: true,
          });
          if (warn) {
            const sure = await confirmDialog({
              title: tr("term.confirmAgain"),
              message: tr("term.trustReconnectMsg"),
              confirmText: tr("term.trustReconnect"),
              danger: true,
            });
            if (sure) {
              try {
                await ipc.hostKeyAccept(session.host, session.port, changed[1]);
                connectingTabs.delete(tab.id);
                void connect();
                return;
              } catch (e2) {
                updateTab(tab.id, { status: "error", error: String(e2) });
                return;
              }
            }
          }
          terminal.write(tr("term.hostKeyMismatch"));
          return;
        }

        const errText = backendError(String(e));
        updateTab(tab.id, { status: "error", error: errText });
        terminal.write("Error: " + errText + "\r\n");
      } finally {
        connectingTabs.delete(tab.id);
      }
    };
    connectRef.current = connect;
    void connect();

    return () => {
      cancelled = true;
      connectRef.current = null;
      dataDisp.dispose();
      container.removeEventListener("pointerdown", onContainerDown);
      container.removeEventListener("focusin", onContainerFocusIn);
      container.removeEventListener("contextmenu", onNativeContextMenu, true);
      window.removeEventListener(SETTINGS_CHANGE_EVENT, onSettingsChange);
      selDisp.dispose();
      unlisteners.forEach((un) => un());
      unsubLayout();
      window.clearTimeout(resizeTimer);
      window.clearTimeout(outputTimer);
      if (ro) ro.disconnect();
      // 仅销毁终端；连接断开由 EditorTabs / 文件面板「断开」负责
      const t = tabRef.current;
      if (t.connectionId && t.shellId) {
        ipc.terminalDestroy(t.connectionId, t.shellId).catch(() => {});
      }
      terminal.dispose();
      termRef.current = null;
      fitRef.current = null;
      terminalRegistry.remove(tab.id);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab.id]);

  // 重连/重试只重新建立 SSH 连接，不重建 xterm，从而保留断线前的滚动历史。
  useEffect(() => {
    if (!reconnectMountedRef.current) {
      reconnectMountedRef.current = true;
      return;
    }
    connectRef.current?.();
  }, [retryKey, reconnectNonce]);

  // 搜索入口：只由当前聚焦/激活的终端响应，避免多标签同时弹出
  useEffect(() => {
    const onSearch = () => {
      const target = terminalRegistry.getFocus() ?? useApp.getState().activeTabId;
      if (!target || target !== tab.id) return;
      setSearchOpen(true);
    };
    document.addEventListener("termix:search", onSearch);
    return () => document.removeEventListener("termix:search", onSearch);
  }, [tab.id]);

  useEffect(() => {
    if (!searchOpen) return;
    const frame = window.requestAnimationFrame(() => {
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    });
    return () => window.cancelAnimationFrame(frame);
  }, [searchOpen]);

  useEffect(() => {
    const addon = terminalRegistry.getSearch(tab.id);
    if (!addon) return;
    const sub = addon.onDidChangeResults((e) =>
      setSearchResult({ index: e.resultIndex, count: e.resultCount })
    );
    return () => sub.dispose();
  }, [tab.id]);

  const handleRetry = () => {
    updateTab(tab.id, {
      status: "connecting",
      connectionId: undefined,
      shellId: undefined,
      error: undefined,
    });
    setRetryKey((k) => k + 1);
  };

  // ---- 右键菜单 ----
  const sendText = async (text: string) => {
    const cur = tabRef.current;
    if (!cur.connectionId || !cur.shellId) return;
    try {
      const runNow = pastedTextExecutes(text);
      // 右键粘贴同理：不能因为面板里出现了 cd 命令就提前切换 SFTP 目录。
      await ipc.terminalWrite(cur.connectionId, cur.shellId, text);
      if (runNow) {
        scheduleRemoteCommandSync(text, cur.connectionId, cur.shellId);
      }
      const trimmed = text.trim();
      if (trimmed && cur.sessionId && text.includes("\n") && !trimmed.includes("\n")) {
        ipc.historyAdd(cur.sessionId, trimmed).catch(() => {});
        document.dispatchEvent(new CustomEvent(HISTORY_CHANGED_EVENT, { bubbles: true }));
      }
    } catch (e) {
      console.error("terminal write failed:", e);
    }
  };

  const closeCtxMenu = () => setCtxMenu(null);

  const handleCopy = async () => {
    const t = termRef.current;
    const sel = t ? t.getSelection() : "";
    if (sel) {
      try {
        await navigator.clipboard.writeText(sel);
      } catch (e) {
        console.error("copy failed:", e);
      }
    }
    closeCtxMenu();
    t?.focus();
  };

  const handlePaste = async () => {
    const t = termRef.current;
    closeCtxMenu();
    t?.focus();
    let text = "";
    try {
      text = await readClipboardText();
    } catch (e) {
      console.error("read clipboard failed:", e);
      return;
    }
    if (!text) return;
    void sendText(text);
  };

  const handleClear = () => {
    const t = termRef.current;
    if (t) {
      t.clear();
      t.clearSelection();
      t.focus();
    }
    closeCtxMenu();
  };

  // 查找：复用工具栏的终端内搜索（应用搜索快捷键同一入口）
  const handleFind = () => {
    closeCtxMenu();
    document.dispatchEvent(new CustomEvent("termix:search"));
  };

  const closeSearch = () => {
    terminalRegistry.getSearch(tab.id)?.clearDecorations();
    setSearchOpen(false);
    setSearchQuery("");
    setSearchResult({ index: -1, count: 0 });
    terminalRegistry.focus(tab.id);
  };

  const runSearch = (dir: "next" | "prev") => {
    const addon = terminalRegistry.getSearch(tab.id);
    if (!addon || !searchQuery) return;
    if (dir === "next") addon.findNext(searchQuery, TERMINAL_SEARCH_OPTIONS);
    else addon.findPrevious(searchQuery, TERMINAL_SEARCH_OPTIONS);
  };

  const updateSearchQuery = (value: string) => {
    setSearchQuery(value);
    const addon = terminalRegistry.getSearch(tab.id);
    if (!addon) return;
    if (!value) {
      addon.clearDecorations();
      setSearchResult({ index: -1, count: 0 });
      return;
    }
    addon.findNext(value, TERMINAL_SEARCH_OPTIONS);
  };

  // 分屏 pane 关闭按钮：销毁连接并关闭该 pane 标签
  const closePane = async () => {
    const t = tabRef.current;
    try {
      if (t.connectionId && t.shellId) {
        await ipc.terminalDestroy(t.connectionId, t.shellId);
      }
      if (t.connectionId) {
        await ipc.sessionDisconnect(t.connectionId);
      }
    } catch {
      // 忽略关闭时的错误
    }
    useApp.getState().closeTab(t.id);
  };

  return (
    <div className="terminal-view">
      <div
        className="terminal-view__container"
        ref={containerRef}
      />
      {searchOpen && (
        <div className="terminal-search" role="search">
          <Icon name="search" size={13} />
          <input
            ref={searchInputRef}
            className="terminal-search__input"
            value={searchQuery}
            placeholder={tr("sftp.searchPh")}
            spellCheck={false}
            onChange={(e) => updateSearchQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                runSearch(e.shiftKey ? "prev" : "next");
              } else if (e.key === "Escape") {
                e.preventDefault();
                closeSearch();
              }
            }}
          />
          {searchResult.count > 0 && (
            <span className="terminal-search__count">
              {searchResult.index + 1}/{searchResult.count}
            </span>
          )}
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            title={tr("sftp.prev")}
            onClick={() => {
              runSearch("prev");
              searchInputRef.current?.focus();
            }}
          >
            <Icon name="chevron-up" size={13} />
          </button>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            title={tr("sftp.next")}
            onClick={() => {
              runSearch("next");
              searchInputRef.current?.focus();
            }}
          >
            <Icon name="chevron-down" size={13} />
          </button>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            title={tr("common.close")}
            onClick={closeSearch}
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      )}
      {tab.hidden && (
        <button
          type="button"
          className="terminal-view__close-pane"
          title={tr("term.closeSplit")}
          onClick={() => void closePane()}
        >
          <Icon name="x" size={12} />
        </button>
      )}
      {ctxMenu &&
        createPortal(
          <div
            className="terminal-view__ctx-backdrop"
            onClick={closeCtxMenu}
            onContextMenu={(e) => {
              e.preventDefault();
              closeCtxMenu();
            }}
          >
            <div
              className="terminal-view__ctx-menu"
              ref={ctxMenuRef}
              style={{
                left: ctxMenuPosition?.x ?? ctxMenu.x,
                top: ctxMenuPosition?.y ?? ctxMenu.y,
              }}
              onClick={(e) => e.stopPropagation()}
            >
              <button
                type="button"
                className="terminal-view__ctx-item"
                disabled={!hasSelectionRef.current}
                onClick={handleCopy}
              >
                <span className="terminal-view__ctx-label">
                  {tr("common.copy")}
                </span>
                <span className="terminal-view__ctx-shortcut">
                  {shortcutDisplayLabel(copyShortcutKey())}
                </span>
              </button>
              <button
                type="button"
                className="terminal-view__ctx-item"
                onClick={handlePaste}
              >
                <span className="terminal-view__ctx-label">
                  {tr("common.paste")}
                </span>
                <span className="terminal-view__ctx-shortcut">
                  {shortcutDisplayLabel(pasteShortcutKey())}
                </span>
              </button>
              <div className="terminal-view__ctx-sep" />
              <button
                type="button"
                className="terminal-view__ctx-item"
                onClick={handleFind}
              >
                <span className="terminal-view__ctx-label">查找</span>
                <span className="terminal-view__ctx-shortcut">
                  {shortcutDisplayLabel(appShortcutKey("F"))}
                </span>
              </button>
              <button
                type="button"
                className="terminal-view__ctx-item"
                onClick={handleClear}
              >
                清屏
              </button>
            </div>
          </div>,
          document.body
        )}
      {tab.status === "error" && (
        <div className="terminal-view__error">
          <span className="terminal-view__error-icon">
            <Icon name="alert-circle" size={28} />
          </span>
          <div>连接失败</div>
          {tab.error && <div className="terminal-view__error-msg">{tab.error}</div>}
          <button className="ds-btn ds-btn--brand" type="button" title={tr("term.retry")} onClick={handleRetry}>
            重试
          </button>
        </div>
      )}
    </div>
  );
}
