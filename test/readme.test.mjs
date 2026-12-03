import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const readme = readFileSync(path.join(root, "README.md"), "utf8");
const pkg = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));
const spec = pkg.name;

const blocks = (lang) => [...readme.matchAll(new RegExp("```" + lang + "\\n([\\s\\S]*?)```", "g"))].map((m) => m[1]);

describe("README install instructions", () => {
  it("installs from the npm package name, never from a GitHub spec", () => {
    assert.ok(readme.split(`npx -y ${spec}`).length > 5, "expected npx installs of the package name");
    assert.doesNotMatch(readme, /github:ks-rdz-07/, "use the npm package, not github:");
  });

  it("any pinned version matches package.json", () => {
    for (const [, v] of readme.matchAll(/electronjs-desktop-mcp-tool@(\d+\.\d+\.\d+)/g)) assert.equal(v, pkg.version, "stale version pin");
  });

  it("Cursor install link decodes to the npx command", () => {
    const b64 = readme.match(/cursor\.com\/en\/install-mcp\?name=electronjs-desktop-mcp-tool&config=([A-Za-z0-9+/=]+)/)?.[1];
    assert.ok(b64, "Cursor install link missing");
    assert.deepEqual(JSON.parse(Buffer.from(b64, "base64").toString("utf8")), { command: "npx", args: ["-y", spec] });
  });

  it("VS Code install links decode to the npx command", () => {
    const links = [...readme.matchAll(/vscode\.dev\/redirect\/mcp\/install\?([^)\s]+)/g)].map((m) => new URLSearchParams(m[1]));
    assert.ok(links.length > 0, "VS Code install link missing");
    for (const q of links) {
      assert.equal(q.get("name"), "electronjs-desktop-mcp-tool");
      assert.deepEqual(JSON.parse(q.get("config")), { command: "npx", args: ["-y", spec] });
    }
  });

  it("every JSON snippet parses", () => {
    const json = blocks("json");
    assert.ok(json.length >= 5);
    for (const b of json) assert.doesNotThrow(() => JSON.parse(b), b);
  });

  it("TOML and YAML snippets use the pinned spec", () => {
    for (const b of [...blocks("toml"), ...blocks("yaml")]) assert.ok(b.includes(`"${spec}"`), b);
  });

  it("relative links point at files that exist", () => {
    const targets = [...readme.matchAll(/\]\(((?!https?:|#|mailto:)[^)#\s]+)/g)].map((m) => m[1]);
    assert.ok(targets.length > 0);
    for (const t of targets) assert.ok(existsSync(path.join(root, t)), `broken link: ${t}`);
  });

  it("table of contents anchors match headings", () => {
    const slug = (h) => h.toLowerCase().replace(/[^\w\s-]/g, "").trim().replace(/\s+/g, "-");
    const anchors = new Set([...readme.matchAll(/^##+ (.+)$/gm)].map((m) => slug(m[1])));
    for (const [, a] of readme.matchAll(/\]\(#([\w-]+)\)/g)) assert.ok(anchors.has(a), `dead anchor #${a}`);
  });
});

describe("public repo files", () => {
  for (const f of ["LICENSE", "THIRD_PARTY_LICENSES", "SECURITY.md", "CONTRIBUTING.md", "CODE_OF_CONDUCT.md", "CHANGELOG.md", ".github/PULL_REQUEST_TEMPLATE.md"]) {
    it(`${f} exists`, () => assert.ok(existsSync(path.join(root, f))));
  }

  it("every file listed in package.json files exists", () => {
    for (const f of pkg.files) assert.ok(existsSync(path.join(root, f)), f);
  });
});
