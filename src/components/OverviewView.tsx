import { useState, type CSSProperties } from "react";
import { Icon } from "./Icon";
import { useApp, nextTabId } from "../store/app";
import { useMonitor, selectMonitorConnection } from "../store/monitor";
import { useT, getLang } from "../lib/i18n";
import { formatBytes } from "../lib/formatBytes";
import type { Session } from "../types";

type OverviewPeriod = "24h" | "7d" | "30d";

const PERIOD_ORDER: OverviewPeriod[] = ["24h", "7d", "30d"];
const PERIOD_MS: Record<OverviewPeriod, number> = {
  "24h": 24 * 60 * 60 * 1000,
  "7d": 7 * 24 * 60 * 60 * 1000,
  "30d": 30 * 24 * 60 * 60 * 1000,
};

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

export function OverviewView() {
  const t = useT();
  const sessions = useApp((s) => s.sessions);
  const groups = useApp((s) => s.groups);
  const tabs = useApp((s) => s.tabs);
  const transfers = useApp((s) => s.transfers);
  const sftpContext = useApp((s) => s.sftpContext);
  const activeTabId = useApp((s) => s.activeTabId);
  const setActivity = useApp((s) => s.setActivity);
  const addTab = useApp((s) => s.addTab);
  const metrics = useMonitor((s) => s.metrics);
  const netSpeed = useMonitor((s) => s.netSpeed);
  const connectionId = selectMonitorConnection(sftpContext, tabs, activeTabId);
  const [period, setPeriod] = useState<OverviewPeriod>("7d");
  const periodCutoff = Date.now() - PERIOD_MS[period];

  const visibleTabs = tabs.filter((tab) => !tab.hidden);
  const connectedTabs = visibleTabs.filter((tab) => tab.status === "connected");
  const connectingTabs = visibleTabs.filter((tab) => tab.status === "connecting");
  const disconnectedTabs = visibleTabs.filter(
    (tab) => tab.status !== "connected" && tab.status !== "connecting"
  );
  const openedSessionIds = new Set(tabs.map((tab) => tab.sessionId));
  const notOpened = sessions.filter((s) => !openedSessionIds.has(s.id));
  const periodSessions = sessions.filter(
    (session) => (session.lastConnectedAt ?? session.createdAt) >= periodCutoff
  );
  const activeTransfers = transfers.filter(
    (task) =>
      (task.status === "running" ||
        task.status === "paused" ||
        task.status === "interrupted") &&
      (task.createdAt === undefined || task.createdAt >= periodCutoff)
  );
  const runningTransfers = transfers.filter(
    (task) =>
      task.status === "running" &&
      (task.createdAt === undefined || task.createdAt >= periodCutoff)
  );
  const recentSessions = periodSessions
    .slice()
    .sort(
      (a, b) =>
        (b.lastConnectedAt ?? b.createdAt) -
        (a.lastConnectedAt ?? a.createdAt)
    )
    .slice(0, 5);

  const tabTotal = visibleTabs.length;
  const pct = (n: number) => (tabTotal > 0 ? Math.round((n / tabTotal) * 100) : 0);
  const hostTotal = sessions.length;
  const sessionPct = (n: number) =>
    hostTotal > 0 ? Math.round((n / hostTotal) * 100) : 0;

  const openSession = (session: Session) => {
    useApp.setState({ activity: "terminal" });
    addTab({
      id: nextTabId(),
      kind: "terminal",
      sessionId: session.id,
      title: session.name,
      status: "connecting",
    });
  };

  const memPct =
    metrics && metrics.memTotal > 0
      ? Math.round((metrics.memUsed / metrics.memTotal) * 100)
      : null;

  return (
    <div className="overview-view">
      <div className="sec-head">
        <h2>{t("overview.title")}</h2>
        <button
          type="button"
          className="chip"
          title={t("overview.periodTitle")}
          aria-label={t("overview.periodTitle")}
          onClick={() =>
            setPeriod((current) => {
              const index = PERIOD_ORDER.indexOf(current);
              return PERIOD_ORDER[(index + 1) % PERIOD_ORDER.length];
            })
          }
        >
          <Icon name="clock" size={12} />
          {t(`overview.period.${period}`)}
          <Icon name="chevron-down" size={12} />
        </button>
      </div>

      <div className="ov-stats">
        <button
          className="card ov-stat"
          type="button"
          onClick={() => setActivity("terminal")}
        >
          <span className="ov-stat__label">{t("overview.activeHosts")}</span>
          <span className="ov-stat__num">{periodSessions.length}</span>
          <span className="ov-stat__foot">
            {t("overview.hostsFoot", { n: groups.length })}
          </span>
          <span className="ov-stat__ico">
            <Icon name="terminal" size={13} />
          </span>
        </button>
        <button
          className="card ov-stat"
          type="button"
          onClick={() => setActivity("terminal")}
        >
          <span className="ov-stat__label">{t("overview.activeSessions")}</span>
          <span className="ov-stat__num">{connectedTabs.length}</span>
          <span className="ov-stat__foot">
            {t("overview.sessionsFoot", { n: connectingTabs.length })}
          </span>
          <span className="ov-stat__ico is-orange">
            <Icon name="plug" size={13} />
          </span>
        </button>
        <button
          className="card ov-stat"
          type="button"
          onClick={() => useApp.getState().setTransferWindowOpen(true)}
        >
          <span className="ov-stat__label">{t("overview.transfers")}</span>
          <span className="ov-stat__num">{activeTransfers.length}</span>
          <span className="ov-stat__foot">
            {t("overview.transfersFoot", { n: runningTransfers.length })}
          </span>
          <span className="ov-stat__ico is-violet">
            <Icon name="zap" size={13} />
          </span>
        </button>
      </div>

      <div className="card ov-load">
        <div className="ov-load__cell">
          <span
            className="ov-ring"
            style={
              {
                "--p": pct(connectedTabs.length),
                "--c": "var(--bg-brand)",
              } as CSSProperties
            }
          >
            <b>{connectedTabs.length}</b>
          </span>
          <span className="ov-load__copy">
            <strong>{t("overview.connected")}</strong>
            <small>{pct(connectedTabs.length)}%</small>
          </span>
        </div>
        <div className="ov-load__cell">
          <span
            className="ov-ring"
            style={
              {
                "--p": pct(connectingTabs.length),
                "--c": "var(--status-warning-default)",
              } as CSSProperties
            }
          >
            <b>{connectingTabs.length}</b>
          </span>
          <span className="ov-load__copy">
            <strong>{t("overview.connecting")}</strong>
            <small>{pct(connectingTabs.length)}%</small>
          </span>
        </div>
        <div className="ov-load__cell">
          <span
            className="ov-ring"
            style={
              {
                "--p": pct(disconnectedTabs.length),
                "--c": "var(--text-tertiary)",
              } as CSSProperties
            }
          >
            <b>{disconnectedTabs.length}</b>
          </span>
          <span className="ov-load__copy">
            <strong>{t("overview.disconnected")}</strong>
            <small>{pct(disconnectedTabs.length)}%</small>
          </span>
        </div>
        <div className="ov-load__cell">
          <span
            className="ov-ring"
            style={
              {
                "--p": sessionPct(notOpened.length),
                "--c": "var(--status-success-default)",
              } as CSSProperties
            }
          >
            <b>{notOpened.length}</b>
          </span>
          <span className="ov-load__copy">
            <strong>{t("overview.notOpened")}</strong>
            <small>{sessionPct(notOpened.length)}%</small>
          </span>
        </div>
      </div>

      <div className="ov-charts">
        <div className="card ov-chart">
          <div className="ov-chart__head">
            <strong>{t("overview.sessionStatus")}</strong>
            <small>{t("overview.openedTabs")}</small>
          </div>
          <div className="ov-chart__big">
            {visibleTabs.length}
            <span>{t("overview.openedTabs")}</span>
          </div>
          <div className="ov-segbar" aria-hidden="true">
            {connectedTabs.length > 0 && (
              <i
                className="is-blue"
                style={{ width: `${pct(connectedTabs.length)}%` }}
              />
            )}
            {connectingTabs.length > 0 && (
              <i
                className="is-orange"
                style={{ width: `${pct(connectingTabs.length)}%` }}
              />
            )}
            {disconnectedTabs.length > 0 && (
              <i
                className="is-grey"
                style={{ width: `${pct(disconnectedTabs.length)}%` }}
              />
            )}
          </div>
          <div className="ov-legend">
            <span>
              <i className="is-blue" />
              {t("overview.connected")} {connectedTabs.length}
            </span>
            <span>
              <i className="is-orange" />
              {t("overview.connecting")} {connectingTabs.length}
            </span>
            <span>
              <i className="is-grey" />
              {t("overview.disconnected")} {disconnectedTabs.length}
            </span>
          </div>
        </div>
        <div className="card ov-chart">
          <div className="ov-chart__head">
            <strong>{t("overview.hostResources")}</strong>
            <small>{connectionId ? t("overview.live") : ""}</small>
          </div>
          {metrics && connectionId ? (
            <div className="ov-res">
              <div className="ov-res__row">
                <span>{t("inspector.cpu")}</span>
                <span className="ov-res__track">
                  <i
                    style={{
                      width: `${Math.min(100, Math.round(metrics.cpu))}%`,
                      background:
                        metrics.cpu >= 80
                          ? "var(--status-warning-default)"
                          : "var(--bg-brand)",
                    }}
                  />
                </span>
                <b>{Math.round(metrics.cpu)}%</b>
              </div>
              <div className="ov-res__row">
                <span>{t("inspector.mem")}</span>
                <span className="ov-res__track">
                  <i
                    style={{
                      width: `${memPct ?? 0}%`,
                      background:
                        (memPct ?? 0) >= 80
                          ? "var(--status-warning-default)"
                          : "var(--bg-brand)",
                    }}
                  />
                </span>
                <b>{memPct ?? 0}%</b>
              </div>
              <div className="ov-res__row">
                <span>{t("inspector.disk")}</span>
                <span className="ov-res__track">
                  <i
                    style={{
                      width: `${Math.min(100, Math.round(metrics.diskUsedPct))}%`,
                      background:
                        metrics.diskUsedPct >= 80
                          ? "var(--status-warning-default)"
                          : "var(--bg-brand)",
                    }}
                  />
                </span>
                <b>{Math.round(metrics.diskUsedPct)}%</b>
              </div>
              <div className="ov-res__net">
                <span>{t("inspector.net")}</span>
                <b>
                  ↑ {formatBytes(netSpeed.tx)}/s · ↓ {formatBytes(netSpeed.rx)}/s
                </b>
              </div>
            </div>
          ) : (
            <div className="ov-empty">
              <Icon name="bar" size={22} />
              <span>{t("overview.noMonitor")}</span>
            </div>
          )}
        </div>
      </div>

      <div className="ov-activity">
        <div className="ov-activity__head">
          <h2>{t("overview.recentSessions")}</h2>
          {recentSessions.length > 0 && (
            <button
              className="link-btn"
              type="button"
              onClick={() => setActivity("terminal")}
            >
              {t("overview.viewAll")}
            </button>
          )}
        </div>
        {recentSessions.length === 0 ? (
          <div className="ov-empty is-block">
            <span>{t("overview.noSessions")}</span>
          </div>
        ) : (
          <div className="ov-list">
            {recentSessions.map((session) => {
              const online = tabs.some(
                (tab) =>
                  tab.sessionId === session.id && tab.status === "connected"
              );
              return (
                <button
                  key={session.id}
                  type="button"
                  className="ov-session"
                  onClick={() => openSession(session)}
                >
                  <span className="ov-session__ico">
                    <Icon name="terminal" size={13} />
                  </span>
                  <span className="ov-session__copy">
                    <strong>{session.name}</strong>
                    <small>
                      {session.username}@{session.host}
                      {session.lastConnectedAt
                        ? ` · ${formatRecentTime(session.lastConnectedAt)}`
                        : ""}
                    </small>
                  </span>
                  <span
                    className={"pill " + (online ? "is-blue" : "is-grey")}
                  >
                    {online
                      ? t("overview.connected")
                      : t("overview.notOpened")}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
