import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Icon } from "./Icon";
import { ipc, onAgentEvent } from "../lib/ipc";
import { backendError, useT } from "../lib/i18n";
import { useApp } from "../store/app";
import { confirmDialog, toast } from "../store/feedback";
import { selectMonitorConnection } from "../store/monitor";
import {
  loadSettings,
  saveSettings,
  SETTINGS_CHANGE_EVENT,
} from "../lib/settings";
import {
  applyAgentToolResult,
  applyAgentToolResultChunk,
  assembleToolOutput,
  buildAgentTimeline,
  groupAgentToolCalls,
  upsertAgentToolCall,
  type AgentToolCallView,
} from "../lib/agentEvents";
import {
  parseAgentInline,
  parseAgentMarkdown,
} from "../lib/agentMarkdown";
import {
  buildAgentHistorySaveInput,
  historyRecordToUi,
  historySnapshotKey,
} from "../lib/agentHistory";
import {
  resolveParallelTargets,
  toggleParallelTarget,
} from "../lib/agentLayout";
import type {
  AgentApprovalDecision,
  AgentDockPosition,
  AgentEvent,
  AgentHistorySaveInput,
  AgentHistorySession,
  AgentMode,
  AgentPromptMessage,
  AgentSessionInfo,
  AgentSessionStatus,
  HarnessPluginView,
} from "../types";

interface UiMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  turnId?: string;
  pending?: boolean;
  serverLabel?: string;
  sessionId?: string;
}

interface UiApproval {
  turnId: string;
  requestId: string;
  toolName: string;
  arguments: Record<string, unknown>;
  risk: string;
  summary: string;
  status: "pending" | "approved" | "denied";
  decision?: AgentApprovalDecision;
  serverLabel?: string;
  sessionId?: string;
}

interface UiUsage {
  inputTokens: number;
  outputTokens: number;
}

const QUICK_PROMPTS: Array<{ labelKey: string; promptKey: string }> = [
  { labelKey: "agent.quick.system", promptKey: "agent.quick.systemPrompt" },
  { labelKey: "agent.quick.services", promptKey: "agent.quick.servicesPrompt" },
  { labelKey: "agent.quick.disk", promptKey: "agent.quick.diskPrompt" },
  { labelKey: "agent.quick.logs", promptKey: "agent.quick.logsPrompt" },
];

