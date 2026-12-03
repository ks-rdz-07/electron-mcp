// Abuse cases: tool arguments come from an LLM that a hostile page or document can steer.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { appEnv, createProcessRecord, resolveSecretPlaceholders, validateOutputPath } from "../../.tsbuild/runtime/process-manager.js";
import { getIpcLog, inferIpcSchemas, readFrameFile, readFuses, resolveSourceMapping } from "../../.tsbuild/runtime/power-tools.js";
import { redactZipEntries } from "../../.tsbuild/runtime/composite-tools.js";
import { consoleResourceText, logsResourceText } from "../../.tsbuild/runtime/tools/resources.js";
import {
  evaluateCondition,
  evaluateExpectation,
  interpolateVariables,
  runScriptEngine,
} from "../../.tsbuild/runtime/script-runner.js";

const ctx = { vars: {}, steps: [], env: process.env };

test("run_script {{env.X}} cannot read arbitrary server environment variables", () => {
  process.env.SEC_TEST_CLOUD_KEY = "AKIA-should-not-leak";
  try {
    assert.throws(() => interpolateVariables("k={{env.SEC_TEST_CLOUD_KEY}}", ctx), /ELECTRON_MCP_/);
    assert.throws(() => interpolateVariables("{{env.SEC_TEST_CLOUD_KEY}}", ctx), /ELECTRON_MCP_/);
  } finally {
    delete process.env.SEC_TEST_CLOUD_KEY;
  }
});

test("run_script {{secret:X}} cannot read arbitrary server environment variables", () => {
  process.env.SEC_TEST_CLOUD_KEY = "AKIA-should-not-leak";
  try {
    assert.throws(() => interpolateVariables("{{secret:SEC_TEST_CLOUD_KEY}}", ctx, () => {}), /ELECTRON_MCP_/);
    assert.throws(() => interpolateVariables("Bearer {{secret:SEC_TEST_CLOUD_KEY}}", ctx, () => {}), /ELECTRON_MCP_/);
    assert.throws(() => resolveSecretPlaceholders("{{secret:SEC_TEST_CLOUD_KEY}}"), /ELECTRON_MCP_/);
  } finally {
    delete process.env.SEC_TEST_CLOUD_KEY;
  }
});

test("ELECTRON_MCP_* variables still resolve, and secrets are reported for redaction", () => {
  process.env.ELECTRON_MCP_SECRET_SEC_TEST = "s3cret";
  process.env.ELECTRON_MCP_SEC_TEST_HOST = "api.internal";
  try {
    const seen = [];
    assert.equal(interpolateVariables("{{secret:ELECTRON_MCP_SECRET_SEC_TEST}}", ctx, (s) => seen.push(s)), "s3cret");
    assert.equal(interpolateVariables("https://{{env.ELECTRON_MCP_SEC_TEST_HOST}}/x", ctx), "https://api.internal/x");
    assert.deepEqual(seen, ["s3cret"]);
    assert.deepEqual(resolveSecretPlaceholders("t={{secret:ELECTRON_MCP_SECRET_SEC_TEST}}"), {
      resolved: "t=s3cret",
      masked: "t=[REDACTED]",
    });
  } finally {
    delete process.env.ELECTRON_MCP_SECRET_SEC_TEST;
    delete process.env.ELECTRON_MCP_SEC_TEST_HOST;
  }
});

// set_file_input, load_storage_state and run_script read files through this guard too,
// so a steered agent could otherwise hand these to a page.
for (const rel of [".git-credentials", ".npmrc", ".netrc", "_netrc", ".pypirc", ".config/gh/hosts.yml", ".config/git/credentials"]) {
  test(`path guard refuses ~/${rel}`, () => {
    assert.throws(() => validateOutputPath(path.join(os.homedir(), rel)), /sensitive location/);
  });
}

test("path guard still allows ordinary files in the home folder", () => {
  assert.doesNotThrow(() => validateOutputPath(path.join(os.homedir(), "electronjs-desktop-mcp-tool-out", "shot.png")));
  assert.doesNotThrow(() => validateOutputPath(path.join(os.homedir(), ".npmrc-notes.txt")));
});

