import { useEffect, useMemo, useState } from "react";
import { Icon } from "./Icon";
import { ReleaseNotes } from "./ReleaseNotes";
import { ipc, onHarnessInstallProgress } from "../lib/ipc";
import { useApp } from "../store/app";
import {
  FONT_FAMILIES,
  applyAppearance,
  clampAgentIdleTimeout,
  loadSettings,
  saveSettings,
  type Settings,
} from "../lib/settings";
import {
  CUSTOM_MIRROR_ID,
  UPDATE_MIRRORS,
  describeUpdateEndpoint,
  describeUpdateSource,
  normalizeMirrorBase,
  normalizeProxyUrl,
  resolveUpdateEndpoint,
} from "../lib/updateSource";
import { formatBytes } from "../lib/formatBytes";
import { backendError, useT } from "../lib/i18n";
import { useUpdate } from "../store/update";
import { confirmDialog, toast } from "../store/feedback";
import { isWindowsPlatform } from "../lib/windowControls";
import type {
  AppPaths,
  BackupFile,
  HarnessInstallProgressEvent,
  HarnessPluginView,
  HarnessSettings,
  HarnessUpdateInfo,
  MasterStatus,
} from "../types";

interface Category {
  id: "general" | "terminal" | "security" | "monitor" | "agent" | "update";
  labelKey: string;
  icon: string;
  descKey: string;
}

const CATEGORIES: Category[] = [
  { id: "general", labelKey: "st.cat.general", icon: "settings", descKey: "st.cat.generalDesc" },
  { id: "terminal", labelKey: "st.cat.terminal", icon: "terminal", descKey: "st.cat.terminalDesc" },
  { id: "security", labelKey: "st.cat.security", icon: "key", descKey: "st.cat.securityDesc" },
  { id: "monitor", labelKey: "st.cat.monitor", icon: "bar", descKey: "st.cat.monitorDesc" },
  { id: "agent", labelKey: "st.cat.agent", icon: "sparkles", descKey: "st.cat.agentDesc" },
  { id: "update", labelKey: "st.cat.updates", icon: "download", descKey: "st.cat.updatesDesc" },
];

const PENDING_DATA_DIR_KEY = "termix.pendingDataDir";

function summarizeDetectedHarnesses(list: HarnessPluginView[]) {
  const detected = list.filter((plugin) => !!plugin.detectedPath);
  return {
    count: detected.length,
    detail: detected
      .map((plugin) =>
        plugin.detectedVersion
          ? `${plugin.name} ${plugin.detectedVersion}`
          : plugin.name
      )
      .join(" / "),
  };
}

interface DirectApiDraft {
  protocol: "openai" | "anthropic";
  baseUrl: string;
  model: string;
  modelsText: string;
  apiKey: string;
  clearApiKey: boolean;
}

function directApiDraftFrom(
  view: HarnessSettings["directApi"] | undefined
): DirectApiDraft {
  return {
    protocol: view?.protocol === "anthropic" ? "anthropic" : "openai",
    baseUrl: view?.baseUrl ?? "",
    model: view?.model ?? "",
    modelsText: (view?.models ?? []).join(", "),
    apiKey: "",
    clearApiKey: false,
  };
}

