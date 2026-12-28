import { Icon } from "./Icon";
import { useApp, nextTabId } from "../store/app";
import { useT } from "../lib/i18n";
import {
  formatConnectedTime,
  recentConnectedSessions,
} from "../lib/recentConnections";
import { appShortcutKey } from "../lib/shortcuts";
import type { Session } from "../types";

export function TerminalHome() {
  const t = useT();
  const sessions = useApp((s) => s.sessions);
  const sidebarCollapsed = useApp((s) => s.sidebarCollapsed);
  const toggleSidebarCollapsed = useApp((s) => s.toggleSidebarCollapsed);
  const openNewConnection = useApp((s) => s.openNewConnection);
  const setActivity = useApp((s) => s.setActivity);
  const addTab = useApp((s) => s.addTab);
  const recentSessions = recentConnectedSessions(sessions);

  const connect = (session: Session) => {
    setActivity("terminal");
    addTab({
      id: nextTabId(),
      kind: "terminal",
      sessionId: session.id,
      title: session.name,
      status: "connecting",
    });
  };

  return (
    <div className="workspace__empty terminal-home">
      <span className="workspace__empty-logo">
        <Icon name="terminal" size={28} />
      </span>
      <div className="workspace__empty-text">{t("app.emptyTitle")}</div>
      <div className="workspace__empty-sub">
        {recentSessions.length > 0
          ? t("app.recentSubtitle")
          : sidebarCollapsed
            ? t("app.emptySubCollapsed")
            : t("app.emptySub")}
      </div>
      <div className="workspace__empty-actions">
        {sidebarCollapsed && (
          <button
            className="ds-btn ds-btn--secondary workspace__empty-btn"
            type="button"
            onClick={toggleSidebarCollapsed}
          >
            <Icon name="sidebar" size={14} />
            {t("sidebar.showList")}
          </button>
        )}
        <button
          className="ds-btn ds-btn--brand workspace__empty-btn"
          type="button"
          onClick={() => openNewConnection()}
        >
          <Icon name="plus" size={14} />
          {t("session.newConnTitle")}
        </button>
      </div>
      {recentSessions.length > 0 && (
        <div className="terminal-recent">
          <div className="terminal-recent__head">
            <span>
              <Icon name="clock" size={13} />
              {t("app.recentConnections")}
            </span>
            <span className="terminal-recent__count">
              {recentSessions.length}
            </span>
          </div>
          <div className="terminal-recent__list">
            {recentSessions.map((session) => (
              <button
                key={session.id}
                type="button"
                className="terminal-recent__item"
                title={`${session.username}@${session.host}:${session.port}`}
                onClick={() => connect(session)}
              >
                <span className="terminal-recent__ico">
                  <Icon name="terminal" size={13} />
                </span>
                <span className="terminal-recent__copy">
                  <strong>{session.name}</strong>
                  <small>
                    {session.username}@{session.host}:{session.port}
                  </small>
                </span>
                <span className="terminal-recent__time">
                  {formatConnectedTime(session.lastConnectedAt)}
                </span>
                <Icon name="chevron-right" size={13} />
              </button>
            ))}
          </div>
        </div>
      )}
      <div className="workspace__empty-shortcut">
        <span className="ds-kbd">{appShortcutKey("T")}</span>{" "}
        {t("app.quickNew")}
      </div>
    </div>
  );
}
