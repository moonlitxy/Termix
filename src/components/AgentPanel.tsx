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
import { AgentDropdown } from "./AgentDropdown";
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
  contextUsagePercent,
  formatDuration,
  formatTokenCount,
} from "../lib/agentMetrics";
import {
  compactMessagesToWindow,
  estimateMessagesTokens,
} from "../lib/contextWindow";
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
  AgentPromptMessage,
  AgentSessionInfo,
  AgentSessionStatus,
  DirectApiSettingsView,
  HarnessModelOption,
  HarnessPluginView,
} from "../types";

const AGENT_MODELS_KEY = "termix.agentModelByHarness";
const AGENT_EFFORTS_KEY = "termix.agentEffortByHarness";
const DEFAULT_REASONING_EFFORT = "medium";
const REASONING_EFFORTS = ["low", "medium", "high", "xhigh", "max"] as const;

type ReasoningEffort = (typeof REASONING_EFFORTS)[number];

function loadAgentModelSelections(): Record<string, string> {
  try {
    const raw = localStorage.getItem(AGENT_MODELS_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const result: Record<string, string> = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof value === "string" && value.trim()) {
        result[key] = value.trim();
      }
    }
    return result;
  } catch {
    return {};
  }
}

function saveAgentModelSelections(map: Record<string, string>): void {
  try {
    localStorage.setItem(AGENT_MODELS_KEY, JSON.stringify(map));
  } catch {
    /* ignore quota/private mode */
  }
}

function loadAgentEfforts(): Record<string, ReasoningEffort> {
  try {
    const raw = localStorage.getItem(AGENT_EFFORTS_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const result: Record<string, ReasoningEffort> = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (
        typeof value === "string" &&
        (REASONING_EFFORTS as readonly string[]).includes(value)
      ) {
        result[key] = value as ReasoningEffort;
      }
    }
    return result;
  } catch {
    return {};
  }
}

function saveAgentEfforts(map: Record<string, ReasoningEffort>): void {
  try {
    localStorage.setItem(AGENT_EFFORTS_KEY, JSON.stringify(map));
  } catch {
    /* ignore quota/private mode */
  }
}

function buildDirectApiHarness(
  api: DirectApiSettingsView,
  label: string
): HarnessPluginView {
  return {
    id: "direct-api",
    name: label,
    pluginVersion: "builtin",
    protocol: "direct-api",
    license: "Built-in",
    installed: true,
    enabled: true,
    adapterPath: null,
    harnessName: label,
    reuseLocal: true,
    minVersion: "0.0.0",
    supportedVersionRange: "*",
    detectedPath: null,
    detectedVersion: null,
    source: null,
    compatible: api.configured,
    installHint: null,
    error: null,
    warning: null,
    downloadSupported: false,
    managedVersions: [],
    activeVersion: null,
    fixedVersion: null,
    canRollback: false,
  };
}

function harnessDisplayName(
  item: HarnessPluginView,
  t: (key: string, vars?: Record<string, string | number>) => string
): string {
  return item.installed
    ? item.name
    : `${item.name} · ${t("agent.notInstalled")}`;
}

function displayModelName(name: string): string {
  const raw = name.trim();
  const separator = raw.lastIndexOf(" · ");
  return separator > 0 ? raw.slice(0, separator).trim() : raw;
}

function modelOptionDisplay(
  item: HarnessModelOption
): { label: string; hint?: string } {
  const rawName = (item.name || item.id).trim();
  const separator = rawName.lastIndexOf(" · ");
  const providerFromName =
    separator > 0 ? rawName.slice(separator + 3).trim() : "";
  const nameWithoutProvider =
    separator > 0 ? rawName.slice(0, separator).trim() : rawName;
  const slash = item.id.lastIndexOf("/");
  const providerFromId = slash > 0 ? item.id.slice(0, slash) : "";
  const label =
    nameWithoutProvider === item.id && slash > 0
      ? item.id.slice(slash + 1)
      : nameWithoutProvider;
  const hint =
    providerFromName ||
    (providerFromId && providerFromId !== label ? providerFromId : "");
  return { label, ...(hint ? { hint } : {}) };
}

interface UiMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  turnId?: string;
  pending?: boolean;
  durationMs?: number;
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

