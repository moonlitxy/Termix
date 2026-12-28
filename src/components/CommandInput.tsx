import { useEffect, useRef, useState } from "react";
import { Icon } from "./Icon";
import { useT } from "../lib/i18n";
import { useApp } from "../store/app";
import { ipc, HISTORY_CHANGED_EVENT } from "../lib/ipc";
import {
  formatHistoryTime,
  HISTORY_RETENTION_LIMIT,
  sortHistoryDesc,
} from "../lib/history";
import {
  filterQuickSnippets,
  findSnippetByCommand,
} from "../lib/quickSnippets";
import { scheduleRemoteCommandSync } from "../lib/shellCommand";
import { terminalRegistry } from "../lib/terminalRegistry";
import { selectWorkspaceTargetTab } from "../lib/workspaceTarget";
import { toast } from "../store/feedback";
import type { CommandHistory } from "../types";
import type { Snippet } from "../types";

export function CommandInput() {
  const t = useT();
  const open = useApp((s) => s.commandInputOpen);
  const setOpen = useApp((s) => s.setCommandInputOpen);
  const activeTabId = useApp((s) => s.activeTabId);
  const tabs = useApp((s) => s.tabs);
  const sessions = useApp((s) => s.sessions);
  const requestReconnect = useApp((s) => s.requestReconnect);
  const [value, setValue] = useState("");
  const [history, setHistory] = useState<CommandHistory[]>([]);
  const [histOpen, setHistOpen] = useState(false);
  const [histIdx, setHistIdx] = useState(-1);
  const [histQuery, setHistQuery] = useState("");
  const [snippetsOpen, setSnippetsOpen] = useState(false);
  const [snippets, setSnippets] = useState<Snippet[]>([]);
  const [snippetQuery, setSnippetQuery] = useState("");
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [addingHistoryId, setAddingHistoryId] = useState<string | null>(null);
  const addingSnippetRef = useRef(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const histSearchRef = useRef<HTMLInputElement>(null);
  const historyBtnRef = useRef<HTMLButtonElement>(null);
  const snippetsBtnRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const snippetsPopoverRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) {
      const frame = window.requestAnimationFrame(() => inputRef.current?.focus());
      return () => window.cancelAnimationFrame(frame);
    }
  }, [open]);

  const tab = tabs.find((t) => t.id === activeTabId);
  const target =
    selectWorkspaceTargetTab(tabs, activeTabId, terminalRegistry.getFocus()) ?? tab;
  const currentGroupId = sessions.find(
    (session) => session.id === target?.sessionId
  )?.groupId;

  const execute = async (cmd: string) => {
    const command = cmd.trim();
    if (!command) return;
    const connectionId = target?.connectionId;
    const shellId = target?.shellId;
    if (!connectionId || !shellId) {
      toast.warning(t("cmdinput.offlinePlaceholder"));
      return;
    }
    try {
      await ipc.terminalWrite(connectionId, shellId, command + "\r");
    } catch (e) {
      toast.error(t("cmdinput.execFailed", { e: String(e) }));
      return;
    }
    if (target?.sessionId) {
      try {
        await ipc.historyAdd(target.sessionId, command);
        document.dispatchEvent(new CustomEvent(HISTORY_CHANGED_EVENT, { bubbles: true }));
      } catch {
        /* 历史记录失败不影响命令执行 */
      }
    }
    scheduleRemoteCommandSync(command, connectionId, shellId);
    setValue("");
    setHistIdx(-1);
  };

  // 监听历史变更：终端直接输入、快捷命令等写入历史后，刷新 ↑↓ 与「历史」按钮的数据源
  useEffect(() => {
    const sessionId = target?.sessionId;
    if (!sessionId) return;
    const reload = async () => {
      try {
        const list = await ipc.historyList(sessionId, HISTORY_RETENTION_LIMIT);
        setHistory(sortHistoryDesc(list));
      } catch {
        /* ignore */
      }
    };
    void reload();
    document.addEventListener(HISTORY_CHANGED_EVENT, reload);
    window.addEventListener(HISTORY_CHANGED_EVENT, reload);
    return () => {
      document.removeEventListener(HISTORY_CHANGED_EVENT, reload);
      window.removeEventListener(HISTORY_CHANGED_EVENT, reload);
    };
  }, [target?.sessionId]);

  const toggleHistory = async () => {
    const next = !histOpen;
    if (next) setOpen(true);
    if (next && target?.sessionId) {
      try {
        const list = await ipc.historyList(
          target.sessionId,
          HISTORY_RETENTION_LIMIT
        );
        setHistory(sortHistoryDesc(list));
      } catch {
        setHistory([]);
      }
      setHistQuery("");
      setTimeout(() => histSearchRef.current?.focus(), 30);
    }
    setHistOpen(next);
  };

  const toggleSnippets = async () => {
    const next = !snippetsOpen;
    if (next) {
      try {
        setSnippets(await ipc.snippetList());
      } catch {
        setSnippets([]);
      }
      setSnippetQuery("");
    }
    setSnippetsOpen(next);
  };

  const sendSnippet = async (command: string) => {
    const vars = [...command.matchAll(/\{\{\s*([^{}]+?)\s*\}\}/g)].map(
      (m) => m[1]
    );
    let finalCommand = command;
    for (const variable of vars) {
      const value = window.prompt(`填写变量 ${variable}`, "");
      if (value === null) return;
      finalCommand = finalCommand.replace(
        new RegExp(`\\{\\{\\s*${variable}\\s*\\}\\}`, "g"),
        value
      );
    }
    await execute(finalCommand);
    setSnippetsOpen(false);
  };

  // 点选历史命令：填入输入框供确认/修改后复用，而非立即执行
  const reuseCommand = (cmd: string) => {
    setValue(cmd);
    setHistIdx(-1);
    setHistOpen(false);
    setHistQuery("");
    setTimeout(() => inputRef.current?.focus(), 0);
  };

  const copyCommand = async (e: React.MouseEvent, cmd: string, id: string) => {
    e.stopPropagation();
    try {
      await navigator.clipboard.writeText(cmd);
      setCopiedId(id);
      window.setTimeout(() => setCopiedId((curr) => (curr === id ? null : curr)), 1500);
    } catch {
      /* ignore */
    }
  };

  const addToSnippets = async (
    e: React.MouseEvent,
    cmd: string,
    id: string
  ) => {
    e.stopPropagation();
    if (addingSnippetRef.current) return;
    addingSnippetRef.current = true;
    setAddingHistoryId(id);
    try {
      const existing = await ipc.snippetList();
      if (findSnippetByCommand(existing, cmd)) {
        toast.warning(t("cmdinput.addSnippetExists"));
        return;
      }
      const title = cmd.length > 80 ? cmd.slice(0, 77) + "..." : cmd;
      await ipc.snippetCreate({
        title,
        command: cmd,
        variables: "[]",
        groupIds: currentGroupId ? [currentGroupId] : [],
      });
      toast.success(t("cmdinput.addSnippetDone"));
      if (snippetsOpen) {
        setSnippets(await ipc.snippetList());
      }
    } catch (error) {
      toast.error(String(error));
    } finally {
      addingSnippetRef.current = false;
      setAddingHistoryId(null);
    }
  };

  const executeFromHistory = async (e: React.MouseEvent, cmd: string) => {
    e.stopPropagation();
    await execute(cmd);
    setHistOpen(false);
  };

  // 外部点击关闭 popover
  useEffect(() => {
    if (!histOpen) return;
    const handler = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        popoverRef.current &&
        !popoverRef.current.contains(target) &&
        !historyBtnRef.current?.contains(target)
      ) {
        setHistOpen(false);
      }
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [histOpen]);

  useEffect(() => {
    if (!snippetsOpen) return;
    const handler = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        snippetsPopoverRef.current &&
        !snippetsPopoverRef.current.contains(target) &&
        !snippetsBtnRef.current?.contains(target)
      ) {
        setSnippetsOpen(false);
      }
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [snippetsOpen]);

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    // 中文/日文输入法按 Enter 是确认候选词，不能当作发送命令
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === "Enter") {
      e.preventDefault();
      execute(value);
    } else if (e.key === "ArrowUp") {
      if (history.length === 0) return;
      e.preventDefault();
      const next = histIdx < 0 ? 0 : Math.min(histIdx + 1, history.length - 1);
      setHistIdx(next);
      setValue(history[next]?.command ?? "");
    } else if (e.key === "ArrowDown") {
      if (history.length === 0 || histIdx < 0) return;
      e.preventDefault();
      const next = histIdx + 1;
      if (next >= history.length) {
        setHistIdx(-1);
        setValue("");
      } else {
        setHistIdx(next);
        setValue(history[next]?.command ?? "");
      }
    }
  };

  const disabled = !target?.connectionId || !target?.shellId;
  const connectionState = target?.status ?? "disconnected";
  const filtered = histQuery.trim()
    ? history.filter((h) => h.command.includes(histQuery.trim()))
    : history;
  const visibleSnippets = filterQuickSnippets(
    snippets,
    currentGroupId,
    snippetQuery
  );

  if (!open) return null;

  return (
    <div className="command-input-slot has-terminal">
    <div
      id="command-input"
      className={"command-input" + (disabled ? " is-offline" : "")}
      role="search"
      aria-label={t("cmdinput.label")}
    >
      <input
        ref={inputRef}
        className="command-input__input"
        type="text"
        placeholder={disabled ? t("cmdinput.offlinePlaceholder") : t("cmdinput.placeholder")}
        aria-label={t("cmdinput.label")}
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={onKeyDown}
        disabled={disabled}
        autoComplete="off"
        spellCheck={false}
      />
      {value && (
        <button
          className="ds-btn ds-btn--tertiary ds-btn--icon command-input__clear"
          type="button"
          title={t("cmdinput.clear")}
          aria-label={t("cmdinput.clear")}
          onClick={() => {
            setValue("");
            setHistIdx(-1);
            inputRef.current?.focus();
          }}
        >
          <Icon name="x" size={12} />
        </button>
      )}
      <button
        ref={snippetsBtnRef}
        className="ds-btn ds-btn--secondary command-input__snippet"
        type="button"
        title={t("sftp.quickCmd")}
        aria-label={t("sftp.quickCmdTitle")}
        onClick={() => void toggleSnippets()}
        aria-expanded={snippetsOpen}
      >
        <Icon name="terminal" size={13} />
        {t("sftp.quickCmdTitle")}
      </button>
      {snippetsOpen && (
        <div
          className="command-input__popover"
          ref={snippetsPopoverRef}
          role="dialog"
          aria-label={t("sftp.quickCmdTitle")}
        >
          <div className="command-input__popover-head">
            <span className="command-input__popover-title">{t("sftp.quickCmdTitle")}</span>
          </div>
          <div className="ds-input command-input__popover-search">
            <span className="ds-input__icon">
              <Icon name="search" size={12} />
            </span>
            <input
              type="text"
              placeholder={t("sftp.searchCmdPh")}
              aria-label={t("sftp.searchCmdPh")}
              value={snippetQuery}
              spellCheck={false}
              onChange={(e) => setSnippetQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") setSnippetsOpen(false);
              }}
            />
          </div>
          {visibleSnippets.length === 0 ? (
            <div className="command-input__popover-empty">{t("sftp.noSnippet")}</div>
          ) : (
            <div role="listbox" aria-label={t("sftp.quickCmdTitle")}>
              {visibleSnippets.map((snippet) => (
                  <button
                    key={snippet.id}
                    className="command-input__history-item command-input__snippet-item"
                    type="button"
                    role="option"
                    onClick={() => void sendSnippet(snippet.command)}
                  >
                    <div className="command-input__history-main">
                      <span className="command-input__history-cmd">{snippet.title}</span>
                      <span className="command-input__history-time">{snippet.command}</span>
                    </div>
                  </button>
                ))}
            </div>
          )}
        </div>
      )}
      {disabled && target && (
        <>
          <span className="command-input__offline-label">{t("cmdinput.offlineShort")}</span>
          <button
            className="ds-btn ds-btn--secondary command-input__reconnect"
            type="button"
            disabled={connectionState === "connecting"}
            onClick={() => requestReconnect(target.id)}
          >
            <Icon name="zap" size={13} />
            {t("tab.reconnectAction")}
          </button>
        </>
      )}
      <button
        className="ds-btn ds-btn--brand command-input__exec"
        type="button"
        title={t("cmdinput.execTitle")}
        onClick={() => execute(value)}
        disabled={disabled}
        aria-label={t("cmdinput.execTitle")}
      >
        <Icon name="send" size={13} />
        {t("cmdinput.exec")}
      </button>
      <div className="command-input__history">
        <button
          ref={historyBtnRef}
          className="ds-btn ds-btn--secondary command-input__history-btn"
          type="button"
          title={t("cmdinput.historyTitle")}
          onClick={toggleHistory}
          disabled={disabled}
          aria-expanded={histOpen}
          aria-controls="command-history-popover"
        >
          <Icon name="clock" size={13} />
          {t("cmdinput.history")}
        </button>
        {histOpen && (
          <div
            className="command-input__popover"
            id="command-history-popover"
            ref={popoverRef}
            role="dialog"
            aria-label={t("cmdinput.historyTitle")}
          >
            <div className="command-input__popover-head">
              <span className="command-input__popover-title">
                {t("cmdinput.historyTitle2", { n: history.length })}
              </span>
            </div>
            <div className="ds-input command-input__popover-search">
              <span className="ds-input__icon">
                <Icon name="search" size={12} />
              </span>
              <input
                ref={histSearchRef}
                type="text"
                placeholder={t("cmdinput.searchPlaceholder")}
                aria-label={t("cmdinput.searchPlaceholder")}
                value={histQuery}
                spellCheck={false}
                onChange={(e) => setHistQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Escape") {
                    setHistOpen(false);
                      window.setTimeout(() => historyBtnRef.current?.focus(), 0);
                  } else if (e.key === "ArrowDown") {
                    e.preventDefault();
                    popoverRef.current?.querySelector<HTMLElement>(".command-input__history-item")?.focus();
                  }
                }}
              />
            </div>
            {filtered.length === 0 ? (
              <div className="command-input__popover-empty">
                {histQuery.trim() ? t("cmdinput.noMatch") : t("cmdinput.noHistory")}
              </div>
            ) : (
              <div role="listbox" aria-label={t("cmdinput.historyTitle")}>
              {filtered.map((h) => (
                <div
                  key={h.id}
                  className="command-input__history-item"
                  role="option"
                  tabIndex={0}
                  aria-selected="false"
                  onClick={() => reuseCommand(h.command)}
                  title={t("cmdinput.reuseTitle")}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      reuseCommand(h.command);
                    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                      e.preventDefault();
                      const items = Array.from(e.currentTarget.parentElement?.children ?? []);
                      const index = items.indexOf(e.currentTarget);
                      const delta = e.key === "ArrowDown" ? 1 : -1;
                      (items[(index + delta + items.length) % items.length] as HTMLElement | undefined)?.focus();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setHistOpen(false);
                      inputRef.current?.focus();
                    }
                  }}
                >
                  <div className="command-input__history-main">
                    <span className="command-input__history-cmd">{h.command}</span>
                    <span className="command-input__history-time">
                      {formatHistoryTime(h.executedAt)}
                    </span>
                  </div>
                  <div className="command-input__history-actions">
                    <button
                      type="button"
                      className="ds-btn ds-btn--xs ds-btn--secondary command-input__history-action-btn"
                      title={t("cmdinput.addSnippetTitle")}
                      disabled={addingHistoryId === h.id}
                      onClick={(e) => void addToSnippets(e, h.command, h.id)}
                    >
                      <Icon name="plus" size={11} />
                      {t("cmdinput.addSnippet")}
                    </button>
                    <button
                      type="button"
                      className="ds-btn ds-btn--xs ds-btn--secondary command-input__history-action-btn"
                      title={t("cmdinput.copyTitle")}
                      onClick={(e) => void copyCommand(e, h.command, h.id)}
                    >
                      <Icon name={copiedId === h.id ? "check-circle" : "copy"} size={11} />
                      {copiedId === h.id ? t("cmdinput.copied") : t("common.copy")}
                    </button>
                    <button
                      type="button"
                      className="ds-btn ds-btn--xs ds-btn--brand command-input__history-action-btn"
                      title={t("cmdinput.execCmdTitle")}
                      disabled={disabled}
                      onClick={(e) => void executeFromHistory(e, h.command)}
                    >
                      <Icon name="send" size={11} />
                      {t("cmdinput.exec")}
                    </button>
                  </div>
                </div>
              ))}
            </div>
            )}
          </div>
        )}
      </div>
      <button
        className="ds-btn ds-btn--tertiary ds-btn--icon command-input__close"
        type="button"
        title={t("cmdinput.closeTitle")}
        aria-label={t("cmdinput.closeTitle")}
        onClick={() => setOpen(false)}
      >
        <Icon name="chevron-down" size={16} />
      </button>
    </div>
    </div>
  );
}
