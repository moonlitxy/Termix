import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { useT } from "../lib/i18n";
import type { Activity } from "../types";

interface RailItem {
  id: Activity | "agent";
  icon: string;
  labelKey: string;
}

const ITEMS: RailItem[] = [
  { id: "terminal", icon: "terminal", labelKey: "rail.terminal" },
  { id: "forward", icon: "arrow-right-to-line", labelKey: "rail.forward" },
  { id: "snippets", icon: "scroll-text", labelKey: "rail.snippets" },
  { id: "monitor", icon: "bar", labelKey: "rail.monitor" },
  { id: "agent", icon: "sparkles", labelKey: "rail.agent" },
];

export function ActivityRail() {
  const t = useT();
  const activity = useApp((s) => s.activity);
  const setActivity = useApp((s) => s.setActivity);
  const agentPanelOpen = useApp((s) => s.agentPanelOpen);
  const agentRunning = useApp((s) => s.agentRunning);
  const toggleAgentPanel = useApp((s) => s.toggleAgentPanel);

  return (
    <div className="activity-rail">
      {ITEMS.map((item) => {
        const isAgent = item.id === "agent";
        const active = isAgent ? agentPanelOpen : activity === item.id;
        return (
          <button
            key={item.id}
            type="button"
            className={
              "activity-rail__btn" +
              (active ? " is-active" : "") +
              (isAgent && agentRunning ? " is-running" : "")
            }
            title={t(item.labelKey)}
            aria-pressed={isAgent ? agentPanelOpen : undefined}
            onClick={() => {
              if (!isAgent) {
                setActivity(item.id as Activity);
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
            <Icon name={item.icon} size={18} />
            {isAgent && agentRunning && (
              <span className="activity-rail__agent-dot" aria-hidden="true" />
            )}
          </button>
        );
      })}
    </div>
  );
}
