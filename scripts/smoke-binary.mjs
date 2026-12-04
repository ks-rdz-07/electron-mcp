// Usage: node scripts/smoke-binary.mjs <command> [args...]
// Starts an MCP server over stdio, does initialize + tools/list and checks the tool count.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const EXPECTED_TOOLS = 129;
const [cmd, ...args] = process.argv.slice(2);
const child = spawn(cmd, args, { stdio: ["pipe", "pipe", "inherit"] });
const timer = setTimeout(() => fail("timed out after 30s"), 30_000);
const fail = (msg) => {
  child.kill();
  console.error(`smoke failed: ${msg}`);
  process.exit(1);
};
const send = (m) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");

createInterface({ input: child.stdout }).on("line", (line) => {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return fail(`non-JSON on stdout: ${line.slice(0, 80)}`);
  }
  if (msg.id === 1) {
    send({ method: "notifications/initialized" });
    send({ id: 2, method: "tools/list", params: {} });
  } else if (msg.id === 2) {
    const n = msg.result?.tools?.length;
    clearTimeout(timer);
    child.kill();
    if (n !== EXPECTED_TOOLS) return fail(`expected ${EXPECTED_TOOLS} tools, got ${n}`);
    console.log(`smoke ok: ${n} tools`);
    process.exit(0);
  }
});
child.on("error", (e) => fail(e.message));
send({ id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "smoke", version: "0" } } });
