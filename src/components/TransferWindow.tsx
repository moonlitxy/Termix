import { useEffect, useRef, useState } from "react";
import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { ipc } from "../lib/ipc";
import { formatBytes } from "../lib/formatBytes";
import { formatTransferSize } from "./transferFormat";
import { confirmDialog, toast } from "../store/feedback";
import { useT } from "../lib/i18n";
import { loadSettings, saveSettings } from "../lib/settings";
import {
  TransferContextMenu,
  type TransferMenuState,
} from "./TransferContextMenu";
import {
  isTransferActive,
  isTransferTerminal,
  transferEtaSeconds,
  transferLocation,
  transferPercent,
} from "../lib/transfer";
import {
  clampTransferPillPosition,
  loadTransferPillPosition,
  saveTransferPillPosition,
  type TransferPillPosition,
} from "../lib/transferPill";
import type { TransferTask } from "../types";

interface FloatLayout {
  x: number;
  y: number;
  width: number;
  height: number;
}

type DragMode = "move" | "resize";

const LAYOUT_KEY = "termix.transferWindowLayout";
const DEFAULT_WIDTH = 376;
const DEFAULT_HEIGHT = 232;
const MIN_WIDTH = 340;
const MIN_HEIGHT = 160;
const EDGE = 12;
const DEFAULT_RIGHT = 16;
const DEFAULT_BOTTOM = 34;

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), Math.max(min, max));
}

function loadLayout(): FloatLayout | null {
  try {
    const raw = localStorage.getItem(LAYOUT_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<FloatLayout>;
    const nums = [value.x, value.y, value.width, value.height];
    if (!nums.every((n) => typeof n === "number" && Number.isFinite(n))) {
      return null;
    }
    return {
      x: value.x!,
      y: value.y!,
      width: value.width!,
      height: value.height!,
    };
  } catch {
    return null;
  }
}

function saveLayout(layout: FloatLayout) {
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout));
  } catch {
    /* ignore quota/private mode */
  }
}

function stateLabel(
  task: TransferTask,
  tr: (key: string, vars?: Record<string, string | number>) => string
): string {
  const pct = Math.round(transferPercent(task));
  switch (task.status) {
    case "running":
      return tr(
        task.direction === "upload"
          ? "transfer.uploading"
          : "transfer.downloading",
        { pct }
      );
    case "paused":
      return tr("panel.task.paused");
    case "interrupted":
      return tr("panel.task.interrupted");
    case "completed":
      return tr("panel.task.done");
    case "failed":
      return tr("panel.task.failed");
    case "cancelled":
      return tr("panel.task.cancelled");
    default:
      return tr("panel.task.queued");
  }
}

function barColor(task: TransferTask): string {
  if (task.status === "completed") return "var(--status-success-default)";
  if (task.status === "failed" || task.status === "cancelled") {
    return "var(--status-error-default)";
  }
  if (task.status === "paused" || task.status === "interrupted") {
    return "var(--status-warning-default)";
  }
  return "var(--bg-brand)";
}

