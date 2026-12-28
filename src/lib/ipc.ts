import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AgentApproveInput,
  AgentAuditEntry,
  AgentEvent,
  AgentHistoryRecord,
  AgentHistorySaveInput,
  AgentHistorySession,
  AgentPromptInput,
  AgentPromptResult,
  AgentSessionInfo,
  AgentSessionStartInput,
  AppPaths,
  BackupFile,
  CommandHistory,
  DataDirChange,
  ForwardRule,
  ForwardRuleInput,
  Group,
  GroupInput,
  HarnessPluginView,
  HarnessInstallProgressEvent,
  HarnessModelOption,
  HarnessSettings,
  HarnessSettingsInput,
  HarnessSetPathInput,
  HarnessSetVersionInput,
  HarnessUpdateInfo,
  MasterStatus,
  Metrics,
  ProcInfo,
  Session,
  SessionImportResult,
  SessionInput,
  SftpItem,
  Snippet,
  SnippetInput,
  ServerIpAddresses,
  ServerRegion,
  SysInfo,
  TransferProgressEvent,
  TransferTask,
  TerminalSession,
  UpdateInfo,
  UpdateProgressEvent,
} from "../types";

export const ipc = {
  // app storage paths
  appPaths: () => invoke<AppPaths>("app_paths"),
  pickDirectory: (initial?: string) =>
    invoke<string | null>("pick_directory", { initial: initial ?? null }),
  pickFile: (initial?: string) =>
    invoke<string | null>("pick_file", { initial: initial ?? null }),
  dataDirSet: (path: string) =>
    invoke<DataDirChange>("data_dir_set", { path }),
  downloadDirSet: (path: string | null) =>
    invoke<AppPaths>("download_dir_set", { path }),

  // sessions
  sessionList: () => invoke<Session[]>("session_list"),
  sessionCreate: (input: SessionInput) => invoke<string>("session_create", { input }),
  sessionUpdate: (id: string, input: SessionInput) =>
    invoke<void>("session_update", { id, input }),
  sessionMove: (id: string, groupId: string | null) =>
    invoke<void>("session_move", { id, groupId }),
  sessionDelete: (id: string) => invoke<void>("session_delete", { id }),
  sessionsExport: () => invoke<string>("sessions_export"),
  sessionsImport: (content: string) =>
    invoke<SessionImportResult>("sessions_import", { content }),
  sshConfigReadDefault: () => invoke<string>("ssh_config_read_default"),
  sshConfigImport: (content: string) =>
    invoke<SessionImportResult>("ssh_config_import", { content }),
  backupList: () => invoke<BackupFile[]>("backup_list"),
  backupRestore: (name: string) =>
    invoke<SessionImportResult>("backup_restore", { name }),
  backupNow: () => invoke<string>("backup_now"),

  // groups
  groupList: () => invoke<Group[]>("group_list"),
  groupCreate: (input: GroupInput) => invoke<string>("group_create", { input }),
  groupUpdate: (id: string, input: GroupInput) =>
    invoke<void>("group_update", { id, input }),
  groupDelete: (id: string) => invoke<void>("group_delete", { id }),

  // app lifecycle
  confirmExit: () => invoke<void>("confirm_exit"),
  onAppCloseRequested: (cb: () => void) =>
    listen("app-close-requested", () => cb()),

  // connection
  sessionConnect: (id: string) => invoke<string>("session_connect", { id }),
  sessionDisconnect: (connectionId: string) =>
    invoke<void>("session_disconnect", { connectionId }),
  sessionConnectTerminal: (id: string, tabId: string, cols: number, rows: number) =>
    invoke<TerminalSession>("session_connect_terminal", { id, tabId, cols, rows }),
  // 主机密钥（TOFU）：信任并保存指纹
  hostKeyAccept: (host: string, port: number, fingerprint: string) =>
    invoke<void>("host_key_accept", { host, port, fingerprint }),

  // terminal
  terminalCreate: (connectionId: string, tabId: string, cols: number, rows: number) =>
    invoke<string>("terminal_create", { connectionId, tabId, cols, rows }),
  terminalWrite: (connectionId: string, shellId: string, data: string) =>
    invoke<void>("terminal_write", { connectionId, shellId, data }),
  terminalResize: (connectionId: string, shellId: string, cols: number, rows: number) =>
    invoke<void>("terminal_resize", { connectionId, shellId, cols, rows }),
  terminalDestroy: (connectionId: string, shellId: string) =>
    invoke<void>("terminal_destroy", { connectionId, shellId }),
  clipboardReadText: () =>
    invoke<string>("clipboard_read_text"),

  // history
  historyList: (sessionId: string, limit = 50) =>
    invoke<CommandHistory[]>("history_list", { sessionId, limit }),
  historyAdd: (sessionId: string, command: string) =>
    invoke<string>("history_add", { sessionId, command }),
  historyClear: (sessionId: string) => invoke<void>("history_clear", { sessionId }),

  // ---- v0.2: SFTP ----
  sftpList: (connectionId: string, path: string) =>
    invoke<SftpItem[]>("sftp_list", { connectionId, path }),
  sftpEnrich: (connectionId: string, path: string) =>
    invoke<SftpItem[]>("sftp_list_enriched", { connectionId, path }),
  sftpCwd: (connectionId: string) =>
    invoke<string>("sftp_cwd", { connectionId }),
  sftpCanonicalDir: (connectionId: string, path: string) =>
    invoke<string | null>("sftp_canonical_dir", { connectionId, path }),
  sftpMkdir: (connectionId: string, path: string) =>
    invoke<void>("sftp_mkdir", { connectionId, path }),
  sftpCreateFile: (connectionId: string, path: string) =>
    invoke<void>("sftp_create_file", { connectionId, path }),
  sftpRemove: (connectionId: string, path: string, isDir: boolean) =>
    invoke<void>("sftp_remove", { connectionId, path, isDir }),
  sftpRename: (connectionId: string, oldPath: string, newPath: string) =>
    invoke<void>("sftp_rename", { connectionId, oldPath, newPath }),
  sftpChmod: (connectionId: string, path: string, mode: number) =>
    invoke<void>("sftp_chmod", { connectionId, path, mode }),
  sftpUpload: (
    connectionId: string,
    sessionId: string,
    localPath: string,
    remotePath: string
  ) => invoke<string>("sftp_upload", { connectionId, sessionId, localPath, remotePath }),
  sftpDownload: (
    connectionId: string,
    sessionId: string,
    remotePath: string,
    localPath: string
  ) => invoke<string>("sftp_download", { connectionId, sessionId, remotePath, localPath }),
  sftpUploadDir: (
    connectionId: string,
    sessionId: string,
    localPath: string,
    remotePath: string
  ) => invoke<string>("sftp_upload_dir", { connectionId, sessionId, localPath, remotePath }),
  sftpDownloadDir: (
    connectionId: string,
    sessionId: string,
    remotePath: string,
    localPath: string
  ) => invoke<string>("sftp_download_dir", { connectionId, sessionId, remotePath, localPath }),

  // transfers
  transferList: () => invoke<TransferTask[]>("transfer_list"),
  transferCancel: (taskId: string) => invoke<void>("transfer_cancel", { taskId }),
  transferPause: (taskId: string) => invoke<void>("transfer_pause", { taskId }),
  transferResume: (taskId: string, connectionId?: string) =>
    invoke<void>("transfer_resume", { taskId, connectionId: connectionId ?? null }),
  transferDelete: (taskId: string) => invoke<void>("transfer_delete", { taskId }),
  transferClear: () => invoke<void>("transfer_clear"),

  // local fs
  localList: (path: string) => invoke<SftpItem[]>("local_list", { path }),
  localHome: () => invoke<string>("local_home"),
  localEnsureDir: (path: string) => invoke<void>("local_ensure_dir", { path }),
  localMkdir: (path: string) => invoke<void>("local_mkdir", { path }),
  localRename: (oldPath: string, newPath: string) =>
    invoke<void>("local_rename", { oldPath, newPath }),
  localDelete: (path: string, isDir: boolean) =>
    invoke<void>("local_delete", { path, isDir }),
  localOpenPath: (path: string) => invoke<void>("local_open_path", { path }),
  localRevealPath: (path: string) =>
    invoke<void>("local_reveal_path", { path }),

  // system file drop staging
  dropStageBegin: () => invoke<string>("drop_stage_begin"),
  dropStageEnsureDir: (stageId: string, relativePath: string) =>
    invoke<void>("drop_stage_ensure_dir", { stageId, relativePath }),
  dropStageFileBegin: (stageId: string, relativePath: string) =>
    invoke<string>("drop_stage_file_begin", { stageId, relativePath }),
  dropStageFileWrite: (fileId: string, chunk: Uint8Array) =>
    invoke<void>("drop_stage_file_write", chunk, {
      headers: { "x-termix-drop-file": fileId },
    }),
  dropStageFileFinish: (fileId: string) =>
    invoke<string>("drop_stage_file_finish", { fileId }),
  dropStageEnd: (stageId: string) => invoke<string>("drop_stage_end", { stageId }),
  dropStageCleanup: (stageId: string) =>
    invoke<void>("drop_stage_cleanup", { stageId }),

  // ---- v0.3: 命令片段 ----
  snippetList: () => invoke<Snippet[]>("snippet_list"),
  snippetCreate: (input: SnippetInput) => invoke<string>("snippet_create", { input }),
  snippetUpdate: (id: string, input: SnippetInput) =>
    invoke<void>("snippet_update", { id, input }),
  snippetDelete: (id: string) => invoke<void>("snippet_delete", { id }),
  snippetDeleteMany: (ids: string[]) =>
    invoke<void>("snippet_delete_many", { ids }),

  // ---- v0.3: 端口转发 ----
  forwardList: () => invoke<ForwardRule[]>("forward_list"),
  forwardCreate: (input: ForwardRuleInput) =>
    invoke<string>("forward_create", { input }),
  forwardUpdate: (id: string, input: ForwardRuleInput) =>
    invoke<void>("forward_update", { id, input }),
  forwardDelete: (id: string) => invoke<void>("forward_delete", { id }),
  forwardStart: (id: string) => invoke<void>("forward_start", { id }),
  forwardStop: (id: string) => invoke<void>("forward_stop", { id }),

  // ---- v0.3: 系统监控 ----
  monitorMetrics: (connectionId: string) =>
    invoke<Metrics>("monitor_metrics", { connectionId }),
  monitorProcesses: (connectionId: string, limit = 20) =>
    invoke<ProcInfo[]>("monitor_processes", { connectionId, limit }),
  systemInfo: (connectionId: string) =>
    invoke<SysInfo>("system_info", { connectionId }),
  serverIpAddresses: (connectionId: string) =>
    invoke<ServerIpAddresses>("server_ip_addresses", { connectionId }),
  serverRegion: (
    connectionId: string,
    sessionId?: string,
    lang?: string,
    force?: boolean
  ) =>
    invoke<ServerRegion>("server_region", {
      connectionId,
      sessionId,
      lang,
      force,
    }),

  // ---- Agent Harness ----
  harnessSettingsGet: () => invoke<HarnessSettings>("harness_settings_get"),
  harnessSettingsSet: (input: HarnessSettingsInput) =>
    invoke<HarnessSettings>("harness_settings_set", { input }),
  harnessList: () => invoke<HarnessPluginView[]>("harness_list"),
  harnessModelsList: (harnessId: string) =>
    invoke<HarnessModelOption[]>("harness_models_list", { harnessId }),
  harnessRefresh: () => invoke<HarnessPluginView[]>("harness_refresh"),
  harnessSetPath: (input: HarnessSetPathInput) =>
    invoke<HarnessPluginView[]>("harness_set_path", { input }),
  harnessSetVersion: (input: HarnessSetVersionInput) =>
    invoke<HarnessPluginView[]>("harness_set_version", { input }),
  harnessInstall: (
    pluginId: string,
    proxy: string | null = null,
    mirror: string | null = null
  ) => invoke<void>("harness_install", { pluginId, proxy, mirror }),
  harnessInstallCancel: (pluginId: string) =>
    invoke<boolean>("harness_install_cancel", { pluginId }),
  harnessCheckUpdate: (
    pluginId: string,
    proxy: string | null = null,
    mirror: string | null = null
  ) =>
    invoke<HarnessUpdateInfo>("harness_check_update", {
      pluginId,
      proxy,
      mirror,
    }),
  harnessPluginImport: (sourceDir: string) =>
    invoke<HarnessPluginView[]>("harness_plugin_import", { sourceDir }),
  harnessPluginImportZip: (zipPath: string, expectedSha256?: string | null) =>
    invoke<HarnessPluginView[]>("harness_plugin_import_zip", {
      zipPath,
      expectedSha256: expectedSha256 ?? null,
    }),
  harnessPluginInstallBundled: (pluginId: string) =>
    invoke<HarnessPluginView[]>("harness_plugin_install_bundled", {
      pluginId,
    }),
  harnessPluginRollback: (pluginId: string) =>
    invoke<HarnessPluginView[]>("harness_plugin_rollback", { pluginId }),
  harnessRemove: (pluginId: string) =>
    invoke<void>("harness_remove", { pluginId }),
  agentSessionStart: (input: AgentSessionStartInput) =>
    invoke<AgentSessionInfo>("agent_session_start", { input }),
  agentPrompt: (input: AgentPromptInput) =>
    invoke<AgentPromptResult>("agent_prompt", { input }),
  agentCancel: (sessionId: string) =>
    invoke<boolean>("agent_cancel", { sessionId }),
  agentApprove: (input: AgentApproveInput) =>
    invoke<boolean>("agent_approve", { input }),
  agentSessionClose: (sessionId: string) =>
    invoke<void>("agent_session_close", { sessionId }),
  agentHistoryList: (limit = 30) =>
    invoke<AgentHistorySession[]>("agent_history_list", { limit }),
  agentHistoryLoad: (sessionId: string) =>
    invoke<AgentHistoryRecord | null>("agent_history_load", { sessionId }),
  agentHistorySave: (input: AgentHistorySaveInput) =>
    invoke<void>("agent_history_save", { input }),
  agentHistoryDelete: (sessionId: string) =>
    invoke<void>("agent_history_delete", { sessionId }),
  agentAuditList: (sessionId: string, limit = 100) =>
    invoke<AgentAuditEntry[]>("agent_audit_list", { sessionId, limit }),

  // ---- 安全（主密码） ----
  masterStatus: () => invoke<MasterStatus>("master_status"),
  masterSet: (master: string, oldMaster?: string) =>
    invoke<void>("master_set", { master, oldMaster }),
  masterUnlock: (master: string) => invoke<void>("master_unlock", { master }),
  masterLock: () => invoke<void>("master_lock"),
  masterClear: (master: string) => invoke<void>("master_clear", { master }),

  // ---- 软件更新 ----
  checkUpdate: (mirror: string | null, proxy: string | null) =>
    invoke<UpdateInfo>("check_update", { mirror, proxy }),
  downloadUpdate: (
    url: string,
    fileName: string,
    digest: string,
    proxy: string | null
  ) => invoke<void>("download_update", { url, fileName, digest, proxy }),
  authRespond: (authId: string, responses: string[]) =>
    invoke<void>("auth_respond", { authId, responses }),
  authCancel: (authId: string) => invoke<void>("auth_cancel", { authId }),
  installUpdate: (path: string) => invoke<void>("install_update", { path }),
  openExternal: (url: string) => invoke<void>("open_external", { url }),
};

