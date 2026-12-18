# Termix OpenCode ACP Plugin

This package lets Termix use the generic Agent Client Protocol (ACP) host path
with a locally installed OpenCode binary. The adapter is not linked into the
Termix desktop binary.

## Files

- `harness.json`: ACP plugin manifest. `$HARNESS_PATH` is resolved by Termix to
  the detected local OpenCode executable; `acp-config.json` is resolved inside
  the plugin directory.
- `acp-config.json`: OpenCode v2 permission policy. It denies every local tool
  and permits only `termix_*` MCP tools. Termix injects the per-session MCP
  endpoint and token through ACP `session/new`, not through global config.

## Safety

- The ACP client does not advertise local filesystem or terminal capabilities.
- OpenCode runs in a temporary per-session workspace with an isolated config.
- Local tools are denied by `acp-config.json`; ACP permission requests are
  surfaced to Termix approval and denied if unanswered.
- No SSH credentials or connection IDs are passed to OpenCode.

## Install

Copy this directory into Termix's `harness-plugins/opencode-acp/` directory, or
use Settings → Agent → Import local plugin package.
