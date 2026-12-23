import { useApp } from "../store/app";
import { findLastCdCommand } from "./cdPath";
import { containsShellPrompt } from "./terminalPrompt";

const cwdTimers = new Map<string, number>();
interface PendingCmdRefresh {
  connectionId: string;
  tail: string;
  timer: number | undefined;
}
const pendingCmdRefreshes = new Map<string, PendingCmdRefresh>();
const MUTATION_REFRESH_DELAY = 600;

const READ_ONLY_COMMANDS = new Set([
  "ls",
  "ll",
  "la",
  "pwd",
  "cat",
  "head",
  "tail",
  "less",
  "more",
  "grep",
  "egrep",
  "fgrep",
  "rg",
  "ag",
  "awk",
  "wc",
  "sort",
  "uniq",
  "cut",
  "tr",
  "nl",
  "stat",
  "file",
  "readlink",
  "realpath",
  "df",
  "du",
  "free",
  "uptime",
  "whoami",
  "id",
  "ps",
  "top",
  "htop",
  "date",
  "uname",
  "hostname",
  "which",
  "whereis",
  "type",
  "env",
  "printenv",
  "man",
  "help",
  "history",
  "clear",
  "echo",
  "printf",
  "cd",
  "pushd",
  "popd",
]);

function normalizeSegment(segment: string): string[] {
  let text = segment.trim();
  text = text.replace(/^(?:sudo(?:\s+-\S+)*|command|env)\s+/i, "");
  text = text.replace(
    /^(?:[A-Za-z_][A-Za-z0-9_]*=(?:"[^"]*"|'[^']*'|\S*)\s+)+/,
    ""
  );
  return (text.match(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g) ?? []).map((token) =>
    token.replace(/^["']|["']$/g, "")
  );
}

function isReadOnlySegment(segment: string): boolean {
  const trimmed = segment.trim();
  if (!trimmed) return true;

  // 写文件重定向（排除 >& 和 <<< 等非文件写入形式）。
  if (/(^|[^<])>{1,2}(?![&])/.test(trimmed)) return false;

  const tokens = normalizeSegment(trimmed);
  const command = (tokens[0]?.split("/").pop() ?? "").toLowerCase();
  const args = tokens.slice(1);
  if (!command) return true;

  if (command === "git") {
    return [
      "status",
      "log",
      "diff",
      "show",
      "branch",
      "remote",
      "rev-parse",
      "describe",
      "blame",
      "ls-files",
      "tag",
    ].includes((args[0] ?? "").toLowerCase());
  }
  if (command === "docker") {
    const sub = (args[0] ?? "").toLowerCase();
    if (sub === "compose") {
      return ["ps", "logs", "config", "ls", "images"].includes(
        (args[1] ?? "").toLowerCase()
      );
    }
    return [
      "ps",
      "images",
      "logs",
      "inspect",
      "stats",
      "version",
      "info",
    ].includes(sub);
  }
  if (command === "systemctl") {
    return [
      "status",
      "show",
      "is-active",
      "is-enabled",
      "list-units",
      "cat",
    ].includes((args[0] ?? "").toLowerCase());
  }
  if (command === "kubectl") {
    return ["get", "describe", "logs", "version", "api-resources"].includes(
      (args[0] ?? "").toLowerCase()
    );
  }
  if (["npm", "pnpm", "yarn", "bun"].includes(command)) {
    return ["ls", "list", "view", "info", "outdated", "why", "root", "bin"].includes(
      (args[0] ?? "").toLowerCase()
    );
  }
  if (command === "cargo") {
    return ["tree", "metadata", "version", "help"].includes(
      (args[0] ?? "").toLowerCase()
    );
  }
  if (command === "go") {
    return ["version", "env", "list"].includes((args[0] ?? "").toLowerCase());
  }
  if (command === "find") {
    return !args.some((arg) =>
      ["-delete", "-exec", "-execdir", "-ok", "-okdir"].includes(arg)
    );
  }
  if (command === "sed") {
    return !args.some(
      (arg) => arg === "-i" || arg.startsWith("-i") || arg === "--in-place" || arg.startsWith("--in-place=")
    );
  }
  if (command === "curl") {
    return !args.some(
      (arg) =>
        arg === "-o" ||
        arg === "-O" ||
        arg === "--remote-name" ||
        arg.startsWith("--output") ||
        /^-[^-]*[oO]/.test(arg)
    );
  }
  return READ_ONLY_COMMANDS.has(command);
}

/** 命令是否可能改动远端工作目录内容；宁可多刷新，不遗漏常见文件操作。 */
export function mayMutateRemoteDirectory(commandLine: string): boolean {
  const segments = commandLine.split(/(?:&&|\|\||[;|\n])/);
  return segments.some((segment) => !isReadOnlySegment(segment));
}

function refreshAfterCommand(shellId: string, pending: PendingCmdRefresh, delay: number) {
  if (pending.timer !== undefined) window.clearTimeout(pending.timer);
  pending.timer = window.setTimeout(() => {
    pending.timer = undefined;
    if (pendingCmdRefreshes.get(shellId) !== pending) return;
    // 先补刷一次；保留 pending，等下一个 shell 提示符出现后再做最终刷新，
    // 覆盖大目录删除、长时上传等执行时间超过固定延迟的命令。
    void useApp.getState().refreshRemote(pending.connectionId);
  }, delay);
}

/** 终端输出到达时调用；命令结束（提示符返回）时触发最终刷新。 */
export function noteTerminalOutput(shellId: string, output: string) {
  const pending = pendingCmdRefreshes.get(shellId);
  if (!pending || !output) return;
  pending.tail = (pending.tail + output).slice(-512);
  if (containsShellPrompt(pending.tail)) {
    if (pending.timer !== undefined) window.clearTimeout(pending.timer);
    pendingCmdRefreshes.delete(shellId);
    void useApp.getState().refreshRemote(pending.connectionId);
    return;
  }
  // 持续有输出说明命令仍在执行，延后静默补刷，避免在 scp/rsync 过程中提前刷完。
  refreshAfterCommand(shellId, pending, 1200);
}

/** 终端写入命令后同步 cwd，并在可能改动目录内容时强制刷新 SFTP。 */
export function scheduleRemoteCommandSync(
  text: string,
  connectionId: string,
  shellId: string
) {
  const command = findLastCdCommand(text);
  if (command) {
    console.debug("[cwd] schedule", command, { connectionId, shellId });
    const previous = cwdTimers.get(shellId);
    if (previous !== undefined) window.clearTimeout(previous);
    const timer = window.setTimeout(() => {
      cwdTimers.delete(shellId);
      void useApp.getState().syncRemoteCwd(command, connectionId, shellId);
    }, 120);
    cwdTimers.set(shellId, timer);
  }

  const existingRefresh = pendingCmdRefreshes.get(shellId);
  if (existingRefresh?.timer !== undefined) window.clearTimeout(existingRefresh.timer);
  pendingCmdRefreshes.delete(shellId);
  if (!mayMutateRemoteDirectory(text)) return;
  const pending: PendingCmdRefresh = {
    connectionId,
    tail: "",
    timer: undefined,
  };
  pendingCmdRefreshes.set(shellId, pending);
  refreshAfterCommand(shellId, pending, MUTATION_REFRESH_DELAY);
}
