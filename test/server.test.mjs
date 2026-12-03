import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { knowledgeToolList } from "../.tsbuild/knowledge/register.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const serverPath = path.join(root, "dist", "index.js");
const pkg = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));

const text = (res) => res.content.map((c) => c.text).join("\n");

describe("server over stdio", () => {
  let client;
  let tools;

  before(async () => {
    client = new Client({ name: "server-test", version: "0" });
    await client.connect(new StdioClientTransport({ command: process.execPath, args: [serverPath], stderr: "ignore" }));
    tools = (await client.listTools()).tools;
  });

  after(async () => {
    await client?.close();
  });

  it("reports the package version and its instructions", () => {
    assert.equal(client.getServerVersion().name, "electronjs-desktop-mcp-tool");
    assert.equal(client.getServerVersion().version, pkg.version);
    const instructions = client.getInstructions();
    assert.match(instructions, /start_app/);
    assert.match(instructions, /electron_audit_security/);
  });

  it("registers every knowledge tool and keeps names unique", () => {
    const names = tools.map((t) => t.name);
    assert.equal(new Set(names).size, names.length);
    for (const tool of knowledgeToolList) assert.ok(names.includes(tool.name), `missing ${tool.name}`);
    assert.equal(names.length - knowledgeToolList.length, 111, "runtime tool count");
  });

  it("publishes JSON schemas and annotations for runtime and knowledge tools", () => {
    for (const name of ["start_app", "electron_audit_security"]) {
      const tool = tools.find((t) => t.name === name);
      assert.equal(tool.inputSchema.type, "object");
      assert.ok(Object.keys(tool.inputSchema.properties ?? {}).length > 0, `${name} has properties`);
      assert.ok(tool.annotations, `${name} has annotations`);
    }
  });

  it("runs a knowledge tool", async () => {
    const res = await client.callTool({
      name: "electron_audit_security",
      arguments: { browserWindowConfig: "{ webPreferences: { nodeIntegration: true } }" },
    });
    assert.ok(!res.isError);
    assert.match(text(res), /FAIL/);
  });

  it("runs a runtime tool without an app attached", async () => {
    const res = await client.callTool({ name: "doctor", arguments: {} });
    const report = JSON.parse(text(res));
    assert.equal(report.version, pkg.version);
    assert.ok("electronBinary" in report);
  });

  it("run_script can call runtime and knowledge tools", async () => {
    const res = await client.callTool({
      name: "run_script",
      arguments: {
        script: [
          { tool: "electron_knowledge_version", args: {} },
          { tool: "doctor", args: {} },
        ],
        captureFailureArtifacts: false,
      },
    });
    const body = text(res);
    assert.ok(!res.isError, body);
    assert.doesNotMatch(body, /not registered/);
  });

  it("rejects bad arguments with a tool error instead of crashing", async () => {
    const res = await client.callTool({ name: "start_app", arguments: { appPath: 42 } });
    assert.ok(res.isError);
    const again = await client.callTool({ name: "electron_knowledge_version", arguments: {} });
    assert.ok(!again.isError);
  });
});

describe("command line", () => {
  it("--version prints the package version", () => {
    const r = spawnSync(process.execPath, [serverPath, "--version"], { encoding: "utf8" });
    assert.equal(r.status, 0);
    assert.equal(r.stdout.trim(), pkg.version);
  });

  it("an unknown argument exits 1 instead of waiting on stdin", () => {
    const r = spawnSync(process.execPath, [serverPath, "versoin"], { encoding: "utf8", timeout: 10_000 });
    assert.equal(r.status, 1);
    assert.match(r.stderr, /Unknown argument/);
  });
});

describe("Windows path handling", async () => {
  const { fromMsysPath, isPathInside, findElectronBinary } = await import("../.tsbuild/runtime/process-manager.js");

  it("converts Git Bash paths to drive paths on Windows only", () => {
    const expected = process.platform === "win32" ? "E:/tools/app" : "/e/tools/app";
    assert.equal(fromMsysPath("/e/tools/app"), expected);
    assert.equal(fromMsysPath("/usr/lib"), "/usr/lib");
    assert.equal(fromMsysPath("relative/x"), "relative/x");
  });

  it("treats a sibling named ..x as inside the root", () => {
    const base = path.join(root, "test");
    assert.equal(isPathInside(base, path.join(base, "..x")), true);
    assert.equal(isPathInside(base, path.join(base, "..", "x")), false);
  });

  it("finds an electron package next to the app without downloading", () => {
    const found = findElectronBinary(path.join(root, "test", "fixtures", "minimal-electron-app"));
    assert.ok(found.path || found.packageDirs.length > 0);
  });
});
