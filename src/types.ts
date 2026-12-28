export type AuthType = "password" | "key" | "keyboard" | "agent";

export interface Session {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  authType: AuthType;
  password?: string;
  privateKeyPath?: string;
  privateKeyPassphrase?: string;
  groupId?: string;
  memo?: string;
  region?: string;
  encoding: string;
  jumpSessionId?: string;
  agentForward: boolean;
  createdAt: number;
  lastConnectedAt?: number;
}

export interface AppPaths {
  dataDir: string;
  defaultDownloadDir: string;
  downloadDir: string;
  portable: boolean;
}

export interface DataDirChange {
  dataDir: string;
  restartRequired: boolean;
}

export interface SessionInput {
  name: string;
  host: string;
  port: number;
  username: string;
  authType: AuthType;
  password?: string;
  privateKeyPath?: string;
  privateKeyPassphrase?: string;
  groupId?: string;
  memo?: string;
  region?: string;
  encoding?: string;
  jumpSessionId?: string;
  agentForward?: boolean;
}

export interface SessionImportResult {
  groupsCreated: number;
  sessionsCreated: number;
  sessionsSkipped: number;
  /** 因密文无法用当前主密钥解密而被清空的密码字段数量 */
  secretsCleared: number;
}

export interface BackupFile {
  name: string;
  size: number;
  modifiedMs: number;
}

export interface Group {
  id: string;
  name: string;
  parentId?: string;
  order: number;
}

export interface GroupInput {
  name: string;
  parentId?: string;
}

export interface TerminalSession {
  connectionId: string;
  shellId: string;
}

export interface CommandHistory {
  id: string;
  sessionId: string;
  command: string;
  executedAt: number;
}

export type TabKind = "terminal";

export interface Tab {
  id: string;
  kind: TabKind;
  sessionId: string;
  connectionId?: string;
  shellId?: string;
  title: string;
  status: "connecting" | "connected" | "disconnected" | "error";
  error?: string;
  /** 分屏 pane 标签：不在标签栏显示 */
  hidden?: boolean;
  /** 分屏 pane 标签：所属主标签 id */
  splitOf?: string;
}

// ---- v0.2: SFTP ----

export interface SftpItem {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  mtime: number;
  ctime: number;
  perms?: number;
  /** 数值 uid（服务端未返回时缺省） */
  uid?: number;
  /** 数值 gid（服务端未返回时缺省） */
  gid?: number;
  /** 用户名（服务端 /etc/passwd 映射，缺省时用数值 uid） */
  userName?: string;
  /** 组名（服务端 /etc/group 映射） */
  groupName?: string;
}

export interface TransferTask {
  id: string;
  sessionId: string;
  connectionId?: string;
  fileName: string;
  direction: "upload" | "download";
  localPath: string;
  remotePath: string;
  status: "running" | "paused" | "interrupted" | "completed" | "failed" | "cancelled";
  progress: number;
  speed: number;
  /** 已传输字节数 / 源文件总字节数；目录传输为 0 */
  transferredBytes?: number;
  totalBytes?: number;
  error?: string;
  isDir?: boolean;
  createdAt?: number;
}

export interface TransferProgressEvent {
  taskId: string;
  fileName?: string;
  direction?: string;
  sessionId?: string;
  connectionId?: string;
  localPath?: string;
  remotePath?: string;
  isDir?: boolean;
  progress?: number;
  speed?: number;
  status?: string;
  error?: string;
  transferredBytes?: number;
  totalBytes?: number;
  /** 半成品无法通过校验，已丢弃并从头发送 */
  restarted?: boolean;
  /** 任务创建时间（毫秒），用于清空队列后忽略迟到的终止事件 */
  createdAt?: number;
  /** 单条任务已从后端队列删除 */
  removed?: boolean;
  /** 整个队列已清空 */
  removedAll?: boolean;
}

/** 主功能区（Activity Rail） */
export type Activity =
  | "overview"
  | "groups"
  | "terminal"
  | "sftp"
  | "files"
  | "forward"
  | "snippets"
  | "monitor"
  | "plugins"
  | "help"
  | "settings";

// ---- Agent Harness ----

export type AgentDockPosition = "right" | "left" | "bottom";
export type AgentMode = "ask" | "agent";
export type AgentSessionStatus =
  | "idle"
  | "starting"
  | "running"
  | "stopping"
  | "stopped"
  | "error";
export type HarnessSource = "manual" | "managed" | "path" | "common";

