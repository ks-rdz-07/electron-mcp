import { build } from "esbuild";
import { readFileSync } from "node:fs";

const pkg = JSON.parse(readFileSync("package.json", "utf-8"));

await build({
  entryPoints: ["src/index.ts"],
  bundle: true,
  platform: "node",
  target: "node20",
  format: "esm",
  outfile: "dist/index.js",
  define: { __VERSION__: JSON.stringify(pkg.version) },
  // ws loads these native speedups only if present; they are optional.
  external: ["bufferutil", "utf-8-validate", "electron"],
  // CJS deps (chrome-remote-interface, ws) call require() at runtime inside the ESM bundle.
  banner: { js: "import { createRequire as __cr } from 'node:module'; const require = __cr(import.meta.url);" },
  legalComments: "eof",
  minify: false,
});
