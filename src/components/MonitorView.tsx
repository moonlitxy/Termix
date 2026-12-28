import { useEffect, useRef, useState } from "react";
import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { useMonitor, selectMonitorConnection } from "../store/monitor";
import { ipc } from "../lib/ipc";
import { loadSettings, SETTINGS_CHANGE_EVENT } from "../lib/settings";
import { resBarColor, resTextColor } from "../lib/resColor";
import { formatBytePair, formatBytes } from "../lib/formatBytes";
import {
  cachedServerIps,
  ensureServerIps,
  refreshServerIps,
} from "../lib/serverIpCache";
import { useT } from "../lib/i18n";
import { toast } from "../store/feedback";
import type { ProcInfo, ServerIpAddresses } from "../types";
import {
  loadCpuHistory,
  MONITOR_RANGE_MS,
  MONITOR_RANGES,
  recordCpuSample,
  selectCpuRange,
  type CpuSample,
  type MonitorRange,
} from "../lib/monitorHistory";

function polyline(points: number[], width = 600, height = 160): string {
  if (points.length === 0) return "";
  const max = Math.max(...points, 1);
  return points
    .map((v, i) => {
      const x = (i / Math.max(points.length - 1, 1)) * width;
      const y = height - (v / max) * (height - 8) - 4;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
}

export function topMonitorItems<T>(items: T[], limit = 10): T[] {
  return items.slice(0, Math.max(0, limit));
}

function polylineTimed(
  points: CpuSample[],
  start: number,
  end: number,
  width = 600,
  height = 160
): string {
  if (points.length < 2) return "";
  const max = Math.max(...points.map((point) => point.cpu), 1);
  const span = Math.max(1, end - start);
  return points
    .map((point) => {
      const x = Math.min(
        width,
        Math.max(0, ((point.ts - start) / span) * width)
      );
      const y = height - (point.cpu / max) * (height - 8) - 4;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
}

export function MonitorView() {
  const t = useT();
  const sftpContext = useApp((s) => s.sftpContext);
  const tabs = useApp((s) => s.tabs);
  const activeTabId = useApp((s) => s.activeTabId);
  const activeTab = tabs.find((tab) => tab.id === activeTabId && !tab.hidden);
  const [procs, setProcs] = useState<ProcInfo[]>([]);
  const [serverIps, setServerIps] = useState<ServerIpAddresses | null>(null);
  const [showAllPrivateIps, setShowAllPrivateIps] = useState(false);
  const [ipLoading, setIpLoading] = useState(false);

  // ---- 指标数据统一来自共享监控数据源（与终端右侧资源监控同一份，单一轮询） ----
  const metrics = useMonitor((s) => s.metrics);
  const netSpeed = useMonitor((s) => s.netSpeed);
  const cpuHist = useMonitor((s) => s.cpuHist);
  const sysInfo = useMonitor((s) => s.sysInfo);
  const lastSampleAt = useMonitor((s) => s.lastSampleAt);
  const connectionId = selectMonitorConnection(sftpContext, tabs, activeTabId);
  const [range, setRange] = useState<MonitorRange>("6h");
  const [history, setHistory] = useState<CpuSample[]>(() =>
    connectionId ? loadCpuHistory(connectionId) : []
  );
  const recordedTsRef = useRef(0);
  const seededConnRef = useRef<string | null>(null);

  useEffect(() => {
    recordedTsRef.current = 0;
    seededConnRef.current = null;
    setHistory(connectionId ? loadCpuHistory(connectionId) : []);
  }, [connectionId]);

  useEffect(() => {
    if (!connectionId) return;
    if (lastSampleAt > 0 && metrics && lastSampleAt > recordedTsRef.current) {
      recordedTsRef.current = lastSampleAt;
      seededConnRef.current = connectionId;
      setHistory(recordCpuSample(connectionId, lastSampleAt, metrics.cpu));
      return;
    }
    if (history.length > 0 || cpuHist.length === 0) return;
    if (seededConnRef.current === connectionId) return;
    seededConnRef.current = connectionId;
    let next = loadCpuHistory(connectionId);
    if (next.length === 0) {
      const base = Date.now();
      const start = base - Math.max(0, cpuHist.length - 1) * 2000;
      for (let index = 0; index < cpuHist.length; index += 1) {
        next = recordCpuSample(connectionId, start + index * 2000, cpuHist[index]);
      }
    }
    setHistory(next);
  }, [connectionId, lastSampleAt, metrics, cpuHist, history.length]);

  useEffect(() => {
    if (!connectionId) {
      setProcs([]);
      setServerIps(null);
      return;
    }
    let stopped = false;
    let pv: number | undefined;
    let pendingIp = false;
    const loadIps = async () => {
      if (pendingIp) return;
      pendingIp = true;
      setIpLoading(true);
      try {
        const addresses = await ensureServerIps(connectionId);
        if (!stopped) setServerIps(addresses);
      } catch {
        if (!stopped) setServerIps({ private: [], public: [] });
      } finally {
        pendingIp = false;
        if (!stopped) setIpLoading(false);
      }
    };
    // 进程 Top 列表（MonitorView 专属）：扫描成本高于基础指标，默认至少 10 秒刷新一次。
    const startProcs = () => {
      clearInterval(pv);
      const interval = loadSettings().monitorInterval;
      const load = async () => {
        try {
          const p = await ipc.monitorProcesses(connectionId, 10);
          if (!stopped) setProcs(p);
        } catch {
          /* ignore */
        }
      };
      void load();
      pv = setInterval(() => void load(), Math.max(interval * 3, 10000));
    };
    startProcs();
    // IP 极少变化：每个连接只自动查询一次，之后靠卡片上的“刷新”按钮更新。
    const cachedIps = cachedServerIps(connectionId);
    if (cachedIps) setServerIps(cachedIps);
    else void loadIps();
    const onSettings = () => startProcs();
    window.addEventListener(SETTINGS_CHANGE_EVENT, onSettings);
    return () => {
      stopped = true;
      window.removeEventListener(SETTINGS_CHANGE_EVENT, onSettings);
      clearInterval(pv);
    };
  }, [connectionId]);

  const copyIp = async (address: string) => {
    try {
      await navigator.clipboard.writeText(address);
      toast.success(t("common.copyDone"));
    } catch {
      toast.error(t("common.copyFailed"));
    }
  };

  const renderIpRows = (items: ServerIpAddresses["private"] | ServerIpAddresses["public"]) => {
    const isPrivateGroup = items === serverIps?.private;
    const visibleItems =
      isPrivateGroup && !showAllPrivateIps ? items.slice(0, 3) : items;

    return items.length > 0 ? (
      <>
        {visibleItems.map((item) => (
          <div className="mon-ip-row" key={`${item.interface}-${item.address}`}>
            <span className="mon-ip-row__label">
              {item.interface} · {item.family}
            </span>
            <span className="mon-ip-row__value">{item.address}</span>
            <button
              className="mon-ip-copy"
              type="button"
              title={t("common.copy")}
              onClick={() => void copyIp(item.address)}
            >
              <Icon name="copy" size={12} />
            </button>
          </div>
        ))}
        {isPrivateGroup && items.length > 3 && (
          <button
            className="mon-ip-more"
            type="button"
            onClick={() => setShowAllPrivateIps((current) => !current)}
          >
            {showAllPrivateIps
              ? t("common.showLess")
              : t("mon.privateIpMore", { n: items.length - 3 })}
          </button>
        )}
      </>
    ) : (
      <div className="mon-ip-empty">{t("mon.noData")}</div>
    );
  };

  if (!connectionId) {
    return (
      <div className="workspace__empty">
        <span className="workspace__empty-logo">
          <Icon name="bar" size={28} />
        </span>
        <div className="workspace__empty-text">{t("mon.emptyTitle")}</div>
        <div className="workspace__empty-sub">{t("mon.emptySub")}</div>
      </div>
    );
  }

  const cpu = metrics?.cpu ?? 0;
  const memPct = metrics && metrics.memTotal > 0 ? (metrics.memUsed / metrics.memTotal) * 100 : 0;
  const disk = metrics?.diskUsedPct ?? 0;
  // 磁盘详情优先取根分区，其次第一个分区
  const rootDisk =
    metrics?.disks.find((d) => d.mount === "/") ?? metrics?.disks[0];
  const rangeNow = lastSampleAt || Date.now();
  const rangeStart = rangeNow - MONITOR_RANGE_MS[range];
  const rangeHistory = selectCpuRange(history, range, rangeNow);
  const rangeSpan =
    rangeHistory.length >= 2
      ? rangeHistory[rangeHistory.length - 1].ts - rangeHistory[0].ts
      : 0;
  const timedHistoryReady =
    rangeHistory.length >= 2 &&
    rangeSpan >= MONITOR_RANGE_MS[range] * 0.15;
  const chartPoints = timedHistoryReady
    ? polylineTimed(rangeHistory, rangeStart, rangeNow)
    : polyline(cpuHist);
  const chartEmpty = !chartPoints || (!timedHistoryReady && cpuHist.length < 2);
  const visibleDisks = topMonitorItems(metrics?.disks ?? [], 10);
  const visibleProcs = topMonitorItems(procs, 10);

  return (
    <div className="mon-view">
      <div className="sec-head mon-head">
        <h2>
          {t("mon.title")}
          {activeTab?.title && <span className="ws-sub">{activeTab.title}</span>}
        </h2>
        <div className="mon-range" role="group" aria-label={t("mon.range")}>
          {MONITOR_RANGES.map((item) => (
            <button
              key={item}
              type="button"
              className={range === item ? "is-active" : ""}
              aria-pressed={range === item}
              onClick={() => setRange(item)}
            >
              {t(`mon.range.${item}`)}
            </button>
          ))}
        </div>
      </div>
      <div className="ds-card sys-card" aria-busy={!sysInfo}>
        <div className="res-card__head">
          <span className="res-card__label">
            <Icon name="cpu" size={14} />{t("mon.sysinfo")}
          </span>
        </div>
        <div className="sys-grid">
          <div className="sys-item">
            <span className="sys-item__label">{t("mon.os")}</span>
            <span className="sys-item__value" title={sysInfo?.osName}>
              {sysInfo?.osName || "-"}
              {sysInfo?.osVersion ? ` (${sysInfo.osVersion})` : ""}
            </span>
          </div>
          <div className="sys-item">
            <span className="sys-item__label">{t("mon.kernel")}</span>
            <span className="sys-item__value">{sysInfo?.kernel || "-"}</span>
          </div>
          <div className="sys-item">
            <span className="sys-item__label">{t("mon.arch")}</span>
            <span className="sys-item__value">{sysInfo?.arch || "-"}</span>
          </div>
          <div className="sys-item">
            <span className="sys-item__label">{t("mon.cpu")}</span>
            <span className="sys-item__value" title={sysInfo?.cpuModel}>
              {sysInfo?.cpuCores ? t("mon.cores", { n: sysInfo.cpuCores }) : "-"}
              {sysInfo?.cpuModel ? ` · ${sysInfo.cpuModel}` : ""}
            </span>
          </div>
        </div>
      </div>

      <div className="mon-grid">
        <div className="ds-card mon-card">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="cpu" size={14} />CPU
            </span>
            <span className="res-card__value" style={{ color: resTextColor(cpu) }}>
              {cpu.toFixed(1)}%
            </span>
          </div>
          <div className="res-bar">
            <div className={"res-bar__fill " + resBarColor(cpu)} style={{ width: Math.min(cpu, 100) + "%" }} />
          </div>
        </div>
        <div className="ds-card mon-card">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="bar" size={14} />{t("mon.memory")}
            </span>
            <span className="res-card__value" style={{ color: resTextColor(memPct) }}>
              {memPct.toFixed(1)}%
            </span>
          </div>
          <div className="res-bar">
            <div className={"res-bar__fill " + resBarColor(memPct)} style={{ width: Math.min(memPct, 100) + "%" }} />
          </div>
          <div className="res-card__detail">
            {metrics ? `${formatBytePair(metrics.memUsed, metrics.memTotal)}（${memPct.toFixed(1)}%）` : "-"}
          </div>
        </div>
        <div className="ds-card mon-card">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="folder" size={14} />Disk /
            </span>
            <span className="res-card__value" style={{ color: resTextColor(disk) }}>
              {disk.toFixed(0)}%
            </span>
          </div>
          <div className="res-bar">
            <div className={"res-bar__fill " + resBarColor(disk)} style={{ width: Math.min(disk, 100) + "%" }} />
          </div>
          <div className="res-card__detail">
            {metrics
              ? `${formatBytePair(rootDisk?.used ?? 0, rootDisk?.total ?? 0)}（${disk.toFixed(0)}%）`
              : "-"}
          </div>
        </div>
        <div className="ds-card mon-card">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="arrow-right-to-line" size={14} />{t("mon.network")}
            </span>
          </div>
          <div className="net-row">
            <span className="net-row__label">{t("mon.up")}</span>
            <span className="net-row__value">{formatBytes(netSpeed.tx)}/s</span>
          </div>
          <div className="net-row">
            <span className="net-row__label">{t("mon.down")}</span>
            <span className="net-row__value">{formatBytes(netSpeed.rx)}/s</span>
          </div>
          <div className="net-row">
            <span className="net-row__label">{t("mon.conns")}</span>
            <span className="net-row__value">{metrics?.netConns ?? 0}</span>
          </div>
        </div>
      </div>

      <div className="ds-card mon-chart">
        <div className="res-card__head mon-chart__head">
          <span className="res-card__label">{t("mon.cpuChartTitle")}</span>
          <small className="mon-chart__sub">
            {t(`mon.span.${range}`)}
            {!timedHistoryReady &&
              !chartEmpty &&
              ` · ${t("mon.historyPending")}`}
          </small>
        </div>
        {chartEmpty ? (
          <div className="mon-chart__empty">{t("mon.historyPending")}</div>
        ) : (
          <>
            <svg
              viewBox="0 0 600 160"
              preserveAspectRatio="none"
              className="mon-chart__svg"
              aria-label={t("mon.cpuChartTitle")}
            >
              <polyline
                points={chartPoints}
                fill="none"
                stroke="var(--bg-brand)"
                strokeWidth="2"
                strokeLinejoin="round"
              />
            </svg>
            <div className="mon-chart__axis" aria-hidden="true">
              {t(`mon.axis.${range}`)
                .split("|")
                .map((label, index) => (
                  <span key={index}>{label}</span>
                ))}
            </div>
          </>
        )}
      </div>

      <div className="ds-card mon-procs">
        <div className="res-card__head">
          <span className="res-card__label">
            <Icon name="globe" size={14} />{t("mon.serverIp")}
          </span>
          <button
            className="mon-ip-refresh"
            type="button"
            disabled={ipLoading}
            onClick={() => {
              if (!connectionId) return;
              setIpLoading(true);
              void refreshServerIps(connectionId)
                .then(setServerIps)
                .catch(() => setServerIps({ private: [], public: [] }))
                .finally(() => setIpLoading(false));
            }}
          >
            {ipLoading ? t("mon.refreshing") : t("common.refresh")}
          </button>
        </div>
        <div className="mon-ip-grid">
          <div className="mon-ip-group">
            <div className="mon-ip-group__head">
              <span>{t("mon.privateIp")}</span>
              <span className="mon-ip-tag mon-ip-tag--private">{t("mon.private")}</span>
            </div>
            {serverIps ? renderIpRows(serverIps.private) : <div className="mon-ip-empty">{t("mon.noData")}</div>}
          </div>
          <div className="mon-ip-group">
            <div className="mon-ip-group__head">
              <span>{t("mon.publicIp")}</span>
              <span className="mon-ip-tag mon-ip-tag--public">{t("mon.public")}</span>
            </div>
            {serverIps ? renderIpRows(serverIps.public) : <div className="mon-ip-empty">{t("mon.noData")}</div>}
            <div className="mon-ip-note">{t("mon.publicIpNote")}</div>
          </div>
        </div>
      </div>

      <div className="ds-card mon-procs">
        <div className="res-card__head">
          <span className="res-card__label">
            <Icon name="folder" size={14} />{t("mon.disks")}
          </span>
        </div>
        <div className="mon-table mon-table--disks">
          <div className="mon-table__head">
            <span>{t("mon.mount")}</span>
            <span>{t("mon.total")}</span>
            <span>{t("mon.used")}</span>
            <span>{t("mon.usage")}</span>
          </div>
          {visibleDisks.map((d) => (
            <div className="mon-table__row" key={d.mount} title={d.mount}>
              <span>{d.mount}</span>
              <span>{formatBytes(d.total)}</span>
              <span>{formatBytes(d.used)}</span>
              <span style={{ color: resTextColor(d.pct) }}>
                {d.pct.toFixed(0)}%
              </span>
            </div>
          ))}
          {visibleDisks.length === 0 && (
            <div className="mon-table__row">
              <span>{t("mon.disksEmpty")}</span>
            </div>
          )}
        </div>
      </div>

      <div className="ds-card mon-procs">
        <div className="res-card__head">
          <span className="res-card__label">{t("mon.procs")}</span>
        </div>
        <div className="mon-table">
          <div className="mon-table__head">
            <span>PID</span>
            <span>USER</span>
            <span>CPU%</span>
            <span>MEM%</span>
            <span>COMMAND</span>
          </div>
          {visibleProcs.map((p, i) => (
            <div className="mon-table__row" key={p.pid + "-" + i}>
              <span>{p.pid}</span>
              <span>{p.user}</span>
              <span>{p.cpu.toFixed(1)}</span>
              <span>{p.mem.toFixed(1)}</span>
              <span className="mon-table__cmd">{p.cmd}</span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