export function TransferWindow() {
  const tr = useT();
  const transfers = useApp((s) => s.transfers);
  const open = useApp((s) => s.transferWindowOpen);
  const setOpen = useApp((s) => s.setTransferWindowOpen);
  const tabs = useApp((s) => s.tabs);
  const appPaths = useApp((s) => s.appPaths);
  const localPath = useApp((s) => s.localPath);

  const [layout, setLayout] = useState<FloatLayout | null>(null);
  const [pending, setPending] = useState<Record<string, boolean>>({});
  const [clearing, setClearing] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [menu, setMenu] = useState<TransferMenuState | null>(null);
  const [pillPosition, setPillPosition] = useState<TransferPillPosition | null>(
    () => loadTransferPillPosition()
  );
  const [pillDragging, setPillDragging] = useState(false);
  const [pillMenu, setPillMenu] = useState<{ x: number; y: number } | null>(
    null
  );
  const rootRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLButtonElement>(null);
  const layoutRef = useRef<FloatLayout | null>(null);
  const dragRef = useRef<{
    mode: DragMode;
    startX: number;
    startY: number;
    start: FloatLayout;
  } | null>(null);
  const pillDragRef = useRef<{
    startX: number;
    startY: number;
    start: TransferPillPosition;
    last: TransferPillPosition;
    moved: boolean;
  } | null>(null);
  const suppressPillClickRef = useRef(false);
  const lastRetryRef = useRef(0);

  const activeCount = transfers.filter(isTransferActive).length;
  const finishedCount = transfers.filter(isTransferTerminal).length;
  const downloadDir = appPaths?.downloadDir || localPath;
  const hasPillPosition = pillPosition !== null;

  useEffect(() => {
    layoutRef.current = layout;
  }, [layout]);

  useEffect(() => {
    if (!open) {
      setMenu(null);
    } else {
      setPillMenu(null);
    }
  }, [open]);

  useEffect(() => {
    if (transfers.length === 0) setPillMenu(null);
  }, [transfers.length]);

  useEffect(() => {
    if (!pillMenu) return;
    const close = (event: KeyboardEvent) => {
      if (event.key === "Escape") setPillMenu(null);
    };
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [pillMenu]);

  // 持久化位置也要随工作区尺寸变化重新夹紧，避免缩窗后按钮跑到可视区外。
  useEffect(() => {
    if (transfers.length === 0 || !pillPosition) return;
    const pill = pillRef.current;
    const parent = pill?.offsetParent as HTMLElement | null;
    if (!pill || !parent) return;
    const sync = () => {
      const width = pill.getBoundingClientRect().width;
      const height = pill.getBoundingClientRect().height;
      setPillPosition((current) => {
        if (!current) return current;
        const next = clampTransferPillPosition(
          current,
          parent.clientWidth,
          parent.clientHeight,
          width,
          height
        );
        return next.x === current.x && next.y === current.y ? current : next;
      });
    };
    const frame = window.requestAnimationFrame(sync);
    const observer = new ResizeObserver(sync);
    observer.observe(parent);
    return () => {
      window.cancelAnimationFrame(frame);
      observer.disconnect();
    };
  }, [hasPillPosition, transfers.length]);

  useEffect(() => {
    if (menu && !transfers.some((task) => task.id === menu.task.id)) {
      setMenu(null);
    }
  }, [menu, transfers]);

  // 打开时恢复上次位置/大小，并按当前工作区尺寸夹紧
  useEffect(() => {
    if (!open) return;
    const parent = rootRef.current?.offsetParent as HTMLElement | null;
    if (!parent) return;
    const saved = loadLayout();
    const width = clamp(
      saved?.width ?? DEFAULT_WIDTH,
      MIN_WIDTH,
      parent.clientWidth - EDGE * 2
    );
    const height = clamp(
      saved?.height ?? DEFAULT_HEIGHT,
      MIN_HEIGHT,
      parent.clientHeight - EDGE * 2
    );
    const x = clamp(
      saved?.x ?? parent.clientWidth - width - DEFAULT_RIGHT,
      EDGE,
      parent.clientWidth - width - EDGE
    );
    const y = clamp(
      saved?.y ?? parent.clientHeight - height - DEFAULT_BOTTOM,
      EDGE,
      parent.clientHeight - height - EDGE
    );
    setLayout({ x, y, width, height });
  }, [open]);

  // 窗口尺寸变化时保持悬浮窗在工作区内
  useEffect(() => {
    if (!open) return;
    const parent = rootRef.current?.offsetParent as HTMLElement | null;
    if (!parent) return;
    const observer = new ResizeObserver(() => {
      setLayout((previous) => {
        if (!previous) return previous;
        const width = clamp(
          previous.width,
          MIN_WIDTH,
          parent.clientWidth - EDGE * 2
        );
        const height = clamp(
          previous.height,
          MIN_HEIGHT,
          parent.clientHeight - EDGE * 2
        );
        return {
          width,
          height,
          x: clamp(previous.x, EDGE, parent.clientWidth - width - EDGE),
          y: clamp(previous.y, EDGE, parent.clientHeight - height - EDGE),
        };
      });
    });
    observer.observe(parent);
    return () => observer.disconnect();
  }, [open]);

  const openWindow = () => {
    setOpen(true);
    saveSettings({ ...loadSettings(), transferWindowOpen: true });
  };

  const closeWindow = () => {
    setOpen(false);
    saveSettings({ ...loadSettings(), transferWindowOpen: false });
  };

  const toggleWindowFromPill = () => {
    setPillMenu(null);
    if (open) {
      closeWindow();
    } else {
      openWindow();
    }
  };

  const resetPillPosition = () => {
    setPillPosition(null);
    saveTransferPillPosition(null);
    setPillMenu(null);
  };

  const beginPillDrag = (event: React.PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0 || event.ctrlKey) return;
    const pill = pillRef.current;
    const parent = pill?.offsetParent as HTMLElement | null;
    if (!pill || !parent) return;
    const pillRect = pill.getBoundingClientRect();
    const parentRect = parent.getBoundingClientRect();
    const start = {
      x: pillRect.left - parentRect.left,
      y: pillRect.top - parentRect.top,
    };
    suppressPillClickRef.current = false;
    pillDragRef.current = {
      startX: event.clientX,
      startY: event.clientY,
      start,
      last: start,
      moved: false,
    };
    setPillPosition(start);
    setPillDragging(true);
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const movePillDrag = (event: React.PointerEvent<HTMLButtonElement>) => {
    const drag = pillDragRef.current;
    const pill = pillRef.current;
    const parent = pill?.offsetParent as HTMLElement | null;
    if (!drag || !pill || !parent) return;
    const dx = event.clientX - drag.startX;
    const dy = event.clientY - drag.startY;
    if (!drag.moved && (Math.abs(dx) > 3 || Math.abs(dy) > 3)) {
      drag.moved = true;
      suppressPillClickRef.current = true;
    }
    const next = clampTransferPillPosition(
      { x: drag.start.x + dx, y: drag.start.y + dy },
      parent.clientWidth,
      parent.clientHeight,
      pill.getBoundingClientRect().width,
      pill.getBoundingClientRect().height
    );
    drag.last = next;
    setPillPosition(next);
  };

  const endPillDrag = () => {
    const drag = pillDragRef.current;
    if (!drag) return;
    pillDragRef.current = null;
    setPillDragging(false);
    if (drag.moved) {
      saveTransferPillPosition(drag.last);
      window.setTimeout(() => {
        suppressPillClickRef.current = false;
      }, 0);
    }
  };

  const handlePillClick = () => {
    if (suppressPillClickRef.current) {
      suppressPillClickRef.current = false;
      return;
    }
    toggleWindowFromPill();
  };

  const openPillMenu = (event: React.MouseEvent<HTMLButtonElement>) => {
    event.preventDefault();
    event.stopPropagation();
    const menuWidth = 190;
    const menuHeight = 84;
    setPillMenu({
      x: Math.max(8, Math.min(event.clientX, window.innerWidth - menuWidth - 8)),
      y: Math.max(8, Math.min(event.clientY, window.innerHeight - menuHeight - 8)),
    });
  };

  const patchStatus = (taskId: string, status: TransferTask["status"]) => {
    useApp.setState((state) => ({
      transfers: state.transfers.map((task) =>
        task.id === taskId ? { ...task, status } : task
      ),
    }));
  };

  const connectionForTask = (task: TransferTask): string | undefined =>
    tabs.find(
      (tab) =>
        tab.sessionId === task.sessionId &&
        tab.status === "connected" &&
        !!tab.connectionId
    )?.connectionId;

  const openLocation = async (task: TransferTask) => {
    const location = transferLocation(task);
    if (!location) return;
    if (task.direction === "download") {
      void ipc
        .localOpenPath(location)
        .catch((e) => toast.error(String(e), tr("panel.openFolderFailed")));
      return;
    }
    const tab = tabs.find(
      (candidate) =>
        candidate.sessionId === task.sessionId &&
        !candidate.hidden &&
        candidate.status === "connected" &&
        !!candidate.connectionId
    );
    if (!tab?.connectionId) {
      toast.warning(tr("panel.sessionGone"));
      return;
    }
    const st = useApp.getState();
    if (st.sftpContext?.connectionId !== tab.connectionId) {
      await st.setSftpContext(task.sessionId, tab.connectionId);
    }
    useApp.setState({
      activeTabId: tab.id,
      activity: "sftp",
      remotePath: location,
    });
    void useApp.getState().refreshRemote();
  };

  const togglePause = async (task: TransferTask) => {
    const previous = task.status;
    if (task.status !== "running" && !connectionForTask(task)) {
      toast.warning(tr("panel.sessionGone"));
      return;
    }
    setPending((current) => ({ ...current, [task.id]: true }));
    try {
      if (task.status === "running") {
        patchStatus(task.id, "paused");
        await ipc.transferPause(task.id);
      } else {
        const connectionId = connectionForTask(task);
        if (!connectionId) throw new Error(tr("panel.sessionGone"));
        patchStatus(task.id, "running");
        await ipc.transferResume(task.id, connectionId);
      }
    } catch (e) {
      patchStatus(task.id, previous);
      toast.error(String(e), tr("panel.taskFailed"));
    } finally {
      setPending((current) => {
        const next = { ...current };
        delete next[task.id];
        return next;
      });
    }
  };

  const retryTask = (task: TransferTask) => {
    const now = Date.now();
    if (now - lastRetryRef.current < 600) return;
    lastRetryRef.current = now;
    const connectionId = connectionForTask(task);
    if (!connectionId) {
      toast.warning(tr("panel.sessionGone"));
      return;
    }
    const fail = (e: unknown) =>
      toast.error(String(e), tr("panel.taskFailed"));
    if (task.direction === "upload") {
      const action = task.isDir
        ? ipc.sftpUploadDir(connectionId, task.sessionId, task.localPath, task.remotePath)
        : ipc.sftpUpload(connectionId, task.sessionId, task.localPath, task.remotePath);
      void action.catch(fail);
    } else {
      const action = task.isDir
        ? ipc.sftpDownloadDir(connectionId, task.sessionId, task.remotePath, task.localPath)
        : ipc.sftpDownload(connectionId, task.sessionId, task.remotePath, task.localPath);
      void action.catch(fail);
    }
  };

  const deleteTask = async (task: TransferTask) => {
    if (isTransferActive(task)) {
      const confirmed = await confirmDialog({
        title: tr("transfer.deleteTitle"),
        message: tr("transfer.deleteConfirm"),
        confirmText: tr("common.delete"),
        danger: true,
      });
      if (!confirmed) return;
    }
    setPending((current) => ({ ...current, [task.id]: true }));
    try {
      await ipc.transferDelete(task.id);
      useApp.setState((state) => ({
        transfers: state.transfers.filter((item) => item.id !== task.id),
      }));
    } catch (e) {
      toast.error(String(e), tr("panel.taskFailed"));
    } finally {
      setPending((current) => {
        const next = { ...current };
        delete next[task.id];
        return next;
      });
    }
  };

  const clearFinished = async () => {
    const finished = transfers.filter(isTransferTerminal);
    if (finished.length === 0 || clearing) return;
    setClearing(true);
    const removedIds = new Set<string>();
    try {
      for (const task of finished) {
        await ipc.transferDelete(task.id);
        removedIds.add(task.id);
      }
      toast.success(tr("transfer.clearedDone", { n: removedIds.size }));
    } catch (e) {
      toast.error(String(e), tr("panel.taskFailed"));
    } finally {
      if (removedIds.size > 0) {
        useApp.setState((state) => ({
          transfers: state.transfers.filter((task) => !removedIds.has(task.id)),
        }));
      }
      setClearing(false);
    }
  };

  const parentElement = () =>
    rootRef.current?.offsetParent as HTMLElement | null;

  const beginDrag = (e: React.PointerEvent, mode: DragMode) => {
    if (e.button !== 0) return;
    if (mode === "move" && (e.target as HTMLElement).closest("button")) return;
    const parent = parentElement();
    if (!parent || !layout) return;
    e.preventDefault();
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    dragRef.current = {
      mode,
      startX: e.clientX,
      startY: e.clientY,
      start: layout,
    };
    setDragging(true);
  };

  const moveDrag = (e: React.PointerEvent) => {
    const drag = dragRef.current;
    const parent = parentElement();
    if (!drag || !parent) return;
    const dx = e.clientX - drag.startX;
    const dy = e.clientY - drag.startY;
    if (drag.mode === "move") {
      const next = {
        ...drag.start,
        x: clamp(
          drag.start.x + dx,
          EDGE,
          parent.clientWidth - drag.start.width - EDGE
        ),
        y: clamp(
          drag.start.y + dy,
          EDGE,
          parent.clientHeight - drag.start.height - EDGE
        ),
      };
      layoutRef.current = next;
      setLayout(next);
    } else {
      const next = {
        ...drag.start,
        width: clamp(
          drag.start.width + dx,
          MIN_WIDTH,
          parent.clientWidth - drag.start.x - EDGE
        ),
        height: clamp(
          drag.start.height + dy,
          MIN_HEIGHT,
          parent.clientHeight - drag.start.y - EDGE
        ),
      };
      layoutRef.current = next;
      setLayout(next);
    }
  };

  const endDrag = () => {
    if (!dragRef.current) return;
    dragRef.current = null;
    setDragging(false);
    if (layoutRef.current) saveLayout(layoutRef.current);
  };

  if (!open && transfers.length === 0) return null;

  const pillStyle: React.CSSProperties | undefined = pillPosition
    ? {
        left: pillPosition.x,
        top: pillPosition.y,
        right: "auto",
        bottom: "auto",
      }
    : undefined;
  const pill = !open && transfers.length > 0 && (
    <>
      <button
        ref={pillRef}
        className={"tf-pill" + (pillDragging ? " is-dragging" : "")}
        style={pillStyle}
        type="button"
        title={open ? tr("transfer.close") : tr("transfer.pillTitle")}
        onPointerDown={beginPillDrag}
        onPointerMove={movePillDrag}
        onPointerUp={endPillDrag}
        onPointerCancel={endPillDrag}
        onLostPointerCapture={endPillDrag}
        onClick={handlePillClick}
        onContextMenu={openPillMenu}
      >
        <Icon name="download" size={14} />
        <span>{tr("transfer.pill")}</span>
        {activeCount > 0 && (
          <span className="tf-pill__count">{activeCount}</span>
        )}
      </button>
      {pillMenu && (
        <>
          <div
            className="tf-pill-menu-backdrop"
            onClick={() => setPillMenu(null)}
            onContextMenu={(event) => {
              event.preventDefault();
              setPillMenu(null);
            }}
          />
          <div
            className="tf-pill-menu"
            role="menu"
            style={{ left: pillMenu.x, top: pillMenu.y }}
          >
            <button
              type="button"
              className="tf-pill-menu__item"
              role="menuitem"
              onClick={toggleWindowFromPill}
            >
              <Icon name={open ? "x" : "download"} size={12} />
              {open ? tr("transfer.close") : tr("transfer.open")}
            </button>
            <button
              type="button"
              className="tf-pill-menu__item"
              role="menuitem"
              onClick={resetPillPosition}
            >
              <Icon name="refresh" size={12} />
              {tr("transfer.resetPill")}
            </button>
          </div>
        </>
      )}
    </>
  );

  if (!open) return <>{pill}</>;

  const windowStyle: React.CSSProperties = layout
    ? {
        left: layout.x,
        top: layout.y,
        width: layout.width,
        height: layout.height,
      }
    : {
        right: DEFAULT_RIGHT,
        bottom: DEFAULT_BOTTOM,
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
      };

  const windowNode = (
    <div
      ref={rootRef}
      className={"tf-window" + (dragging ? " is-dragging" : "")}
      style={windowStyle}
      role="dialog"
      aria-modal="false"
      aria-label={tr("transfer.title")}
    >
      <div
        className="tf-head"
        onPointerDown={(e) => beginDrag(e, "move")}
        onPointerMove={moveDrag}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
        onLostPointerCapture={endDrag}
      >
        <Icon name="zap" size={14} />
        <span className="tf-title">{tr("transfer.title")}</span>
        <small className="tf-sub">
          {tr("transfer.summary", {
            total: transfers.length,
            active: activeCount,
          })}
        </small>
        <span className="tf-actions">
          <button
            className="tf-btn"
            type="button"
            title={tr("transfer.close")}
            onClick={closeWindow}
          >
            <Icon name="x" size={12} />
          </button>
        </span>
      </div>

      <div className="tf-list">
        {transfers.length === 0 && (
          <div className="tf-empty">{tr("panel.noTasks")}</div>
        )}
        {transfers.map((task) => {
          const pct = Math.round(transferPercent(task));
          const location = transferLocation(task);
          const eta = transferEtaSeconds(task);
          const busy = !!pending[task.id];
          const canPause = isTransferActive(task) && !task.isDir;
          const active = isTransferActive(task);
          const canRetry =
            task.status === "failed" ||
            task.status === "completed" ||
            task.status === "cancelled";
          const metaParts: string[] = [];
          if ((task.totalBytes ?? 0) > 0) {
            metaParts.push(
              formatTransferSize(
                task.transferredBytes ?? 0,
                task.totalBytes ?? 0
              )
            );
          } else if ((task.transferredBytes ?? 0) > 0) {
            metaParts.push(formatBytes(task.transferredBytes ?? 0));
          }
          if (task.status === "running" && task.speed > 0) {
            metaParts.push(`${formatBytes(task.speed)}/s`);
          }
          if (eta !== null) {
            metaParts.push(
              eta >= 60
                ? tr("transfer.remainingMin", {
                    n: Math.max(1, Math.round(eta / 60)),
                  })
                : tr("transfer.remainingSec", {
                    n: Math.max(1, Math.round(eta)),
                  })
            );
          }
          if (!active) {
            metaParts.push(
              tr(
                task.direction === "upload"
                  ? "transfer.direction.upload"
                  : "transfer.direction.download"
              )
            );
          }
          const metaText = metaParts.join(" · ");
          return (
            <div
              className="tf-row"
              key={task.id}
              onContextMenu={(e) => {
                e.preventDefault();
                setMenu({ x: e.clientX, y: e.clientY, task });
              }}
            >
              <div className="tf-row__head">
                <Icon
                  name={task.direction === "upload" ? "upload" : "download"}
                  size={12}
                  className={
                    "tf-row__dir " +
                    (task.direction === "upload" ? "is-upload" : "is-download")
                  }
                />
                <span
                  className="tf-row__name"
                  title={task.direction === "download" ? task.localPath : task.remotePath}
                >
                  {task.fileName}
                </span>
                <span className="tf-row__status">{stateLabel(task, tr)}</span>
              </div>
              <div className="tf-row__bar">
                <span style={{ width: `${pct}%`, background: barColor(task) }} />
              </div>
              <div className="tf-row__meta">
                {metaText && <span className="tf-row__stats">{metaText}</span>}
                {location && !active && (
                  <button
                    className="tf-row__path"
                    type="button"
                    title={tr("panel.locate")}
                    onClick={() => void openLocation(task)}
                  >
                    <span>{location}</span>
                  </button>
                )}
                <span className="tf-row__spacer" />
                <span className="tf-row__actions">
                  {canPause && (
                    <button
                      className="tf-btn"
                      type="button"
                      disabled={busy}
                      title={
                        task.status === "running"
                          ? tr("panel.pauseTitle")
                          : tr("panel.resumeTitle")
                      }
                      onClick={() => void togglePause(task)}
                    >
                      <Icon
                        name={task.status === "running" ? "pause" : "play"}
                        size={12}
                      />
                    </button>
                  )}
                  {canRetry && (
                    <button
                      className="tf-btn"
                      type="button"
                      title={tr("panel.retry")}
                      onClick={() => retryTask(task)}
                    >
                      <Icon name="refresh" size={12} />
                    </button>
                  )}
                  <button
                    className="tf-btn"
                    type="button"
                    disabled={busy}
                    title={tr("transfer.delete")}
                    onClick={() => void deleteTask(task)}
                  >
                    <Icon
                      name={isTransferActive(task) ? "x" : "trash"}
                      size={12}
                    />
                  </button>
                </span>
              </div>
            </div>
          );
        })}
      </div>

      <div className="tf-foot">
        <button
          className="tf-foot__link"
          type="button"
          disabled={finishedCount === 0 || clearing}
          onClick={() => void clearFinished()}
        >
          {tr("transfer.clearDone")}
        </button>
        <button
          className="tf-foot__link"
          type="button"
          disabled={!downloadDir}
          title={downloadDir || tr("sftp.noDownloadDir")}
          onClick={() => {
            if (!downloadDir) return;
            void ipc
              .localOpenPath(downloadDir)
              .catch((e) =>
                toast.error(String(e), tr("panel.openFolderFailed"))
              );
          }}
        >
          {tr("transfer.openFolder")}
        </button>
      </div>

      <span
        className="tf-resize"
        onPointerDown={(e) => beginDrag(e, "resize")}
        onPointerMove={moveDrag}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
        onLostPointerCapture={endDrag}
      />
      <TransferContextMenu menu={menu} onClose={() => setMenu(null)} />
    </div>
  );

  return (
    <>
      {windowNode}
      {pill}
    </>
  );
}
