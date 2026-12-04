#!/usr/bin/env node
/**
 * ipc_fuzz_and_verify must reach the main process, not the page it picked for
 * its own bookkeeping, and must honour `iterations`.
 */
import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import { WebSocketServer } from "ws";

import { attachToDebugPort, stopElectronApp } from "../../.tsbuild/runtime/process-manager.js";
import { fuzzIpcChannels } from "../../.tsbuild/runtime/composite-tools.js";

async function startFakeCdp() {
  const evaluated = { page: 0, main: 0 };
  const targets = [
    { id: "page-1", type: "page" },
    { id: "main-1", type: "node" },
  ];
  const server = http.createServer((req, res) => {
    res.writeHead(200, { "content-type": "application/json" });
    if (req.url === "/json/version") res.end(JSON.stringify({ Browser: "Electron/43.4.0" }));
    else if (req.url === "/json/protocol") res.end(JSON.stringify({ domains: [] }));
    else if (req.url === "/json/list") {
      res.end(
        JSON.stringify(
          targets.map((t) => ({
            id: t.id,
            type: t.type,
            title: t.id,
            url: t.type === "page" ? "app://index" : "file://",
            webSocketDebuggerUrl: `ws://127.0.0.1:${server.address().port}/devtools/page/${t.id}`,
          }))
        )
      );
    } else res.end("{}");
  });
  const wss = new WebSocketServer({ server });
  wss.on("connection", (ws, req) => {
    const id = (req.url ?? "").split("/").pop();
    ws.on("message", (raw) => {
      const msg = JSON.parse(raw.toString());
      let result = {};
      if (msg.method === "Runtime.evaluate") {
        evaluated[id === "main-1" ? "main" : "page"]++;
        result = { result: { type: "object", value: { ok: true, result: null } } };
      }
      ws.send(JSON.stringify({ id: msg.id, result }));
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    port: server.address().port,
    evaluated,
    close: async () => {
      for (const ws of wss.clients) ws.terminate();
      wss.close();
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

test("ipc_fuzz_and_verify probes the main process and honours iterations", async () => {
  const cdp = await startFakeCdp();
  let proc;
  try {
    proc = await attachToDebugPort(cdp.port, "fixture");
    cdp.evaluated.page = cdp.evaluated.main = 0;
    const res = await fuzzIpcChannels(proc, { channels: ["a", "b"], iterations: 2 });
    assert.equal(res.totalProbes, 4);
    assert.equal(cdp.evaluated.page, 0, "no probe or health check may run in the page");
    assert.ok(cdp.evaluated.main >= 4, `probes reach the main target, saw ${cdp.evaluated.main}`);
  } finally {
    if (proc) await stopElectronApp(proc.id).catch(() => {});
    await cdp.close();
  }
});
