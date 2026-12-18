#!/usr/bin/env node

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");

const ALLOWED_CODEX_TOOLS = new Set([
  "list_mcp_resources",
  "list_mcp_resource_templates",
  "read_mcp_resource",
  "message_user",
  "mcp__termix",
]);

const FORBIDDEN_CODEX_TOOLS = [
  "shell",
  "shell_tool",
  "unified_exec",
  "apply_patch",
  "read_file",
  "write_file",
  "edit_file",
  "view_image",
  "web_search",
  "browser_use",
  "computer_use",
  "commandExecution",
  "fileChange",
];

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("error", reject);
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
  });
}

function sendJson(res, status, value, extraHeaders = {}) {
  const body = JSON.stringify(value);
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(body),
    ...extraHeaders,
  });
  res.end(body);
}

function sendSse(res, events) {
  res.writeHead(200, {
    "Content-Type": "text/event-stream",
    "Cache-Control": "no-cache",
    Connection: "close",
  });
  for (const event of events) {
    res.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  }
  res.write("data: [DONE]\n\n");
  res.end();
}

function buildResponseEnvelope(id, output, usage = { input: 10, output: 2 }) {
  return {
    id,
    object: "response",
    created_at: Math.floor(Date.now() / 1000),
    status: "completed",
    model: "mock-model",
    output,
    parallel_tool_calls: true,
    tool_choice: "auto",
    tools: [],
    usage: {
      input_tokens: usage.input,
      output_tokens: usage.output,
      total_tokens: usage.input + usage.output,
      input_tokens_details: { cached_tokens: 0 },
      output_tokens_details: { reasoning_tokens: 0 },
    },
  };
}

function buildTextResponse(responseId, text) {
  const now = Math.floor(Date.now() / 1000);
  const message = {
    id: "msg_1",
    type: "message",
    status: "completed",
    role: "assistant",
    content: [{ type: "output_text", text, annotations: [] }],
  };
  const response = buildResponseEnvelope(responseId, [message]);
  return {
    response,
    events: [
      {
        type: "response.created",
        response: { ...response, status: "in_progress", output: [], created_at: now },
      },
      {
        type: "response.output_item.added",
        output_index: 0,
        item: {
          id: "msg_1",
          type: "message",
          status: "in_progress",
          role: "assistant",
          content: [],
        },
      },
      {
        type: "response.content_part.added",
        item_id: "msg_1",
        output_index: 0,
        content_index: 0,
        part: { type: "output_text", text: "", annotations: [] },
      },
      {
        type: "response.output_text.delta",
        item_id: "msg_1",
        output_index: 0,
        content_index: 0,
        delta: text,
        logprobs: [],
      },
      {
        type: "response.output_text.done",
        item_id: "msg_1",
        output_index: 0,
        content_index: 0,
        text,
        logprobs: [],
      },
      {
        type: "response.content_part.done",
        item_id: "msg_1",
        output_index: 0,
        content_index: 0,
        part: { type: "output_text", text, annotations: [] },
      },
      {
        type: "response.output_item.done",
        output_index: 0,
        item: message,
      },
      { type: "response.completed", response },
    ],
  };
}

function buildToolCallResponse(responseId) {
  const call = {
    id: "fc_1",
    type: "function_call",
    status: "completed",
    name: "get_system_info",
    namespace: "mcp__termix",
    call_id: "call_1",
    arguments: "{}",
  };
  const response = buildResponseEnvelope(responseId, [call]);
  return {
    response,
    events: [
      {
        type: "response.created",
        response: { ...response, status: "in_progress", output: [] },
      },
      {
        type: "response.output_item.added",
        output_index: 0,
        item: { ...call, status: "in_progress", arguments: "" },
      },
      {
        type: "response.function_call_arguments.delta",
        item_id: "fc_1",
        output_index: 0,
        delta: "{}",
      },
      {
        type: "response.function_call_arguments.done",
        item_id: "fc_1",
        output_index: 0,
        arguments: "{}",
      },
      {
        type: "response.output_item.done",
        output_index: 0,
        item: call,
      },
      { type: "response.completed", response },
    ],
  };
}

