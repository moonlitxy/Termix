# Termix Codex Harness Plugin

This directory is an independent Termix Harness plugin package for Codex. It is
not linked into the Termix desktop binary.

## Safety model

The adapter runs `codex app-server --stdio` with an isolated `CODEX_HOME`
inside the per-session workspace and passes these Codex feature disables:

`shell_tool`, `unified_exec`, `unified_exec_tty`, `apps`, `plugins`,
`browser_use`, `browser_use_external`, `computer_use`, `in_app_browser`,
`memories`, `multi_agent`, `sleep_tool`, `tool_suggest`, `code_mode`,
`code_mode_host`, `view_image`, `goals`, `defer_goal_tools`,
`image_generation`.

The generated isolated config also sets:

- `approval_policy = "never"`
- `sandbox_mode = "read-only"`
- `web_search = "disabled"`
- only the Termix MCP server (`mcp_servers.termix`) is present; user
  `mcp_servers`, profiles, features, plugins, and apps are not copied
- the user's `auth.json` is linked into the isolated `CODEX_HOME` without
  reading its contents

Verified on local Codex `0.178.0-alpha.5` with a local mock Responses API and
local MCP server: the model request's tools contained only MCP resource
helpers, `message_user`, and the `mcp__termix` namespace. No shell, file
edit/write, patch, browser, image, or web-search tools were present.

**Important:** Termix MCP tools should declare standard MCP annotations
`readOnlyHint: true` (and no destructive/open-world hints). Codex rejects
unannotated MCP tool calls under `approval_policy = "never"` with “MCP tool
call requires approval”. The root Termix MCP bridge must add `annotations`
to its tool definitions; the adapter intentionally does not auto-approve
untrusted non-read-only tools.

## Build

macOS:

```bash
cd adapter
cargo build --release
mkdir -p ../bin
cp target/release/termix-harness-codex ../bin/termix-harness-codex
chmod 755 ../bin/termix-harness-codex
```

Windows:

```powershell
cd adapter
cargo build --release
New-Item -ItemType Directory -Force ..\bin | Out-Null
Copy-Item target\release\termix-harness-codex.exe ..\bin\termix-harness-codex.exe
```

Copy the plugin directory into Termix's data directory as
`harness-plugins/codex/`, then import it from Settings.

## Repeatable real-Codex verification

The verification script is gated by `TERMIX_CODEX_E2E=1`; without it, the
script only prints a skip message and does not bind a port, start Codex, or
access the network. With it enabled, it starts a local mock Responses API and
mock MCP server on `127.0.0.1`, uses a temporary `HOME`/workspace, and never
calls an external model or reads user credentials.

Build the adapter and run:

```bash
cd plugins/harnesses/codex/adapter
cargo build --offline
cd ../../../..

TERMIX_CODEX_E2E=1 \
TERMIX_CODEX_BIN="/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex" \
TERMIX_CODEX_ADAPTER_BIN="$PWD/plugins/harnesses/codex/adapter/target/debug/termix-harness-codex" \
node plugins/harnesses/codex/verify/real-codex-mock.cjs
```

Expected result: one `PASS` line confirming that the model request only had
`list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource`,
`message_user`, and `mcp__termix`, and that the MCP tool call/result, usage,
text, and `event/done` were mapped correctly. It also covers a held model
request cancelled via `session/cancel` (`cancelled: true`,
`event/done` status `cancelled`) and a follow-up Ask turn that runs
multi-turn without exposing MCP tools.

## Current limitations

- Verified against Codex `0.178.0-alpha.5`; the manifest disables the version
  gate (`supportedVersionRange: "*"`) so newer CLI builds can be tried without
  changing Termix code. Unverified versions may still fail at runtime if the
  Codex app-server protocol changed.
- Each turn starts a fresh Codex app-server process and sends bounded recent
  history; native cross-turn Codex thread reuse is not yet enabled.
- Codex model/provider credentials remain in Codex's own store/configuration;
  Termix never reads or stores them.
- Ask mode omits the Termix MCP server entirely, while local Codex tools stay
  disabled.
- Windows process-tree termination and `.exe` packaging are not yet verified
  on a Windows host.