function createTurnId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `turn-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function formatHistoryTime(timestamp: number): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleString(undefined, {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function summarizeArguments(args: Record<string, unknown>): string {
  if (Object.keys(args).length === 0) return "{}";
  const text = JSON.stringify(args);
  return text.length > 120 ? `${text.slice(0, 117)}…` : text;
}

function renderInlineMarkdown(text: string) {
  return parseAgentInline(text).map((token, index) => {
    if (token.code) {
      return (
        <code className="agent-md__inline-code" key={index}>
          {token.text}
        </code>
      );
    }
    let node: ReactNode = token.text;
    if (token.strike) node = <del className="agent-md__strike">{node}</del>;
    if (token.italic) node = <em>{node}</em>;
    if (token.bold) node = <strong>{node}</strong>;
    if (token.link && /^https?:\/\//i.test(token.link)) {
      const href = token.link;
      node = (
        <button
          type="button"
          className="agent-md__link"
          title={href}
          onClick={() => {
            void ipc.openExternal(href).catch(() => {});
          }}
        >
          {node}
        </button>
      );
    }
    return <Fragment key={index}>{node}</Fragment>;
  });
}

function AgentCodeBlock({
  language,
  code,
}: {
  language: string;
  code: string;
}) {
  const t = useT();
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1400);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const copyCode = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
    } catch {
      toast.error(t("common.copyFailed"));
    }
  };

  return (
    <div className="agent-md__codeblock">
      <div className="agent-md__code-head">
        <span className="agent-md__code-lang">{language || "text"}</span>
        <button
          type="button"
          className="agent-md__copy"
          onClick={() => void copyCode()}
        >
          <Icon name="check-circle" size={11} />
          {copied ? t("common.copyDone") : t("common.copy")}
        </button>
      </div>
      <pre className="agent-md__code">
        <code>{code}</code>
      </pre>
    </div>
  );
}

function renderAgentMarkdown(content: string) {
  return parseAgentMarkdown(content).map((block, index) => {
    if (block.type === "code") {
      return (
        <AgentCodeBlock
          key={index}
          language={block.language}
          code={block.code}
        />
      );
    }
    if (block.type === "list") {
      const ListTag = block.ordered ? "ol" : "ul";
      return (
        <ListTag className="agent-md__list" key={index}>
          {block.items.map((item, itemIndex) => {
            const task = item.match(/^\[([ xX])\]\s+(.*)$/);
            if (task) {
              const done = task[1].toLowerCase() === "x";
              return (
                <li
                  key={itemIndex}
                  className={"agent-md__task" + (done ? " is-done" : "")}
                >
                  <span className="agent-md__checkbox" aria-hidden="true">
                    {done ? "✓" : ""}
                  </span>
                  <span>{renderInlineMarkdown(task[2])}</span>
                </li>
              );
            }
            return <li key={itemIndex}>{renderInlineMarkdown(item)}</li>;
          })}
        </ListTag>
      );
    }
    if (block.type === "heading") {
      return (
        <div
          className={
            "agent-md__heading agent-md__heading--" + Math.min(6, block.level)
          }
          role="heading"
          aria-level={block.level}
          key={index}
        >
          {renderInlineMarkdown(block.text)}
        </div>
      );
    }
    if (block.type === "quote") {
      return (
        <blockquote className="agent-md__quote" key={index}>
          {renderInlineMarkdown(block.text)}
        </blockquote>
      );
    }
    if (block.type === "hr") {
      return <hr className="agent-md__hr" key={index} />;
    }
    if (block.type === "table") {
      return (
        <div className="agent-md__table-wrap" key={index}>
          <table className="agent-md__table">
            <thead>
              <tr>
                {block.headers.map((header, col) => (
                  <th key={col} style={{ textAlign: block.alignments[col] }}>
                    {renderInlineMarkdown(header)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {block.rows.map((row, rowIndex) => (
                <tr key={rowIndex}>
                  {block.headers.map((_, col) => (
                    <td key={col} style={{ textAlign: block.alignments[col] }}>
                      {renderInlineMarkdown(row[col] ?? "")}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    }
    return (
      <p className="agent-md__p" key={index}>
        {renderInlineMarkdown(block.text)}
      </p>
    );
  });
}

export function AgentMarkdown({ content }: { content: string }) {
  return <div className="agent-md">{renderAgentMarkdown(content)}</div>;
}

function AgentToolCard({ tool }: { tool: AgentToolCallView }) {
  const t = useT();
  const [open, setOpen] = useState(tool.status === "error");
  const wasErrorRef = useRef(tool.status === "error");

  useEffect(() => {
    const isError = tool.status === "error";
    if (isError && !wasErrorRef.current) setOpen(true);
    wasErrorRef.current = isError;
  }, [tool.status]);

  const output = assembleToolOutput(tool);
  return (
    <details
      className="agent-tool-card"
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>
        <Icon name="terminal" size={12} />
        <span className="agent-tool-card__name">{tool.name || "tool"}</span>
        <span className={"agent-tool-card__status is-" + tool.status}>
          {tool.status === "ok"
            ? t("agent.tool.ok")
            : tool.status === "error"
              ? t("agent.tool.error")
              : t("agent.tool.running")}
        </span>
        {tool.durationMs !== undefined && (
          <span className="agent-tool-card__duration">
            {tool.durationMs}ms
          </span>
        )}
        <span className="agent-tool-card__hint">
          {t("agent.tool.output")}
        </span>
      </summary>
      <div className="agent-tool-card__args">
        {summarizeArguments(tool.arguments)}
      </div>
      {tool.error && (
        <div className="agent-tool-card__error">{tool.error}</div>
      )}
      <pre>{output || t("agent.tool.noOutput")}</pre>
      {tool.truncated && (
        <div className="agent-tool-card__truncated">
          {t("agent.tool.truncated")}
        </div>
      )}
    </details>
  );
}

function AgentToolGroup({ tools }: { tools: AgentToolCallView[] }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const names = Array.from(
    new Set(tools.map((tool) => tool.name || "tool"))
  );
  const namePreview =
    names.slice(0, 3).join(" · ") + (names.length > 3 ? " …" : "");
  const hasDuration = tools.some((tool) => tool.durationMs !== undefined);
  const totalDuration = tools.reduce(
    (sum, tool) => sum + (tool.durationMs ?? 0),
    0
  );
  return (
    <details
      className="agent-tool-group"
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>
        <Icon name="terminal" size={12} />
        <span className="agent-tool-group__title">
          {t("agent.tools.groupSummary", { n: tools.length })}
        </span>
        <span className="agent-tool-group__names" title={names.join(", ")}>
          {namePreview}
        </span>
        {hasDuration && (
          <span className="agent-tool-group__duration">
            {totalDuration}ms
          </span>
        )}
        <span className="agent-tool-card__hint">
          {t("agent.tool.output")}
        </span>
      </summary>
      <div className="agent-tool-group__items">
        {tools.map((tool) => (
          <AgentToolCard key={tool.key} tool={tool} />
        ))}
      </div>
    </details>
  );
}

function AgentToolRun({ tools }: { tools: AgentToolCallView[] }) {
  return (
    <div className="agent-tools">
      {groupAgentToolCalls(tools).map((group, index) =>
        group.kind === "group" ? (
          <AgentToolGroup key={`group-${index}`} tools={group.tools} />
        ) : (
          <AgentToolCard key={group.tool.key} tool={group.tool} />
        )
      )}
    </div>
  );
}

class AgentOperationCancelled extends Error {}

function AgentPanelTab({
  tabId,
  visible,
  active,
  onRunningChange,
}: {
  tabId: string | null;
  visible: boolean;
  active: boolean;
  onRunningChange: (tabId: string | null, running: boolean) => void;
}) {
  const t = useT();
  const panelExposed = visible && active;
  const tabs = useApp((s) => s.tabs);
  const sftpContext = useApp((s) => s.sftpContext);
  const dockPosition = useApp((s) => s.agentDockPosition);
  const setDockPosition = useApp((s) => s.setAgentDockPosition);
  const setAgentPanelOpen = useApp((s) => s.setAgentPanelOpen);

  const connectedTabs = useMemo(() => {
    const seen = new Set<string>();
    const result: Array<{ connectionId: string; title: string }> = [];
    for (const tab of tabs) {
      if (tab.status !== "connected" || !tab.connectionId) continue;
      if (seen.has(tab.connectionId)) continue;
      seen.add(tab.connectionId);
      result.push({ connectionId: tab.connectionId, title: tab.title });
    }
    return result;
  }, [tabs]);

  const defaultConnectionId = tabId
    ? tabs.find((tab) => tab.id === tabId && tab.status === "connected")
        ?.connectionId ?? null
    : selectMonitorConnection(sftpContext, tabs, null);
  const [pinnedConnectionId, setPinnedConnectionId] = useState<string | null>(
    null
  );
  const [pinnedConnectionIds, setPinnedConnectionIds] = useState<string[]>([]);
  const fallbackConnectionId =
    (pinnedConnectionId &&
    connectedTabs.some((item) => item.connectionId === pinnedConnectionId)
      ? pinnedConnectionId
      : defaultConnectionId) ?? null;

  const parallelTargets = useMemo(
    () =>
      resolveParallelTargets(
        connectedTabs.map((item) => ({
          connectionId: item.connectionId,
          name: item.title,
        })),
        pinnedConnectionIds,
        fallbackConnectionId
      ),
    [connectedTabs, pinnedConnectionIds, fallbackConnectionId]
  );
  const selectedConnectionId =
    parallelTargets[0]?.connectionId ?? fallbackConnectionId;
  const selectedServerLabel =
    connectedTabs.find((item) => item.connectionId === selectedConnectionId)
      ?.title ?? t("agent.unknownServer");
  const isParallel = parallelTargets.length > 1;

  const [harnesses, setHarnesses] = useState<HarnessPluginView[]>([]);
  const [harnessesLoading, setHarnessesLoading] = useState(false);
  const [harnessError, setHarnessError] = useState("");
  const [selectedHarnessId, setSelectedHarnessId] = useState(
    () => loadSettings().agentHarnessId
  );
  const [mode, setMode] = useState<AgentMode>(() => loadSettings().agentMode);

  const [messages, setMessages] = useState<UiMessage[]>([]);
  const [toolCalls, setToolCalls] = useState<AgentToolCallView[]>([]);
  const [approvals, setApprovals] = useState<UiApproval[]>([]);
  const [usage, setUsage] = useState<UiUsage | null>(null);
  const [modelInfo, setModelInfo] = useState<string | null>(null);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [sessionStatus, setSessionStatus] =
    useState<AgentSessionStatus>("idle");
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyLocked, setHistoryLocked] = useState(false);
  const [historySessions, setHistorySessions] = useState<AgentHistorySession[]>(
    []
  );
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyError, setHistoryError] = useState("");

  const sessionRef = useRef<AgentSessionInfo | null>(null);
  const currentTurnRef = useRef<string | null>(null);
  const parallelSessionsRef = useRef<Map<string, AgentSessionInfo>>(new Map());
  const activeTurnIdsRef = useRef<Set<string>>(new Set());
  const turnLabelsRef = useRef<Map<string, string>>(new Map());
  const stopTimerRef = useRef<number | null>(null);
  const idleTimerRef = useRef<number | null>(null);
  const lastPromptRef = useRef<string | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const historyMenuRef = useRef<HTMLDetailsElement | null>(null);
  const activeHistoryIdRef = useRef<string | null>(null);
  const sessionGenerationRef = useRef(0);
  const pendingHistorySaveRef = useRef<AgentHistorySaveInput | null>(null);
  const historySaveTimerRef = useRef<number | null>(null);
  const lastSavedHistoryRef = useRef("");
  const historySaveWarnedRef = useRef(false);
  const historyOpenRef = useRef(false);
  const previousConnectionRef = useRef<string | null>(selectedConnectionId);
  const skipConnectionHistoryResetRef = useRef(false);
  const tRef = useRef(t);
  tRef.current = t;
  const timeline = useMemo(
    () => buildAgentTimeline(messages, toolCalls),
    [messages, toolCalls]
  );

  useEffect(() => {
    const el = composerRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(180, Math.max(86, el.scrollHeight))}px`;
  }, [input, panelExposed]);

  const installedHarnesses = useMemo(
    () => harnesses.filter((item) => item.installed && item.enabled && item.compatible),
    [harnesses]
  );
  const selectedHarness = useMemo(() => {
    const preferred = harnesses.find((item) => item.id === selectedHarnessId);
    if (
      preferred &&
      preferred.installed &&
      preferred.enabled &&
      preferred.compatible
    ) {
      return preferred;
    }
    const fallback = harnesses.find(
      (item) => item.installed && item.enabled && item.compatible
    );
    return fallback ?? preferred ?? harnesses[0] ?? null;
  }, [harnesses, selectedHarnessId]);
  const canUseHarness = !!(
    selectedHarness &&
    selectedHarness.installed &&
    selectedHarness.enabled &&
    selectedHarness.compatible
  );
  const canSend = !!selectedConnectionId && canUseHarness && !historyLocked;
  const stopping = sessionStatus === "stopping";
  historyOpenRef.current = historyOpen;

  const clearStopTimer = () => {
    if (stopTimerRef.current !== null) {
      window.clearTimeout(stopTimerRef.current);
      stopTimerRef.current = null;
    }
  };

  const clearIdleTimer = () => {
    if (idleTimerRef.current !== null) {
      window.clearTimeout(idleTimerRef.current);
      idleTimerRef.current = null;
    }
  };

  const scheduleIdleTimer = () => {
    clearIdleTimer();
    const minutes = loadSettings().agentIdleTimeoutMinutes;
    if (!minutes || minutes <= 0) return;
    idleTimerRef.current = window.setTimeout(() => {
      idleTimerRef.current = null;
      const current = sessionRef.current;
      const parallel = Array.from(parallelSessionsRef.current.values());
      const all = current ? [current, ...parallel] : parallel;
      if (all.length === 0) return;
      sessionRef.current = null;
      parallelSessionsRef.current.clear();
      activeTurnIdsRef.current.clear();
      turnLabelsRef.current.clear();
      currentTurnRef.current = null;
      setBusy(false);
      setSessionStatus("idle");
      setModelInfo(null);
      for (const item of all) {
        void ipc.agentSessionClose(item.sessionId).catch(() => {});
      }
    }, minutes * 60_000);
  };

  const refreshHistory = async () => {
    setHistoryLoading(true);
    try {
      setHistorySessions(await ipc.agentHistoryList(30));
      setHistoryError("");
    } catch (e) {
      setHistoryError(backendError(String(e)));
    } finally {
      setHistoryLoading(false);
    }
  };

  const saveHistorySnapshot = async (snapshot: AgentHistorySaveInput) => {
    const key = historySnapshotKey(snapshot);
    if (key === lastSavedHistoryRef.current) return;
    lastSavedHistoryRef.current = key;
    try {
      await ipc.agentHistorySave(snapshot);
      historySaveWarnedRef.current = false;
      if (historyOpenRef.current) {
        void refreshHistory();
      }
    } catch {
      lastSavedHistoryRef.current = "";
      if (!historySaveWarnedRef.current) {
        historySaveWarnedRef.current = true;
        toast.error(tRef.current("agent.history.saveFailed"));
      }
    }
  };

  const flushPendingHistory = () => {
    if (historySaveTimerRef.current !== null) {
      window.clearTimeout(historySaveTimerRef.current);
      historySaveTimerRef.current = null;
    }
    const snapshot = pendingHistorySaveRef.current;
    pendingHistorySaveRef.current = null;
    if (!snapshot) return;
    void saveHistorySnapshot(snapshot);
  };

  const refreshHarnesses = async () => {
    setHarnessesLoading(true);
    setHarnessError("");
    try {
      const list = await ipc.harnessRefresh();
      setHarnesses(list);
    } catch (e) {
      setHarnessError(backendError(String(e)));
    } finally {
      setHarnessesLoading(false);
    }
  };

  useEffect(() => {
    if (!panelExposed) return;
    void refreshHistory();
  }, [panelExposed]);

  useEffect(() => {
    if (previousConnectionRef.current !== selectedConnectionId) return;
    const session = sessionRef.current;
    const historyId =
      activeHistoryIdRef.current ??
      (session?.connectionId === selectedConnectionId
        ? session.sessionId
        : null);
    if (!historyId || !selectedConnectionId || !selectedHarness) return;
    const snapshot = buildAgentHistorySaveInput({
      id: historyId,
      connectionId: selectedConnectionId,
      harnessId: selectedHarness.id,
      messages,
      toolCalls,
      fallbackTitle: tRef.current("agent.history.untitled"),
    });
    if (!snapshot) return;
    if (historySnapshotKey(snapshot) === lastSavedHistoryRef.current) return;
    pendingHistorySaveRef.current = snapshot;
    if (historySaveTimerRef.current !== null) {
      window.clearTimeout(historySaveTimerRef.current);
    }
    historySaveTimerRef.current = window.setTimeout(() => {
      historySaveTimerRef.current = null;
      const next = pendingHistorySaveRef.current;
      pendingHistorySaveRef.current = null;
      if (next) void saveHistorySnapshot(next);
    }, busy ? 700 : 0);
  }, [messages, toolCalls, busy, selectedConnectionId, selectedHarness?.id]);

  useEffect(() => {
    if (previousConnectionRef.current === selectedConnectionId) return;
    previousConnectionRef.current = selectedConnectionId;
    if (skipConnectionHistoryResetRef.current) {
      skipConnectionHistoryResetRef.current = false;
      return;
    }
    flushPendingHistory();
    activeHistoryIdRef.current = null;
    lastSavedHistoryRef.current = "";
    historySaveWarnedRef.current = false;
  }, [selectedConnectionId]);

  useEffect(() => {
    return () => {
      if (historySaveTimerRef.current !== null) {
        window.clearTimeout(historySaveTimerRef.current);
        historySaveTimerRef.current = null;
      }
      const pending = pendingHistorySaveRef.current;
      pendingHistorySaveRef.current = null;
      if (pending) {
        void ipc.agentHistorySave(pending).catch(() => {});
      }
    };
  }, []);

  useEffect(() => {
    if (!panelExposed) return;
    let cancelled = false;
    setHarnessesLoading(true);
    setHarnessError("");
    ipc
      .harnessList()
      .then((list) => {
        if (!cancelled) setHarnesses(list);
      })
      .catch((e) => {
        if (!cancelled) setHarnessError(backendError(String(e)));
      })
      .finally(() => {
        if (!cancelled) setHarnessesLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [panelExposed]);

  useEffect(() => {
    const sync = () => {
      const settings = loadSettings();
      setSelectedHarnessId(settings.agentHarnessId);
      setMode(settings.agentMode);
    };
    window.addEventListener(SETTINGS_CHANGE_EVENT, sync);
    return () => window.removeEventListener(SETTINGS_CHANGE_EVENT, sync);
  }, []);

  useEffect(() => {
    onRunningChange(
      tabId,
      busy ||
        sessionStatus === "starting" ||
        sessionStatus === "running" ||
        sessionStatus === "stopping"
    );
  }, [busy, sessionStatus, onRunningChange, tabId]);

  useEffect(() => {
    return () => {
      onRunningChange(tabId, false);
      if (idleTimerRef.current !== null) {
        window.clearTimeout(idleTimerRef.current);
        idleTimerRef.current = null;
      }
    };
  }, [onRunningChange, tabId]);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ block: "end" });
  }, [messages, toolCalls, approvals, busy]);

  const handleParallelEvent = (event: AgentEvent) => {
    const label =
      typeof event.turnId === "string"
        ? turnLabelsRef.current.get(event.turnId)
        : undefined;
    switch (event.type) {
      case "text_delta":
        setMessages((prev) => {
          const index = prev.findIndex(
            (item) =>
              item.role === "assistant" && item.turnId === event.turnId
          );
          if (index < 0) {
            return [
              ...prev,
              {
                id: `assistant-${event.turnId}`,
                role: "assistant",
                content: event.text,
                turnId: event.turnId,
                pending: true,
                serverLabel: label,
                sessionId: event.sessionId,
              },
            ];
          }
          return prev.map((item, i) =>
            i === index
              ? { ...item, content: item.content + event.text, pending: true }
              : item
          );
        });
        break;
      case "tool_call":
        setToolCalls((prev) => upsertAgentToolCall(prev, event));
        break;
      case "tool_result_chunk":
        setToolCalls((prev) => applyAgentToolResultChunk(prev, event));
        break;
      case "tool_result":
        setToolCalls((prev) => applyAgentToolResult(prev, event));
        break;
      case "approval_request":
        setApprovals((prev) => {
          if (
            prev.some(
              (item) =>
                item.turnId === event.turnId &&
                item.requestId === event.requestId
            )
          ) {
            return prev;
          }
          return [
            ...prev,
            {
              turnId: event.turnId,
              requestId: event.requestId,
              toolName: event.toolName,
              arguments: event.arguments,
              risk: event.risk,
              summary: event.summary,
              status: "pending",
              serverLabel: label,
              sessionId: event.sessionId,
            },
          ];
        });
        break;
      case "usage":
        setUsage({
          inputTokens: event.inputTokens ?? 0,
          outputTokens: event.outputTokens ?? 0,
        });
        break;
      case "done":
      case "error": {
        if (
          event.type === "error" &&
          event.code === "TIMEOUT" &&
          event.sessionId
        ) {
          parallelSessionsRef.current.delete(event.sessionId);
        }
        if (!event.turnId || !activeTurnIdsRef.current.has(event.turnId)) break;
        activeTurnIdsRef.current.delete(event.turnId);
        turnLabelsRef.current.delete(event.turnId);
        const status = event.type === "error" ? "error" : event.status;
        if (event.type === "error") {
          setError(`${event.code}: ${event.message}`);
        }
        setMessages((prev) =>
          prev.map((item) => {
            if (item.role !== "assistant" || item.turnId !== event.turnId) {
              return item;
            }
            let content = item.content;
            if (status === "cancelled" && !content.trim()) {
              content = tRef.current("agent.stopped");
            } else if (
              (status === "completed" || status === "error") &&
              !content.trim()
            ) {
              content = tRef.current(
                status === "error"
                  ? "agent.turnError"
                  : "agent.noResponse"
              );
            }
            return { ...item, content, pending: false };
          })
        );
        if (activeTurnIdsRef.current.size === 0) {
          clearStopTimer();
          currentTurnRef.current = null;
          setBusy(false);
          setSessionStatus(
            status === "cancelled"
              ? "stopped"
              : status === "error"
                ? "error"
                : "idle"
          );
          scheduleIdleTimer();
        }
        break;
      }
    }
  };

  const handleEventRef = useRef<(event: AgentEvent) => void>(() => {});
  handleEventRef.current = (event) => {
    const session = sessionRef.current;
    const parallelSessions = parallelSessionsRef.current;
    const isParallelSession =
      parallelSessions.size > 0 && parallelSessions.has(event.sessionId);
    if (isParallelSession) {
      handleParallelEvent(event);
      return;
    }
    if (!session || event.sessionId !== session.sessionId) return;
    switch (event.type) {
      case "text_delta":
        setMessages((prev) => {
          const index = prev.findIndex(
            (item) =>
              item.role === "assistant" && item.turnId === event.turnId
          );
          if (index < 0) {
            return [
              ...prev,
              {
                id: `assistant-${event.turnId}`,
                role: "assistant",
                content: event.text,
                turnId: event.turnId,
                pending: true,
              },
            ];
          }
          return prev.map((item, i) =>
            i === index
              ? { ...item, content: item.content + event.text, pending: true }
              : item
          );
        });
        break;
      case "tool_call":
        setToolCalls((prev) => upsertAgentToolCall(prev, event));
        break;
      case "tool_result_chunk":
        setToolCalls((prev) => applyAgentToolResultChunk(prev, event));
        break;
      case "tool_result":
        setToolCalls((prev) => applyAgentToolResult(prev, event));
        break;
      case "approval_request":
        setApprovals((prev) => {
          if (
            prev.some(
              (item) =>
                item.turnId === event.turnId &&
                item.requestId === event.requestId
            )
          ) {
            return prev;
          }
          return [
            ...prev,
            {
              turnId: event.turnId,
              requestId: event.requestId,
              toolName: event.toolName,
              arguments: event.arguments,
              risk: event.risk,
              summary: event.summary,
              status: "pending",
            },
          ];
        });
        break;
      case "usage":
        setUsage({
          inputTokens: event.inputTokens ?? 0,
          outputTokens: event.outputTokens ?? 0,
        });
        break;
      case "done":
        if (currentTurnRef.current !== event.turnId) break;
        clearStopTimer();
        currentTurnRef.current = null;
        setBusy(false);
        setSessionStatus(
          event.status === "cancelled"
            ? "stopped"
            : event.status === "error"
              ? "error"
              : "idle"
        );
        scheduleIdleTimer();
        setMessages((prev) =>
          prev.map((item) => {
            if (item.role !== "assistant" || item.turnId !== event.turnId) {
              return item;
            }
            let content = item.content;
            if (event.status === "cancelled" && !content.trim()) {
              content = tRef.current("agent.stopped");
            } else if (
              (event.status === "completed" || event.status === "error") &&
              !content.trim()
            ) {
              content = tRef.current(
                event.status === "error"
                  ? "agent.turnError"
                  : "agent.noResponse"
              );
            }
            return { ...item, content, pending: false };
          })
        );
        break;
      case "error":
        setError(`${event.code}: ${event.message}`);
        if (event.turnId && currentTurnRef.current === event.turnId) {
          clearStopTimer();
          currentTurnRef.current = null;
          setBusy(false);
          setSessionStatus("error");
          if (event.code === "TIMEOUT") {
            sessionRef.current = null;
            setModelInfo(null);
          }
          scheduleIdleTimer();
          setMessages((prev) =>
            prev.map((item) =>
              item.role === "assistant" && item.turnId === event.turnId
                ? {
                    ...item,
                    content: item.content || tRef.current("agent.turnError"),
                    pending: false,
                  }
                : item
            )
          );
        }
        break;
    }
  };

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void onAgentEvent((event) => handleEventRef.current(event))
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {
        /* browser mode */
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const closeCurrentSession = async (reportError: boolean) => {
    sessionGenerationRef.current += 1;
    clearIdleTimer();
    lastPromptRef.current = null;
    const current = sessionRef.current;
    sessionRef.current = null;
    const parallel = Array.from(parallelSessionsRef.current.values());
    parallelSessionsRef.current.clear();
    activeTurnIdsRef.current.clear();
    turnLabelsRef.current.clear();
    clearStopTimer();
    currentTurnRef.current = null;
    setBusy(false);
    setSessionStatus("stopped");
    setModelInfo(null);
    const toClose = current ? [current, ...parallel] : parallel;
    for (const session of toClose) {
      try {
        await ipc.agentSessionClose(session.sessionId);
      } catch (e) {
        if (reportError) {
          setError(
            tRef.current("agent.closeError", {
              e: backendError(String(e)),
            })
          );
        }
      }
    }
  };

  const closeHistoryMenu = () => {
    historyMenuRef.current?.removeAttribute("open");
    setHistoryOpen(false);
  };

  const loadHistorySession = async (sessionId: string) => {
    if (busy) {
      const confirmed = await confirmDialog({
        title: t("agent.history.switchTitle"),
        message: t("agent.history.switchMsg"),
        confirmText: t("agent.history.switchConfirm"),
        danger: true,
      });
      if (!confirmed) return;
    }
    try {
      const record = await ipc.agentHistoryLoad(sessionId);
      if (!record) {
        throw new Error(t("agent.history.loadFailed", { e: sessionId }));
      }
      flushPendingHistory();
      await closeCurrentSession(true);
      const ui = historyRecordToUi(record);
      const reconnectable = connectedTabs.some(
        (item) => item.connectionId === record.connectionId
      );
      const harnessAvailable = harnesses.some(
        (item) =>
          item.id === record.harnessId &&
          item.installed &&
          item.enabled &&
          item.compatible
      );
      const available = reconnectable && harnessAvailable;
      activeHistoryIdRef.current = available ? record.id : null;
      setHistoryLocked(!available);
      lastSavedHistoryRef.current = "";
      const snapshot = buildAgentHistorySaveInput({
        id: record.id,
        connectionId: record.connectionId,
        harnessId: record.harnessId,
        messages: ui.messages,
        toolCalls: ui.toolCalls,
        fallbackTitle: tRef.current("agent.history.untitled"),
      });
      if (snapshot) {
        lastSavedHistoryRef.current = historySnapshotKey(snapshot);
      }
      skipConnectionHistoryResetRef.current =
        available && record.connectionId !== selectedConnectionId;
      if (reconnectable) {
        setPinnedConnectionIds([]);
        setPinnedConnectionId(
          record.connectionId === defaultConnectionId
            ? null
            : record.connectionId
        );
      }
      if (harnessAvailable) {
        setSelectedHarnessId(record.harnessId);
      }
      setMessages(ui.messages);
      setToolCalls(ui.toolCalls);
      setApprovals([]);
      setUsage(null);
      setModelInfo(null);
      lastPromptRef.current = null;
      setError("");
      setInput("");
      setSessionStatus("idle");
      closeHistoryMenu();
    } catch (e) {
      const message = backendError(String(e));
      setHistoryError(message);
      toast.error(t("agent.history.loadFailed", { e: message }));
    }
  };

  const deleteHistorySession = async (session: AgentHistorySession) => {
    const confirmed = await confirmDialog({
      title: t("agent.history.deleteTitle"),
      message: t("agent.history.deleteMsg"),
      confirmText: t("agent.history.deleteConfirm"),
      danger: true,
    });
    if (!confirmed) return;
    try {
      await ipc.agentHistoryDelete(session.id);
      if (activeHistoryIdRef.current === session.id) {
        if (historySaveTimerRef.current !== null) {
          window.clearTimeout(historySaveTimerRef.current);
          historySaveTimerRef.current = null;
        }
        pendingHistorySaveRef.current = null;
        activeHistoryIdRef.current = null;
        lastSavedHistoryRef.current = "";
      }
      toast.success(t("agent.history.deleted"));
      await refreshHistory();
    } catch (e) {
      const message = backendError(String(e));
      setHistoryError(message);
      toast.error(t("agent.history.loadFailed", { e: message }));
    }
  };

  useEffect(() => {
    if (
      pinnedConnectionId &&
      !connectedTabs.some((item) => item.connectionId === pinnedConnectionId)
    ) {
      setPinnedConnectionId(null);
    }
  }, [connectedTabs, pinnedConnectionId]);

  useEffect(() => {
    const current = sessionRef.current;
    const parallel = Array.from(parallelSessionsRef.current.values());
    const all = current ? [current, ...parallel] : parallel;
    const lost = all.some(
      (item) =>
        !connectedTabs.some(
          (tab) => tab.connectionId === item.connectionId
        )
    );
    if (all.length === 0 || !lost) return;
    sessionGenerationRef.current += 1;
    sessionRef.current = null;
    parallelSessionsRef.current.clear();
    activeTurnIdsRef.current.clear();
    turnLabelsRef.current.clear();
    clearStopTimer();
    currentTurnRef.current = null;
    setBusy(false);
    setSessionStatus("stopped");
    setError(tRef.current("agent.connectionLost"));
    for (const session of all) {
      void ipc.agentSessionClose(session.sessionId).catch(() => {});
    }
  }, [connectedTabs]);

  useEffect(() => {
    return () => {
      clearStopTimer();
      const sessionId = sessionRef.current?.sessionId;
      if (sessionId) {
        void ipc.agentSessionClose(sessionId).catch(() => {});
      }
      for (const session of parallelSessionsRef.current.values()) {
        void ipc.agentSessionClose(session.sessionId).catch(() => {});
      }
    };
  }, []);

  const ensureSession = async (): Promise<AgentSessionInfo> => {
    const generation = sessionGenerationRef.current;
    if (!selectedConnectionId) {
      throw new Error(tRef.current("agent.noConnection"));
    }
    if (!selectedHarness) {
      throw new Error(tRef.current("agent.noHarness"));
    }
    const existing = sessionRef.current;
    if (
      existing &&
      existing.connectionId === selectedConnectionId &&
      existing.harnessId === selectedHarness.id
    ) {
      setModelInfo(existing.modelInfo ?? null);
      return existing;
    }
    if (existing) {
      sessionRef.current = null;
      await ipc.agentSessionClose(existing.sessionId).catch(() => {});
      if (generation !== sessionGenerationRef.current) {
        throw new AgentOperationCancelled();
      }
    }
    setSessionStatus("starting");
    const info = await ipc.agentSessionStart({
      connectionId: selectedConnectionId,
      harnessId: selectedHarness.id,
      mode,
    });
    if (generation !== sessionGenerationRef.current) {
      void ipc.agentSessionClose(info.sessionId).catch(() => {});
      throw new AgentOperationCancelled();
    }
    sessionRef.current = info;
    setModelInfo(info.modelInfo ?? null);
    if (!activeHistoryIdRef.current) {
      activeHistoryIdRef.current = info.sessionId;
    }
    setSessionStatus(info.status);
    return info;
  };

  const sendParallel = async (text: string) => {
    const generation = sessionGenerationRef.current;
    if (!selectedHarness) {
      throw new Error(tRef.current("agent.noHarness"));
    }
    clearIdleTimer();
    const history: AgentPromptMessage[] = messages
      .filter(
        (item) =>
          !item.pending && item.content.trim() && item.role !== undefined
      )
      .slice(-19)
      .map((item) => ({ role: item.role, content: item.content }));
    history.push({ role: "user", content: text });

    setBusy(true);
    setError("");
    setInput("");
    setMessages((prev) => [
      ...prev,
      ...parallelTargets.map((target) => ({
        id: `user-parallel-${target.connectionId}-${Date.now()}`,
        role: "user" as const,
        content: text,
        serverLabel: target.name,
      })),
    ]);
    setApprovals([]);
    setUsage(null);
    setModelInfo(null);
    setSessionStatus("running");

    const sessions = parallelSessionsRef.current;
    for (const [id, info] of Array.from(sessions.entries())) {
      if (
        !parallelTargets.some(
          (target) => target.connectionId === info.connectionId
        )
      ) {
        sessions.delete(id);
        void ipc.agentSessionClose(id).catch(() => {});
      }
    }
    try {
      const started = await Promise.all(
        parallelTargets.map(async (target) => {
          let info = Array.from(sessions.values()).find(
            (item) =>
              item.connectionId === target.connectionId &&
              item.harnessId === selectedHarness.id
          );
          if (!info) {
            info = await ipc.agentSessionStart({
              connectionId: target.connectionId,
              harnessId: selectedHarness.id,
              mode,
            });
            if (generation !== sessionGenerationRef.current) {
              void ipc.agentSessionClose(info.sessionId).catch(() => {});
              throw new AgentOperationCancelled();
            }
            sessions.set(info.sessionId, info);
          }
          if (!activeHistoryIdRef.current) {
            activeHistoryIdRef.current = info.sessionId;
          }
          const turnId = createTurnId();
          activeTurnIdsRef.current.add(turnId);
          turnLabelsRef.current.set(turnId, target.name);
          const result = await ipc.agentPrompt({
            sessionId: info.sessionId,
            turnId,
            mode,
            messages: history,
          });
          if (!result.accepted) {
            throw new Error("prompt was not accepted");
          }
          if (generation !== sessionGenerationRef.current) {
            void ipc.agentSessionClose(info.sessionId).catch(() => {});
            throw new AgentOperationCancelled();
          }
          return info;
        })
      );
      if (generation !== sessionGenerationRef.current) return;
      const model = started.find((info) => info.modelInfo)?.modelInfo ?? null;
      if (model) setModelInfo(model);
    } catch (e) {
      if (
        e instanceof AgentOperationCancelled ||
        generation !== sessionGenerationRef.current
      ) {
        return;
      }
      activeTurnIdsRef.current.clear();
      turnLabelsRef.current.clear();
      clearStopTimer();
      currentTurnRef.current = null;
      setBusy(false);
      setSessionStatus("error");
      setError(backendError(String(e)));
      const stale = Array.from(parallelSessionsRef.current.values());
      parallelSessionsRef.current.clear();
      for (const item of stale) {
        void ipc.agentSessionClose(item.sessionId).catch(() => {});
      }
      setMessages((prev) =>
        prev.map((item) =>
          item.pending
            ? {
                ...item,
                content: item.content || tRef.current("agent.turnError"),
                pending: false,
              }
            : item
        )
      );
    }
  };

  const sendText = async (override?: string) => {
    const generation = sessionGenerationRef.current;
    const text = (override ?? input).trim();
    if (!text || busy || !canSend) return;
    lastPromptRef.current = text;
    if (isParallel) {
      await sendParallel(text);
      return;
    }
    clearIdleTimer();
    if (parallelSessionsRef.current.size > 0) {
      const stale = Array.from(parallelSessionsRef.current.values());
      parallelSessionsRef.current.clear();
      for (const item of stale) {
        void ipc.agentSessionClose(item.sessionId).catch(() => {});
      }
    }
    setBusy(true);
    setError("");
    try {
      const session = await ensureSession();
      if (generation !== sessionGenerationRef.current) return;
      const history: AgentPromptMessage[] = messages
        .filter(
          (item) =>
            !item.pending && item.content.trim() && item.role !== undefined
        )
        .slice(-19)
        .map((item) => ({ role: item.role, content: item.content }));
      history.push({ role: "user", content: text });

      const turnId = createTurnId();
      currentTurnRef.current = turnId;
      setInput("");
      setMessages((prev) => [
        ...prev,
        {
          id: `user-${turnId}`,
          role: "user",
          content: text,
          turnId,
        },
        {
          id: `assistant-${turnId}`,
          role: "assistant",
          content: "",
          turnId,
          pending: true,
        },
      ]);
      setApprovals([]);
      setUsage(null);
      setSessionStatus("running");
      const result = await ipc.agentPrompt({
        sessionId: session.sessionId,
        turnId,
        mode,
        messages: history,
      });
      if (generation !== sessionGenerationRef.current) return;
      if (!result.accepted && currentTurnRef.current === turnId) {
        throw new Error("prompt was not accepted");
      }
    } catch (e) {
      if (
        e instanceof AgentOperationCancelled ||
        generation !== sessionGenerationRef.current
      ) {
        return;
      }
      clearStopTimer();
      currentTurnRef.current = null;
      setBusy(false);
      setSessionStatus("error");
      setError(backendError(String(e)));
      const stale = sessionRef.current;
      sessionRef.current = null;
      if (stale) {
        void ipc.agentSessionClose(stale.sessionId).catch(() => {});
      }
      setMessages((prev) =>
        prev.map((item) =>
          item.pending
            ? {
                ...item,
                content: item.content || tRef.current("agent.turnError"),
                pending: false,
              }
            : item
        )
      );
    }
  };

  const stopTurn = async () => {
    const current = sessionRef.current;
    if (parallelSessionsRef.current.size > 0 && busy) {
      setSessionStatus("stopping");
      const sessions = Array.from(parallelSessionsRef.current.keys());
      await Promise.all(
        sessions.map((sessionId) =>
          ipc.agentCancel(sessionId).catch(() => false)
        )
      );
      clearStopTimer();
      currentTurnRef.current = null;
      activeTurnIdsRef.current.clear();
      setBusy(false);
      setSessionStatus("stopped");
      scheduleIdleTimer();
      setMessages((prev) =>
        prev.map((item) =>
          item.pending
            ? {
                ...item,
                content: item.content || tRef.current("agent.stopped"),
                pending: false,
              }
            : item
        )
      );
      return;
    }
    if (!current || !busy) return;
    const turnId = currentTurnRef.current;
    setSessionStatus("stopping");
    setError("");
    try {
      const cancelled = await ipc.agentCancel(current.sessionId);
      if (!cancelled) {
        sessionRef.current = null;
        clearStopTimer();
        currentTurnRef.current = null;
        setBusy(false);
        setSessionStatus("stopped");
        await ipc.agentSessionClose(current.sessionId).catch(() => {});
        setError(tRef.current("agent.stopFallback"));
        scheduleIdleTimer();
        setMessages((prev) =>
          prev.map((item) =>
            item.role === "assistant" &&
            item.turnId === turnId &&
            !item.content.trim()
              ? {
                  ...item,
                  content: tRef.current("agent.stopped"),
                  pending: false,
                }
              : item
          )
        );
        return;
      }
      if (turnId) {
        clearStopTimer();
        stopTimerRef.current = window.setTimeout(() => {
          if (currentTurnRef.current !== turnId) return;
          if (sessionRef.current?.sessionId === current.sessionId) {
            sessionRef.current = null;
            setModelInfo(null);
          }
          void ipc.agentSessionClose(current.sessionId).catch(() => {});
          currentTurnRef.current = null;
          setBusy(false);
          setSessionStatus("stopped");
          scheduleIdleTimer();
          setMessages((prev) =>
            prev.map((item) =>
              item.role === "assistant" && item.turnId === turnId
                ? {
                    ...item,
                    content: item.content || tRef.current("agent.stopped"),
                    pending: false,
                  }
                : item
            )
          );
        }, 12_000);
      }
    } catch (e) {
      setError(backendError(String(e)));
      setBusy(false);
      setSessionStatus("error");
      scheduleIdleTimer();
    }
  };

  const startNewChat = async () => {
    if (busy) {
      const confirmed = await confirmDialog({
        title: t("agent.newChatTitle"),
        message: t("agent.newChatMsg"),
        confirmText: t("agent.newChatConfirm"),
        danger: true,
      });
      if (!confirmed) return;
    }
    flushPendingHistory();
    await closeCurrentSession(true);
    activeHistoryIdRef.current = null;
    setHistoryLocked(false);
    lastSavedHistoryRef.current = "";
    historySaveWarnedRef.current = false;
    setMessages([]);
    setToolCalls([]);
    setApprovals([]);
    setUsage(null);
    setError("");
    setInput("");
    void refreshHistory();
  };

  const chooseHarness = (id: string) => {
    setSelectedHarnessId(id);
    saveSettings({ ...loadSettings(), agentHarnessId: id });
    if (
      sessionRef.current &&
      sessionRef.current.harnessId !== id &&
      !busy
    ) {
      flushPendingHistory();
      activeHistoryIdRef.current = null;
      lastSavedHistoryRef.current = "";
      void closeCurrentSession(false);
    }
  };

  const chooseMode = (next: AgentMode) => {
    setMode(next);
    saveSettings({ ...loadSettings(), agentMode: next });
  };

  const chooseDock = (
    position: AgentDockPosition,
    event: React.MouseEvent<HTMLButtonElement>
  ) => {
    setDockPosition(position);
    event.currentTarget.closest("details")?.removeAttribute("open");
  };

  const decideApproval = async (
    approval: UiApproval,
    decision: AgentApprovalDecision
  ) => {
    const session = sessionRef.current;
    const parallelSession =
      approval.sessionId && parallelSessionsRef.current.get(approval.sessionId);
    const target = parallelSession ?? session;
    if (!target || approval.status !== "pending") return;
    try {
      const ok = await ipc.agentApprove({
        sessionId: target.sessionId,
        turnId: approval.turnId,
        requestId: approval.requestId,
        decision,
      });
      if (!ok) throw new Error("approval was not accepted");
      setApprovals((prev) =>
        prev.map((item) =>
          item.turnId === approval.turnId &&
          item.requestId === approval.requestId
            ? {
                ...item,
                status: decision === "deny" ? "denied" : "approved",
                decision,
              }
            : item
        )
      );
    } catch (e) {
      setError(backendError(String(e)));
    }
  };

  const openSettings = () => {
    const state = useApp.getState();
    state.setSettingsTab("agent");
    state.setActivity("settings");
  };

  const chooseConnection = (connectionId: string) => {
    setPinnedConnectionIds([]);
    if (connectionId === defaultConnectionId) {
      setPinnedConnectionId(null);
    } else {
      setPinnedConnectionId(connectionId);
    }
  };

  const harnessBadge = selectedHarness
    ? `${selectedHarness.name} ${
        selectedHarness.detectedVersion
          ? selectedHarness.detectedVersion
          : selectedHarness.installed && !selectedHarness.reuseLocal
            ? selectedHarness.pluginVersion
          : `· ${t("agent.notInstalled")}`
      }`
    : t("agent.loading");

  return (
    <aside
      className={
        "workspace-agent-panel" +
        (panelExposed ? "" : " is-hidden") +
        (!canUseHarness ? " is-unavailable" : "")
      }
      aria-hidden={!panelExposed}
    >
      <div className="agent-panel__head">
        <div className="agent-panel__title-row">
          <Icon name="sparkles" size={15} />
          <span className="agent-panel__title">{t("agent.title")}</span>
          <span
            className={
              "agent-harness-badge" +
              (canUseHarness ? " is-ready" : " is-missing")
            }
            title={harnessBadge}
          >
            {harnessBadge}
          </span>
        </div>
        <div className="agent-panel__head-actions">
          <details className="agent-dock-menu">
            <summary
              className="ds-btn ds-btn--tertiary ds-btn--icon"
              title={t("agent.dock")}
            >
              <Icon
                name={
                  dockPosition === "bottom" ? "panel-bottom" : "panel-right"
                }
                size={14}
              />
            </summary>
            <div className="agent-dock-menu__popover">
              {(
                [
                  ["right", "agent.dock.right", "panel-right"],
                  ["left", "agent.dock.left", "panel-left"],
                  ["bottom", "agent.dock.bottom", "panel-bottom"],
                ] as const
              ).map(([position, labelKey, icon]) => (
                <button
                  key={position}
                  type="button"
                  className={
                    "agent-dock-menu__item" +
                    (dockPosition === position ? " is-active" : "")
                  }
                  onClick={(event) => chooseDock(position, event)}
                >
                  <Icon name={icon} size={13} />
                  <span>{t(labelKey)}</span>
                  {dockPosition === position && (
                    <Icon name="check-circle" size={12} />
                  )}
                </button>
              ))}
            </div>
          </details>
          <details
            className="agent-history-menu"
            ref={historyMenuRef}
            onToggle={(event) => {
              const open = event.currentTarget.open;
              setHistoryOpen(open);
              if (open) void refreshHistory();
            }}
          >
            <summary
              className="ds-btn ds-btn--tertiary ds-btn--icon"
              title={t("agent.history")}
            >
              <Icon name="clock" size={14} />
            </summary>
            <div className="agent-history-menu__popover">
              <div className="agent-history-menu__head">
                <span>{t("agent.history")}</span>
                <button
                  className="ds-btn ds-btn--tertiary ds-btn--icon"
                  type="button"
                  title={t("agent.retry")}
                  onClick={() => void refreshHistory()}
                >
                  <Icon name="refresh" size={12} />
                </button>
              </div>
              {historyLoading && historySessions.length === 0 ? (
                <div className="agent-history-menu__empty">
                  {t("agent.history.loading")}
                </div>
              ) : historySessions.length === 0 ? (
                <div className="agent-history-menu__empty">
                  {t("agent.history.empty")}
                </div>
              ) : (
                <div className="agent-history-menu__list">
                  {historySessions.map((session) => (
                    <div className="agent-history-item" key={session.id}>
                      <button
                        className="agent-history-item__main"
                        type="button"
                        onClick={() => void loadHistorySession(session.id)}
                      >
                        <span
                          className="agent-history-item__title"
                          title={session.title}
                        >
                          {session.title || t("agent.history.untitled")}
                        </span>
                        <span className="agent-history-item__meta">
                          {formatHistoryTime(session.updatedAt)} ·{" "}
                          {t("agent.history.messages", {
                            n: session.messageCount,
                          })}
                        </span>
                      </button>
                      <button
                        className="agent-history-item__delete"
                        type="button"
                        title={t("agent.history.delete")}
                        aria-label={t("agent.history.delete")}
                        onClick={(event) => {
                          event.stopPropagation();
                          void deleteHistorySession(session);
                        }}
                      >
                        <Icon name="trash" size={12} />
                      </button>
                    </div>
                  ))}
                </div>
              )}
              {historyError && (
                <div className="agent-history-menu__error">
                  {t("agent.history.loadFailed", { e: historyError })}
                </div>
              )}
            </div>
          </details>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            title={t("agent.settings")}
            onClick={openSettings}
          >
            <Icon name="settings" size={14} />
          </button>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            title={t("agent.newChat")}
            onClick={() => void startNewChat()}
          >
            <Icon name="plus" size={14} />
          </button>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon"
            type="button"
            title={t("agent.close")}
            onClick={() => setAgentPanelOpen(false)}
          >
            <Icon name="x" size={14} />
          </button>
        </div>
      </div>

      <div className="agent-panel__meta">
        <span
          className="agent-server-badge"
          title={selectedServerLabel}
        >
          <Icon name="terminal" size={12} />
          <span>{selectedServerLabel}</span>
        </span>
        {selectedHarness && (
          <span className="agent-harness-meta" title={selectedHarness.license}>
            {selectedHarness.harnessName}
          </span>
        )}
        {modelInfo && (
          <span
            className="agent-model-badge"
            title={`${t("agent.model")}: ${modelInfo}`}
          >
            <Icon name="sparkles" size={11} />
            <span>{modelInfo}</span>
          </span>
        )}
      </div>

      {!selectedConnectionId && messages.length === 0 ? (
        <div className="agent-panel__empty">
          <span className="agent-panel__empty-icon">
            <Icon name="terminal" size={20} />
          </span>
          <div>{t("agent.noConnection")}</div>
        </div>
      ) : harnessesLoading &&
        harnesses.length === 0 &&
        messages.length === 0 ? (
        <div className="agent-panel__empty">
          <div>{t("agent.loading")}</div>
        </div>
      ) : !canUseHarness && messages.length === 0 ? (
        <div className="agent-install-guide">
          <span className="agent-panel__empty-icon">
            <Icon name="sparkles" size={20} />
          </span>
          <div className="agent-install-guide__title">
            {t("agent.noHarness")}
          </div>
          <div className="agent-install-guide__text">
            {t("agent.noHarnessHint")}
          </div>
          <div className="agent-install-guide__text">
            {t("agent.installGuide")}
          </div>
          <div className="agent-install-guide__text is-muted">
            {t("agent.installAutoLater")}
          </div>
          {selectedHarness && (
            <div className="agent-install-guide__card">
              <div className="agent-install-guide__card-head">
                <strong>{selectedHarness.name}</strong>
                <span>v{selectedHarness.pluginVersion}</span>
                <span>{selectedHarness.license}</span>
                <span>
                  {selectedHarness.installed && selectedHarness.detectedVersion
                    ? selectedHarness.detectedVersion
                    : t("agent.notInstalled")}
                </span>
              </div>
              {selectedHarness.installHint && (
                <div className="agent-install-guide__card-hint">
                  {selectedHarness.installHint}
                </div>
              )}
            </div>
          )}
          {harnessError && (
            <div className="agent-error">
              {t("agent.loadError", { e: harnessError })}
            </div>
          )}
          <label className="agent-install-guide__select">
            <span>{t("agent.harness")}</span>
            <select
              className="ds-select"
              value={selectedHarness?.id ?? ""}
              onChange={(event) => chooseHarness(event.target.value)}
            >
              {harnesses.length === 0 && (
                <option value="">{t("agent.noHarness")}</option>
              )}
              {harnesses.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.name}
                  {item.detectedVersion
                    ? ` ${item.detectedVersion}`
                    : item.installed && !item.reuseLocal
                      ? ` ${item.pluginVersion}`
                    : ` · ${t("agent.notInstalled")}`}
                </option>
              ))}
            </select>
          </label>
          <div className="agent-install-guide__actions">
            {harnessError && (
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={harnessesLoading}
                onClick={() => void refreshHarnesses()}
              >
                {t("agent.retry")}
              </button>
            )}
            <button
              className="ds-btn ds-btn--brand ds-btn--sm"
              type="button"
              onClick={openSettings}
            >
              {t("agent.openSettings")}
            </button>
          </div>
        </div>
      ) : (
        <>
          <div className="agent-panel__body">
            {messages.length === 0 && !busy ? (
              <div className="agent-panel__empty is-inline">
                <span className="agent-panel__empty-icon">
                  <Icon name="sparkles" size={20} />
                </span>
                <div>{t("agent.empty")}</div>
                <div className="agent-quick-prompts">
                  {QUICK_PROMPTS.map((item) => (
                    <button
                      key={item.labelKey}
                      className="agent-quick-prompt"
                      type="button"
                      onClick={() => void sendText(t(item.promptKey))}
                    >
                      {t(item.labelKey)}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              timeline.map((item) =>
                item.kind === "tools" ? (
                  <AgentToolRun key={item.id} tools={item.tools} />
                ) : (
                  <div
                    key={item.message.id}
                    className={
                      "agent-msg agent-msg--" +
                      (item.message.role === "user" ? "user" : "assistant")
                    }
                  >
                    {item.message.role === "assistant" && (
                      <div className="agent-msg__role">
                        {t("agent.roleAssistant")}
                        {item.message.serverLabel && (
                          <span
                            className="agent-msg__server"
                            title={item.message.serverLabel}
                          >
                            {item.message.serverLabel}
                          </span>
                        )}
                      </div>
                    )}
                    <div className="agent-msg__content">
                      {item.message.pending && !item.message.content ? (
                        <span className="agent-thinking">
                          {t("agent.thinking")}
                        </span>
                      ) : item.message.role === "assistant" ? (
                        <AgentMarkdown content={item.message.content} />
                      ) : (
                        item.message.content
                      )}
                    </div>
                  </div>
                )
              )
            )}

            {approvals.map((approval) => (
              <div
                className="agent-approval-card"
                key={`${approval.turnId}:${approval.requestId}`}
              >
                <div className="agent-approval-card__head">
                  <Icon name="alert-triangle" size={13} />
                  <span>{t("agent.approval")}</span>
                  {approval.serverLabel && (
                    <span className="agent-approval-card__server" title={approval.serverLabel}>
                      {approval.serverLabel}
                    </span>
                  )}
                  <span className="agent-approval-card__tool">
                    {approval.toolName}
                  </span>
                  {approval.risk && (
                    <span
                      className={
                        "agent-approval-card__risk" +
                        (approval.risk === "write" ? " is-write" : "")
                      }
                    >
                      {approval.risk === "write"
                        ? t("agent.approval.riskWrite")
                        : t("agent.approval.riskRead")}
                    </span>
                  )}
                </div>
                {approval.summary && (
                  <div className="agent-approval-card__summary">
                    {approval.summary}
                  </div>
                )}
                <pre>{summarizeArguments(approval.arguments)}</pre>
                {approval.status === "pending" ? (
                  <div className="agent-approval-card__actions">
                    <button
                      className="ds-btn ds-btn--brand ds-btn--sm"
                      type="button"
                      onClick={() =>
                        void decideApproval(approval, "allow_once")
                      }
                    >
                      {t("agent.approval.allowOnce")}
                    </button>
                    <button
                      className="ds-btn ds-btn--secondary ds-btn--sm"
                      type="button"
                      onClick={() =>
                        void decideApproval(approval, "allow_session")
                      }
                    >
                      {t("agent.approval.allowSession")}
                    </button>
                    <button
                      className="ds-btn ds-btn--danger-subtle ds-btn--sm"
                      type="button"
                      onClick={() => void decideApproval(approval, "deny")}
                    >
                      {t("agent.approval.deny")}
                    </button>
                  </div>
                ) : (
                  <span
                    className={
                      "agent-approval-card__result is-" + approval.status
                    }
                  >
                    {approval.status === "approved"
                      ? t("agent.approval.approved")
                      : t("agent.approval.denied")}
                  </span>
                )}
              </div>
            ))}

            {error && (
              <div className="agent-error" role="alert">
                <span>{error}</span>
                <div className="agent-error__actions">
                  {harnessError && (
                    <button
                      className="ds-btn ds-btn--secondary ds-btn--sm"
                      type="button"
                      onClick={() => void refreshHarnesses()}
                    >
                      {t("agent.retry")}
                    </button>
                  )}
                  {!harnessError && lastPromptRef.current && !busy && (
                    <button
                      className="ds-btn ds-btn--secondary ds-btn--sm"
                      type="button"
                      onClick={() => {
                        const prompt = lastPromptRef.current;
                        if (prompt) void sendText(prompt);
                      }}
                    >
                      {t("agent.retry")}
                    </button>
                  )}
                  <button
                    className="ds-btn ds-btn--secondary ds-btn--sm"
                    type="button"
                    onClick={openSettings}
                  >
                    {t("agent.openSettings")}
                  </button>
                </div>
              </div>
            )}
            {harnessError && !error && (
              <div className="agent-error" role="alert">
                <span>{t("agent.loadError", { e: harnessError })}</span>
                <div className="agent-error__actions">
                  <button
                    className="ds-btn ds-btn--secondary ds-btn--sm"
                    type="button"
                    onClick={() => void refreshHarnesses()}
                  >
                    {t("agent.retry")}
                  </button>
                  <button
                    className="ds-btn ds-btn--secondary ds-btn--sm"
                    type="button"
                    onClick={openSettings}
                  >
                    {t("agent.openSettings")}
                  </button>
                </div>
              </div>
            )}
            {historyLocked && (
              <div className="agent-error" role="alert">
                <span>{t("agent.history.targetUnavailable")}</span>
                <div className="agent-error__actions">
                  <button
                    className="ds-btn ds-btn--secondary ds-btn--sm"
                    type="button"
                    onClick={() => void startNewChat()}
                  >
                    {t("agent.newChat")}
                  </button>
                </div>
              </div>
            )}
            <div ref={bottomRef} />
          </div>

          <div className="agent-composer">
            <div className="agent-composer__toolbar">
              <div
                className="agent-mode-switch"
                role="radiogroup"
                aria-label={t("agent.mode")}
              >
                {(
                  [
                    ["ask", "agent.mode.ask", "agent.mode.askHint"],
                    ["agent", "agent.mode.agent", "agent.mode.agentHint"],
                  ] as const
                ).map(([value, labelKey, hintKey]) => (
                  <button
                    key={value}
                    type="button"
                    role="radio"
                    aria-checked={mode === value}
                    className={
                      "agent-mode-switch__btn" +
                      (mode === value ? " is-active" : "")
                    }
                    title={t(hintKey)}
                    disabled={busy}
                    onClick={() => chooseMode(value)}
                  >
                    {t(labelKey)}
                  </button>
                ))}
              </div>

              <label className="agent-inline-select">
                <Icon name="sparkles" size={12} />
                <select
                  value={selectedHarness?.id ?? ""}
                  aria-label={t("agent.harness")}
                  disabled={busy}
                  onChange={(event) => chooseHarness(event.target.value)}
                >
                  {installedHarnesses.length === 0 && (
                    <option value="">{t("agent.noHarness")}</option>
                  )}
                  {installedHarnesses.map((item) => (
                    <option key={item.id} value={item.id}>
                      {item.name}
                    </option>
                  ))}
                </select>
              </label>

              <label className="agent-inline-select">
                <Icon name="terminal" size={12} />
                <select
                  value={selectedConnectionId ?? ""}
                  aria-label={t("agent.server")}
                  disabled={busy || isParallel}
                  onChange={(event) =>
                    chooseConnection(event.target.value)
                  }
                >
                  {connectedTabs.map((item) => (
                    <option key={item.connectionId} value={item.connectionId}>
                      {item.title}
                    </option>
                  ))}
                </select>
              </label>
            </div>

            {connectedTabs.length > 1 && (
              <div className="agent-parallel-targets" role="group" aria-label={t("agent.server")}>
                <span className="agent-parallel-targets__hint">
                  {t("agent.server")}
                </span>
                {connectedTabs.map((item) => (
                  <label
                    key={item.connectionId}
                    className="agent-parallel-target"
                    title={item.title}
                  >
                    <input
                      type="checkbox"
                      checked={pinnedConnectionIds.includes(item.connectionId)}
                      disabled={busy}
                      onChange={() =>
                        setPinnedConnectionIds((prev) =>
                          toggleParallelTarget(prev, item.connectionId)
                        )
                      }
                    />
                    <span>{item.title}</span>
                  </label>
                ))}
              </div>
            )}

            <textarea
              ref={composerRef}
              rows={3}
              value={input}
              placeholder={t("agent.inputPh")}
              disabled={!selectedConnectionId || !canUseHarness || historyLocked}
              onChange={(event) => setInput(event.target.value)}
              onKeyDown={(event) => {
                if (
                  event.key === "Enter" &&
                  !event.shiftKey &&
                  !event.nativeEvent.isComposing &&
                  event.keyCode !== 229
                ) {
                  event.preventDefault();
                  void sendText();
                }
              }}
            />

            <div className="agent-composer__footer">
              <span className="agent-composer__hint">{t("agent.hint")}</span>
              {usage && (
                <span className="agent-composer__usage">
                  {t("agent.usage", {
                    input: usage.inputTokens,
                    output: usage.outputTokens,
                  })}
                </span>
              )}
              {busy ? (
                <button
                  className="ds-btn ds-btn--danger-subtle ds-btn--sm"
                  type="button"
                  disabled={stopping}
                  onClick={() => void stopTurn()}
                >
                  <Icon name="x-circle" size={13} />
                  {stopping ? t("agent.stopping") : t("agent.stop")}
                </button>
              ) : (
                <button
                  className="ds-btn ds-btn--brand ds-btn--sm"
                  type="button"
                  disabled={!input.trim() || !canSend}
                  onClick={() => void sendText()}
                >
                  <Icon name="send" size={13} />
                  {t("agent.send")}
                </button>
              )}
            </div>
          </div>
        </>
      )}
    </aside>
  );
}

