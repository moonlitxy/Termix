import { useEffect, useState } from "react";
import { useT } from "../lib/i18n";
import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { WindowControls } from "./WindowControls";
import { isWindowsPlatform, windowControls } from "../lib/windowControls";
import { appShortcutKey } from "../lib/shortcuts";
import {
  applyAppearance,
  loadSettings,
  saveSettings,
  SETTINGS_CHANGE_EVENT,
} from "../lib/settings";

interface TitleBarProps {
  hostInspectorOpen?: boolean;
  onToggleHostInspector?: () => void;
}

export function TitleBar({
  hostInspectorOpen = false,
  onToggleHostInspector,
}: TitleBarProps = {}) {
  const t = useT();
  const activity = useApp((s) => s.activity);
  const sessions = useApp((s) => s.sessions);
  const openPalette = useApp((s) => s.openPalette);
  const sidebarCollapsed = useApp((s) => s.sidebarCollapsed);
  const toggleSidebarCollapsed = useApp((s) => s.toggleSidebarCollapsed);
  const [isWindows] = useState(isWindowsPlatform);
  const [curTheme, setCurTheme] = useState<"dark" | "light">(
    () => loadSettings().theme
  );
  const searchShortcut = appShortcutKey("K");
  const activityLabel =
    activity === "overview"
      ? t("rail.overview")
      : activity === "files"
        ? t("rail.files")
        : activity === "forward"
          ? t("rail.forward")
          : activity === "snippets"
            ? t("rail.snippets")
            : activity === "monitor"
              ? t("rail.monitor")
              : activity === "settings"
                ? t("titlebar.settings")
                : activity === "help"
                  ? t("rail.help")
                  : activity === "plugins"
                    ? t("app.plugins")
                    : t("rail.terminal");

  useEffect(() => {
    const sync = () => setCurTheme(loadSettings().theme);
    sync();
    window.addEventListener(SETTINGS_CHANGE_EVENT, sync);
    return () => window.removeEventListener(SETTINGS_CHANGE_EVENT, sync);
  }, []);

  const handleSwitchTheme = (theme: "dark" | "light") => {
    const next = { ...loadSettings(), theme };
    setCurTheme(theme);
    saveSettings(next);
    applyAppearance(next);
  };

  return (
    <div
      className={"titlebar" + (isWindows ? " titlebar--windows" : "")}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) void windowControls.startDragging();
      }}
      onDoubleClick={(e) => {
        if (e.target === e.currentTarget) void windowControls.toggleMaximize();
      }}
    >
      {isWindows && <WindowControls />}
      <div className="titlebar__left">
        <button
          className={
            "titlebar__sidebar-toggle" + (sidebarCollapsed ? " is-collapsed" : "")
          }
          type="button"
          title={
            sidebarCollapsed
              ? t("titlebar.showSidebar")
              : t("titlebar.hideSidebar")
          }
          aria-label={
            sidebarCollapsed
              ? t("titlebar.showSidebar")
              : t("titlebar.hideSidebar")
          }
          aria-pressed={!sidebarCollapsed}
          onClick={toggleSidebarCollapsed}
        >
          <Icon name="sidebar" size={14} />
          {sidebarCollapsed && (
            <span className="titlebar__sidebar-toggle-label">
              {t("sidebar.connections")}
              {sessions.length > 0 && (
                <span className="titlebar__sidebar-toggle-count">
                  {sessions.length}
                </span>
              )}
            </span>
          )}
        </button>
        <span className="titlebar__brand">
          <span className="titlebar__brand-text">Termix</span>
          <span className="titlebar__crumb-sep">/</span>
          <span className="titlebar__crumb-current">{activityLabel}</span>
        </span>
      </div>
      <div className="titlebar__center">
        <button
          className="titlebar__search"
          type="button"
          title={t("titlebar.searchTitle", { key: searchShortcut })}
          onClick={openPalette}
        >
          <Icon name="search" size={14} />
          <span>{t("titlebar.search")}</span>
          <span className="ds-kbd">{searchShortcut}</span>
        </button>
      </div>
      <div className="titlebar__right">
        {onToggleHostInspector && (
          <button
            type="button"
            className={
              "titlebar__inspector-toggle" +
              (hostInspectorOpen ? " is-active" : "")
            }
            title={
              hostInspectorOpen
                ? t("titlebar.inspectorHide")
                : t("titlebar.inspectorShow")
            }
            aria-label={t("inspector.host")}
            aria-pressed={hostInspectorOpen}
            onClick={onToggleHostInspector}
          >
            <Icon name="panel-right" size={14} />
          </button>
        )}
        <div
          className="titlebar__theme"
          role="group"
          aria-label={t("avatar.theme")}
        >
          {(["light", "dark"] as const).map((m) => (
            <button
              key={m}
              type="button"
              className={
                "titlebar__theme-btn" + (curTheme === m ? " is-active" : "")
              }
              title={m === "light" ? t("st.theme.light") : t("st.theme.dark")}
              aria-label={m === "light" ? t("st.theme.light") : t("st.theme.dark")}
              onClick={() => handleSwitchTheme(m)}
            >
              <Icon name={m === "light" ? "sun" : "moon"} size={14} />
            </button>
          ))}
        </div>
        <button
          className="titlebar__new"
          type="button"
          onClick={() => useApp.getState().openNewConnection()}
        >
          <Icon name="plus" size={13} />
          <span>{t("session.newConnTitle")}</span>
        </button>
      </div>
    </div>
  );
}