export interface HarnessModelOption {
  id: string;
  name: string;
  contextWindow?: number;
}

export interface DirectApiSettingsView {
  protocol: "openai" | "anthropic";
  baseUrl: string;
  model: string;
  models: string[];
  hasApiKey: boolean;
  apiKeyHint: string;
  configured: boolean;
}

export interface DirectApiSettingsInput {
  protocol: "openai" | "anthropic";
  baseUrl: string;
  model: string;
  models: string[];
  apiKey?: string;
  clearApiKey?: boolean;
}

export interface HarnessSettings {
  installDir: string;
  defaultPlugin: string;
  directApi: DirectApiSettingsView;
  prompts: Record<string, string>;
}

export interface HarnessSettingsInput {
  installDir: string;
  directApi?: DirectApiSettingsInput;
  prompts?: Record<string, string>;
}

export interface HarnessSetPathInput {
  pluginId: string;
  path: string | null;
}

export interface HarnessSetVersionInput {
  pluginId: string;
  version: string | null;
}

export interface HarnessPluginView {
  id: string;
  name: string;
  pluginVersion: string;
  protocol: string;
  license: string;
  installed: boolean;
  enabled: boolean;
  adapterPath?: string | null;
  harnessName: string;
  reuseLocal: boolean;
  minVersion: string;
  supportedVersionRange: string;
  detectedPath?: string | null;
  detectedVersion?: string | null;
  source?: HarnessSource | null;
  compatible: boolean;
  installHint?: string | null;
  error?: string | null;
  warning?: string | null;
  downloadSupported: boolean;
  managedVersions: string[];
  activeVersion?: string | null;
  fixedVersion?: string | null;
  canRollback: boolean;
}

export interface HarnessInstallProgressEvent {
  pluginId: string;
  phase: "downloading" | "verifying" | "extracting" | "done" | "error";
  downloaded: number;
  total: number;
  message?: string;
}

export interface HarnessUpdateInfo {
  pluginId: string;
  currentVersion?: string | null;
  latestVersion?: string | null;
  updateAvailable: boolean;
  downloadSupported: boolean;
  message?: string | null;
}

export interface AgentSessionStartInput {
  connectionId: string;
  harnessId: string;
  mode: AgentMode;
  modelId?: string;
  reasoningEffort?: string;
}

export interface AgentSessionInfo {
  sessionId: string;
  harnessId: string;
  connectionId: string;
  status: AgentSessionStatus;
  modelInfo?: string | null;
  models?: HarnessModelOption[];
  modelId?: string | null;
}

export interface AgentHistorySession {
  id: string;
  connectionId: string;
  harnessId: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
}

export interface AgentHistoryMessage {
  role: "user" | "assistant";
  content: string;
  createdAt: number;
  turnId?: string;
  durationMs?: number;
}

export interface AgentHistoryToolCall {
  turnId: string;
  callId: string;
  name: string;
  arguments: Record<string, unknown>;
  status: "running" | "ok" | "error";
  output?: string;
  truncated?: boolean;
  durationMs?: number;
  error?: string;
}

export interface AgentHistoryRecord extends AgentHistorySession {
  messages: AgentHistoryMessage[];
  toolCalls: AgentHistoryToolCall[];
}

export interface AgentHistorySaveInput {
  id: string;
  connectionId: string;
  harnessId: string;
  title: string;
  messages: Array<{
    role: "user" | "assistant";
    content: string;
    createdAt?: number;
    turnId?: string;
    durationMs?: number;
  }>;
  toolCalls: AgentHistoryToolCall[];
}

export interface AgentAuditEntry {
  id?: number;
  sessionId: string;
  turnId?: string;
  toolName: string;
  arguments: Record<string, unknown>;
  decision: AgentApprovalDecision;
  result: string;
  output?: string;
  createdAt: number;
}

export interface AgentPromptMessage {
  role: "user" | "assistant";
  content: string;
}

export interface AgentPromptInput {
  sessionId: string;
  turnId: string;
  mode: AgentMode;
  messages: AgentPromptMessage[];
}

export interface AgentPromptResult {
  sessionId: string;
  turnId: string;
  accepted: boolean;
}

export type AgentApprovalDecision = "allow_once" | "allow_session" | "deny";

export interface AgentApproveInput {
  sessionId: string;
  turnId: string;
  requestId: string;
  decision: AgentApprovalDecision;
}

interface AgentEventBase {
  sessionId: string;
}

export interface AgentTextDeltaEvent extends AgentEventBase {
  type: "text_delta";
  turnId: string;
  text: string;
}

