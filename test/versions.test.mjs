import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { cargoVersion, platforms, root } from "../scripts/sync-version.mjs";

const read = (f) => readFileSync(path.join(root, f), "utf8");
const pkg = JSON.parse(read("package.json"));

describe("versions stay in sync (fix with: npm run sync-version)", () => {
  it("optionalDependencies pin every platform package to the package version", () => {
    assert.deepEqual(pkg.optionalDependencies, Object.fromEntries(platforms.map((p) => [`${pkg.name}-${p}`, pkg.version])));
  });

  for (const p of platforms) {
    it(`npm/${p}/package.json matches`, () => {
      const t = JSON.parse(read(`npm/${p}/package.json`));
      const [os, cpu] = p.split("-");
      assert.equal(t.name, `${pkg.name}-${p}`);
      assert.equal(t.version, pkg.version);
      assert.deepEqual([t.os, t.cpu], [[os], [cpu]]);
      assert.equal(t.license, pkg.license);
      assert.deepEqual(t.repository, pkg.repository);
    });
  }

  it("rust/Cargo.toml and the lockfiles match", () => {
    assert.equal(cargoVersion(read("rust/Cargo.toml")), pkg.version);
    assert.match(read("rust/Cargo.lock"), new RegExp(`name = "electronjs-desktop-mcp-tool"\nversion = "${pkg.version}"`));
    assert.equal(JSON.parse(read("package-lock.json")).version, pkg.version);
  });
});