export function AgentPanel({ visible }: { visible: boolean }) {
  const tabs = useApp((s) => s.tabs);
  const activeTabId = useApp((s) => s.activeTabId);
  const setAgentRunning = useApp((s) => s.setAgentRunning);
  const visitedRef = useRef<Set<string>>(new Set());
  if (activeTabId) {
    visitedRef.current.add(activeTabId);
  }
  const openIds = new Set(tabs.map((tab) => tab.id));
  const visitedIds = Array.from(visitedRef.current).filter((id) =>
    openIds.has(id)
  );
  const activeId =
    activeTabId && openIds.has(activeTabId) ? activeTabId : null;
  const [runningTabs, setRunningTabs] = useState<Set<string | null>>(
    () => new Set()
  );
  const handleRunningChange = useCallback(
    (tabId: string | null, running: boolean) => {
      setRunningTabs((prev) => {
        if (prev.has(tabId) === running) return prev;
        const next = new Set(prev);
        if (running) {
          next.add(tabId);
        } else {
          next.delete(tabId);
        }
        return next;
      });
    },
    []
  );
  useEffect(() => {
    setAgentRunning(runningTabs.size > 0);
  }, [runningTabs, setAgentRunning]);
  useEffect(() => {
    return () => setAgentRunning(false);
  }, [setAgentRunning]);

  if (visitedIds.length === 0) {
    return (
      <AgentPanelTab
        key="agent-empty"
        tabId={null}
        visible={visible}
        active
        onRunningChange={handleRunningChange}
      />
    );
  }
  return (
    <>
      {visitedIds.map((id) => (
        <AgentPanelTab
          key={id}
          tabId={id}
          visible={visible}
          active={id === activeId}
          onRunningChange={handleRunningChange}
        />
      ))}
    </>
  );
}
