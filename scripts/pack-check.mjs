// Run through npm (npm run pack:check) so npm_execpath is set.
// Fails if the npm tarball is missing the launcher or the Node fallback, or ships anything unexpected.
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";

const out = execFileSync(process.execPath, [process.env.npm_execpath, "pack", "--dry-run", "--json"], { encoding: "utf8" });
const files = JSON.parse(out.slice(out.indexOf("[")))[0].files.map((f) => f.path).sort();
const want = ["CHANGELOG.md", "LICENSE", "README.md", "THIRD_PARTY_LICENSES", "bin/launcher.js", "dist/index.js", "package.json"];
assert.deepEqual(files, want, `unexpected tarball contents: ${files.join(", ")}`);
console.log(`pack ok: ${files.join(", ")}`);