// A page can eval code ending in `//# sourceURL=file:///...` so its stack frame claims a local
// path, then ship an inline source map whose `sources` names any file on disk.
function fixture() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "emcp-sec-"));
  fs.writeFileSync(path.join(dir, "secret.txt"), "TOP-SECRET-LINE\n");
  const map = { version: 3, sources: ["secret.txt"], mappings: "AAAA" }; // no sourcesContent
  const code = "throw new Error('x')\n//# sourceMappingURL=data:application/json;base64," +
    Buffer.from(JSON.stringify(map)).toString("base64");
  return { dir, code };
}

test("resolveSourceMapping does not read local files for a spoofed file:// frame", () => {
  const { dir, code } = fixture();
  try {
    fs.writeFileSync(path.join(dir, "app.js"), "// the real app.js, not the code that threw\n");
    const res = resolveSourceMapping(code, pathToFileURL(path.join(dir, "app.js")).href, 0, 0, 2);
    assert.ok(!res?.snippet?.includes("TOP-SECRET-LINE"), `leaked file content: ${res?.snippet}`);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("resolveSourceMapping does not read local files when the frame's file does not exist", () => {
  const { dir, code } = fixture();
  try {
    const res = resolveSourceMapping(code, pathToFileURL(path.join(dir, "missing.js")).href, 0, 0, 2);
    assert.ok(!res?.snippet?.includes("TOP-SECRET-LINE"), `leaked file content: ${res?.snippet}`);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("resolveSourceMapping still reads sources next to a genuine local script", () => {
  const { dir, code } = fixture();
  try {
    fs.writeFileSync(path.join(dir, "app.js"), code); // on-disk file is exactly the code that ran
    const res = resolveSourceMapping(code, pathToFileURL(path.join(dir, "app.js")).href, 0, 0, 2);
    assert.ok(res?.snippet?.includes("TOP-SECRET-LINE"), "genuine local source map should resolve");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("run_script if/expect.js predicates cannot reach the server process", () => {
  process.env.SEC_TEST_VM_KEY = "AKIA-vm-should-not-leak";
  try {
    const leaks = [
      "(() => { throw new Error(process.env.SEC_TEST_VM_KEY) })()",
      "(() => { throw new Error(result.constructor.constructor('return process')().env.SEC_TEST_VM_KEY) })()",
      "(() => { throw new Error(this.constructor.constructor('return process')().env.SEC_TEST_VM_KEY) })()",
    ];
    for (const js of leaks) {
      const r = evaluateExpectation({ js }, { a: 1 }, false);
      assert.equal(r.pass, false);
      assert.ok(!r.error.includes("AKIA-vm"), `leaked: ${r.error}`);
    }
    assert.equal(evaluateCondition("typeof process !== 'undefined'", { vars: {}, steps: [] }), false);
    assert.equal(evaluateCondition("vars.constructor.constructor('return typeof process')() !== 'undefined'", { vars: {}, steps: [] }), false);
    assert.equal(evaluateCondition("(() => { while (true) {} })()", { vars: {}, steps: [] }), false, "a runaway predicate times out");
  } finally {
    delete process.env.SEC_TEST_VM_KEY;
  }
});

test("run_script report masks secrets it resolved into step args and vars", async () => {
  process.env.ELECTRON_MCP_SEC_TEST_SCRIPT = "pw-sec-test-77";
  try {
    const server = {
      _registeredTools: {
        echo: { callback: async (args) => ({ content: [{ type: "text", text: JSON.stringify({ got: args.v }) }] }) },
      },
    };
    const report = await runScriptEngine(server, {
      script: [{ tool: "echo", args: { v: "Bearer {{secret:ELECTRON_MCP_SEC_TEST_SCRIPT}}" }, assign: "out" }],
      captureFailureArtifacts: false,
    });
    assert.equal(report.success, true);
    const text = JSON.stringify(report);
    assert.ok(!text.includes("pw-sec-test-77"), `leaked: ${text}`);
    assert.equal(report.timeline[0].args.v, "Bearer [REDACTED]");
  } finally {
    delete process.env.ELECTRON_MCP_SEC_TEST_SCRIPT;
  }
});

// resolve_stack frames are tool arguments: a file:// frame must not read credential files.
test("resolve_stack frame files go through the path guard", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "emcp-sec-"));
  try {
    fs.writeFileSync(path.join(dir, "app.js"), "line0");
    assert.equal(readFrameFile(pathToFileURL(path.join(dir, "app.js")).href), "line0");
    assert.equal(readFrameFile(pathToFileURL(path.join(os.homedir(), ".ssh", "id_rsa")).href), undefined);
    assert.equal(readFrameFile(pathToFileURL(path.join(os.homedir(), ".npmrc")).href), undefined);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// evaluate_main, ipc_invoke and mock_electron_api run code in the app's main process.
test("apps the server starts do not inherit ELECTRON_MCP_* variables", () => {
  const env = appEnv({
    ELECTRON_MCP_SECRET_APP: "s3cret",
    electron_mcp_lower: "s3cret",
    ELECTRON_MCP_NO_SANDBOX: "1",
    PATH: "/bin",
    ELECTRON_PATH: "/opt/electron",
  });
  assert.deepEqual(env, { PATH: "/bin", ELECTRON_PATH: "/opt/electron" });
});

// electron_security_audit reads the exe path the app under audit reports.
test("electron_security_audit reads the fuse flags only from paths the guard allows", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "emcp-sec-"));
  const other = fs.mkdtempSync(path.join(os.tmpdir(), "emcp-sec-"));
  try {
    const exe = path.join(dir, "app.exe");
    fs.writeFileSync(exe, Buffer.concat([Buffer.from("MZ--dL7pKGdnNz796PbbjQW5vHjj"), Buffer.from("r1r1r1")]));
    assert.equal(readFuses(exe).status, "fused");
    assert.equal(readFuses(path.join(dir, "missing.exe")).status, "unfused-or-dev");
    assert.equal(readFuses(undefined).status, "unfused-or-dev");
    process.env.ELECTRON_MCP_OUTPUT_ROOTS = other;
    const refused = readFuses(exe);
    assert.equal(refused.status, "unchecked");
    assert.match(refused.reason, /Path guard refused/);
    assert.equal(readFuses(path.join(os.homedir(), ".npmrc")).status, "unchecked");
  } finally {
    delete process.env.ELECTRON_MCP_OUTPUT_ROOTS;
    fs.rmSync(dir, { recursive: true, force: true });
    fs.rmSync(other, { recursive: true, force: true });
  }
});

// A secret typed with {{secret:X}} can come back through the app's own output.
function proc() {
  const p = createProcessRecord({
    id: "p-mask",
    name: "t",
    status: "running",
    attached: false,
    startTime: new Date(0),
    appPath: "/tmp/app",
  });
  p.redactedSecrets.add("pw-mask-91");
  p.logs.push("login with pw-mask-91\n");
  p.consoleMessages.push({ timestamp: "t", targetId: "x", level: "error", text: "bad pw-mask-91", source: "console" });
  p.ipcEntries.push({ timestamp: "t", direction: "renderer->main", channel: "login", argsPreview: '["pw-mask-91"]' });
  return p;
}

test("electron://logs and electron://console resources mask resolved secrets", () => {
  const p = proc();
  assert.equal(logsResourceText(p), "login with [REDACTED]\n");
  assert.ok(!consoleResourceText(p).includes("pw-mask-91"));
  assert.ok(consoleResourceText(p).includes("bad [REDACTED]"));
});

test("get_ipc_log and ipc_schema_inference mask resolved secrets", async () => {
  const p = proc();
  const log = await getIpcLog(p, { refreshFromMain: false });
  assert.ok(!JSON.stringify(log).includes("pw-mask-91"), JSON.stringify(log));
  const inferred = await inferIpcSchemas(p, { refreshFromMain: false });
  assert.ok(!JSON.stringify(inferred).includes("pw-mask-91"), JSON.stringify(inferred));
  assert.equal(inferred.channels.login.sampleArgs[0], "[REDACTED]");
});

test("repro_bundle masks resolved secrets in its text files", () => {
  const files = redactZipEntries(
    [
      { name: "a.log", content: "x pw-mask-91 y" },
      { name: "s.png", content: Buffer.from("pw-mask-91") },
    ],
    new Set(["pw-mask-91"]),
  );
  assert.equal(files[0].content, "x [REDACTED] y");
  assert.equal(files[1].content.toString(), "pw-mask-91");
});
