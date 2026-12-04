#!/usr/bin/env node
// Runs the prebuilt Rust binary from the matching platform package; falls back to the bundled Node server.
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { pathToFileURL, fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const exe = process.platform === "win32" ? "electronjs-desktop-mcp-tool.exe" : "electronjs-desktop-mcp-tool";

function findBinary() {
  if (process.env.ELECTRON_MCP_USE_NODE === "1") return null;
  try {
    const pkgJson = require.resolve(`@radaztech/electronjs-desktop-mcp-tool-${process.platform}-${process.arch}/package.json`);
    return join(dirname(pkgJson), "bin", exe);
  } catch {
    return null;
  }
}

const bin = findBinary();
if (!bin) {
  // Only log when the binary was expected but is missing; stderr keeps stdout clean for JSON-RPC.
  if (process.env.ELECTRON_MCP_USE_NODE !== "1") console.error("[electronjs-desktop-mcp-tool] no prebuilt binary for this platform, using the Node server");
  await import(pathToFileURL(join(dirname(fileURLToPath(import.meta.url)), "..", "dist", "index.js")).href);
} else {
  const child = spawn(bin, process.argv.slice(2), { stdio: "inherit" });
  const forward = (sig) => () => child.kill(sig);
  const handlers = ["SIGINT", "SIGTERM", "SIGHUP"].map((s) => [s, forward(s)]);
  for (const [s, h] of handlers) process.on(s, h);
  child.on("error", (err) => {
    console.error(`[electronjs-desktop-mcp-tool] cannot run ${bin}: ${err.message}`);
    process.exit(1);
  });
  child.on("exit", (code, signal) => {
    for (const [s, h] of handlers) process.off(s, h);
    if (signal) process.kill(process.pid, signal);
    process.exit(code ?? 1);
  });
}
