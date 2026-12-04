// Copies package.json's version into the platform package templates, optionalDependencies, lockfiles and rust/Cargo.toml.
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const platforms = ["win32-x64", "win32-arm64", "darwin-x64", "darwin-arm64", "linux-x64", "linux-arm64"];
const read = (f) => readFileSync(path.join(root, f), "utf8");
const readJson = (f) => JSON.parse(read(f));
export const cargoVersion = (toml) => toml.match(/^version = "([^"]+)"/m)?.[1];

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const pkg = readJson("package.json");
  const v = pkg.version;
  pkg.optionalDependencies = Object.fromEntries(platforms.map((p) => [`${pkg.name}-${p}`, v]));
  writeFileSync(path.join(root, "package.json"), JSON.stringify(pkg, null, 2) + "\n");
  for (const p of platforms) {
    const f = `npm/${p}/package.json`;
    writeFileSync(path.join(root, f), JSON.stringify({ ...readJson(f), version: v }, null, 2) + "\n");
  }
  const lock = readJson("package-lock.json");
  lock.version = lock.packages[""].version = v;
  lock.packages[""].optionalDependencies = pkg.optionalDependencies;
  lock.packages[""].bin = pkg.bin;
  // Entries without resolved/integrity: npm ci looks them up by name, and an unpublished optional package is skipped.
  // shortcut: no integrity hashes, replace with `npm install --package-lock-only` once the packages are published.
  for (const p of platforms) {
    const [os, cpu] = p.split("-");
    lock.packages[`node_modules/${pkg.name}-${p}`] = { version: v, optional: true, license: pkg.license, os: [os], cpu: [cpu] };
  }
  writeFileSync(path.join(root, "package-lock.json"), JSON.stringify(lock, null, 2) + "\n");
  writeFileSync(path.join(root, "rust/Cargo.lock"), read("rust/Cargo.lock").replace(/(name = "electronjs-desktop-mcp-tool"\nversion = )"[^"]+"/, `$1"${v}"`));
  writeFileSync(path.join(root, "rust/Cargo.toml"), read("rust/Cargo.toml").replace(/^version = "[^"]+"/m, `version = "${v}"`));
  console.log(`synced to ${v}`);
}