function monotonicNow(): number {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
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
            {formatDuration(tool.durationMs)}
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
            {formatDuration(totalDuration)}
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
  const [directApi, setDirectApi] = useState<DirectApiSettingsView | null>(
    null
  );
  const [selectedHarnessId, setSelectedHarnessId] = useState(
    () => loadSettings().agentHarnessId
  );
  const [sessionModelsByHarness, setSessionModelsByHarness] = useState<
    Record<string, HarnessModelOption[]>
  >({});
  const [fetchedModelsByHarness, setFetchedModelsByHarness] = useState<
    Record<string, HarnessModelOption[]>
  >({});
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsFetchError, setModelsFetchError] = useState("");
  const modelsRequestRef = useRef<{ key: string; seq: number }>({
    key: "",
    seq: 0,
  });
  const [modelsReloadTick, setModelsReloadTick] = useState(0);
  const [sessionModelIds, setSessionModelIds] = useState<
    Record<string, string>
  >({});
  const [selectedModels, setSelectedModels] = useState<Record<string, string>>(
    loadAgentModelSelections
  );
  const [selectedEfforts, setSelectedEfforts] = useState<
    Record<string, ReasoningEffort>
  >(loadAgentEfforts);
  const mode = "agent" as const;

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
  const turnStartedAtRef = useRef<Map<string, number>>(new Map());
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
  const takeTurnDuration = (turnId?: string): number | undefined => {
    if (!turnId) return undefined;
    const startedAt = turnStartedAtRef.current.get(turnId);
    if (startedAt === undefined) return undefined;
    turnStartedAtRef.current.delete(turnId);
    return Math.max(0, Math.round(monotonicNow() - startedAt));
  };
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

  const allHarnesses = useMemo(() => {
    if (!directApi?.configured) return harnesses;
    return [
      ...harnesses,
      buildDirectApiHarness(directApi, t("agent.directApi")),
    ];
  }, [harnesses, directApi, t]);
  const installedHarnesses = useMemo(
    () =>
      allHarnesses.filter(
        (item) => item.installed && item.enabled && item.compatible
      ),
    [allHarnesses]
  );
  const selectedHarness = useMemo(() => {
    const preferred = allHarnesses.find(
      (item) => item.id === selectedHarnessId
    );
    if (
      preferred &&
      preferred.installed &&
      preferred.enabled &&
      preferred.compatible
    ) {
      return preferred;
    }
    const fallback = allHarnesses.find(
      (item) => item.installed && item.enabled && item.compatible
    );
    return fallback ?? preferred ?? allHarnesses[0] ?? null;
  }, [allHarnesses, selectedHarnessId]);
  const activeHarnessId = selectedHarness?.id ?? "";
  const selectedEffort =
    selectedEfforts[activeHarnessId] ?? DEFAULT_REASONING_EFFORT;
  const currentModelChoice = selectedModels[activeHarnessId] ?? "";
  const modelOptions = useMemo<HarnessModelOption[]>(() => {
    if (!selectedHarness) return [];
    const combined: HarnessModelOption[] = [];
    const append = (items?: HarnessModelOption[]) => {
      for (const item of items ?? []) {
        const existing = combined.find((entry) => entry.id === item.id);
        if (!existing) {
          combined.push({ ...item });
        } else if (
          existing.contextWindow === undefined &&
          item.contextWindow !== undefined
        ) {
          existing.contextWindow = item.contextWindow;
        }
      }
    };
    append(fetchedModelsByHarness[selectedHarness.id]);
    append(sessionModelsByHarness[selectedHarness.id]);
    if (selectedHarness.id === "direct-api") {
      const models =
        directApi?.models && directApi.models.length > 0
          ? directApi.models
          : directApi?.model
            ? [directApi.model]
            : [];
      append(models.map((id) => ({ id, name: id })));
    }
    return combined;
  }, [
    selectedHarness,
    sessionModelsByHarness,
    fetchedModelsByHarness,
    directApi,
  ]);
  const selectableModels = modelOptions;
  const modelListTitle = modelsFetchError
    ? modelsFetchError || t("agent.modelFetchFailed")
    : modelsLoading
      ? t("agent.modelLoading")
      : modelOptions.length > 0
        ? t("agent.modelFromProvider")
        : t("agent.modelEmpty");
  const modelSelectValue = (() => {
    if (selectableModels.length === 0) return "";
    const preferred =
      currentModelChoice || sessionModelIds[activeHarnessId] || "";
    if (preferred && selectableModels.some((item) => item.id === preferred)) {
      return preferred;
    }
    return selectableModels[0]?.id ?? "";
  })();
  const selectedModelOption = selectableModels.find(
    (item) => item.id === modelSelectValue
  );
  const contextUsedTokens = usage
    ? usage.inputTokens + usage.outputTokens
    : 0;
  const contextWindow = selectedModelOption?.contextWindow;
  const contextPercent = contextUsagePercent(
    contextUsedTokens,
    contextWindow
  );
  const contextLimitLabel = contextWindow
    ? formatTokenCount(contextWindow)
    : "";
  const hasContextUsage =
    contextWindow !== undefined ||
    contextUsedTokens > 0 ||
    selectableModels.length > 0;
  const preparePromptHistory = (text: string): AgentPromptMessage[] => {
    const history: AgentPromptMessage[] = messages
      .filter(
        (item) =>
          !item.pending && item.content.trim() && item.role !== undefined
      )
      .map((item) => ({ role: item.role, content: item.content }));
    history.push({ role: "user", content: text });
    if (!contextWindow) {
      return history.slice(-19);
    }
    const compacted = compactMessagesToWindow(
      history,
      contextWindow,
      usage ? usage.inputTokens + usage.outputTokens : undefined
    );
    if (compacted.removed > 0) {
      setUsage({
        inputTokens: compacted.estimatedTokens,
        outputTokens: 0,
      });
      toast.warning(
        tRef.current("agent.contextCompacted", {
          n: compacted.removed,
          limit: formatTokenCount(contextWindow),
        })
      );
    }
    return compacted.messages;
  };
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
    let cancelled = false;
    const load = () => {
      ipc
        .harnessSettingsGet()
        .then((settings) => {
          if (cancelled) return;
          setDirectApi(settings.directApi ?? null);
          setSessionModelsByHarness((prev) => {
            if (!("direct-api" in prev)) return prev;
            const next = { ...prev };
            delete next["direct-api"];
            return next;
          });
          setFetchedModelsByHarness((prev) => {
            if (!("direct-api" in prev)) return prev;
            const next = { ...prev };
            delete next["direct-api"];
            return next;
          });
          setModelsReloadTick((tick) => tick + 1);
        })
        .catch(() => {
          /* browser mode */
        });
    };
    load();
    window.addEventListener("termix-harness-settings-changed", load);
    return () => {
      cancelled = true;
      window.removeEventListener("termix-harness-settings-changed", load);
    };
  }, []);

  useEffect(() => {
    const sync = () => {
      const settings = loadSettings();
      setSelectedHarnessId(settings.agentHarnessId);
    };
    window.addEventListener(SETTINGS_CHANGE_EVENT, sync);
    return () => window.removeEventListener(SETTINGS_CHANGE_EVENT, sync);
  }, []);

  const refreshModels = useCallback((notify = false) => {
    const harnessId = activeHarnessId;
    if (!harnessId) {
      if (notify) toast.warning(tRef.current("agent.modelEmpty"));
      return;
    }
    const seq = modelsRequestRef.current.seq + 1;
    modelsRequestRef.current = { key: harnessId, seq };
    setModelsLoading(true);
    setModelsFetchError("");
    ipc
      .harnessModelsList(harnessId)
      .then((list: HarnessModelOption[]) => {
        if (
          modelsRequestRef.current.seq !== seq ||
          modelsRequestRef.current.key !== harnessId
        ) {
          return;
        }
        const normalized = Array.isArray(list)
          ? list.filter(
              (item): item is HarnessModelOption =>
                !!item && typeof item.id === "string" && item.id.trim().length > 0
            )
          : [];
        setFetchedModelsByHarness((prev) => ({
          ...prev,
          [harnessId]: normalized,
        }));
        if (notify) {
          if (normalized.length > 0) {
            toast.success(
              tRef.current("agent.modelsLoaded", { n: normalized.length })
            );
          } else {
            toast.warning(tRef.current("agent.modelEmpty"));
          }
        }
      })
      .catch((error: unknown) => {
        if (
          modelsRequestRef.current.seq !== seq ||
          modelsRequestRef.current.key !== harnessId
        ) {
          return;
        }
        const message = backendError(String(error));
        setModelsFetchError(
          tRef.current("agent.modelFetchFailedDetail", { e: message })
        );
        if (notify) {
          toast.error(
            tRef.current("agent.modelFetchFailedDetail", { e: message })
          );
        }
      })
      .finally(() => {
        if (
          modelsRequestRef.current.seq === seq &&
          modelsRequestRef.current.key === harnessId
        ) {
          setModelsLoading(false);
        }
      });
  }, [activeHarnessId]);

  useEffect(() => {
    if (!activeHarnessId || !panelExposed) return;
    refreshModels();
    return () => {
      modelsRequestRef.current = {
        key: "",
        seq: modelsRequestRef.current.seq + 1,
      };
    };
  }, [activeHarnessId, panelExposed, modelsReloadTick, refreshModels]);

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
        const durationMs = takeTurnDuration(event.turnId);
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
            return {
              ...item,
              content,
              pending: false,
              ...(durationMs !== undefined ? { durationMs } : {}),
            };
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
        const durationMs = takeTurnDuration(event.turnId);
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
            return {
              ...item,
              content,
              pending: false,
              ...(durationMs !== undefined ? { durationMs } : {}),
            };
          })
        );
        break;
      case "error":
        setError(`${event.code}: ${event.message}`);
        if (event.turnId && currentTurnRef.current === event.turnId) {
          const errorDurationMs = takeTurnDuration(event.turnId);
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
                    ...(errorDurationMs !== undefined
                      ? { durationMs: errorDurationMs }
                      : {}),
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
      const harnessAvailable = installedHarnesses.some(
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
      turnStartedAtRef.current.clear();
      setMessages(ui.messages);
      setToolCalls(ui.toolCalls);
      setApprovals([]);
      setUsage(
        ui.messages.length > 0
          ? {
              inputTokens: estimateMessagesTokens(ui.messages),
              outputTokens: 0,
            }
          : null
      );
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

  const rememberSessionInfo = (
    info: AgentSessionInfo,
    requestedModelId?: string
  ) => {
    if (info.models && info.models.length > 0) {
      const nextModels = info.models;
      setSessionModelsByHarness((prev) => {
        const current = prev[info.harnessId];
        if (
          current &&
          current.length === nextModels.length &&
          current.every(
            (item, index) =>
              item.id === nextModels[index]?.id &&
              item.name === nextModels[index]?.name
          )
        ) {
          return prev;
        }
        return { ...prev, [info.harnessId]: nextModels };
      });
    }
    const modelId = info.modelId || requestedModelId || "";
    if (modelId) {
      setSessionModelIds((prev) =>
        prev[info.harnessId] === modelId
          ? prev
          : { ...prev, [info.harnessId]: modelId }
      );
    }
  };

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
      rememberSessionInfo(existing);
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
      modelId:
        selectedModels[selectedHarness.id]?.trim() ||
        modelSelectValue ||
        undefined,
      reasoningEffort: selectedEffort,
    });
    if (generation !== sessionGenerationRef.current) {
      void ipc.agentSessionClose(info.sessionId).catch(() => {});
      throw new AgentOperationCancelled();
    }
    sessionRef.current = info;
    rememberSessionInfo(
      info,
      selectedModels[selectedHarness.id]?.trim() || undefined
    );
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
    const startedAt = monotonicNow();
    clearIdleTimer();
    const history = preparePromptHistory(text);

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
              modelId:
                selectedModels[selectedHarness.id]?.trim() ||
                modelSelectValue ||
                undefined,
              reasoningEffort: selectedEffort,
            });
            if (generation !== sessionGenerationRef.current) {
              void ipc.agentSessionClose(info.sessionId).catch(() => {});
              throw new AgentOperationCancelled();
            }
            sessions.set(info.sessionId, info);
            rememberSessionInfo(
              info,
              selectedModels[selectedHarness.id]?.trim() || undefined
            );
          }
          if (!activeHistoryIdRef.current) {
            activeHistoryIdRef.current = info.sessionId;
          }
          const turnId = createTurnId();
          turnStartedAtRef.current.set(turnId, startedAt);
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
      const failedDurations = new Map<string, number>();
      for (const turnId of activeTurnIdsRef.current) {
        const durationMs = takeTurnDuration(turnId);
        if (durationMs !== undefined) failedDurations.set(turnId, durationMs);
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
              ...(item.turnId && failedDurations.has(item.turnId)
                ? { durationMs: failedDurations.get(item.turnId) }
                : {}),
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
    const startedAt = monotonicNow();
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
      const history = preparePromptHistory(text);

      const turnId = createTurnId();
      turnStartedAtRef.current.set(turnId, startedAt);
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
      const failedTurnId = currentTurnRef.current ?? undefined;
      const failedDurationMs = takeTurnDuration(failedTurnId);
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
                ...(failedDurationMs !== undefined &&
                item.turnId === failedTurnId
                  ? { durationMs: failedDurationMs }
                  : {}),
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
      const stoppedDurations = new Map<string, number>();
      for (const turnId of activeTurnIdsRef.current) {
        const durationMs = takeTurnDuration(turnId);
        if (durationMs !== undefined) stoppedDurations.set(turnId, durationMs);
      }
      if (stoppedDurations.size > 0) {
        setMessages((prev) =>
          prev.map((item) =>
            item.role === "assistant" &&
            item.turnId &&
            stoppedDurations.has(item.turnId)
              ? { ...item, durationMs: stoppedDurations.get(item.turnId) }
              : item
          )
        );
      }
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
                ...(item.turnId && stoppedDurations.has(item.turnId)
                  ? { durationMs: stoppedDurations.get(item.turnId) }
                  : {}),
              }
            : item
        )
      );
      return;
    }
    if (!current || !busy) return;
    const turnId = currentTurnRef.current;
    const stoppedDurationMs = takeTurnDuration(turnId ?? undefined);
    if (stoppedDurationMs !== undefined && turnId) {
      setMessages((prev) =>
        prev.map((item) =>
          item.role === "assistant" && item.turnId === turnId
            ? { ...item, durationMs: stoppedDurationMs }
            : item
        )
      );
    }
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
                  ...(stoppedDurationMs !== undefined
                    ? { durationMs: stoppedDurationMs }
                    : {}),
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
                    ...(stoppedDurationMs !== undefined
                      ? { durationMs: stoppedDurationMs }
                      : {}),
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
    turnStartedAtRef.current.clear();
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

  const persistModel = (harnessId: string, value: string) => {
    const trimmed = value.trim();
    setSelectedModels((prev) => {
      const next = { ...prev };
      if (trimmed) next[harnessId] = trimmed;
      else delete next[harnessId];
      saveAgentModelSelections(next);
      return next;
    });
  };

  const persistEffort = (harnessId: string, value: ReasoningEffort) => {
    setSelectedEfforts((prev) => {
      const next = { ...prev, [harnessId]: value };
      saveAgentEfforts(next);
      return next;
    });
  };

  const chooseModel = (modelId: string) => {
    const harnessId = selectedHarness?.id;
    if (!harnessId) return;
    const value = modelId.trim();
    persistModel(harnessId, value);
    const session = sessionRef.current;
    if (
      session &&
      session.harnessId === harnessId &&
      !busy &&
      value !== (sessionModelIds[harnessId] ?? "")
    ) {
      flushPendingHistory();
      activeHistoryIdRef.current = null;
      lastSavedHistoryRef.current = "";
      void closeCurrentSession(false);
    }
  };

  const chooseEffort = (effortId: string) => {
    const harnessId = selectedHarness?.id;
    if (
      !harnessId ||
      !(REASONING_EFFORTS as readonly string[]).includes(effortId) ||
      effortId === selectedEffort
    ) {
      return;
    }
    const value = effortId as ReasoningEffort;
    persistEffort(harnessId, value);
    const session = sessionRef.current;
    if (session && session.harnessId === harnessId && !busy) {
      flushPendingHistory();
      activeHistoryIdRef.current = null;
      lastSavedHistoryRef.current = "";
      void closeCurrentSession(false);
    }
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
    ? selectedHarness.installed
      ? selectedHarness.name
      : `${selectedHarness.name} · ${t("agent.notInstalled")}`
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
        <AgentDropdown
          className="agent-server-select"
          ariaLabel={t("agent.server")}
          icon="terminal"
          value={selectedConnectionId ?? ""}
          options={connectedTabs.map((item) => ({
            value: item.connectionId,
            label: item.title,
          }))}
          placeholder={t("agent.unknownServer")}
          title={selectedServerLabel}
          disabled={busy}
          onChange={chooseConnection}
        />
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
            <span>{displayModelName(modelInfo)}</span>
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
        allHarnesses.length === 0 &&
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
              {allHarnesses.length === 0 && (
                <option value="">{t("agent.noHarness")}</option>
              )}
              {allHarnesses.map((item) => (
                <option key={item.id} value={item.id}>
                  {harnessDisplayName(item, t)}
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
                    {item.message.role === "assistant" &&
                      !item.message.pending &&
                      item.message.durationMs !== undefined && (
                        <div className="agent-msg__meta">
                          <Icon name="clock" size={11} />
                          <span>
                            {t("agent.duration", {
                              duration: formatDuration(
                                item.message.durationMs
                              ),
                            })}
                          </span>
                        </div>
                      )}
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
              <AgentDropdown
                ariaLabel={t("agent.harness")}
                icon="sparkles"
                value={selectedHarness?.id ?? ""}
                options={installedHarnesses.map((item) => ({
                  value: item.id,
                  label: harnessDisplayName(item, t),
                }))}
                placeholder={t("agent.noHarness")}
                disabled={busy}
                onChange={chooseHarness}
              />

              <div className="agent-model-picker" title={modelListTitle}>
                <AgentDropdown
                  className="agent-inline-select--model"
                  ariaLabel={t("agent.model")}
                  icon="cpu"
                  value={modelSelectValue}
                  options={selectableModels.map((item) => ({
                    value: item.id,
                    ...modelOptionDisplay(item),
                  }))}
                  placeholder={
                    modelsLoading
                      ? t("agent.modelLoading")
                      : t("agent.modelEmpty")
                  }
                  emptyText={
                    modelsLoading
                      ? t("agent.modelLoading")
                      : t("agent.modelEmpty")
                  }
                  footerText={
                    selectableModels.length > 0
                      ? t("agent.modelsCount", {
                          n: selectableModels.length,
                        })
                      : undefined
                  }
                  searchPlaceholder={t("agent.searchModels")}
                  searchable
                  disabled={
                    busy || !selectedHarness || selectableModels.length === 0
                  }
                  onChange={chooseModel}
                />
                <button
                  type="button"
                  className={
                    "ds-btn ds-btn--tertiary ds-btn--icon ds-btn--sm agent-model-refresh" +
                    (modelsLoading ? " is-loading" : "")
                  }
                  aria-label={t("agent.refreshModels")}
                  title={t("agent.refreshModels")}
                  aria-busy={modelsLoading}
                  disabled={busy || !selectedHarness || modelsLoading}
                  onClick={() => refreshModels(true)}
                >
                  <Icon name="refresh" size={12} />
                </button>
              </div>

              <AgentDropdown
                className="agent-effort-select"
                ariaLabel={t("agent.reasoningEffort")}
                icon="sparkles"
                value={selectedEffort}
                options={REASONING_EFFORTS.map((effort) => ({
                  value: effort,
                  label: t(`agent.effort.${effort}`),
                }))}
                title={t("agent.reasoningEffort")}
                disabled={busy || !selectedHarness}
                onChange={chooseEffort}
              />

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
              {hasContextUsage && (
                <span className="agent-composer__context">
                  {contextPercent !== null && (
                    <span className="agent-context-meter" aria-hidden="true">
                      <span
                        className="agent-context-meter__fill"
                        style={{ width: `${contextPercent}%` }}
                      />
                    </span>
                  )}
                  {contextPercent !== null
                    ? t("agent.contextUsage", {
                        percent: contextPercent,
                        used: formatTokenCount(contextUsedTokens),
                        limit: contextLimitLabel,
                      })
                    : t("agent.contextTokens", {
                        used: formatTokenCount(contextUsedTokens),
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
