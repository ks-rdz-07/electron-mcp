#!/usr/bin/env node
// Usage: node test/smoke.mjs [command args...]   (default: node dist/index.js)
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const [command, ...args] = process.argv.length > 2
  ? process.argv.slice(2)
  : [process.execPath, path.join(root, "dist", "index.js")];

const RUNTIME_SAMPLE = ["start_app", "attach", "attach_by_pid", "screenshot", "snapshot", "vision", "click", "type_text", "evaluate", "evaluate_main", "get_console_messages", "stop_app", "doctor"];
const KNOWLEDGE_TOOLS = [
  "electron_diagnose_build_error", "electron_configure_auto_update", "electron_configure_deep_linking",
  "electron_scaffold_project", "electron_scaffold_ipc_channel", "electron_generate_preload_bridge",
  "electron_audit_ipc_security", "electron_generate_window_manager", "electron_explain_process_model",
  "electron_migrate_version", "electron_check_deprecated_apis", "electron_audit_performance",
  "electron_explain_concept", "electron_audit_security", "electron_configure_fuses",
  "electron_configure_csp", "electron_lint_security", "electron_knowledge_version",
];
const EXPECTED_RUNTIME = 111;
const EXPECTED_TOTAL = EXPECTED_RUNTIME + KNOWLEDGE_TOOLS.length;

// shell is needed on Windows only when the command is a .cmd shim (npx, electronjs-desktop-mcp-tool.cmd).
const child = spawn(command, args, { stdio: ["pipe", "pipe", "pipe"], shell: process.platform === "win32" && /\.cmd$|^npx$/i.test(command) });
let buf = "";
let stderr = "";
const waiters = new Map();
child.stderr.on("data", (c) => { stderr += c; });
child.stdout.on("data", (c) => {
  buf += c;
  let nl;
  while ((nl = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, nl).trim();
    buf = buf.slice(nl + 1);
    if (!line) continue;
    const msg = JSON.parse(line);
    waiters.get(msg.id)?.(msg);
  }
});

function request(id, method, params = {}) {
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error(`${method} timed out\n${stderr}`)), 120_000);
    waiters.set(id, (m) => { clearTimeout(t); m.error ? reject(new Error(JSON.stringify(m.error))) : resolve(m.result); });
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  });
}

function check(cond, msg) {
  if (!cond) throw new Error(msg);
  console.log(`PASS ${msg}`);
}

try {
  const init = await request(1, "initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "smoke", version: "0" },
  });
  check(init.serverInfo.name === "electronjs-desktop-mcp-tool", `initialize: serverInfo ${init.serverInfo.name}@${init.serverInfo.version}`);
  child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`);
  const { tools } = await request(2, "tools/list");
  const names = tools.map((t) => t.name);
  check(new Set(names).size === names.length, "tool names are unique");
  check(tools.length === EXPECTED_TOTAL, `tools/list returns ${tools.length} tools (expected ${EXPECTED_TOTAL})`);
  const missingRuntime = RUNTIME_SAMPLE.filter((n) => !names.includes(n));
  check(missingRuntime.length === 0, `runtime family present (${tools.length - KNOWLEDGE_TOOLS.length})${missingRuntime.length ? ` missing ${missingRuntime}` : ""}`);
  const missingKnowledge = KNOWLEDGE_TOOLS.filter((n) => !names.includes(n));
  check(missingKnowledge.length === 0, `knowledge family present (${KNOWLEDGE_TOOLS.length})${missingKnowledge.length ? ` missing ${missingKnowledge}` : ""}`);
  console.log("smoke OK");
  child.kill();
  process.exit(0);
} catch (err) {
  console.error(`FAIL ${err.message}`);
  child.kill();
  process.exit(1);
}
