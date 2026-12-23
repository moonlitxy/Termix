import { useState } from "react";
import { Icon } from "./Icon";
import { WindowControls } from "./WindowControls";
import { useApp } from "../store/app";
import { useT } from "../lib/i18n";
import { isWindowsPlatform } from "../lib/windowControls";
import type { Activity } from "../types";

interface RailItem {
  id: Activity | "agent";
  icon: string;
  labelKey: string;
}

const ITEMS: RailItem[] = [
  { id: "overview", icon: "grid-2x2", labelKey: "rail.overview" },
  { id: "terminal", icon: "terminal", labelKey: "rail.terminal" },
  { id: "files", icon: "folder", labelKey: "rail.files" },
  { id: "forward", icon: "arrow-right-to-line", labelKey: "rail.forward" },
  { id: "monitor", icon: "bar", labelKey: "rail.monitor" },
  { id: "snippets", icon: "scroll-text", labelKey: "rail.snippets" },
];

interface ActivityRailProps {
  inspectorOpen?: boolean;
  inspectorTab?: "host" | "agent";
  onOpenAgent?: () => void;
  onOpenQuickSettings?: () => void;
}

export function ActivityRail({
  inspectorOpen,
  inspectorTab,
  onOpenAgent,
  onOpenQuickSettings,
}: ActivityRailProps = {}) {
  const t = useT();
  const [isWindows] = useState(() => isWindowsPlatform());
  const activity = useApp((s) => s.activity);
  const setActivity = useApp((s) => s.setActivity);
  const agentPanelOpen = useApp((s) => s.agentPanelOpen);
  const agentRunning = useApp((s) => s.agentRunning);
  const toggleAgentPanel = useApp((s) => s.toggleAgentPanel);
  const agentActive =
    inspectorOpen !== undefined && inspectorTab !== undefined
      ? inspectorOpen && inspectorTab === "agent"
      : agentPanelOpen;

  return (
    <div className="activity-rail">
      {!isWindows && <WindowControls />}
      <div className="activity-rail__logo" aria-hidden="true">
        <svg
          viewBox="0 0 24 24"
          width="18"
          height="18"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          <rect x="4" y="4" width="6.6" height="6.6" rx="2" />
          <rect x="13.4" y="4" width="6.6" height="6.6" rx="2" />
          <rect x="4" y="13.4" width="6.6" height="6.6" rx="2" />
          <rect x="13.4" y="13.4" width="6.6" height="6.6" rx="2" />
        </svg>
      </div>
      {ITEMS.map((item) => {
        return (
          <button
            key={item.id}
            type="button"
            className={
              "activity-rail__btn" +
              (activity === item.id ? " is-active" : "")
            }
            title={t(item.labelKey)}
            aria-label={t(item.labelKey)}
            onClick={() => setActivity(item.id as Activity)}
          >
            <Icon name={item.icon} size={18} />
          </button>
        );
      })}
      <div className="activity-rail__spacer" />
      <button
        type="button"
        className={
          "activity-rail__btn" +
          (agentActive ? " is-active" : "") +
          (agentRunning ? " is-running" : "")
        }
        title={t("rail.agent")}
        aria-label={t("rail.agent")}
        aria-pressed={agentActive}
        onClick={() => {
          if (onOpenAgent) {
            onOpenAgent();
            return;
          }
          if (activity === "settings" || activity === "help") {
            setActivity("terminal");
            if (!agentPanelOpen) toggleAgentPanel();
          } else {
            toggleAgentPanel();
          }
        }}
      >
        <Icon name="sparkles" size={18} />
        {agentRunning && (
          <span className="activity-rail__agent-dot" aria-hidden="true" />
        )}
      </button>
      <button
        type="button"
        className={
          "activity-rail__btn" + (activity === "settings" ? " is-active" : "")
        }
        title={t("rail.settings")}
        aria-label={t("rail.settings")}
        onClick={() => {
          if (onOpenQuickSettings) onOpenQuickSettings();
          else setActivity("settings");
        }}
      >
        <Icon name="settings" size={18} />
      </button>
      <button
        type="button"
        className={
          "activity-rail__btn" + (activity === "help" ? " is-active" : "")
        }
        title={t("rail.help")}
        aria-label={t("rail.help")}
        onClick={() => setActivity("help")}
      >
        <Icon name="help" size={18} />
      </button>
    </div>
  );
}