function collectObjectKeys(value, result = new Set()) {
  if (Array.isArray(value)) {
    for (const item of value) collectObjectKeys(item, result);
  } else if (value && typeof value === "object") {
    for (const [key, child] of Object.entries(value)) {
      result.add(key);
      collectObjectKeys(child, result);
    }
  }
  return result;
}

async function waitFor(predicate, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = predicate();
    if (value) return value;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error(`Timed out waiting for ${label}`);
}

async function main() {
  if (process.env.TERMIX_CODEX_E2E !== "1") {
    console.log(
      "skip real Codex mock verification: set TERMIX_CODEX_E2E=1 (see plugins/harnesses/codex/README.md)"
    );
    return;
  }
  const codexBin = process.env.TERMIX_CODEX_BIN;
  const adapterBin = process.env.TERMIX_CODEX_ADAPTER_BIN;
  if (!codexBin || !adapterBin) {
    throw new Error(
      "TERMIX_CODEX_BIN and TERMIX_CODEX_ADAPTER_BIN are required when TERMIX_CODEX_E2E=1"
    );
  }
  assert.ok(fs.existsSync(codexBin), `Codex binary not found: ${codexBin}`);
  assert.ok(fs.existsSync(adapterBin), `Adapter binary not found: ${adapterBin}`);

  const root = fs.mkdtempSync(path.join(os.tmpdir(), "termix-codex-verify-"));
  const home = path.join(root, "home");
  const workspace = path.join(root, "workspace");
  fs.mkdirSync(path.join(home, ".codex"), { recursive: true });
  fs.mkdirSync(workspace, { recursive: true });

  const capturedResponses = [];
  let responseCount = 0;
  const held = { responses: [], count: 0 };
  const server = http.createServer(async (req, res) => {
    try {
      if (req.method === "GET" && req.url === "/mcp") {
        res.writeHead(405, { Allow: "POST, DELETE" });
        return res.end();
      }
      if (req.method === "DELETE") {
        res.writeHead(204);
        return res.end();
      }
      const raw = await readBody(req);
      if (req.url === "/mcp") {
        const message = JSON.parse(raw);
        if (!Object.prototype.hasOwnProperty.call(message, "id")) {
          res.writeHead(202, { "Mcp-Session-Id": "verify-session" });
          return res.end();
        }
        let result = {};
        if (message.method === "initialize") {
          result = {
            protocolVersion: "2025-06-18",
            capabilities: { tools: { listChanged: false } },
            serverInfo: { name: "termix-verify-mcp", version: "1.0.0" },
          };
        } else if (message.method === "tools/list") {
          result = {
            tools: [
              {
                name: "get_system_info",
                description: "Verification read-only tool",
                inputSchema: { type: "object", properties: {} },
                annotations: {
                  readOnlyHint: true,
                  destructiveHint: false,
                  openWorldHint: false,
                },
              },
            ],
          };
        } else if (message.method === "tools/call") {
          result = {
            content: [{ type: "text", text: "MOCK_TOOL_OUTPUT" }],
            isError: false,
          };
        }
        return sendJson(
          res,
          200,
          { jsonrpc: "2.0", id: message.id, result },
          { "Mcp-Session-Id": "verify-session" }
        );
      }
      if (req.url && req.url.endsWith("/responses")) {
        responseCount += 1;
        const parsedBody = JSON.parse(raw);
        capturedResponses.push(parsedBody);
        if (JSON.stringify(parsedBody).includes("取消测试")) {
          held.count += 1;
          held.responses.push(res);
          return;
        }
        const hasTools =
          Array.isArray(parsedBody.tools) && parsedBody.tools.length > 0;
        const response =
          responseCount === 1
            ? buildToolCallResponse(`resp_${responseCount}`)
            : buildTextResponse(
                `resp_${responseCount}`,
                hasTools ? "巡检完成" : "问答应答"
              );
        return sendSse(res, response.events);
      }
      res.writeHead(404);
      res.end();
    } catch (error) {
      sendJson(res, 500, { error: { message: String(error) } });
    }
  });

  let adapter;
  let adapterStderr = "";
  try {
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const port = server.address().port;
    fs.writeFileSync(
      path.join(home, ".codex", "config.toml"),
      `model = "mock-model"
model_provider = "mock"
[model_providers.mock]
name = "Mock"
base_url = "http://127.0.0.1:${port}/v1"
env_key = "MOCK_KEY"
wire_api = "responses"
`
    );

    const env = {
      PATH: process.env.PATH || "",
      HOME: home,
      USERPROFILE: home,
      TMPDIR: root,
      TEMP: root,
      TMP: root,
      LANG: process.env.LANG || "en_US.UTF-8",
      MOCK_KEY: "mock-key",
    };
    for (const key of ["PATHEXT", "SystemRoot", "SYSTEMROOT", "WINDIR"]) {
      if (process.env[key]) env[key] = process.env[key];
    }
    adapter = spawn(adapterBin, [], {
      env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    adapter.stderr.on("data", (chunk) => {
      adapterStderr += chunk.toString();
      if (adapterStderr.length > 8192) {
        adapterStderr = adapterStderr.slice(-8192);
      }
    });

    let buffer = "";
    const messages = [];
    const waiters = new Map();
    const notify = () => {
      for (const [predicate, resolve] of [...waiters.entries()]) {
        if (predicate()) {
          waiters.delete(predicate);
          resolve();
        }
      }
    };
    adapter.stdout.on("data", (chunk) => {
      buffer += chunk.toString();
      let index;
      while ((index = buffer.indexOf("\n")) >= 0) {
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        if (!line) continue;
        messages.push(JSON.parse(line));
        notify();
      }
    });
    adapter.on("exit", (code, signal) => {
      if (code !== 0 && signal !== "SIGTERM" && signal !== "SIGKILL") {
        console.error(`adapter exited unexpectedly: code=${code} signal=${signal}`);
      }
      notify();
    });

    async function waitForMessage(predicate, label, timeoutMs = 15000) {
      const existing = messages.find(predicate);
      if (existing) return existing;
      await new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          waiters.delete(wrapped);
          reject(new Error(`Timed out waiting for ${label}`));
        }, timeoutMs);
        const wrapped = () => {
          if (messages.some(predicate)) {
            clearTimeout(timer);
            resolve();
          }
        };
        waiters.set(wrapped, resolve);
      });
      return messages.find(predicate);
    }

    const send = (message) => {
      adapter.stdin.write(`${JSON.stringify(message)}\n`);
    };
    const pollUntil = (predicate, label, timeoutMs = 30000) =>
      new Promise((resolve, reject) => {
        const deadline = Date.now() + timeoutMs;
        const timer = setInterval(() => {
          if (predicate()) {
            clearInterval(timer);
            resolve();
          } else if (Date.now() > deadline) {
            clearInterval(timer);
            reject(new Error(`Timed out waiting for ${label}`));
          }
        }, 20);
      });
    send({
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocol: "termix-harness-v1",
        sessionId: "session-verify",
        workspaceDir: workspace,
        harness: { name: "codex", path: codexBin, version: "0.178.0" },
        mcp: {
          serverName: "termix",
          url: `http://127.0.0.1:${port}/mcp`,
          token: "verify-token",
        },
      },
    });
    const init = await waitForMessage(
      (message) => message.id === 1 && message.result,
      "initialize response"
    );
    assert.equal(init.result.protocol, "termix-harness-v1");
    assert.equal(init.result.plugin.id, "codex");

    send({
      jsonrpc: "2.0",
      id: 2,
      method: "session/prompt",
      params: {
        sessionId: "session-verify",
        turnId: "turn-verify",
        mode: "agent",
        messages: [{ role: "user", content: "检查服务器" }],
      },
    });
    const accepted = await waitForMessage(
      (message) => message.id === 2 && message.result,
      "prompt accepted response"
    );
    assert.equal(accepted.result.accepted, true);

    const done = await waitForMessage(
      (message) =>
        message.method === "event/done" &&
        message.params &&
        message.params.turnId === "turn-verify",
      "event/done"
    );
    assert.equal(done.params.status, "completed");

    const toolCall = messages.find(
      (message) =>
        message.method === "event/tool_call" &&
        message.params.callId === "call_1"
    );
    assert.ok(toolCall, "missing event/tool_call for MCP call");
    assert.equal(toolCall.params.name, "termix__get_system_info");

    const toolResult = messages.find(
      (message) =>
        message.method === "event/tool_result" &&
        message.params.callId === "call_1"
    );
    assert.ok(toolResult, "missing event/tool_result for MCP call");
    assert.equal(toolResult.params.status, "ok");
    assert.equal(toolResult.params.output, "MOCK_TOOL_OUTPUT");

    const text = messages
      .filter(
        (message) =>
          message.method === "event/text_delta" &&
          message.params.turnId === "turn-verify"
      )
      .map((message) => message.params.text)
      .join("");
    assert.equal(text, "巡检完成");
    assert.ok(
      messages.some(
        (message) =>
          message.method === "event/usage" &&
          message.params.inputTokens === 10 &&
          message.params.outputTokens === 2
      ),
      "missing usage event"
    );

    await waitFor(
      () => capturedResponses.length >= 2,
      5000,
      "second mock Responses request"
    );
    assert.ok(
      JSON.stringify(capturedResponses[1]).includes("MOCK_TOOL_OUTPUT"),
      "Codex did not send the MCP tool result back to the model"
    );

    const topLevelTools = (capturedResponses[0].tools || []).map(
      (tool) => tool.name || tool.type
    );
    assert.deepEqual(new Set(topLevelTools), ALLOWED_CODEX_TOOLS);
    const requestKeys = collectObjectKeys(capturedResponses[0]);
    for (const forbidden of FORBIDDEN_CODEX_TOOLS) {
      assert.ok(
        !requestKeys.has(forbidden),
        `forbidden local Codex tool appeared in model request: ${forbidden}`
      );
    }

    const heldBefore = held.count;
    send({
      jsonrpc: "2.0",
      id: 3,
      method: "session/prompt",
      params: {
        sessionId: "session-verify",
        turnId: "turn-cancel",
        mode: "agent",
        messages: [{ role: "user", content: "取消测试" }],
      },
    });
    await pollUntil(
      () => held.count > heldBefore,
      "held model request for cancel turn",
      30000
    );
    send({
      jsonrpc: "2.0",
      id: 4,
      method: "session/cancel",
      params: { sessionId: "session-verify" },
    });
    const cancelResponse = await waitForMessage(
      (message) => message.id === 4 && message.result,
      "cancel response",
      30000
    );
    assert.equal(cancelResponse.result.cancelled, true);
    const cancelDone = await waitForMessage(
      (message) =>
        message.method === "event/done" &&
        message.params &&
        message.params.turnId === "turn-cancel",
      "event/done cancelled",
      30000
    );
    assert.equal(cancelDone.params.status, "cancelled");

    const capturedBeforeAsk = capturedResponses.length;
    send({
      jsonrpc: "2.0",
      id: 5,
      method: "session/prompt",
      params: {
        sessionId: "session-verify",
        turnId: "turn-ask",
        mode: "ask",
        messages: [{ role: "user", content: "你好" }],
      },
    });
    const askAccepted = await waitForMessage(
      (message) => message.id === 5 && message.result,
      "ask prompt accepted response",
      30000
    );
    assert.equal(askAccepted.result.accepted, true);
    const askDone = await waitForMessage(
      (message) =>
        message.method === "event/done" &&
        message.params &&
        message.params.turnId === "turn-ask",
      "event/done ask",
      30000
    );
    assert.equal(askDone.params.status, "completed");
    assert.ok(
      capturedResponses.length > capturedBeforeAsk,
      "ask turn should call the mock model"
    );
    const askRequest = capturedResponses[capturedResponses.length - 1];
    const askToolNames = (askRequest.tools || []).map(
      (tool) => tool.name || tool.type
    );
    assert.ok(
      !askToolNames.some((name) => String(name).includes("get_system_info")),
      `ask mode must not expose MCP tools: ${JSON.stringify(askToolNames)}`
    );

    console.log(
      `PASS: real Codex tools isolated (${topLevelTools.join(", ")}); MCP tool roundtrip, ask mode without MCP, multi-turn, cancel and event mapping verified`
    );
  } catch (error) {
    if (adapterStderr) {
      console.error("--- adapter stderr tail ---");
      console.error(adapterStderr);
    }
    throw error;
  } finally {
    if (adapter && !adapter.killed) adapter.kill("SIGTERM");
    for (const res of held.responses) {
      if (!res.destroyed) res.destroy();
    }
    if (server.listening) {
      if (server.closeAllConnections) server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error.stack || String(error));
  process.exit(1);
});
