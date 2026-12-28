import { useMemo } from "react";
import { Icon } from "./Icon";
import { useApp, nextTabId } from "../store/app";
import { useT } from "../lib/i18n";
import type { Group, Session } from "../types";

export function GroupsView() {
  const t = useT();
  const sessions = useApp((s) => s.sessions);
  const groups = useApp((s) => s.groups);
  const tabs = useApp((s) => s.tabs);
  const setActivity = useApp((s) => s.setActivity);
  const setActiveTab = useApp((s) => s.setActiveTab);
  const addTab = useApp((s) => s.addTab);
  const requestReconnect = useApp((s) => s.requestReconnect);
  const openNewConnection = useApp((s) => s.openNewConnection);

  const sortedGroups = useMemo(
    () =>
      groups
        .slice()
        .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name)),
    [groups]
  );
  const ungroupedSessions = sessions.filter((session) => !session.groupId);

  const connect = (session: Session) => {
    const existing = tabs.find(
      (tab) => tab.sessionId === session.id && !tab.hidden
    );
    if (existing) {
      setActiveTab(existing.id);
      setActivity("terminal");
      if (existing.status === "disconnected" || existing.status === "error") {
        requestReconnect(existing.id);
      }
      return;
    }
    setActivity("terminal");
    addTab({
      id: nextTabId(),
      kind: "terminal",
      sessionId: session.id,
      title: session.name,
      status: "connecting",
    });
  };

  const sessionStatus = (session: Session) => {
    const matches = tabs.filter((tab) => tab.sessionId === session.id);
    if (matches.some((tab) => tab.status === "connected")) {
      return {
        key: "connected",
        text: t("groups.connected"),
        dot: "ds-dot--success-glow",
      };
    }
    if (matches.some((tab) => tab.status === "connecting")) {
      return {
        key: "connecting",
        text: t("groups.connecting"),
        dot: "ds-dot--warning",
      };
    }
    if (matches.some((tab) => tab.status === "error")) {
      return {
        key: "error",
        text: t("session.error"),
        dot: "ds-dot--error",
      };
    }
    return {
      key: "disconnected",
      text: t("groups.disconnected"),
      dot: "ds-dot--muted",
    };
  };

  const renderHost = (session: Session) => {
    const status = sessionStatus(session);
    return (
      <button
        key={session.id}
        type="button"
        className="groups-host"
        title={`${session.username}@${session.host}:${session.port} · ${t("groups.connectHint")}`}
        onClick={() => connect(session)}
      >
        <span className={"ds-dot " + status.dot} />
        <span className="groups-host__copy">
          <strong>{session.name}</strong>
          <small>
            {session.username}@{session.host}:{session.port}
          </small>
        </span>
        <span className={"groups-host__status is-" + status.key}>
          {status.text}
        </span>
        <Icon name="chevron-right" size={13} />
      </button>
    );
  };

  const renderGroup = (group: Group, items: Session[]) => (
    <section key={group.id} className="ds-card groups-card">
      <div className="groups-card__head">
        <span className="groups-card__icon">
          <Icon name="folder" size={15} />
        </span>
        <div className="groups-card__title">
          <strong title={group.name}>{group.name}</strong>
          <small>{t("groups.hosts", { n: items.length })}</small>
        </div>
      </div>
      {items.length === 0 ? (
        <div className="groups-card__empty">{t("groups.noHosts")}</div>
      ) : (
        <div className="groups-card__list">{items.map(renderHost)}</div>
      )}
    </section>
  );

  return (
    <div className="groups-view">
      <div className="sec-head groups-head">
        <h2>
          {t("groups.title")}
          <span className="ws-sub">{t("groups.subtitle")}</span>
        </h2>
        <button
          className="ds-btn ds-btn--brand ds-btn--sm"
          type="button"
          onClick={() => openNewConnection()}
        >
          <Icon name="plus" size={13} />
          {t("session.newConnTitle")}
        </button>
      </div>
      {sessions.length === 0 ? (
        <div className="groups-empty">
          <Icon name="groups" size={26} />
          <strong>{t("groups.empty")}</strong>
          <button
            className="ds-btn ds-btn--brand ds-btn--sm"
            type="button"
            onClick={() => openNewConnection()}
          >
            <Icon name="plus" size={13} />
            {t("session.newConnTitle")}
          </button>
        </div>
      ) : (
        <div className="groups-grid">
          {sortedGroups.map((group) =>
            renderGroup(
              group,
              sessions.filter((session) => session.groupId === group.id)
            )
          )}
          {ungroupedSessions.length > 0 &&
            renderGroup(
              { id: "__ungrouped__", name: t("groups.ungrouped"), order: 9999 },
              ungroupedSessions
            )}
        </div>
      )}
    </div>
  );
}
