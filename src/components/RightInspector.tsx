import { useState } from "react";
import { Icon } from "./Icon";
import { useApp, nextTabId } from "../store/app";
import { useMonitor, selectMonitorConnection } from "../store/monitor";
import { useT, getLang } from "../lib/i18n";
import { ipc } from "../lib/ipc";
import { formatBytes } from "../lib/formatBytes";
import { toast } from "../store/feedback";
import type { Session } from "../types";

function formatRecentTime(ts: number | undefined): string {
  if (!ts) return "";
  const locale = getLang() === "en" ? "en-US" : "zh-CN";
  return new Date(ts).toLocaleString(locale, {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function RightInspector({
  tab,
  onTab,
  onCollapse,
}: {
  tab: "host" | "agent";
  onTab: (tab: "host" | "agent") => void;
  onCollapse: () => void;
}) {
  const t = useT();
  const sessions = useApp((s) => s.sessions);
  const groups = useApp((s) => s.groups);
  const tabs = useApp((s) => s.tabs);
  const activeTabId = useApp((s) => s.activeTabId);
  const sftpContext = useApp((s) => s.sftpContext);
  const transfers = useApp((s) => s.transfers);
  const openNewConnection = useApp((s) => s.openNewConnection);
  const requestReconnect = useApp((s) => s.requestReconnect);
  const updateTab = useApp((s) => s.updateTab);
  const addTab = useApp((s) => s.addTab);
  const setActivity = useApp((s) => s.setActivity);
  const setAgentPanelOpen = useApp((s) => s.setAgentPanelOpen);
  const metrics = useMonitor((s) => s.metrics);
  const netSpeed = useMonitor((s) => s.netSpeed);
  const sysInfo = useMonitor((s) => s.sysInfo);
  const connectionId = selectMonitorConnection(sftpContext, tabs, activeTabId);
  const [report, setReport] = useState<string | null>(null);
  const [generating, setGenerating] = useState(false);

  const visibleTabs = tabs.filter((item) => !item.hidden);
  const activeTab =
    visibleTabs.find((item) => item.id === activeTabId) ??
    visibleTabs.find((item) => item.status === "connected") ??
    visibleTabs[0];
  const session = activeTab
    ? sessions.find((item) => item.id === activeTab.sessionId) ?? null
    : null;
  const group = session?.groupId
    ? groups.find((item) => item.id === session.groupId)
    : undefined;
  const status = activeTab?.status;
  const statusLabel =
    status === "connected"
      ? t("inspector.online")
      : status === "connecting"
        ? t("inspector.connecting")
        : activeTab
          ? t("inspector.disconnected")
          : t("inspector.offline");
  const connectedTabs = visibleTabs.filter((item) => item.status === "connected");
  const connectedHosts = new Set(connectedTabs.map((item) => item.sessionId)).size;
  const activeTransfers = transfers.filter(
    (task) =>
      task.status === "running" ||
      task.status === "paused" ||
      task.status === "interrupted"
  );
  const recentSessions = sessions
    .slice()
    .sort((a, b) => (b.lastConnectedAt ?? 0) - (a.lastConnectedAt ?? 0))
    .slice(0, 3);

  const memPct =
    metrics && metrics.memTotal > 0
      ? Math.round((metrics.memUsed / metrics.memTotal) * 100)
      : null;
  const cpuPct = metrics ? Math.round(metrics.cpu) : null;
  const diskPct = metrics ? Math.round(metrics.diskUsedPct) : null;
  const highUsage =
    !!metrics &&
    (metrics.cpu >= 80 ||
      metrics.diskUsedPct >= 85 ||
      (metrics.memTotal > 0 && metrics.memUsed / metrics.memTotal >= 0.85));
  const summaryVars = {
    hosts: connectedHosts,
    tabs: connectedTabs.length,
    transfers: activeTransfers.length,
  };

  const openSession = (item: Session) => {
    useApp.setState({ activity: "terminal" });
    addTab({
      id: nextTabId(),
      kind: "terminal",
      sessionId: item.id,
      title: item.name,
      status: "connecting",
    });
  };

  const toggleConnection = async () => {
    if (!activeTab) return;
    if (activeTab.status === "connected" || activeTab.status === "connecting") {
      try {
        if (activeTab.connectionId && activeTab.shellId) {
          await ipc.terminalDestroy(activeTab.connectionId, activeTab.shellId);
        }
        if (activeTab.connectionId) {
          await ipc.sessionDisconnect(activeTab.connectionId);
        }
      } catch {
        /* 连接可能已失效，仍同步本地状态 */
      }
      updateTab(activeTab.id, {
        status: "disconnected",
        connectionId: undefined,
        shellId: undefined,
      });
      return;
    }
    requestReconnect(activeTab.id);
  };

  const generateReport = () => {
    if (generating) return;
    setGenerating(true);
    window.setTimeout(() => {
      setGenerating(false);
      const text =
        t("inspector.summaryReady", summaryVars) +
        (highUsage ? " " + t("inspector.highUsage") : "");
      setReport(text);
      toast.success(t("inspector.summaryReady", summaryVars));
    }, 700);
  };

  const resRow = (
    label: string,
    pct: number | null,
    warn: boolean
  ) => (
    <div className="insp-res__row">
      <span>{label}</span>
      <span className="insp-res__track">
        <i
          className={warn ? "is-warn" : ""}
          style={{ width: `${pct ?? 0}%` }}
        />
      </span>
      <b>{pct === null ? "--" : `${pct}%`}</b>
    </div>
  );

  return (
    <aside className="right-inspector" aria-label={t("inspector.host")}>
      <div className="insp-headrow">
        <div className="insp-tabs" role="tablist" aria-label={t("inspector.host")}>
          <button
            className={tab === "host" ? "is-active" : ""}
            type="button"
            role="tab"
            aria-selected={tab === "host"}
            onClick={() => {
              onTab("host");
              setAgentPanelOpen(false);
            }}
          >
            <Icon name="terminal" size={13} />
            {t("inspector.host")}
          </button>
          <button
            className={tab === "agent" ? "is-active" : ""}
            type="button"
            role="tab"
            aria-selected={tab === "agent"}
            onClick={() => {
              onTab("agent");
              setAgentPanelOpen(true);
            }}
          >
            <Icon name="sparkles" size={13} />
            {t("inspector.agent")}
          </button>
        </div>
        <button
          className="ds-btn ds-btn--tertiary ds-btn--icon insp-collapse"
          type="button"
          title={t("titlebar.inspectorHide")}
          aria-label={t("titlebar.inspectorHide")}
          onClick={onCollapse}
        >
          <Icon name="chevron-right" size={14} />
        </button>
      </div>

      {tab === "host" && (
        <div className="insp-host">
          {session && activeTab ? (
            <>
              <div className="insp-cover" />
              <div className="insp-avatar-row">
                <span className="insp-avatar">
                  <Icon name="terminal" size={24} />
                  <i className={status === "connected" ? "" : "is-off"} />
                </span>
              </div>
              <div className="insp-name">
                <h3 title={session.name}>{session.name}</h3>
                <span className="insp-verified" title={session.host}>
                  <Icon name="check-circle" size={14} />
                </span>
              </div>
              <div className="insp-handle">
                <span>
                  @{session.username} · {session.host}
                </span>
                <b className={status === "connected" ? "" : "is-off"}>
                  {statusLabel}
                </b>
              </div>
              <div className="insp-actions">
                <button
                  className="ds-btn ds-btn--brand"
                  type="button"
                  onClick={() => void toggleConnection()}
                >
                  <Icon
                    name={
                      status === "connected" || status === "connecting"
                        ? "plug"
                        : "zap"
                    }
                    size={13}
                  />
                  {status === "connected" || status === "connecting"
                    ? t("inspector.disconnect")
                    : t("inspector.connect")}
                </button>
                <button
                  className="ds-btn ds-btn--secondary"
                  type="button"
                  onClick={() => openNewConnection(session)}
                >
                  <Icon name="edit" size={13} />
                  {t("inspector.edit")}
                </button>
                <button
                  className="ds-btn ds-btn--secondary"
                  type="button"
                  onClick={() => setActivity("monitor")}
                >
                  <Icon name="bar" size={13} />
                  {t("inspector.monitor")}
                </button>
              </div>
              <div className="insp-tiles">
                <div className="insp-tile">
                  <small>{t("inspector.group")}</small>
                  <strong>{group?.name ?? t("inspector.ungrouped")}</strong>
                </div>
                <div className="insp-tile">
                  <small>{t("inspector.system")}</small>
                  <strong>
                    {sysInfo
                      ? `${sysInfo.osName}${sysInfo.osVersion ? " " + sysInfo.osVersion : ""}`
                      : "-"}
                  </strong>
                </div>
              </div>
              <div className="insp-res">
                <div className="insp-res__head">
                  <span>{t("inspector.resources")}</span>
                  <small>{connectionId ? t("inspector.live") : "--"}</small>
                </div>
                {resRow(t("inspector.cpu"), cpuPct, (cpuPct ?? 0) >= 80)}
                {resRow(t("inspector.mem"), memPct, (memPct ?? 0) >= 80)}
                {resRow(t("inspector.disk"), diskPct, (diskPct ?? 0) >= 80)}
                <div className="insp-res__net">
                  <span>{t("inspector.net")}</span>
                  <b>
                    {connectionId && metrics
                      ? `↑ ${formatBytes(netSpeed.tx)}/s · ↓ ${formatBytes(netSpeed.rx)}/s`
                      : "--"}
                  </b>
                </div>
              </div>
              <div className="insp-section">
                <h4>{t("inspector.recentSessions")}</h4>
                {recentSessions.length === 0 ? (
                  <div className="insp-empty">{t("inspector.noSessions")}</div>
                ) : (
                  recentSessions.map((item) => (
                    <button
                      key={item.id}
                      className="insp-recent"
                      type="button"
                      onClick={() => openSession(item)}
                    >
                      <span className="insp-recent__ico">
                        <Icon name="terminal" size={12} />
                      </span>
                      <span className="insp-recent__copy">
                        <strong>{item.name}</strong>
                        <small>
                          {item.username}@{item.host}
                          {item.lastConnectedAt
                            ? ` · ${formatRecentTime(item.lastConnectedAt)}`
                            : ""}
                        </small>
                      </span>
                    </button>
                  ))
                )}
              </div>
              <div className="insp-summary">
                <span className="insp-summary__ico">
                  <Icon name="sparkles" size={12} />
                </span>
                <h4>{t("inspector.summaryTitle")}</h4>
                <p>{report ?? t("inspector.summaryDefault", summaryVars)}</p>
                <div className="insp-summary__actions">
                  <button
                    className="ds-btn ds-btn--brand ds-btn--sm"
                    type="button"
                    disabled={generating}
                    onClick={generateReport}
                  >
                    <Icon name="sparkles" size={12} />
                    {generating
                      ? t("inspector.generating")
                      : report
                        ? t("inspector.regenerate")
                        : t("inspector.generate")}
                  </button>
                </div>
              </div>
            </>
          ) : (
            <div className="insp-empty is-center">
              <span className="insp-empty__logo">
                <Icon name="terminal" size={22} />
              </span>
              <strong>{t("inspector.noConnection")}</strong>
              <small>{t("inspector.noConnectionHint")}</small>
              <button
                className="ds-btn ds-btn--brand ds-btn--sm"
                type="button"
                onClick={() => openNewConnection()}
              >
                <Icon name="plus" size={12} />
                {t("session.newConnTitle")}
              </button>
            </div>
          )}
        </div>
      )}
    </aside>
  );
}
