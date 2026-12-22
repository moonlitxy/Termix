# Termix Claude Code Harness Plugin

This directory is an independent Termix Harness plugin package. It is **not**
linked into the Termix desktop binary, and it does not bundle Claude Code.

Claude Code is non-open-source and distributed under Anthropic's commercial
terms. This plugin is optional: install and authorize Claude Code yourself;
Termix does not bundle it and does not store a `claude.ai` login or subscription.

## Contents

- `harness.json`: plugin manifest. `reuseLocal` means Termix reuses a locally
  installed `claude` executable by absolute path; no download is performed by
  this plugin.
- `adapter/`: standalone Termix Harness Protocol v1 adapter source. It drives
  the local Claude CLI in headless `stream-json` mode.

## Build

macOS:

```bash
cd adapter
cargo build --release
mkdir -p ../bin
cp target/release/termix-harness-claude ../bin/termix-harness-claude
chmod 755 ../bin/termix-harness-claude
```

Windows:

```powershell
cd adapter
cargo build --release
New-Item -ItemType Directory -Force ..\bin | Out-Null
Copy-Item target\release\termix-harness-claude.exe ..\bin\termix-harness-claude.exe
```

Copy the plugin directory into Termix's data directory as
`harness-plugins/claude-code/` (or use Settings → Agent → Import local plugin
package). Point Termix at your locally installed `claude` executable.

## Protocol and event mapping

The adapter speaks UTF-8 JSONL on stdin/stdout. It handles `initialize`,
`session/prompt` (accepted immediately), `session/cancel`, `session/close`,
`host/ping` and `host/shutdown`. Claude `stream-json` records are mapped to
`event/text_delta`, `event/tool_call`, `event/tool_result`, `event/usage` and
`event/done`. Logs go to stderr only.

## Safety

- The adapter launches Claude with built-in tools disabled (`--tools ""`),
  disallowed local tools, permission mode `dontAsk`, no session persistence and
  no slash commands/settings sources.
- To preserve an existing Claude Code login/provider configuration without
  loading user hooks or plugins, the adapter reads only the string `env` map
  from `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`) and
  forwards provider/auth/model variables to the child process. Process-critical
  variables such as `HOME`, `PATH`, `LD_*`, `DYLD_*` and Termix's MCP token are
  never overridden.
- Only Termix MCP tools are allowed. The per-session MCP endpoint and token are
  injected through a 0600 config file referenced by `--mcp-config` with
  `--strict-mcp-config`; SSH credentials and connection IDs are never passed to
  Claude or the model.
- Non-Termix tool calls and tool arguments containing a connection/session
  binding are fail-closed. Tool output is chunked and bounded like the other
  Termix adapters.
- Cancellation and shutdown terminate the child process tree.

## Verification status

- `cargo check --offline` and `cargo test --offline` (fixture tests) pass.
- Verified on macOS against a locally installed Claude Code 2.1.339: the
  release adapter handshake (`initialize`) succeeded with the real `claude`
  absolute path and returned the expected plugin/harness identity.
- `verify/real-claude-mock.cjs` runs the real Claude Code CLI in headless
  `stream-json` mode against a local mock Anthropic Messages API and a mock
  Termix MCP bridge, verifying `--verbose` stream-json, MCP injection, a real
  `get_system_info` tool roundtrip, streamed text and `event/done`:

  ```bash
  TERMIX_CLAUDE_E2E=1 \
  TERMIX_CLAUDE_BIN=/path/to/claude \
  TERMIX_CLAUDE_ADAPTER_BIN="$PWD/plugins/harnesses/claude-code/adapter/target/debug/termix-harness-claude" \
  node plugins/harnesses/claude-code/verify/real-claude-mock.cjs
  ```

- A live turn against a real Anthropic account is not exercised by the mock
  script; that requires the user's own Claude Code authorization.
- Windows real-machine execution (process-tree termination, path handling) is
  NOT verified here.