/** 键盘交互认证提示（2FA）：后端 `auth-prompt` 事件载荷 */
export interface AuthPromptEvent {
  authId: string;
  name: string;
  instructions: string;
  prompts: Array<{ text: string; echo: boolean }>;
}

export function onAuthPrompt(cb: (e: AuthPromptEvent) => void): Promise<UnlistenFn> {
  return listen<AuthPromptEvent>("auth-prompt", (ev) => cb(ev.payload));
}

export interface TerminalOutputEvent {
  shellId: string;
  data: string;
  tabId: string;
}

export interface ConnectionStatusEvent {
  shellId: string;
  tabId: string;
  status: string;
}

export function onTerminalOutput(cb: (e: TerminalOutputEvent) => void): Promise<UnlistenFn> {
  return listen<TerminalOutputEvent>("terminal-output", (ev) => cb(ev.payload));
}

export function onConnectionStatus(
  cb: (e: ConnectionStatusEvent) => void
): Promise<UnlistenFn> {
  return listen<ConnectionStatusEvent>("connection-status", (ev) => cb(ev.payload));
}

export function onAgentEvent(cb: (e: AgentEvent) => void): Promise<UnlistenFn> {
  return listen<AgentEvent>("agent-event", (ev) => cb(ev.payload));
}

export function onHarnessInstallProgress(
  cb: (e: HarnessInstallProgressEvent) => void
): Promise<UnlistenFn> {
  return listen<HarnessInstallProgressEvent>("harness-install-progress", (ev) =>
    cb(ev.payload)
  );
}

export function onTransferProgress(
  cb: (e: TransferProgressEvent) => void
): Promise<UnlistenFn> {
  return listen<TransferProgressEvent>("transfer-progress", (ev) => cb(ev.payload));
}

export function onUpdateDownloadProgress(
  cb: (e: UpdateProgressEvent) => void
): Promise<UnlistenFn> {
  return listen<UpdateProgressEvent>("update-download-progress", (ev) => cb(ev.payload));
}

export function onUpdateDownloadDone(
  cb: (e: { fileName: string; path: string }) => void
): Promise<UnlistenFn> {
  return listen<{ fileName: string; path: string }>("update-download-done", (ev) =>
    cb(ev.payload)
  );
}

export function onUpdateDownloadError(
  cb: (e: { error: string }) => void
): Promise<UnlistenFn> {
  return listen<{ error: string }>("update-download-error", (ev) => cb(ev.payload));
}

/** 命令历史变更事件：终端直接输入 / 底部输入框 / 快捷命令任一来源写入历史后广播，
    底部输入框监听后刷新历史列表，保证 ↑↓ 与「历史」按钮始终是最新的双向同步数据 */
export const HISTORY_CHANGED_EVENT = "termix:history-changed";
