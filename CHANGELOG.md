# Changelog

## 1.0.0 - 2026-12-03

First release of the combined server.

### Combined

- One stdio MCP server with 129 tools: 111 runtime tools from electron-debug-mcp 1.15.2 (commit 46ec6d3) and 18 knowledge and audit tools from @yawlabs/electron-mcp 1.8.0 (commit f388dad). Upstream tool names are unchanged and do not clash.
- Both upstream instruction texts are sent in the initialize result.
- One bin, `electron-mcp`, bundled with esbuild into `dist/index.js` with no runtime dependencies. `--version` and `--help` are supported; an unknown argument exits 1 instead of waiting on stdin.
- MCP SDK 1.32 and zod 4. The runtime tools use zod's bundled v3 API (`zod/v3`), which the SDK accepts alongside v4 schemas.

### Fixed

- Install: no `postinstall` or other install scripts (npm `electron-debug-mcp@1.10.0` fails with `MODULE_NOT_FOUND` on a missing `scripts/ensure-electron.mjs`). Electron is optional and never downloaded at install time.
- `run_script`: tool handlers were looked up as `callback`, which MCP SDK 1.32 renamed to `handler`, so every step failed with "not registered".
- `get_clipboard` / `set_clipboard` on Electron 45: use `process.mainModule.require("electron")` when the clipboard linked binding is missing, await the async clipboard calls, and use `ClipboardItem` for images when `readImage` / `writeImage` are gone.
- `start_app` looks for the `electron` package in the target app's `node_modules` before the server's own, and runs Electron's lazy binary download with its output on stderr so it cannot corrupt the JSON-RPC stream on stdout.
- `doctor` no longer triggers an Electron download while checking for the binary.
- Windows: Git Bash style paths (`/c/x`) are converted to drive paths; blocked output roots use `SystemRoot`, `ProgramFiles`, `ProgramFiles(x86)` and `ProgramData`; `isPathInside` no longer treats a child named `..x` as outside its root.
- Tool annotations go through the SDK's `registerTool` instead of patching a private field and overriding `tools/list`.
- Test fixture: `backgroundThrottling: false` so the hidden test window keeps painting under Electron 45 and CDP screenshots do not stall.

### Removed

- YawLabs `oam` runtime launcher, release scripts and the tests tied to them.
- electron-debug-mcp `ensure-electron` / `fix-electron` scripts.
