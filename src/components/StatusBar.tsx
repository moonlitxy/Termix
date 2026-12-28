import { useApp } from "../store/app";
import { appShortcutKey } from "../lib/shortcuts";
import { Icon } from "./Icon";
import { broadcastTargets } from "../lib/terminalBroadcast";
import { useT } from "../lib/i18n";
import { loadSettings, saveSettings } from "../lib/settings";

interface StatusBarProps {
  hostOpen?: boolean;
  onToggleHostInspector?: () => void;
  onShowHostInspector?: () => void;
}

export function StatusBar({
  hostOpen = false,
  onToggleHostInspector,
  onShowHostInspector,
}: StatusBarProps = {}) {
  const t = useT();
  const searchShortcut = appShortcutKey("K");
  const tabs = useApp((s) => s.tabs);
  const activeTabId = useApp((s) => s.activeTabId);
  const sessions = useApp((s) => s.sessions);
  const transfers = useApp((s) => s.transfers);
  const transferWindowOpen = useApp((s) => s.transferWindowOpen);
  const setTransferWindowOpen = useApp((s) => s.setTransferWindowOpen);
  const broadcastInput = useApp((s) => s.broadcastInput);
  const toggleBroadcastInput = useApp((s) => s.toggleBroadcastInput);
  const setActivity = useApp((s) => s.setActivity);
  const activeTab = tabs.find((t) => t.id === activeTabId && !t.hidden);
  const session = activeTab
    ? sessions.find((s) => s.id === activeTab.sessionId)
    : undefined;
  const connected = activeTab?.status === "connected";
  const connecting = activeTab?.status === "connecting";
  const statusText = connecting
    ? t("conn.connecting")
    : connected
      ? t("conn.connected")
      : t("conn.disconnected");
  const statusClass = connecting
    ? "ds-dot--warning"
    : connected
      ? "ds-dot--success"
      : "ds-dot--error";
  const activeTransfers = transfers.filter(
    (t) =>
      t.status === "running" || t.status === "paused" || t.status === "interrupted"
  ).length;
  const broadcastTargetsCount = activeTabId
    ? broadcastTargets(tabs, activeTabId).length
    : 0;

  const toggleTransfers = () => {
    const next = !transferWindowOpen;
    setTransferWindowOpen(next);
    saveSettings({ ...loadSettings(), transferWindowOpen: next });
  };

  return (
    <div className="status-bar">
      <div className="status-bar__left">
        <span className="status-bar__item">
          <span className={"ds-dot " + statusClass} />
          {statusText}
        </span>
        {session && (
          <button
            type="button"
            className="status-bar__item status-bar__host status-bar__host-btn"
            title={t("titlebar.inspectorShow")}
            onClick={onShowHostInspector ?? onToggleHostInspector}
          >
            {session.name}
          </button>
        )}
        <span className="status-bar__item">SSH-2 · UTF-8</span>
      </div>
      <div className="status-bar__right">
        <button
          className={
            "status-bar__transfer" + (broadcastInput ? " is-active" : "")
          }
          type="button"
          title={
            broadcastInput
              ? t("statusbar.broadcastOn", { n: broadcastTargetsCount })
              : t("statusbar.broadcastOff")
          }
          aria-pressed={broadcastInput}
          onClick={() => toggleBroadcastInput()}
        >
          <Icon name="send" size={11} />
          {t("statusbar.broadcast")}
          {broadcastInput && broadcastTargetsCount > 0 && (
            <span className="status-bar__transfer-count">
              {broadcastTargetsCount}
            </span>
          )}
        </button>
        <button
          className={
            "status-bar__transfer" + (transferWindowOpen ? " is-active" : "")
          }
          type="button"
          title={t("statusbar.resourcesTitle")}
          aria-pressed={transferWindowOpen}
          onClick={toggleTransfers}
        >
          <Icon name="bar" size={11} />
          {t("statusbar.resources")}
          {activeTransfers > 0 && (
            <span className="status-bar__transfer-count">
              {activeTransfers}
            </span>
          )}
        </button>
        {onToggleHostInspector && (
          <button
            className={
              "status-bar__transfer" + (hostOpen ? " is-active" : "")
            }
            type="button"
            title={
              hostOpen
                ? t("titlebar.inspectorHide")
                : t("titlebar.inspectorShow")
            }
            aria-pressed={hostOpen}
            onClick={onToggleHostInspector}
          >
            <Icon name="panel-right" size={11} />
            {t("inspector.host")}
          </button>
        )}
        <button
          className="status-bar__transfer"
          type="button"
          title={t("rail.monitor")}
          onClick={() => setActivity("monitor")}
        >
          <Icon name="bar" size={11} />
          {t("rail.monitor")}
        </button>
        <span className="status-bar__shortcut">
          <span className="ds-kbd">{searchShortcut}</span> {t("titlebar.search")}
        </span>
      </div>
    </div>
  );
}
