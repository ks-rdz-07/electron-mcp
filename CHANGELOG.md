# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, issue and pull request templates, Dependabot, CodeQL and OpenSSF Scorecard workflows.
- README: setup commands for all common MCP clients.
- `test/readme.test.mjs`: fails when README install pins, the Cursor / VS Code install links or config snippets drift from `package.json`, or when a linked file or anchor is missing.

### Security

- **Breaking:** `{{secret:NAME}}` and `{{env.NAME}}` in tool arguments (`run_script`, `type_text`, `fill_form`) only read `ELECTRON_MCP_*` environment variables. Before, they read any variable of the server process, so an agent steered by a hostile page could send the client's API keys or cloud credentials to the app or a URL. Rename variables such as `API_TOKEN` to `ELECTRON_MCP_API_TOKEN`.
- `resolve_stack` / `triage` read source maps and original sources from disk only when the file at the frame's `file://` path is the script that actually ran. A page could claim any local path with `//# sourceURL=` and an inline source map, and have lines of any file returned to the agent.
- The path guard also refuses `~/.git-credentials`, `~/.config/git/credentials`, `~/.config/gh`, `~/.npmrc`, `~/.netrc`, `~/_netrc` and `~/.pypirc`, for writes and for the files `set_file_input`, `load_storage_state` and `run_script` read.

### Changed

- Third-party license notices are collected in `THIRD_PARTY_LICENSES`.
- Test files renamed to `test/server.test.mjs` and `test/smoke.mjs`.
- CI runs with a read-only `GITHUB_TOKEN`, runs `npm audit --audit-level=high`, cancels superseded runs, and creates the GitHub release for a `v*` tag after all tests pass.
- Dependabot opens npm security updates only (the bundle must be rebuilt by hand).

## [1.0.0] - 2026-12-03

First release.

### Added

- One stdio MCP server with 129 tools: 111 runtime tools that drive and inspect running Electron apps over the Chrome DevTools Protocol, and 18 `electron_*` knowledge and audit tools.
- One bin, `electron-mcp`, bundled with esbuild into `dist/index.js` with no runtime dependencies. `--version` and `--help` are supported; an unknown argument exits 1 instead of waiting on stdin.
- MCP SDK 1.32 and zod 4.

### Fixed

- No `postinstall` or other install scripts. Electron is optional and never downloaded at install time.
- `run_script` looks tool handlers up under the MCP SDK 1.32 field name, so steps no longer fail with "not registered".
- `get_clipboard` / `set_clipboard` work on Electron 45 (async `ClipboardItem` API) and on older versions.
- `start_app` looks for the `electron` package in the target app's `node_modules` first, and runs Electron's lazy binary download with its output on stderr so it cannot corrupt the JSON-RPC stream on stdout.
- `doctor` no longer triggers an Electron download while checking for the binary.
- Windows: Git Bash style paths (`/c/x`) are converted to drive paths; blocked output roots use `SystemRoot`, `ProgramFiles`, `ProgramFiles(x86)` and `ProgramData`; `isPathInside` no longer treats a child named `..x` as outside its root.
- Tool annotations go through the SDK's `registerTool`.
- Test fixture: `backgroundThrottling: false` so the hidden test window keeps painting under Electron 45.

[Unreleased]: https://github.com/ks-rdz-07/electron-mcp/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/ks-rdz-07/electron-mcp/releases/tag/v1.0.0
