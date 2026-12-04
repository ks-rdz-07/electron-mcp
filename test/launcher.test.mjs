import assert from "node:assert/strict";
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, before, describe, it } from "node:test";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const scope = "@radaztech";
const name = "electronjs-desktop-mcp-tool";
const exe = process.platform === "win32" ? `${name}.exe` : name;
let tmp, launcher, platformDir;

// A temp install: main package (launcher + a stub dist/index.js) and, optionally, a platform package
// whose "binary" is a copy of node, so `node script.js ...` plays the role of the Rust server.
before(() => {
  tmp = mkdtempSync(path.join(tmpdir(), "launcher-test-"));
  const main = path.join(tmp, "node_modules", scope, name);
  mkdirSync(path.join(main, "bin"), { recursive: true });
  mkdirSync(path.join(main, "dist"));
  cpSync(path.join(root, "bin", "launcher.js"), path.join(main, "bin", "launcher.js"));
  writeFileSync(path.join(main, "package.json"), '{"type":"module"}');
  writeFileSync(path.join(main, "dist", "index.js"), 'console.log("node-server " + process.argv.slice(2).join(" "));');
  launcher = path.join(main, "bin", "launcher.js");
  platformDir = path.join(tmp, "node_modules", scope, `${name}-${process.platform}-${process.arch}`);
  writeFileSync(path.join(tmp, "binary.js"), 'console.log("rust-binary " + process.argv.slice(2).join(" ")); if (process.argv[2] === "exit") process.exit(Number(process.argv[3]));');
});
after(() => rmSync(tmp, { recursive: true, force: true })); // temp folder created by this test

const installPlatform = () => {
  mkdirSync(path.join(platformDir, "bin"), { recursive: true });
  writeFileSync(path.join(platformDir, "package.json"), "{}");
  copyFileSync(process.execPath, path.join(platformDir, "bin", exe));
};
const run = (args, env = {}) => spawnSync(process.execPath, [launcher, ...args], { encoding: "utf8", env: { ...process.env, ELECTRON_MCP_USE_NODE: "", ...env } });

describe("launcher", () => {
  it("falls back to the Node server (and warns on stderr only) when no platform package is installed", () => {
    const r = run(["--version"]);
    assert.equal(r.stdout.trim(), "node-server --version");
    assert.match(r.stderr, /using the Node server/);
    assert.equal(r.status, 0);
  });

  it("runs the platform binary and forwards args and the exit code", () => {
    installPlatform();
    const bin = path.join(tmp, "binary.js");
    const ok = run([bin, "--help"]);
    assert.equal(ok.stdout.trim(), "rust-binary --help");
    assert.equal(ok.stderr, "");
    const bad = run([bin, "exit", "7"]);
    assert.equal(bad.status, 7);
    assert.equal(bad.stdout.trim(), "rust-binary exit 7");
  });

  it("ELECTRON_MCP_USE_NODE=1 forces the Node server silently", () => {
    const r = run(["--help"], { ELECTRON_MCP_USE_NODE: "1" });
    assert.equal(r.stdout.trim(), "node-server --help");
    assert.equal(r.stderr, "");
  });
});
