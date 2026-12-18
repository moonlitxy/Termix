#!/usr/bin/env node

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");

const PI_BIN = process.env.TERMIX_PI_BIN;
const ADAPTER_BIN = process.env.TERMIX_PI_ADAPTER_BIN;
const MCP_TOKEN = "pi-e2e-termix-token";

if (process.env.TERMIX_PI_E2E !== "1") {
  console.log("skip: set TERMIX_PI_E2E=1 TERMIX_PI_BIN=... TERMIX_PI_ADAPTER_BIN=... to run");
  process.exit(0);
}
if (!PI_BIN || !ADAPTER_BIN) {
  console.error("TERMIX_PI_BIN and TERMIX_PI_ADAPTER_BIN are required");
  process.exit(2);
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("error", reject);
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
  });
}

function sendJson(res, status, value) {
  const body = JSON.stringify(value);
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

function sseChunk(delta, finishReason) {
  return `data: ${JSON.stringify({
    id: "chatcmpl-pi-e2e",
    object: "chat.completion.chunk",
    created: 1,
    model: "mock-model",
    choices: [{ index: 0, delta, finish_reason: finishReason }],
  })}\n\n`;
}

function startMockModel() {
  const requests = [];
  const held = { responses: [], count: 0 };
  const server = http.createServer(async (req, res) => {
    const raw = await readBody(req);
    if (req.url && req.url.includes("/models")) {
      sendJson(res, 200, { object: "list", data: [{ id: "mock-model", object: "model" }] });
      return;
    }
    let body = {};
    try {
      body = JSON.parse(raw);
    } catch {
      body = {};
    }
    requests.push(body);
    if (JSON.stringify(body.messages || []).includes("取消测试")) {
      held.count += 1;
      held.responses.push(res);
      return;
    }
    const messages = Array.isArray(body.messages) ? body.messages : [];
    const hasToolResult = messages.some((message) => message && message.role === "tool");
    const tools = Array.isArray(body.tools) ? body.tools : [];
    const toolName =
      (tools
        .map((tool) =>
          tool && tool.function && tool.function.name
            ? tool.function.name
            : tool && tool.name
        )
        .find((name) => typeof name === "string" && name.includes("get_system_info"))) ||
      tools.find((tool) => typeof tool?.function?.name === "string")?.function?.name;

    let sse;
    if (!hasToolResult && toolName) {
      sse =
        sseChunk(
          {
            role: "assistant",
            content: null,
            tool_calls: [
              {
                index: 0,
                id: "call_mock_1",
                type: "function",
                function: { name: toolName, arguments: "{}" },
              },
            ],
          },
          null
        ) +
        sseChunk({}, "tool_calls") +
        "data: [DONE]\n\n";
    } else {
      sse =
        sseChunk(
          { role: "assistant", content: hasToolResult ? "巡检完成" : "问答应答" },
          null
        ) +
        sseChunk({}, "stop") +
        "data: [DONE]\n\n";
    }
    res.writeHead(200, {
      "Content-Type": "text/event-stream",
      "Cache-Control": "no-cache",
      Connection: "close",
    });
    res.end(sse);
  });
  return { server, requests, held };
}

function startMockMcp() {
  const calls = [];
  const requests = [];
  const server = http.createServer(async (req, res) => {
    const auth = req.headers.authorization || "";
    const raw = await readBody(req);
    requests.push({ method: req.method, url: req.url, auth, body: raw.slice(0, 600) });
    if (auth !== `Bearer ${MCP_TOKEN}`) {
      sendJson(res, 401, { error: "unauthorized" });
      return;
    }
    let message = {};
    try {
      message = JSON.parse(raw);
    } catch {
      sendJson(res, 400, { jsonrpc: "2.0", id: null, error: { code: -32700, message: "parse error" } });
      return;
    }
    if (!message || message.id === undefined) {
      res.writeHead(202);
      res.end();
      return;
    }
    const id = message.id;
    switch (message.method) {
      case "initialize":
        sendJson(res, 200, {
          jsonrpc: "2.0",
          id,
          result: {
            protocolVersion: "2025-03-26",
            capabilities: { tools: { listChanged: false } },
            serverInfo: { name: "termix-mock", version: "1.0.0" },
          },
        });
        break;
      case "ping":
        sendJson(res, 200, { jsonrpc: "2.0", id, result: {} });
        break;
      case "tools/list":
        sendJson(res, 200, {
          jsonrpc: "2.0",
          id,
          result: {
            tools: [
              {
                name: "get_system_info",
                description: "Get system info",
                inputSchema: {
                  type: "object",
                  properties: {},
                  additionalProperties: false,
                },
              },
            ],
          },
        });
        break;
      case "tools/call":
        calls.push(message.params || {});
        sendJson(res, 200, {
          jsonrpc: "2.0",
          id,
          result: {
            content: [{ type: "text", text: "pi-e2e-remote-ok" }],
            isError: false,
          },
        });
        break;
      default:
        sendJson(res, 200, {
          jsonrpc: "2.0",
          id,
          error: { code: -32601, message: "method not found" },
        });
    }
  });
  return { server, calls, requests };
}

function listen(server) {
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve(server.address().port));
  });
}