export interface AgentToolCallEvent extends AgentEventBase {
  type: "tool_call";
  turnId: string;
  callId: string;
  name: string;
  arguments: Record<string, unknown>;
}

export interface AgentToolResultChunkEvent extends AgentEventBase {
  type: "tool_result_chunk";
  turnId: string;
  callId: string;
  seq: number;
  chunk: string;
}

export interface AgentToolResultEvent extends AgentEventBase {
  type: "tool_result";
  turnId: string;
  callId: string;
  status: "ok" | "error";
  output?: string;
  truncated?: boolean;
  durationMs?: number;
  error?: string;
}

export interface AgentApprovalRequestEvent extends AgentEventBase {
  type: "approval_request";
  turnId: string;
  requestId: string;
  toolName: string;
  arguments: Record<string, unknown>;
  risk: string;
  summary: string;
}

export interface AgentUsageEvent extends AgentEventBase {
  type: "usage";
  turnId?: string;
  inputTokens?: number;
  outputTokens?: number;
  totalTokens?: number;
  durationMs?: number;
}

export interface AgentDoneEvent extends AgentEventBase {
  type: "done";
  turnId: string;
  status: "completed" | "cancelled" | "error";
  finishReason?: string;
}

export interface AgentErrorEvent extends AgentEventBase {
  type: "error";
  turnId?: string;
  code: string;
  message: string;
  retryable: boolean;
}

export type AgentEvent =
  | AgentTextDeltaEvent
  | AgentToolCallEvent
  | AgentToolResultChunkEvent
  | AgentToolResultEvent
  | AgentApprovalRequestEvent
  | AgentUsageEvent
  | AgentDoneEvent
  | AgentErrorEvent;

// ---- v0.3: 端口转发 ----

export interface ForwardRule {
  id: string;
  type: "local" | "remote" | "dynamic";
  name: string;
  localHost: string;
  localPort: number;
  remoteHost: string;
  remotePort: number;
  sessionId?: string;
  enabled: boolean;
}

export interface ForwardRuleInput {
  type: "local" | "remote" | "dynamic";
  name: string;
  localHost?: string;
  localPort: number;
  remoteHost?: string;
  remotePort: number;
  sessionId?: string;
}

// ---- v0.3: 命令片段 ----

export interface Snippet {
  id: string;
  title: string;
  command: string;
  variables: string;
  groupIds: string[];
  createdAt: number;
}

export interface SnippetInput {
  title: string;
  command: string;
  variables?: string;
  groupIds?: string[];
}

// ---- v0.3: 系统监控 ----

export interface DiskInfo {
  mount: string;
  total: number;
  used: number;
  pct: number;
}

export interface Metrics {
  cpu: number;
  memUsed: number;
  memTotal: number;
  diskUsedPct: number;
  netRx: number;
  netTx: number;
  netConns: number;
  disks: DiskInfo[];
  /** 系统已运行时间（秒） */
  uptime: number;
  /** 系统负载（1/5/15 分钟） */
  load1: number;
  load5: number;
  load15: number;
}

export interface ProcInfo {
  pid: number;
  user: string;
  cpu: number;
  mem: number;
  cmd: string;
}

/** 服务器系统信息（系统信息模块） */
export interface SysInfo {
  osName: string;
  osVersion: string;
  kernel: string;
  arch: string;
  cpuCores: number;
  cpuModel: string;
  memTotal: number;
  memUsed: number;
  disks: DiskInfo[];
}

export interface ServerIpInfo {
  address: string;
  family: string;
  interface: string;
  scope: string;
}

export interface ServerIpAddresses {
  private: ServerIpInfo[];
  public: ServerIpInfo[];
}

export interface ServerRegion {
  region: string;
  publicIp: string;
}

// ---- 安全（主密码） ----

export interface MasterStatus {
  hasMaster: boolean;
  unlocked: boolean;
}

// ---- 软件更新 ----

export interface UpdateInfo {
  currentVersion: string;
  latestVersion: string;
  hasUpdate: boolean;
  releaseUrl: string;
  assetUrl: string;
  assetName: string;
  /** 安装包 SHA-256（小写 hex，空串表示无法校验，自动安装会被后端拒绝） */
  assetDigest: string;
  releaseNotes: string;
  /** 本次实际连通的通道：镜像基址或 "direct" */
  source: string;
}

export interface UpdateProgressEvent {
  fileName: string;
  received: number;
  total: number;
  percent: number;
}