export function SettingsView() {
  const t = useT();
  const tab = useApp((s) => s.settingsTab);
  const setTab = useApp((s) => s.setSettingsTab);
  const [searchQuery, setSearchQuery] = useState("");
  const [settings, setSettings] = useState<Settings>(loadSettings);

  useEffect(() => {
    applyAppearance(settings);
    saveSettings(settings);
  }, [settings]);

  const set = (patch: Partial<Settings>) => setSettings((s) => ({ ...s, ...patch }));

  // ---- 文件与数据目录 ----
  const [appPaths, setAppPaths] = useState<AppPaths | null>(null);
  const [downloadDraft, setDownloadDraft] = useState("");
  const [savingDownloadDir, setSavingDownloadDir] = useState(false);
  const [pendingDataDir, setPendingDataDir] = useState<string | null>(() => {
    try {
      return localStorage.getItem(PENDING_DATA_DIR_KEY);
    } catch {
      return null;
    }
  });
  const [savingDataDir, setSavingDataDir] = useState(false);

  useEffect(() => {
    let cancelled = false;
    ipc
      .appPaths()
      .then((paths) => {
        if (cancelled) return;
        setAppPaths(paths);
        setDownloadDraft(paths.downloadDir);
        useApp.getState().setAppPaths(paths);
        try {
          const pending = localStorage.getItem(PENDING_DATA_DIR_KEY);
          if (pending === paths.dataDir) {
            localStorage.removeItem(PENDING_DATA_DIR_KEY);
            setPendingDataDir(null);
          } else if (pending) {
            setPendingDataDir(pending);
          }
        } catch {
          /* ignore */
        }
      })
      .catch(() => {
        /* browser mode */
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const saveDownloadDir = async (value: string) => {
    if (savingDownloadDir) return;
    setSavingDownloadDir(true);
    try {
      const paths = await ipc.downloadDirSet(value.trim() || null);
      setAppPaths(paths);
      setDownloadDraft(paths.downloadDir);
      useApp.getState().setAppPaths(paths);
      useApp.setState({ localPath: paths.downloadDir });
      toast.success(t("st.downloadDirSaved"));
    } catch (e) {
      toast.error(t("st.downloadDirFailed", { e: String(e) }));
    } finally {
      setSavingDownloadDir(false);
    }
  };

  const chooseDownloadDir = async () => {
    try {
      const picked = await ipc.pickDirectory(
        downloadDraft || appPaths?.downloadDir
      );
      if (!picked) return;
      setDownloadDraft(picked);
      await saveDownloadDir(picked);
    } catch (e) {
      toast.error(t("st.chooseDirFailed", { e: String(e) }));
    }
  };

  const chooseDataDir = async () => {
    if (!appPaths || savingDataDir) return;
    try {
      const picked = await ipc.pickDirectory(pendingDataDir ?? appPaths.dataDir);
      if (!picked) return;
      const confirmed = await confirmDialog({
        title: t("st.dataDirChangeTitle"),
        message: t("st.dataDirChangeMsg", { path: picked }),
        confirmText: t("st.dataDirChangeConfirm"),
      });
      if (!confirmed) return;
      setSavingDataDir(true);
      const result = await ipc.dataDirSet(picked);
      setPendingDataDir(result.restartRequired ? result.dataDir : null);
      try {
        if (result.restartRequired) {
          localStorage.setItem(PENDING_DATA_DIR_KEY, result.dataDir);
        } else {
          localStorage.removeItem(PENDING_DATA_DIR_KEY);
        }
      } catch {
        /* ignore */
      }
      toast.success(
        result.restartRequired
          ? t("st.dataDirChangedRestart")
          : t("st.dataDirUnchanged")
      );
    } catch (e) {
      toast.error(t("st.dataDirChangeFailed", { e: String(e) }));
    } finally {
      setSavingDataDir(false);
    }
  };

  // ---- 软件更新 ----
  const checking = useUpdate((s) => s.checking);
  const updateInfo = useUpdate((s) => s.info);
  const [updateStatus, setUpdateStatus] = useState<{
    text: string;
    detail?: string;
    tone: "info" | "success" | "error";
  } | null>(null);
  const updateEndpoint = describeUpdateEndpoint(settings);
  const latestSource = updateInfo ? describeUpdateSource(updateInfo.source) : null;

  // 打开“关于与更新”时若还没有版本信息，静默拉取一次最新说明
  useEffect(() => {
    if (tab !== "update" || updateInfo) return;
    const state = useUpdate.getState();
    if (state.checking) return;
    void state.check();
  }, [tab, updateInfo]);

  const handleCheckUpdate = async () => {
    setUpdateStatus(null);
    const info = await useUpdate.getState().check();
    if (!info) {
      const error = useUpdate.getState().error;
      setUpdateStatus({
        text: t("st.updateCheckFailed"),
        detail: error || undefined,
        tone: "error",
      });
      return;
    }
    if (info.hasUpdate) {
      setUpdateStatus({
        text: t("st.updateFound", { v: info.latestVersion }),
        tone: "success",
      });
      useUpdate.getState().openDialog();
    } else {
      setUpdateStatus({
        text: t("st.updateLatest", { v: info.currentVersion }),
        tone: "success",
      });
    }
  };

  // ---- 更新源：用当前表单值直测连通性（不经过保存也能验证） ----
  // 表单修改即自动保存，此处直接用当前表单值测试
  const handleTestUpdateEndpoint = async () => {
    setUpdateStatus(null);
    const r = resolveUpdateEndpoint(settings);
    if ("error" in r) {
      setUpdateStatus({
        text: t("st.configInvalid", { e: r.error }),
        tone: "error",
      });
      return;
    }
    setUpdateStatus({ text: t("st.testing"), tone: "info" });
    try {
      const info = await ipc.checkUpdate(r.mirror || null, r.proxy || null);
      const src = describeUpdateSource(info.source);
      setUpdateStatus({
        text: t("st.testOkVia", {
          src: t(src.key, src.vars),
          v: info.latestVersion,
        }),
        tone: "success",
      });
    } catch (e) {
      setUpdateStatus({
        text: t("st.testFailed", { e: String(e) }),
        tone: "error",
      });
    }
  };

  // ---- 安全：主密码 ----
  const [master, setMaster] = useState<MasterStatus>({ hasMaster: false, unlocked: false });
  const [newPass, setNewPass] = useState("");
  const [confirmPass, setConfirmPass] = useState("");
  const [oldPass, setOldPass] = useState("");
  const [unlockPass, setUnlockPass] = useState("");

  // ---- Agent Harness：本地检测与路径管理 ----
  const [harnessSettings, setHarnessSettings] =
    useState<HarnessSettings | null>(null);
  const [directApiDraft, setDirectApiDraft] = useState<DirectApiDraft | null>(
    null
  );
  const [savingDirectApi, setSavingDirectApi] = useState(false);
  const [promptDrafts, setPromptDrafts] = useState<Record<string, string>>({});
  const [promptHarnessId, setPromptHarnessId] = useState("direct-api");
  const [savingHarnessPrompt, setSavingHarnessPrompt] = useState(false);
  const [harnessInstallDir, setHarnessInstallDir] = useState("");
  const [harnessPlugins, setHarnessPlugins] = useState<HarnessPluginView[]>([]);
  const [harnessLoading, setHarnessLoading] = useState(false);
  const [installingHarness, setInstallingHarness] = useState<string | null>(
    null
  );
  const [harnessProgress, setHarnessProgress] =
    useState<HarnessInstallProgressEvent | null>(null);
  const [importingHarness, setImportingHarness] = useState(false);
  const [installingBundledPlugin, setInstallingBundledPlugin] = useState<
    string | null
  >(null);
  const [rollingBackHarness, setRollingBackHarness] = useState(false);
  const [removingHarness, setRemovingHarness] = useState<string | null>(null);
  const [savingHarnessDir, setSavingHarnessDir] = useState(false);
  const [harnessPathDrafts, setHarnessPathDrafts] = useState<
    Record<string, string>
  >({});
  const [savingHarnessPath, setSavingHarnessPath] = useState<string | null>(
    null
  );
  const [savingHarnessVersion, setSavingHarnessVersion] = useState<
    string | null
  >(null);
  const [checkingHarnessUpdate, setCheckingHarnessUpdate] = useState<
    string | null
  >(null);
  const [harnessUpdates, setHarnessUpdates] = useState<
    Record<string, HarnessUpdateInfo>
  >({});

  const applyHarnessList = (list: HarnessPluginView[]) => {
    setHarnessPlugins(list);
    setHarnessPathDrafts((prev) => {
      const next = { ...prev };
      for (const plugin of list) {
        if (!(plugin.id in next)) {
          next[plugin.id] =
            plugin.source === "manual" ? plugin.detectedPath ?? "" : "";
        }
      }
      return next;
    });
  };

  const refreshHarnessPlugins = async () => {
    setHarnessLoading(true);
    try {
      const list = await ipc.harnessRefresh();
      applyHarnessList(list);
      const summary = summarizeDetectedHarnesses(list);
      if (summary.count > 0) {
        toast.success(
          t("st.agent.detectFound", {
            n: summary.count,
            list: summary.detail,
          })
        );
      } else {
        toast.warning(t("st.agent.detectNone"));
      }
    } catch (e) {
      toast.error(
        t("st.agent.loadFailed", { e: backendError(String(e)) })
      );
    } finally {
      setHarnessLoading(false);
    }
  };

  const saveDirectApi = async () => {
    if (!directApiDraft || !harnessSettings || savingDirectApi) return;
    setSavingDirectApi(true);
    try {
      const models = directApiDraft.modelsText
        .split(/[,\n]/)
        .map((item) => item.trim())
        .filter(Boolean);
      const next = await ipc.harnessSettingsSet({
        installDir: harnessSettings.installDir,
        directApi: {
          protocol: directApiDraft.protocol,
          baseUrl: directApiDraft.baseUrl.trim(),
          model: directApiDraft.model.trim(),
          models,
          apiKey: directApiDraft.apiKey.trim() || undefined,
          clearApiKey: directApiDraft.clearApiKey,
        },
      });
      setHarnessSettings(next);
      setDirectApiDraft(directApiDraftFrom(next.directApi));
      toast.success(t("st.agent.directApiSaved"));
      window.dispatchEvent(new Event("termix-harness-settings-changed"));
      void ipc.harnessList().then(applyHarnessList).catch(() => {});
    } catch (e) {
      toast.error(backendError(String(e)));
    } finally {
      setSavingDirectApi(false);
    }
  };

  const saveHarnessPrompt = async () => {
    if (!harnessSettings || savingHarnessPrompt) return;
    setSavingHarnessPrompt(true);
    try {
      const prompts = Object.fromEntries(
        Object.entries(promptDrafts).map(([id, value]) => [id, value.trim()])
      );
      const next = await ipc.harnessSettingsSet({
        installDir: harnessSettings.installDir,
        prompts,
      });
      setHarnessSettings(next);
      setPromptDrafts(next.prompts ?? {});
      toast.success(t("st.agent.promptSaved"));
    } catch (e) {
      toast.error(backendError(String(e)));
    } finally {
      setSavingHarnessPrompt(false);
    }
  };

  useEffect(() => {
    let cancelled = false;
    setHarnessLoading(true);
    Promise.all([ipc.harnessSettingsGet(), ipc.harnessList()])
      .then(([settings, list]) => {
        if (cancelled) return;
        setHarnessSettings(settings);
        setHarnessInstallDir(settings.installDir);
        setDirectApiDraft(directApiDraftFrom(settings.directApi));
        setPromptDrafts(settings.prompts ?? {});
        applyHarnessList(list);
      })
      .catch((e) => {
        if (!cancelled) {
          toast.error(
            t("st.agent.loadFailed", { e: backendError(String(e)) })
          );
        }
      })
      .finally(() => {
        if (!cancelled) setHarnessLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void onHarnessInstallProgress((event) => {
      if (!disposed) setHarnessProgress(event);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {
        /* browser mode */
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const chooseHarnessInstallDir = async () => {
    try {
      const picked = await ipc.pickDirectory(
        harnessInstallDir || harnessSettings?.installDir
      );
      if (picked) setHarnessInstallDir(picked);
    } catch (e) {
      toast.error(t("st.chooseDirFailed", { e: String(e) }));
    }
  };

  const saveHarnessInstallDir = async () => {
    const value = harnessInstallDir.trim();
    if (!value) {
      toast.warning(t("st.agent.dirRequired"));
      return;
    }
    if (savingHarnessDir) return;
    setSavingHarnessDir(true);
    try {
      const next = await ipc.harnessSettingsSet({ installDir: value });
      setHarnessSettings(next);
      setHarnessInstallDir(next.installDir);
      toast.success(t("st.agent.installDirSaved"));
      await refreshHarnessPlugins();
    } catch (e) {
      toast.error(backendError(String(e)));
    } finally {
      setSavingHarnessDir(false);
    }
  };

  const saveHarnessPath = async (
    plugin: HarnessPluginView,
    clear = false
  ) => {
    if (savingHarnessPath) return;
    const path = clear
      ? ""
      : (harnessPathDrafts[plugin.id] ?? "").trim();
    setSavingHarnessPath(plugin.id);
    try {
      const list = await ipc.harnessSetPath({
        pluginId: plugin.id,
        path: path || null,
      });
      applyHarnessList(list);
      const updated = list.find((item) => item.id === plugin.id);
      setHarnessPathDrafts((prev) => ({
        ...prev,
        [plugin.id]:
          updated?.source === "manual" ? updated.detectedPath ?? "" : "",
      }));
      toast.success(t("st.agent.pathSaved"));
    } catch (e) {
      toast.error(
        t("st.agent.loadFailed", { e: backendError(String(e)) })
      );
    } finally {
      setSavingHarnessPath(null);
    }
  };

  const setHarnessVersion = async (
    plugin: HarnessPluginView,
    version: string
  ) => {
    if (savingHarnessVersion) return;
    setSavingHarnessVersion(plugin.id);
    try {
      const list = await ipc.harnessSetVersion({
        pluginId: plugin.id,
        version: version || null,
      });
      applyHarnessList(list);
      toast.success(t("st.agent.versionSaved"));
    } catch (e) {
      toast.error(
        t("st.agent.loadFailed", { e: backendError(String(e)) })
      );
    } finally {
      setSavingHarnessVersion(null);
    }
  };

  const updateNetworkOptions = () => {
    const current = loadSettings();
    let proxy: string | null = null;
    if (
      current.updateMode === "proxy" ||
      (current.updateMode === "mirror" && current.updateProxy.trim())
    ) {
      const normalized = normalizeProxyUrl(current.updateProxy);
      proxy = "proxy" in normalized ? normalized.proxy || null : null;
    }
    let mirror: string | null = null;
    if (current.updateMode === "mirror") {
      const raw =
        current.updateMirror === CUSTOM_MIRROR_ID
          ? current.customMirror
          : UPDATE_MIRRORS.find((item) => item.id === current.updateMirror)
              ?.base ?? "";
      const normalized = normalizeMirrorBase(raw);
      mirror = "base" in normalized ? normalized.base : null;
    }
    return { proxy, mirror };
  };

  const installHarnessBinary = async (plugin: HarnessPluginView) => {
    if (installingHarness) return;
    setInstallingHarness(plugin.id);
    setHarnessProgress({
      pluginId: plugin.id,
      phase: "downloading",
      downloaded: 0,
      total: 0,
    });
    try {
      const { proxy, mirror } = updateNetworkOptions();
      await ipc.harnessInstall(plugin.id, proxy, mirror);
      toast.success(t("st.agent.installDone"));
      await refreshHarnessPlugins();
    } catch (e) {
      toast.error(
        t("st.agent.installFailed", { e: backendError(String(e)) })
      );
    } finally {
      setInstallingHarness(null);
      setHarnessProgress(null);
    }
  };

  const cancelHarnessInstall = async (pluginId: string) => {
    try {
      const cancelled = await ipc.harnessInstallCancel(pluginId);
      toast.info(
        cancelled
          ? t("st.agent.installCancelled")
          : t("st.agent.installCancelUnavailable")
      );
    } catch (e) {
      toast.error(backendError(String(e)));
    }
  };

  const checkHarnessUpdate = async (plugin: HarnessPluginView) => {
    if (checkingHarnessUpdate) return;
    setCheckingHarnessUpdate(plugin.id);
    try {
      const { proxy, mirror } = updateNetworkOptions();
      const info = await ipc.harnessCheckUpdate(plugin.id, proxy, mirror);
      setHarnessUpdates((prev) => ({ ...prev, [plugin.id]: info }));
    } catch (e) {
      toast.error(
        t("st.agent.updateCheckFailed", { e: backendError(String(e)) })
      );
    } finally {
      setCheckingHarnessUpdate(null);
    }
  };

  const importHarnessPlugin = async () => {
    if (importingHarness) return;
    try {
      const picked = await ipc.pickDirectory("");
      if (!picked) return;
      const confirmed = await confirmDialog({
        title: t("st.agent.importConfirmTitle"),
        message: t("st.agent.importConfirm", { path: picked }),
        confirmText: t("st.agent.importConfirmAction"),
        cancelText: t("common.cancel"),
        danger: true,
      });
      if (!confirmed) return;
      setImportingHarness(true);
      const list = await ipc.harnessPluginImport(picked);
      applyHarnessList(list);
      toast.success(t("st.agent.importDone"));
    } catch (e) {
      toast.error(
        t("st.agent.importFailed", { e: backendError(String(e)) })
      );
    } finally {
      setImportingHarness(false);
    }
  };

  const importHarnessZip = async () => {
    if (importingHarness) return;
    try {
      const picked = await ipc.pickFile("");
      if (!picked) return;
      const confirmed = await confirmDialog({
        title: t("st.agent.importConfirmTitle"),
        message: t("st.agent.importZipConfirm", { path: picked }),
        confirmText: t("st.agent.importConfirmAction"),
        cancelText: t("common.cancel"),
        danger: true,
      });
      if (!confirmed) return;
      setImportingHarness(true);
      const list = await ipc.harnessPluginImportZip(picked);
      applyHarnessList(list);
      toast.success(t("st.agent.importDone"));
    } catch (e) {
      toast.error(
        t("st.agent.importFailed", { e: backendError(String(e)) })
      );
    } finally {
      setImportingHarness(false);
    }
  };

  const installBundledPlugin = async (plugin: HarnessPluginView) => {
    if (installingBundledPlugin) return;
    setInstallingBundledPlugin(plugin.id);
    try {
      const list = await ipc.harnessPluginInstallBundled(plugin.id);
      applyHarnessList(list);
      const updated = list.find((item) => item.id === plugin.id);
      if (updated?.installed && updated.detectedPath) {
        toast.success(t("st.agent.installPluginDone", { name: plugin.name }));
      } else if (updated?.installed) {
        toast.warning(
          t("st.agent.installPluginCliMissing", { name: plugin.name })
        );
      } else {
        toast.error(t("st.agent.installPluginFailed", { e: plugin.id }));
      }
    } catch (e) {
      toast.error(
        t("st.agent.installPluginFailed", { e: backendError(String(e)) })
      );
    } finally {
      setInstallingBundledPlugin(null);
    }
  };

  const rollbackHarnessPlugin = async (plugin: HarnessPluginView) => {
    if (rollingBackHarness) return;
    const confirmed = await confirmDialog({
      title: t("st.agent.rollbackTitle"),
      message: t("st.agent.rollbackConfirm", { name: plugin.name }),
      confirmText: t("st.agent.rollbackPlugin"),
      cancelText: t("common.cancel"),
      danger: true,
    });
    if (!confirmed) return;
    setRollingBackHarness(true);
    try {
      const list = await ipc.harnessPluginRollback(plugin.id);
      applyHarnessList(list);
      toast.success(t("st.agent.rollbackDone"));
    } catch (e) {
      toast.error(
        t("st.agent.importFailed", { e: backendError(String(e)) })
      );
    } finally {
      setRollingBackHarness(false);
    }
  };

  const removeHarnessPlugin = async (plugin: HarnessPluginView) => {
    if (removingHarness) return;
    const confirmed = await confirmDialog({
      title: t("st.agent.removeTitle"),
      message: t("st.agent.removeConfirm", { name: plugin.name }),
      confirmText: t("st.agent.removePlugin"),
      cancelText: t("common.cancel"),
      danger: true,
    });
    if (!confirmed) return;
    setRemovingHarness(plugin.id);
    try {
      await ipc.harnessRemove(plugin.id);
      await refreshHarnessPlugins();
      toast.success(t("st.agent.removeDone"));
    } catch (e) {
      toast.error(
        t("st.agent.importFailed", { e: backendError(String(e)) })
      );
    } finally {
      setRemovingHarness(null);
    }
  };

  const installProgressLabel = (event: HarnessInstallProgressEvent) => {
    switch (event.phase) {
      case "downloading":
        if (event.total > 0) {
          return t("st.agent.progressDownloading", {
            percent: Math.round((event.downloaded / event.total) * 100),
            done: formatBytes(event.downloaded),
            total: formatBytes(event.total),
          });
        }
        return t("st.agent.phase.downloading");
      case "verifying":
        return t("st.agent.phase.verifying");
      case "extracting":
        return t("st.agent.phase.extracting");
      case "done":
        return t("st.agent.phase.done");
      case "error":
        return event.message || t("st.agent.phase.error");
    }
  };

  const harnessSourceLabel = (
    source: HarnessPluginView["source"]
  ): string => {
    switch (source) {
      case "manual":
        return t("st.agent.source.manual");
      case "managed":
        return t("st.agent.source.managed");
      case "path":
        return t("st.agent.source.path");
      case "common":
        return t("st.agent.source.common");
      default:
        return t("st.agent.source.unknown");
    }
  };

  // ---- 数据备份：本地滚动快照 ----
  const [backups, setBackups] = useState<BackupFile[]>([]);
  const refreshBackups = async () => {
    try {
      setBackups(await ipc.backupList());
    } catch {
      /* ignore */
    }
  };
  useEffect(() => {
    void refreshBackups();
  }, []);

  const formatBackupTime = (ms: number) => {
    const d = new Date(ms);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  };

  const handleBackupNow = async () => {
    try {
      const msg = await ipc.backupNow();
      toast.success(msg);
      await refreshBackups();
    } catch (e) {
      toast.error(t("st.backupFailed", { e: String(e) }));
    }
  };

  const handleBackupRestore = async (name: string) => {
    const ok = await confirmDialog({
      title: t("st.restoreConfirmTitle"),
      message: t("st.restoreConfirmMsg", { n: name }),
      confirmText: t("st.restoreConfirm"),
    });
    if (!ok) return;
    try {
      const res = await ipc.backupRestore(name);
      const { loadSessions, loadGroups } = useApp.getState();
      await loadSessions();
      await loadGroups();
      await refreshBackups();
      toast.success(
        t("st.restoreDone", { c: res.sessionsCreated, s: res.sessionsSkipped })
      );
    } catch (e) {
      toast.error(t("st.restoreFailed", { e: String(e) }));
    }
  };

  const refreshMaster = () => {
    ipc
      .masterStatus()
      .then(setMaster)
      .catch(() => {});
  };
  useEffect(() => {
    void refreshMaster();
  }, []);

  const doSet = async () => {
    if (newPass.length < 4) {
      toast.warning(t("st.masterTooShort"));
      return;
    }
    if (newPass !== confirmPass) {
      toast.warning(t("st.masterMismatch"));
      return;
    }
    try {
      await ipc.masterSet(newPass, master.hasMaster ? oldPass : undefined);
      setNewPass("");
      setConfirmPass("");
      setOldPass("");
      refreshMaster();
      toast.success(master.hasMaster ? t("st.masterChanged") : t("st.masterSet"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const doUnlock = async () => {
    try {
      await ipc.masterUnlock(unlockPass);
      setUnlockPass("");
      refreshMaster();
      toast.success(t("st.unlockedMsg"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const doLock = async () => {
    try {
      await ipc.masterLock();
      refreshMaster();
      toast.success(t("st.lockedMsg"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const doClear = async () => {
    const confirmed = await confirmDialog({
      title: t("st.clearMaster"),
      message: t("st.clearMasterMsg"),
      confirmText: t("st.clear"),
      danger: true,
    });
    if (!confirmed) return;
    try {
      await ipc.masterClear(unlockPass);
      setUnlockPass("");
      refreshMaster();
      toast.success(t("st.cleared"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const filteredCategories = useMemo(() => {
    if (!searchQuery.trim()) return CATEGORIES;
    const q = searchQuery.trim().toLowerCase();
    return CATEGORIES.filter(
      (c) =>
        t(c.labelKey).toLowerCase().includes(q) ||
        t(c.descKey).toLowerCase().includes(q)
    );
  }, [searchQuery, t]);

  const currentCat = CATEGORIES.find((c) => c.id === tab) ?? CATEGORIES[0];

  const shownDataDir = pendingDataDir ?? appPaths?.dataDir ?? "-";
  const detectedHarnessSummary = summarizeDetectedHarnesses(harnessPlugins);

  return (
    <div className="st-view st-view--split">
      <div className="st-nav">
        <div className="st-nav__head">
          <div className="st-nav__title">
            <Icon name="settings" size={16} />
            <span>{t("st.title")}</span>
          </div>
          <div className="st-nav__search">
            <Icon name="search" size={12} />
            <input
              className="st-nav__search-input"
              value={searchQuery}
              placeholder={t("st.searchPh")}
              spellCheck={false}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>
        </div>
        <div className="st-nav__list">
          {filteredCategories.map((c) => (
            <button
              key={c.id}
              type="button"
              className={"st-nav__item" + (tab === c.id ? " is-active" : "")}
              onClick={() => setTab(c.id)}
            >
              <Icon name={c.icon} size={15} />
              <span>{t(c.labelKey)}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="st-main">
        <div className="st-main__head">
          <div className="st-main__head-info">
            <h2 className="st-main__title">{t(currentCat.labelKey)}</h2>
            <p className="st-main__desc">{t(currentCat.descKey)}</p>
          </div>
          <button
            className="ds-btn ds-btn--tertiary ds-btn--icon st-main__close"
            type="button"
            title={t("st.backToTerminal")}
            onClick={() => useApp.setState({ activity: "terminal" })}
          >
            <Icon name="x" size={15} />
          </button>
        </div>

        <div className="st-body st-main__body" data-active-cat={tab}>
        <div className="ds-card st-section" data-cat="general">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="settings" size={14} />{t("st.general")}</span>
          </div>
          <div className="st-row">
            <label>{t("st.theme")}</label>
            <div className="st-radio-group" role="radiogroup" aria-label={t("st.theme")}>
              {(
                [
                  ["dark", t("st.theme.dark")],
                  ["light", t("st.theme.light")],
                ] as const
              ).map(([value, label]) => (
                <label className="ds-radio" key={value}>
                  <input
                    type="radio"
                    name="settings-theme"
                    checked={settings.theme === value}
                    onChange={() => set({ theme: value })}
                  />
                  <span className="ds-radio__dot" />
                  {label}
                </label>
              ))}
            </div>
          </div>
          <div className="st-row">
            <label>{t("st.fontFamily")}</label>
            <select
              className="ds-select st-input"
              value={settings.fontFamily}
              onChange={(e) =>
                set({ fontFamily: e.target.value as Settings["fontFamily"] })
              }
            >
              {FONT_FAMILIES.map((font) => (
                <option key={font.id} value={font.id}>
                  {t(font.labelKey)}
                </option>
              ))}
            </select>
          </div>
          <div className="st-hint">{t("st.fontFamilyHint")}</div>
          <div className="st-row">
            <label>{t("st.fontSize")}</label>
            <input
              className="ds-input st-input"
              type="number"
              min={11}
              max={16}
              value={settings.fontSize}
              onChange={(e) => set({ fontSize: Number(e.target.value) || 13 })}
            />
          </div>
          <div className="st-row">
            <label>{t("st.language")}</label>
            <select
              className="ds-select st-input"
              value={settings.lang}
              onChange={(e) => set({ lang: e.target.value as Settings["lang"] })}
            >
              <option value="zh">{t("st.lang.zh")}</option>
              <option value="en">{t("st.lang.en")}</option>
            </select>
          </div>
          <div className="st-hint">{t("st.languageHint")}</div>
          <div className="st-row">
            <label htmlFor="st-command-input-default">{t("st.commandInputDefault")}</label>
            <label className="ds-switch" title={t("st.commandInputDefault")}>
              <input
                id="st-command-input-default"
                type="checkbox"
                role="switch"
                checked={settings.commandInputDefaultOpen}
                aria-label={t("st.commandInputDefault")}
                onChange={(e) => {
                  const enabled = e.target.checked;
                  set({ commandInputDefaultOpen: enabled });
                  useApp.getState().setCommandInputOpen(enabled);
                }}
              />
              <span className="ds-switch__slider" />
            </label>
          </div>
        </div>

        <div className="ds-card st-section" data-cat="security">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="folder" size={14} />{t("st.storage")}
            </span>
          </div>
          <div className="st-row st-row--col">
            <label>{t("st.dataDir")}</label>
            <div className="st-path-row">
              <span className="st-path-value" title={shownDataDir}>
                {shownDataDir}
              </span>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={!appPaths}
                onClick={() => void chooseDataDir()}
              >
                {savingDataDir ? t("st.saving") : t("st.chooseDir")}
              </button>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={!appPaths}
                onClick={() => {
                  if (shownDataDir !== "-") void ipc.localOpenPath(shownDataDir);
                }}
              >
                {t("st.openDir")}
              </button>
            </div>
            <div className="st-hint">{t("st.dataDirHint")}</div>
            {pendingDataDir && (
              <div className="st-hint st-hint--success">
                {t("st.dataDirPending")}
              </div>
            )}
            {isWindowsPlatform() && appPaths && !appPaths.portable && (
              <div className="st-hint st-hint--error">{t("st.portableFallback")}</div>
            )}
          </div>
          <div className="st-row st-row--col">
            <label>{t("st.downloadDir")}</label>
            <div className="st-input-group st-input-group--wide">
              <input
                className="ds-input"
                value={downloadDraft}
                spellCheck={false}
                placeholder={appPaths?.defaultDownloadDir ?? ""}
                onChange={(e) => setDownloadDraft(e.target.value)}
                onBlur={() => {
                  if (downloadDraft.trim() !== (appPaths?.downloadDir ?? "")) {
                    void saveDownloadDir(downloadDraft);
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void saveDownloadDir(downloadDraft);
                  }
                }}
              />
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={!appPaths}
                onClick={() => void chooseDownloadDir()}
              >
                {t("st.chooseDir")}
              </button>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={!appPaths}
                onClick={() => {
                  if (appPaths) void ipc.localOpenPath(appPaths.downloadDir);
                }}
              >
                {t("st.openDir")}
              </button>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={savingDownloadDir}
                onClick={() => void saveDownloadDir("")}
              >
                {t("st.resetDefault")}
              </button>
            </div>
            <div className="st-hint">
              {t("st.downloadDirHint", {
                path: appPaths?.defaultDownloadDir ?? "-",
              })}
            </div>
          </div>
        </div>

        <div className="ds-card st-section" data-cat="terminal">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="terminal" size={14} />{t("st.terminal")}
            </span>
          </div>
          <div className="st-row">
            <label>{t("st.cursor")}</label>
            <select
              className="ds-select st-input"
              value={settings.cursorStyle}
              onChange={(e) => set({ cursorStyle: e.target.value as Settings["cursorStyle"] })}
            >
              <option value="block">{t("st.cursor.block")}</option>
              <option value="underline">{t("st.cursor.underline")}</option>
              <option value="bar">{t("st.cursor.bar")}</option>
            </select>
          </div>
          <div className="st-row">
            <label>{t("st.scrollback")}</label>
            <select
              className="ds-select st-input"
              value={settings.scrollback}
              onChange={(e) => set({ scrollback: Number(e.target.value) })}
            >
              <option value={1000}>{t("st.lines", { n: 1000 })}</option>
              <option value={5000}>{t("st.lines", { n: 5000 })}</option>
              <option value={10000}>{t("st.lines", { n: 10000 })}</option>
            </select>
          </div>
        </div>

        <div className="ds-card st-section" data-cat="monitor">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="bar" size={14} />{t("st.monitor")}
            </span>
          </div>
          <div className="st-row">
            <label>{t("st.interval")}</label>
            <select
              className="ds-select st-input"
              value={settings.monitorInterval}
              onChange={(e) => set({ monitorInterval: Number(e.target.value) })}
            >
              <option value={1000}>{t("st.sec", { n: 1 })}</option>
              <option value={2000}>{t("st.sec", { n: 2 })}</option>
              <option value={5000}>{t("st.sec", { n: 5 })}</option>
            </select>
          </div>
        </div>

        <div className="ds-card st-section" data-cat="security">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="key" size={14} />安全
            </span>
            {master.hasMaster && (
              <span className={"ds-tag " + (master.unlocked ? "ds-tag--success" : "ds-tag--neutral")}>
                {master.unlocked ? t("st.unlocked") : t("st.locked")}
              </span>
            )}
          </div>
          <div className="st-row">
            <label>{t("st.securityStatus")}</label>
            <span className="st-kbd">
              {master.hasMaster ? t("st.hasMaster") : t("st.noMaster")}
            </span>
          </div>

          {master.hasMaster && !master.unlocked && (
            <>
              <div className="st-row">
                <label>{t("st.unlock")}</label>
                <input
                  className="ds-input st-input"
                  type="password"
                  value={unlockPass}
                  onChange={(e) => setUnlockPass(e.target.value)}
                  placeholder={t("st.masterUnlockPh")}
                />
              </div>
              <div className="st-row">
                <label />
                <div className="st-actions">
                  <button className="ds-btn ds-btn--brand ds-btn--sm" type="button" title={t("st.unlockTitle")} onClick={() => void doUnlock()}>{t("st.unlock")}</button>
                  <button className="ds-btn ds-btn--danger-subtle ds-btn--sm" type="button" title={t("st.clearMasterTitle")} onClick={() => void doClear()}>{t("st.clearMaster")}</button>
                </div>
              </div>
            </>
          )}

          {master.hasMaster && master.unlocked && (
            <>
              <div className="st-row">
                <label>{t("st.changeMaster")}</label>
                <div className="st-input-group">
                  <input
                    className="ds-input"
                    type="password"
                    value={oldPass}
                    onChange={(e) => setOldPass(e.target.value)}
                    placeholder={t("st.oldMasterPh")}
                  />
                  <input
                    className="ds-input"
                    type="password"
                    value={newPass}
                    onChange={(e) => setNewPass(e.target.value)}
                    placeholder={t("st.newMasterPh")}
                  />
                  <input
                    className="ds-input"
                    type="password"
                    value={confirmPass}
                    onChange={(e) => setConfirmPass(e.target.value)}
                    placeholder={t("st.confirmNewMasterPh")}
                  />
                </div>
              </div>
              <div className="st-row">
                <label />
                <div className="st-actions">
                  <button className="ds-btn ds-btn--brand ds-btn--sm" type="button" title={t("st.changeMasterTitle")} onClick={() => void doSet()}>{t("st.changeMaster")}</button>
                  <button className="ds-btn ds-btn--secondary ds-btn--sm" type="button" title={t("st.lockTitle")} onClick={() => void doLock()}>{t("st.lock")}</button>
                </div>
              </div>
            </>
          )}

          {!master.hasMaster && (
            <>
              <div className="st-row">
                <label>{t("st.setMaster")}</label>
                <div className="st-input-group">
                  <input
                    className="ds-input"
                    type="password"
                    value={newPass}
                    onChange={(e) => setNewPass(e.target.value)}
                    placeholder={t("st.setMasterPh")}
                  />
                  <input
                    className="ds-input"
                    type="password"
                    value={confirmPass}
                    onChange={(e) => setConfirmPass(e.target.value)}
                    placeholder={t("st.confirmMasterPh")}
                  />
                </div>
              </div>
              <div className="st-row">
                <label />
                <button className="ds-btn ds-btn--brand ds-btn--sm" type="button" title={t("st.setMasterTitle")} onClick={() => void doSet()}>{t("st.setMaster")}</button>
              </div>
            </>
          )}
          <div className="st-hint">{t("st.securityHint")}</div>
        </div>

        <div className="ds-card st-section" data-cat="security">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="copy" size={14} />{t("st.backup")}</span>
            <div className="st-actions">
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                title={t("st.backupNowTitle")}
                onClick={() => void handleBackupNow()}
              >{t("st.backupNow")}</button>
            </div>
          </div>
          <div className="st-row st-row--col">
            <label>{t("st.backupListLabel")}</label>
            {backups.length === 0 ? (
              <div className="st-hint">{t("st.backupEmpty")}</div>
            ) : (
              <div className="st-backup-list">
                {backups.map((b) => (
                  <div className="st-backup-row" key={b.name}>
                    <span className="st-backup-name" title={b.name}>
                      {formatBackupTime(b.modifiedMs)} · {formatBytes(b.size)}
                    </span>
                    <button
                      className="ds-btn ds-btn--secondary ds-btn--sm"
                      type="button"
                      title={t("st.restoreTitle", { n: b.name })}
                      onClick={() => void handleBackupRestore(b.name)}
                    >{t("st.restore")}</button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>

        <div className="ds-card st-section" data-cat="agent">
          <div className="res-card__head">
            <span className="res-card__label">
              <Icon name="sparkles" size={14} />{t("st.agent.harness")}
            </span>
            <span className="ds-tag ds-tag--neutral">
              {t("st.agent.readonlyBadge")}
            </span>
          </div>
          <div className="st-hint">{t("st.agent.harnessHint")}</div>

          <div className="st-row">
            <label htmlFor="agent-idle-timeout">
              {t("st.agent.idleTimeout")}
            </label>
            <div className="st-input-group">
              <input
                id="agent-idle-timeout"
                className="ds-input"
                type="number"
                min={0}
                max={240}
                step={1}
                value={settings.agentIdleTimeoutMinutes}
                onChange={(e) =>
                  set({
                    agentIdleTimeoutMinutes: clampAgentIdleTimeout(
                      Number(e.target.value)
                    ),
                  })
                }
              />
            </div>
          </div>
          <div className="st-hint">{t("st.agent.idleTimeoutHint")}</div>

          <div className="st-direct-api">
            <div className="st-direct-api__head">
              <span className="st-direct-api__title">
                <Icon name="globe" size={14} />
                {t("st.agent.directApi")}
              </span>
              {harnessSettings?.directApi && (
                <span
                  className={
                    "ds-tag " +
                    (harnessSettings.directApi.configured
                      ? "ds-tag--success"
                      : "ds-tag--neutral")
                  }
                >
                  {harnessSettings.directApi.configured
                    ? t("st.agent.directApiConfigured")
                    : t("st.agent.directApiUnconfigured")}
                </span>
              )}
            </div>
            <div className="st-hint">{t("st.agent.directApiHint")}</div>
            {directApiDraft ? (
              <>
                <div className="st-row">
                  <label htmlFor="direct-api-protocol">
                    {t("st.agent.directApiProtocol")}
                  </label>
                  <select
                    id="direct-api-protocol"
                    className="ds-select"
                    value={directApiDraft.protocol}
                    disabled={savingDirectApi}
                    onChange={(event) =>
                      setDirectApiDraft({
                        ...directApiDraft,
                        protocol:
                          event.target.value === "anthropic"
                            ? "anthropic"
                            : "openai",
                      })
                    }
                  >
                    <option value="openai">
                      {t("st.agent.directApiOpenAI")}
                    </option>
                    <option value="anthropic">
                      {t("st.agent.directApiAnthropic")}
                    </option>
                  </select>
                </div>

                <div className="st-row st-row--col">
                  <label htmlFor="direct-api-base-url">
                    {t("st.agent.directApiBaseUrl")}
                  </label>
                  <input
                    id="direct-api-base-url"
                    className="ds-input"
                    value={directApiDraft.baseUrl}
                    placeholder={
                      directApiDraft.protocol === "anthropic"
                        ? "https://api.anthropic.com"
                        : "https://api.openai.com/v1"
                    }
                    spellCheck={false}
                    disabled={savingDirectApi}
                    onChange={(event) =>
                      setDirectApiDraft({
                        ...directApiDraft,
                        baseUrl: event.target.value,
                      })
                    }
                  />
                </div>

                <div className="st-row st-row--col">
                  <label htmlFor="direct-api-key">
                    {t("st.agent.directApiKey")}
                  </label>
                  <div className="st-input-group">
                    <input
                      id="direct-api-key"
                      type="password"
                      autoComplete="new-password"
                      className="ds-input"
                      value={directApiDraft.apiKey}
                      placeholder={
                        harnessSettings?.directApi.hasApiKey &&
                        !directApiDraft.clearApiKey
                          ? t("st.agent.directApiKeySaved", {
                              hint: harnessSettings.directApi.apiKeyHint,
                            })
                          : t("st.agent.directApiKeyPh")
                      }
                      spellCheck={false}
                      disabled={savingDirectApi}
                      onChange={(event) =>
                        setDirectApiDraft({
                          ...directApiDraft,
                          apiKey: event.target.value,
                        })
                      }
                    />
                    {harnessSettings?.directApi.hasApiKey && (
                      <button
                        className="ds-btn ds-btn--secondary ds-btn--sm"
                        type="button"
                        disabled={savingDirectApi}
                        onClick={() =>
                          setDirectApiDraft({
                            ...directApiDraft,
                            clearApiKey: !directApiDraft.clearApiKey,
                          })
                        }
                      >
                        {directApiDraft.clearApiKey
                          ? t("st.agent.directApiKeepKey")
                          : t("st.agent.directApiClearKey")}
                      </button>
                    )}
                  </div>
                </div>

                <div className="st-row st-row--col">
                  <label htmlFor="direct-api-model">
                    {t("st.agent.directApiModel")}
                  </label>
                  <input
                    id="direct-api-model"
                    className="ds-input"
                    value={directApiDraft.model}
                    placeholder={t("st.agent.directApiModelPh")}
                    spellCheck={false}
                    disabled={savingDirectApi}
                    onChange={(event) =>
                      setDirectApiDraft({
                        ...directApiDraft,
                        model: event.target.value,
                      })
                    }
                  />
                </div>

                <div className="st-row st-row--col">
                  <label htmlFor="direct-api-models">
                    {t("st.agent.directApiModels")}
                  </label>
                  <div className="ds-input ds-input--block ds-input--textarea">
                    <textarea
                      id="direct-api-models"
                      rows={2}
                      value={directApiDraft.modelsText}
                      placeholder={t("st.agent.directApiModelsPh")}
                      disabled={savingDirectApi}
                      onChange={(event) =>
                        setDirectApiDraft({
                          ...directApiDraft,
                          modelsText: event.target.value,
                        })
                      }
                    />
                  </div>
                </div>

                <div className="st-actions">
                  <button
                    className="ds-btn ds-btn--brand ds-btn--sm"
                    type="button"
                    disabled={savingDirectApi || !harnessSettings}
                    onClick={() => void saveDirectApi()}
                  >
                    {savingDirectApi
                      ? t("st.saving")
                      : t("st.agent.directApiSave")}
                  </button>
                </div>
              </>
            ) : (
              <div className="st-hint">{t("st.agent.loading")}</div>
            )}
          </div>

          <div className="st-direct-api st-harness-prompt">
            <div className="st-direct-api__head">
              <span className="st-direct-api__title">
                <Icon name="sparkles" size={14} />
                {t("st.agent.promptTitle")}
              </span>
            </div>
            <div className="st-hint">{t("st.agent.promptHint")}</div>

            <div className="st-row">
              <label htmlFor="agent-prompt-harness">
                {t("st.agent.promptHarness")}
              </label>
              <select
                id="agent-prompt-harness"
                className="ds-select"
                value={promptHarnessId}
                onChange={(event) => setPromptHarnessId(event.target.value)}
              >
                <option value="direct-api">{t("st.agent.directApi")}</option>
                {harnessPlugins.map((plugin) => (
                  <option key={plugin.id} value={plugin.id}>
                    {plugin.name} ({plugin.id})
                  </option>
                ))}
              </select>
            </div>

            <div className="st-row st-row--col">
              <label htmlFor="agent-prompt-text">
                {t("st.agent.promptText")}
              </label>
              <div className="ds-input ds-input--block ds-input--textarea">
                <textarea
                  id="agent-prompt-text"
                  rows={5}
                  maxLength={12000}
                  value={promptDrafts[promptHarnessId] ?? ""}
                  placeholder={t("st.agent.promptPlaceholder")}
                  onChange={(event) =>
                    setPromptDrafts((prev) => ({
                      ...prev,
                      [promptHarnessId]: event.target.value,
                    }))
                  }
                />
              </div>
              <div className="st-hint">
                {t("st.agent.promptChars", {
                  n: (promptDrafts[promptHarnessId] ?? "").length,
                })}
              </div>
            </div>

            <div className="st-actions">
              <button
                className="ds-btn ds-btn--brand ds-btn--sm"
                type="button"
                disabled={savingHarnessPrompt || !harnessSettings}
                onClick={() => void saveHarnessPrompt()}
              >
                {savingHarnessPrompt
                  ? t("st.saving")
                  : t("st.agent.promptSave")}
              </button>
            </div>
          </div>

          <div className="st-row st-row--col">
            <label>{t("st.agent.installDir")}</label>
            <div className="st-input-group st-input-group--wide">
              <input
                className="ds-input"
                value={harnessInstallDir}
                placeholder={
                  harnessSettings?.installDir ?? t("st.agent.installDirPh")
                }
                spellCheck={false}
                onChange={(e) => setHarnessInstallDir(e.target.value)}
              />
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                onClick={() => void chooseHarnessInstallDir()}
              >
                {t("st.chooseDir")}
              </button>
              <button
                className="ds-btn ds-btn--brand ds-btn--sm"
                type="button"
                disabled={savingHarnessDir}
                onClick={() => void saveHarnessInstallDir()}
              >
                {savingHarnessDir ? t("st.saving") : t("st.agent.saveDir")}
              </button>
            </div>
            <div className="st-hint">{t("st.agent.installDirHint")}</div>
            {harnessSettings?.defaultPlugin && (
              <div className="st-hint">
                {t("st.agent.defaultPlugin", {
                  id: harnessSettings.defaultPlugin,
                })}
              </div>
            )}
          </div>

          <div className="st-row">
            <label>{t("st.agent.harness")}</label>
            <div className="st-actions">
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={harnessLoading}
                onClick={() => void refreshHarnessPlugins()}
              >
                <Icon name="refresh" size={13} />
                {harnessLoading
                  ? t("st.agent.refreshing")
                  : t("st.agent.refresh")}
              </button>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={importingHarness}
                onClick={() => void importHarnessPlugin()}
              >
                <Icon name="folder" size={13} />
                {importingHarness
                  ? t("st.agent.importing")
                  : t("st.agent.importPlugin")}
              </button>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                disabled={importingHarness}
                onClick={() => void importHarnessZip()}
              >
                <Icon name="folder" size={13} />
                {importingHarness
                  ? t("st.agent.importing")
                  : t("st.agent.importZip")}
              </button>
            </div>
          </div>
          {!harnessLoading && harnessPlugins.length > 0 && (
            <div
              className={
                "st-hint" +
                (detectedHarnessSummary.count > 0 ? " st-hint--success" : "")
              }
            >
              {detectedHarnessSummary.count > 0
                ? t("st.agent.detectFound", {
                    n: detectedHarnessSummary.count,
                    list: detectedHarnessSummary.detail,
                  })
                : t("st.agent.detectNone")}
            </div>
          )}

          {harnessLoading && harnessPlugins.length === 0 ? (
            <div className="st-hint">{t("st.agent.loading")}</div>
          ) : harnessPlugins.length === 0 ? (
            <div className="st-hint">{t("st.agent.noPlugins")}</div>
          ) : (
            <div className="st-harness-list">
              {harnessPlugins.map((plugin) => {
                const draft = harnessPathDrafts[plugin.id] ?? "";
                const saving = savingHarnessPath === plugin.id;
                return (
                  <div className="st-harness-card" key={plugin.id}>
                    <div className="st-harness-card__head">
                      <div className="st-harness-card__title">
                        <span>{plugin.name}</span>
                        <span className="st-kbd">{plugin.id}</span>
                      </div>
                      <div className="st-harness-card__tags">
                        <span
                          className={
                            "ds-tag " +
                            (plugin.installed
                              ? "ds-tag--success"
                              : "ds-tag--neutral")
                          }
                        >
                          {plugin.installed
                            ? t("st.agent.installed")
                            : t("st.agent.notInstalled")}
                        </span>
                        <span
                          className={
                            "ds-tag " +
                            (plugin.detectedPath
                              ? "ds-tag--success"
                              : "ds-tag--neutral")
                          }
                        >
                          {plugin.detectedPath
                            ? t("st.agent.localDetected")
                            : t("st.agent.localNotDetected")}
                        </span>
                        {plugin.installed && (
                          <span
                            className={
                              "ds-tag " +
                              (plugin.compatible
                                ? "ds-tag--success"
                                : "ds-tag--warning")
                            }
                          >
                            {plugin.compatible
                              ? t("st.agent.compatible")
                              : t("st.agent.incompatible")}
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="st-harness-card__meta">
                      <span>
                        {t("st.agent.pluginMeta", {
                          v: plugin.pluginVersion,
                          license: plugin.license,
                        })}
                      </span>
                      <span>
                        {t("st.agent.minVersion", {
                          v: plugin.minVersion,
                        })}
                      </span>
                      <span>
                        {t("st.agent.compatRange", {
                          v: plugin.supportedVersionRange,
                        })}
                      </span>
                    </div>

                    {plugin.detectedPath && (
                      <div className="st-harness-card__path">
                        <span>{t("st.agent.detectedPath")}</span>
                        <code title={plugin.detectedPath}>
                          {plugin.detectedPath}
                        </code>
                      </div>
                    )}
                    {plugin.detectedVersion && (
                      <div className="st-harness-card__path">
                        <span>{t("st.agent.detectedVersion")}</span>
                        <code>{plugin.detectedVersion}</code>
                      </div>
                    )}
                    {plugin.source && (
                      <div className="st-harness-card__path">
                        <span>{t("st.agent.source")}</span>
                        <code>{harnessSourceLabel(plugin.source)}</code>
                      </div>
                    )}
                    {plugin.error && (
                      <div className="st-hint st-hint--error">
                        {t("st.agent.error")}: {plugin.error}
                      </div>
                    )}
                    {plugin.warning && !plugin.error && (
                      <div className="st-hint">
                        {t("st.agent.warning")}: {plugin.warning}
                      </div>
                    )}
                    {!plugin.installed && (
                      <>
                        <div className="st-hint">
                          {plugin.installHint || t("st.agent.installHint")}
                        </div>
                        <div className="st-harness-install">
                          <button
                            className="ds-btn ds-btn--brand ds-btn--sm"
                            type="button"
                            disabled={installingBundledPlugin === plugin.id}
                            onClick={() => void installBundledPlugin(plugin)}
                          >
                            <Icon name="download" size={13} />
                            {installingBundledPlugin === plugin.id
                              ? t("st.agent.installingPlugin")
                              : t("st.agent.installPlugin")}
                          </button>
                        </div>
                      </>
                    )}

                    {plugin.installed &&
                      plugin.downloadSupported &&
                      !plugin.compatible && (
                        <div className="st-harness-install">
                          {installingHarness === plugin.id ? (
                            <>
                              <div className="st-harness-progress">
                                <span>
                                  {harnessProgress &&
                                  harnessProgress.pluginId === plugin.id
                                    ? installProgressLabel(harnessProgress)
                                    : t("st.agent.phase.downloading")}
                                </span>
                                <button
                                  className="ds-btn ds-btn--tertiary ds-btn--sm"
                                  type="button"
                                  onClick={() =>
                                    void cancelHarnessInstall(plugin.id)
                                  }
                                >
                                  {t("st.agent.cancelInstall")}
                                </button>
                              </div>
                              <progress
                                className="st-harness-progress__bar"
                                max={
                                  harnessProgress?.total &&
                                  harnessProgress.total > 0
                                    ? harnessProgress.total
                                    : 1
                                }
                                value={
                                  harnessProgress?.phase === "downloading"
                                    ? harnessProgress.downloaded
                                    : harnessProgress
                                      ? harnessProgress.total
                                      : 0
                                }
                              />
                            </>
                          ) : (
                            <button
                              className="ds-btn ds-btn--brand ds-btn--sm"
                              type="button"
                              disabled={!!installingHarness}
                              onClick={() => void installHarnessBinary(plugin)}
                            >
                              <Icon name="download" size={13} />
                              {plugin.detectedPath
                                ? t("st.agent.repairHarness")
                                : t("st.agent.downloadHarness")}
                            </button>
                          )}
                        </div>
                      )}

                    {plugin.downloadSupported && (
                      <div className="st-harness-install">
                        <button
                          className="ds-btn ds-btn--secondary ds-btn--sm"
                          type="button"
                          disabled={checkingHarnessUpdate === plugin.id}
                          onClick={() => void checkHarnessUpdate(plugin)}
                        >
                          <Icon name="refresh" size={13} />
                          {checkingHarnessUpdate === plugin.id
                            ? t("st.agent.checkingUpdate")
                            : t("st.agent.checkUpdate")}
                        </button>
                        {harnessUpdates[plugin.id] && (
                          <span className="st-hint">
                            {harnessUpdates[plugin.id].updateAvailable
                              ? t("st.agent.updateAvailable", {
                                  v:
                                    harnessUpdates[plugin.id].latestVersion ??
                                    "",
                                })
                              : t("st.agent.upToDate")}
                          </span>
                        )}
                        {harnessUpdates[plugin.id]?.updateAvailable &&
                          (installingHarness === plugin.id ? (
                            <span className="st-hint">
                              {harnessProgress &&
                              harnessProgress.pluginId === plugin.id
                                ? installProgressLabel(harnessProgress)
                                : t("st.agent.phase.downloading")}
                            </span>
                          ) : (
                            <button
                              className="ds-btn ds-btn--brand ds-btn--sm"
                              type="button"
                              disabled={!!installingHarness}
                              onClick={() => void installHarnessBinary(plugin)}
                            >
                              <Icon name="download" size={13} />
                              {t("st.agent.updateHarness")}
                            </button>
                          ))}
                      </div>
                    )}

                    {plugin.managedVersions.length > 0 && (
                      <div className="st-harness-card__path-row">
                        <label htmlFor={`harness-version-${plugin.id}`}>
                          {t("st.agent.installedVersions")}
                        </label>
                        <select
                          id={`harness-version-${plugin.id}`}
                          className="ds-input"
                          value={plugin.fixedVersion ?? ""}
                          disabled={savingHarnessVersion === plugin.id}
                          onChange={(e) =>
                            void setHarnessVersion(plugin, e.target.value)
                          }
                        >
                          <option value="">{t("st.agent.autoVersion")}</option>
                          {plugin.managedVersions.map((version) => (
                            <option key={version} value={version}>
                              {version}
                              {version === plugin.activeVersion
                                ? ` · ${t("st.agent.activeVersion")}`
                                : ""}
                            </option>
                          ))}
                        </select>
                      </div>
                    )}

                    {plugin.installed && plugin.canRollback && (
                      <div className="st-harness-install">
                        <button
                          className="ds-btn ds-btn--secondary ds-btn--sm"
                          type="button"
                          disabled={rollingBackHarness}
                          onClick={() => void rollbackHarnessPlugin(plugin)}
                        >
                          <Icon name="refresh" size={13} />
                          {t("st.agent.rollbackPlugin")}
                        </button>
                      </div>
                    )}

                    {plugin.installed && (
                      <div className="st-harness-install">
                        <button
                          className="ds-btn ds-btn--danger-subtle ds-btn--sm"
                          type="button"
                          disabled={removingHarness === plugin.id}
                          onClick={() => void removeHarnessPlugin(plugin)}
                        >
                          {removingHarness === plugin.id
                            ? t("st.saving")
                            : t("st.agent.removePlugin")}
                        </button>
                      </div>
                    )}

                    <div className="st-harness-card__path-row">
                      <label htmlFor={`harness-path-${plugin.id}`}>
                        {t("st.agent.manualPath")}
                      </label>
                      <div className="st-input-group st-input-group--wide">
                        <input
                          id={`harness-path-${plugin.id}`}
                          className="ds-input"
                          value={draft}
                          placeholder={
                            plugin.detectedPath ||
                            t("st.agent.manualPathPh")
                          }
                          spellCheck={false}
                          onChange={(e) =>
                            setHarnessPathDrafts((prev) => ({
                              ...prev,
                              [plugin.id]: e.target.value,
                            }))
                          }
                        />
                        <button
                          className="ds-btn ds-btn--secondary ds-btn--sm"
                          type="button"
                          disabled={saving}
                          onClick={() => void saveHarnessPath(plugin)}
                        >
                          {t("st.agent.savePath")}
                        </button>
                        <button
                          className="ds-btn ds-btn--tertiary ds-btn--sm"
                          type="button"
                          disabled={
                            saving ||
                            (draft.trim().length === 0 &&
                              plugin.source !== "manual")
                          }
                          onClick={() => void saveHarnessPath(plugin, true)}
                        >
                          {t("st.agent.clearPath")}
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          <div className="st-hint">{t("st.agent.autoDownloadLater")}</div>
        </div>

        <div className="ds-card st-section st-section--update" data-cat="update">
          <div className="st-update-surface">
            <div className="st-update-head">
              <div className="st-update-version-block">
                <span className="st-update-version-label">{t("st.currentVersion")}</span>
                <span className="st-update-version">v{__TERMIX_VERSION__}</span>
              </div>
              <div className="st-actions">
                <button
                  className="ds-btn ds-btn--brand ds-btn--sm"
                  type="button"
                  disabled={checking}
                  title={t("st.checkUpdateTitle")}
                  onClick={() => void handleCheckUpdate()}
                >
                  {checking ? t("st.checking") : t("st.check")}
                </button>
                <button
                  className="ds-btn ds-btn--secondary ds-btn--sm"
                  type="button"
                  disabled={checking}
                  title={t("st.testTitle")}
                  onClick={() => void handleTestUpdateEndpoint()}
                >
                  {t("st.test")}
                </button>
              </div>
            </div>

            {updateStatus && (
              <div
                className={
                  "st-update-notice st-update-notice--" + updateStatus.tone
                }
                role="status"
              >
                <Icon
                  name={
                    updateStatus.tone === "error"
                      ? "alert-circle"
                      : updateStatus.tone === "success"
                        ? "check-circle"
                        : "info-circle"
                  }
                  size={14}
                />
                <div className="st-update-notice__body">
                  <span>{updateStatus.text}</span>
                  {updateStatus.detail && (
                    <span className="st-update-notice__detail">
                      {updateStatus.detail}
                    </span>
                  )}
                </div>
              </div>
            )}

            <div className="st-update-body">
              <section className="st-update-pane">
              <div className="st-update-panel__head">
                <span className="st-update-panel__title">{t("st.updateMode")}</span>
                <span
                  className="st-kbd st-update-channel"
                  title={t(updateEndpoint.key, updateEndpoint.vars)}
                >
                  {t(updateEndpoint.key, updateEndpoint.vars)}
                </span>
              </div>
              <div className="st-seg" role="radiogroup" aria-label={t("st.updateMode")}>
                {(
                  [
                    ["direct", t("st.mode.direct")],
                    ["mirror", t("st.mode.mirror")],
                    ["proxy", t("st.mode.proxy")],
                  ] as const
                ).map(([mode, text]) => (
                  <button
                    key={mode}
                    type="button"
                    role="radio"
                    aria-checked={settings.updateMode === mode}
                    className={
                      "st-seg__btn" + (settings.updateMode === mode ? " is-active" : "")
                    }
                    title={mode === "direct" ? t("st.mode.directTitle") : mode === "mirror" ? t("st.mode.mirrorTitle") : t("st.mode.proxyTitle")}
                    onClick={() => set({ updateMode: mode })}
                  >
                    {text}
                  </button>
                ))}
              </div>
              <div className="st-update-fields">
                {settings.updateMode === "mirror" && (
                  <div className="st-field">
                    <label>{t("st.mirrorSource")}</label>
                    <div className="st-field__control">
                      <select
                        className="ds-select"
                        value={settings.updateMirror}
                        onChange={(e) => set({ updateMirror: e.target.value })}
                      >
                        {UPDATE_MIRRORS.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.name}
                          </option>
                        ))}
                        <option value={CUSTOM_MIRROR_ID}>{t("st.mirrorCustom")}</option>
                      </select>
                      <div className="st-hint">
                        {(UPDATE_MIRRORS.find((m) => m.id === settings.updateMirror)?.tested ??
                          t("st.mirrorCustomHint"))}
                      </div>
                    </div>
                  </div>
                )}
                {(settings.updateMode === "mirror" || settings.updateMode === "proxy") && (
                  <div
                    className={
                      "st-field" +
                      (settings.updateMode === "proxy" ? " st-field--wide" : "")
                    }
                  >
                    <label>
                      {settings.updateMode === "mirror" ? t("st.proxyOptional") : t("st.proxyAddr")}
                    </label>
                    <div className="st-field__control">
                      <input
                        className="ds-input"
                        value={settings.updateProxy}
                        placeholder={t("st.proxyPh")}
                        spellCheck={false}
                        onChange={(e) => set({ updateProxy: e.target.value })}
                      />
                      {"error" in normalizeProxyUrl(settings.updateProxy || " ") && settings.updateProxy.trim() && (
                        <div className="st-hint st-hint--error">
                          {(normalizeProxyUrl(settings.updateProxy) as { error: string }).error}
                        </div>
                      )}
                      {settings.updateMode === "mirror" && (
                        <div className="st-hint">{t("st.mirrorProxyHint")}</div>
                      )}
                    </div>
                  </div>
                )}
              </div>
              {settings.updateMode === "mirror" && settings.updateMirror === CUSTOM_MIRROR_ID && (
                <div className="st-field st-field--wide">
                  <label>{t("st.mirrorCustomUrl")}</label>
                  <div className="st-field__control">
                    <input
                      className="ds-input"
                      value={settings.customMirror}
                      placeholder={t("st.mirrorCustomPh")}
                      spellCheck={false}
                      onChange={(e) => set({ customMirror: e.target.value })}
                    />
                    {"error" in normalizeMirrorBase(settings.customMirror || " ") && settings.customMirror.trim() && (
                      <div className="st-hint st-hint--error">
                        {(normalizeMirrorBase(settings.customMirror) as { error: string }).error}
                      </div>
                    )}
                  </div>
                </div>
              )}
              <div className="st-update-pane__foot">
                {t("st.updateVerifyHint")}
              </div>
              </section>

              <section className="st-update-pane st-update-pane--notes">
              <div className="st-update-panel__head">
                <span className="st-update-panel__title">{t("st.releaseNotesTitle")}</span>
                {latestSource && (
                  <span className="st-update-meta">
                    {t(latestSource.key, latestSource.vars)}
                  </span>
                )}
              </div>
              {updateInfo ? (
                <ReleaseNotes
                  notes={updateInfo.releaseNotes}
                  emptyText={t("update.noNotes")}
                  collapsedHeight={280}
                />
              ) : (
                <div className="st-hint">{t("st.releaseNotesHint")}</div>
              )}
              {updateInfo && (
                <div className="st-update-pane__foot">
                  <span>{t("st.manualDownloadHint")}</span>
                  <button
                    type="button"
                    className="st-link"
                    onClick={() =>
                      void ipc
                        .openExternal(updateInfo.releaseUrl)
                        .catch(() => undefined)
                    }
                  >
                    {t("st.openReleasePage")}
                  </button>
                </div>
              )}
              </section>
            </div>
          </div>
        </div>
      </div>
      </div>
    </div>
  );
}