async function main() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "termix-pi-e2e-"));
  const home = path.join(root, "home");
  const agentDir = path.join(home, ".pi", "agent");
  const workspace = path.join(root, "workspace");
  fs.mkdirSync(agentDir, { recursive: true });
  fs.mkdirSync(workspace, { recursive: true });

  const model = startMockModel();
  const mcp = startMockMcp();
  const modelPort = await listen(model.server);
  const mcpPort = await listen(mcp.server);

  fs.writeFileSync(
    path.join(agentDir, "models.json"),
    JSON.stringify(
      {
        providers: {
          mock: {
            baseUrl: `http://127.0.0.1:${modelPort}/v1`,
            api: "openai-completions",
            apiKey: "mock-key",
            models: [{ id: "mock-model" }],
          },
        },
      },
      null,
      2
    )
  );
  fs.writeFileSync(
    path.join(agentDir, "settings.json"),
    JSON.stringify({ defaultProvider: "mock", defaultModel: "mock-model" })
  );

  const adapter = spawn(ADAPTER_BIN, [], {
    stdio: ["pipe", "pipe", "pipe"],
    env: { HOME: home, PATH: process.env.PATH, LANG: "en_US.UTF-8" },
  });
  let stdout = "";
  const events = [];
  const responses = [];
  let initResponse = null;
  const waiters = [];
  adapter.stdout.on("data", (chunk) => {
    stdout += chunk.toString("utf8");
    let index;
    while ((index = stdout.indexOf("\n")) >= 0) {
      const line = stdout.slice(0, index).trim();
      stdout = stdout.slice(index + 1);
      if (!line) continue;
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        continue;
      }
      if (message.id === "init-1") initResponse = message;
      else if (message.id !== undefined) responses.push(message);
      else if (message.method) events.push(message);
      for (const waiter of waiters.slice()) waiter();
    }
  });
  let stderr = "";
  adapter.stderr.on("data", (chunk) => {
    stderr += chunk.toString("utf8");
  });

  const waitFor = (predicate, label, timeoutMs = 60000) =>
    new Promise((resolve, reject) => {
      if (predicate()) {
        resolve();
        return;
      }
      const timer = setTimeout(() => {
        reject(
          new Error(
            `timeout waiting for ${label}; responses=${JSON.stringify(responses).slice(-800)}; events=${JSON.stringify(events).slice(-1200)}; modelRequests=${JSON.stringify(model.requests).slice(-800)}; modelTools=${JSON.stringify((model.requests[0] || {}).tools || []).slice(0, 800)}; mcpCalls=${mcp.calls.length}; mcpRequests=${JSON.stringify(mcp.requests).slice(0, 800)}; stderr=${stderr.slice(-1500)}`
          )
        );
      }, timeoutMs);
      const check = () => {
        if (predicate()) {
          clearTimeout(timer);
          waiters.splice(waiters.indexOf(check), 1);
          resolve();
        }
      };
      waiters.push(check);
    });

  const send = (value) => adapter.stdin.write(`${JSON.stringify(value)}\n`);
  const pollUntil = (predicate, label, timeoutMs = 30000) =>
    new Promise((resolve, reject) => {
      const deadline = Date.now() + timeoutMs;
      const timer = setInterval(() => {
        if (predicate()) {
          clearInterval(timer);
          resolve();
        } else if (Date.now() > deadline) {
          clearInterval(timer);
          reject(new Error(`timeout waiting for ${label}`));
        }
      }, 20);
    });

  send({
    jsonrpc: "2.0",
    id: "init-1",
    method: "initialize",
    params: {
      protocol: "termix-harness-v1",
      sessionId: "agent-session-pi-e2e",
      workspaceDir: workspace,
      locale: "zh-CN",
      harness: { name: "pi", path: PI_BIN, version: "1.1.0" },
      mcp: {
        serverName: "termix",
        url: `http://127.0.0.1:${mcpPort}/mcp`,
        token: MCP_TOKEN,
      },
    },
  });
  await waitFor(() => initResponse !== null, "initialize response", 15000);
  assert.equal(initResponse.result.protocol, "termix-harness-v1");
  assert.equal(initResponse.result.plugin.id, "pi");

  send({
    jsonrpc: "2.0",
    id: "turn-1",
    method: "session/prompt",
    params: {
      sessionId: "agent-session-pi-e2e",
      turnId: "turn-1",
      mode: "agent",
      messages: [{ role: "user", content: "检查服务器" }],
    },
  });
  await waitFor(
    () => events.some((event) => event.method === "event/done" && event.params?.turnId === "turn-1"),
    "event/done",
    60000
  );

  const text = events
    .filter((event) => event.method === "event/text_delta")
    .map((event) => event.params.text)
    .join("");
  const toolCalls = events
    .filter((event) => event.method === "event/tool_call")
    .map((event) => event.params);
  const toolResults = events
    .filter((event) => event.method === "event/tool_result")
    .map((event) => event.params);
  const done = events.find((event) => event.method === "event/done");

  assert.equal(done.params.status, "completed", `done=${JSON.stringify(done)}`);
  assert.ok(
    toolCalls.some((call) => String(call.name).includes("get_system_info")),
    `tool calls: ${JSON.stringify(toolCalls)}; modelTools=${JSON.stringify((model.requests[0] || {}).tools || []).slice(0, 1500)}; events=${JSON.stringify(events).slice(-1000)}`
  );
  assert.ok(
    toolResults.some((result) => String(result.output || "").includes("pi-e2e-remote-ok")),
    `tool results: ${JSON.stringify(toolResults)}`
  );
  assert.equal(text, "巡检完成", `text=${text}`);
  assert.ok(
    mcp.calls.some((call) => call.name === "get_system_info"),
    `MCP calls: ${JSON.stringify(mcp.calls)}`
  );
  assert.ok(model.requests.length >= 2, "model should be called twice");
  const secondRequest = JSON.stringify(model.requests[model.requests.length - 1]);
  assert.ok(
    secondRequest.includes("pi-e2e-remote-ok"),
    "tool result should be returned to the model"
  );

  const requestsBeforeAsk = model.requests.length;
  send({
    jsonrpc: "2.0",
    id: "turn-2",
    method: "session/prompt",
    params: {
      sessionId: "agent-session-pi-e2e",
      turnId: "turn-2",
      mode: "ask",
      messages: [{ role: "user", content: "你好" }],
    },
  });
  await waitFor(
    () =>
      events.some(
        (event) => event.method === "event/done" && event.params?.turnId === "turn-2"
      ),
    "event/done turn-2",
    60000
  );
  const askDone = events.find(
    (event) => event.method === "event/done" && event.params?.turnId === "turn-2"
  );
  assert.equal(
    askDone.params.status,
    "completed",
    `ask done=${JSON.stringify(askDone)}`
  );
  const askText = events
    .filter(
      (event) =>
        event.method === "event/text_delta" && event.params?.turnId === "turn-2"
    )
    .map((event) => event.params.text)
    .join("");
  assert.ok(askText.includes("问答应答"), `ask text=${askText}`);
  const askRequests = model.requests.slice(requestsBeforeAsk);
  assert.ok(askRequests.length >= 1, "ask turn should call the model");
  const askTools = (askRequests[askRequests.length - 1].tools || [])
    .map(
      (tool) =>
        (tool && tool.function && tool.function.name) || (tool && tool.name) || ""
    )
    .filter(Boolean);
  assert.ok(
    !askTools.some((name) => String(name).includes("get_system_info")),
    `ask mode must not expose MCP tools, got ${JSON.stringify(askTools)}`
  );

  const heldBefore = model.held.count;
  send({
    jsonrpc: "2.0",
    id: "turn-3",
    method: "session/prompt",
    params: {
      sessionId: "agent-session-pi-e2e",
      turnId: "turn-3",
      mode: "agent",
      messages: [{ role: "user", content: "取消测试" }],
    },
  });
  await pollUntil(
    () => model.held.count > heldBefore,
    "held model request for cancel turn",
    30000
  );
  send({
    jsonrpc: "2.0",
    id: "cancel-3",
    method: "session/cancel",
    params: { sessionId: "agent-session-pi-e2e" },
  });
  await waitFor(
    () =>
      responses.some((response) => response.id === "cancel-3") &&
      events.some(
        (event) => event.method === "event/done" && event.params?.turnId === "turn-3"
      ),
    "cancel response and done turn-3",
    30000
  );
  const cancelResponse = responses.find((response) => response.id === "cancel-3");
  assert.equal(
    cancelResponse.result.cancelled,
    true,
    `cancel response=${JSON.stringify(cancelResponse)}`
  );
  const cancelDone = events.find(
    (event) => event.method === "event/done" && event.params?.turnId === "turn-3"
  );
  assert.equal(
    cancelDone.params.status,
    "cancelled",
    `cancel done=${JSON.stringify(cancelDone)}`
  );

  console.log(
    "PASS: real Pi RPC + Termix MCP bridge + event mapping verified (tool roundtrip, ask mode without tools, multi-turn, cancel, done)"
  );
  adapter.kill("SIGKILL");
  adapter.stdin.end();
  for (const res of model.held.responses) res.destroy();
  model.server.close();
  mcp.server.close();
  fs.rmSync(root, { recursive: true, force: true });
}

main().catch((error) => {
  console.error(error && error.stack ? error.stack : error);
  process.exit(1);
});
