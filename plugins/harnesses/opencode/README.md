# Termix OpenCode Harness Plugin

This directory is an independent Termix Harness plugin package. It is not
linked into the Termix desktop binary.

## Contents

- `harness.json`: plugin manifest and the fixed official version-index URL.
- `versions.json`: OpenCode release asset URLs, sizes and SHA-256 digests.
- `adapter/`: standalone Termix Harness Protocol v1 adapter source.

## Build

macOS:

```bash
cd adapter
cargo build --release
mkdir -p ../bin
cp target/release/termix-harness-opencode ../bin/termix-harness-opencode
chmod 755 ../bin/termix-harness-opencode
```

Windows:

```powershell
cd adapter
cargo build --release
New-Item -ItemType Directory -Force ..\bin | Out-Null
Copy-Item target\release\termix-harness-opencode.exe ..\bin\termix-harness-opencode.exe
```

Copy the plugin directory into Termix's data directory as
`harness-plugins/opencode/`.

The adapter uses `OPENCODE_CONFIG` to inject a session-local configuration,
denies all OpenCode local tools, and permits only the Termix MCP tools in Agent
mode. It never passes SSH credentials to OpenCode.
