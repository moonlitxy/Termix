# Termix Pi Harness Plugin

This directory is an independent Termix Harness plugin package. It is not
linked into the Termix desktop binary. Pi provides its own model credentials
and session logic; Termix never stores them.

## Contents

- `harness.json`: plugin manifest. Pi is reused from a local absolute path;
  there is no bundled binary or placeholder version index.
- `adapter/`: standalone Termix Harness Protocol v1 adapter source.

## Build

macOS:

```bash
cd adapter
cargo build --release
mkdir -p ../bin
cp target/release/termix-harness-pi ../bin/termix-harness-pi
chmod 755 ../bin/termix-harness-pi
```

Windows:

```powershell
cd adapter
cargo build --release
New-Item -ItemType Directory -Force ..\bin | Out-Null
Copy-Item target\release\termix-harness-pi.exe ..\bin\termix-harness-pi.exe
```

Copy the plugin directory into Termix's data directory as
`harness-plugins/pi/`, or use Settings → Agent → Import local plugin package.
Pi requires Node 22.19+; the adapter reuses the locally detected `pi`
executable and does not modify the system PATH.

## How it works

The adapter starts `pi --mode rpc` as a child process and drives it over
stdin/stdout JSON lines:

- `initialize` validates `termix-harness-v1`, checks the local Pi absolute
  path and the loopback-only MCP endpoint, and returns declared capabilities.
- `session/prompt` is acknowledged immediately and spawns a turn worker. The
  prompt is sent as a JSON `{"type":"prompt","message":...}` command on stdin;
  it is never concatenated into a shell string.
- Pi events are mapped to the unified Termix events: `message_update`
  (`text_delta` / `usage`) → `event/text_delta` / `event/usage`,
  `tool_execution_start/end` → `event/tool_call` / `event/tool_result`,
  `agent_end` / `agent_settled` → `event/done`. The authoritative end event is
  `agent_settled`; the `response` to `prompt` is only a preflight ack.
- `session/cancel` sends Pi's `abort` command and terminates the process group;
  `session/close` and `host/shutdown` drain the active turn.

## Safety

- Local tools are disabled with `--no-builtin-tools`; only `mcp__termix__*`
  tools are allowed. Extensions, skills, prompt templates, context files and
  session persistence are disabled.
- The per-session MCP endpoint and token are written to an isolated
  `PI_CODING_AGENT_DIR/mcp.json` with mode 0600. No SSH credentials or
  connection IDs are passed to Pi; tool arguments containing a connection
  binding are rejected with `POLICY_DENIED`.
- stdout carries only protocol JSONL; logs go to stderr. Child environments
  inherit only the minimal set plus allow-listed provider variables.

## Verification

```bash
cd adapter
cargo check --offline
cargo test --offline
```

Unit tests cover the MCP config, tool restrictions and Pi event mapping.
`tests/adapter_fixture.rs` drives the adapter process with stdin JSONL and
verifies initialize, streaming, tool calls/results, cancellation and error
paths using a shell fixture **instead of a real Pi binary** (no network or
ports are used).

Verified on macOS against a locally installed Pi 1.1.0:

- the adapter handshake (`initialize`) succeeds with the real `pi` path.
- `verify/real-pi-mock.cjs` runs the real `pi --mode rpc` against a local mock
  OpenAI-compatible model and a mock Termix MCP bridge, verifying MCP
  injection (`exposure: direct` with `-e builtin:mcp`), a real
  `get_system_info` tool roundtrip, streamed text without duplication and
  `event/done`.

```bash
TERMIX_PI_E2E=1 \
TERMIX_PI_BIN=/path/to/pi \
TERMIX_PI_ADAPTER_BIN="$PWD/plugins/harnesses/pi/adapter/target/debug/termix-harness-pi" \
node plugins/harnesses/pi/verify/real-pi-mock.cjs
```

The adapter bridges the user's `~/.pi/agent/{auth.json,models.json,settings.json}`
into the per-session isolated agent directory so existing Pi login and provider
configuration keep working without sharing project state.

Not verified: a live turn against a real model provider (requires the user's
own Pi credentials), Windows execution, and Pi version drift beyond the
declared `>=1.0.0 <2.0.0` range.
