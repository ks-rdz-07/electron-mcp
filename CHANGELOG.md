# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.1.0] - 2026-12-04

### Changed

- The npm package now ships the Rust server as prebuilt per-platform packages (`@radaztech/electronjs-desktop-mcp-tool-<platform>-<arch>`, optional dependencies, no install scripts). The `electronjs-desktop-mcp-tool` command is a small launcher that runs the matching binary and falls back to the bundled Node server (`dist/index.js`) when none is installed or `ELECTRON_MCP_USE_NODE=1` is set. Release tags build the binaries for six targets, attach them to the GitHub release and publish the packages when an `NPM_TOKEN` secret exists.

### Fixed

- `stop_app` could hang for 30 seconds per open DevTools connection (minutes with several pages or workers) when the app had stopped responding, because it waited for each socket to close, one at a time, before killing the app. It now kills an app it started first, and gives each socket at most 1 second, closing them in parallel. On Windows it also kills the whole process tree at once, so renderer and GPU processes are no longer left running after the main process exits.

## [1.0.5] - 2026-12-04

### Added

- Rust port, stage 3: every page tool except `repro_bundle` (`get_logs`, `pause`, `resume`, `cdp_command`, `hover`, `scroll`, `drag`, `set_console_live`, the cookie and storage tools, `clear_buffers`, `snapshot`, `vision`, `highlight`, `click_ax`, `type_ax`, `handle_dialog`, `assert_ui`, `select_option`, `act_and_verify`, `triage`, `save_storage_state`, `load_storage_state`, `fill_form`, `responsive_theme_matrix`), accessibility refs for `click` and `type_text`, `{{secret:...}}` resolution and masking, and `run_script`. Parity and end-to-end tests cover the new tools.
- Rust port, stage 4: the network tools (`get_network_log`, `get_response_body`, `block_urls`, `set_extra_headers`, `network_stub`, `clear_network_stubs`, `wait_network_idle`, `export_har`, `emulate_network`, `get_downloads`, `network_failure_report`, `offline_resilience_check`) and the profiling and debugging tools (`start_tracing`, `stop_tracing`, `get_performance_metrics`, `start_cpu_profile`, `stop_cpu_profile`, `heap_snapshot`, `diff_screenshot`, `get_audit_issues`, `start_coverage`, `stop_coverage`, `set_file_input`, `emulate`, `start_screencast`, `stop_screencast`, `set_breakpoint`, `remove_breakpoint`, `resolve_stack`, `perf_audit`, `capture_mhtml`, `virtual_clock`, `print_pdf`, `perf_snapshot`, `leak_check`). Parity and end-to-end tests cover the new tools.
- Rust port, stage 5: the main-process, IPC and desktop tools (`evaluate_main`, `main_state`, `ipc_tap`, `get_ipc_log`, `ipc_invoke`, `ipc_schema_inference`, `ipc_fuzz_and_verify`, `webcontents_topology`, `get_process_health`, `electron_security_audit`, `mock_electron_api`, `get_mock_calls`, `restore_electron_mocks`, `get_application_menu`, `click_menu_item`, `trigger_shortcut`, `open_deep_link`, `focus_window`, `get_clipboard`, `set_clipboard`, `set_permission`, `set_window_bounds`, `find_installed_apps`), `repro_bundle`, the six prompts and the resources. The Rust server now lists the same tools, prompts and resources as the Node one, and `run_script` can call all of them. The fixture app gained an `ipcMain` handler and an application menu for the end-to-end tests.

### Fixed

- `run_script` returned resolved `{{secret:...}}` values in its report (the step `args` and `vars`). The report now masks them.
- `run_script` `if` and `expect.js` predicates ran in the server process, so an expression could read any environment variable (for example by throwing it as an error message) despite the `ELECTRON_MCP_*` rule. They now run in a separate V8 context that holds only a JSON copy of the data, with a 1 second limit.
- `type_text` with `selector` typed `{{secret:...}}` placeholders literally; only the `ref` form resolved them. Both now resolve and mask them.
- `resolve_stack` read a `file://` frame's source from any path, including credential files such as `~/.npmrc`. Frame files now go through the same path guard as tool output paths.
- `perf_snapshot` passed the `targetId` to `stop_coverage` as its output path, so with a `targetId` it wrote a coverage file named after the target into the working folder.
- `fill_form` clicked the middle of the page instead of the element when a checkbox or the submit button was given as an accessibility ref.
- `start_app` passed the server's `ELECTRON_MCP_*` variables, including `{{secret:...}}` values, to the app it started, so `evaluate_main`, `ipc_invoke` or a `mock_electron_api` implementation could read them from `process.env` in the main process. They are now removed from the app's environment.
- `restore_electron_mocks` with only `module` restored every mock, not just that module's (the filter needed both `module` and `method`). `module` alone now restores that module's mocks, and `method` alone that method in every module.
- `electron_security_audit` read the executable path the app under audit reported (`app.getPath("exe")`) from any location to check the binary fuses. The path now goes through the path guard; when the guard refuses it (for example under `Program Files`, or outside `ELECTRON_MCP_OUTPUT_ROOTS`), `fuses` is `{ status: "unchecked", reason }` instead of being read.
- The `electron://logs/{id}`, `electron://console/{id}` and `electron://process/{id}` resources, `get_ipc_log`, `ipc_schema_inference` and `repro_bundle` returned resolved `{{secret:...}}` values unmasked (`get_logs` and the network tools already masked them). They now mask them, and `repro_bundle` removes the temporary MHTML and HAR files it reads back.
- `ipc_fuzz_and_verify` sent its probes (and its health checks, as did `repro_bundle` and `offline_resilience_check`) to the page target it had picked, so the script ran in the renderer and never reached the main process. It now targets the main process unless the caller gives a `targetId`. It also ignored `iterations` and `timeoutMs`; both are honoured now (default 6 vectors, 2000 ms per probe).

## [1.0.4] - 2026-12-03

### Added

- Rust port, stage 1 (`rust/`): the 18 knowledge tools over stdio, with ported tests and a parity test against the Node server. Not published yet; the npm package is unchanged.
- Rust port, stage 2: the app lifecycle tools (`start_app`, `attach`, `attach_by_pid`, `find_apps`, `discover_apps`, `stop_app`, `list_apps`, `diagnose`, `doctor`), the core page tools (`list_targets`, `evaluate`, `screenshot`, `save_screenshot`, `get_console_messages`, `page_info`, `get_dom`, `query_selector`, `reload`, `navigate`, `wait_for`, `click`, `type_text`, `press_key`) and the `electron://server` resource, with console and network monitoring over a native CDP client. The parity test covers every ported tool, and a new Rust end-to-end test drives the fixture app in CI.

### Fixed

- `wait_for` with `hidden` failed with `ReferenceError: none is not defined` whenever the element existed; the visibility check now compares strings.
- `press_key` typed every printable key twice (a `keyDown` with text, then a `char` event). It now sends the `keyDown` alone.
- Console monitoring gave up on a page whose `Runtime.enable` took longer than 5 seconds (a slow first load), so `get_console_messages` stayed empty for that page. Each monitoring step now waits up to 15 seconds.

## [1.0.3] - 2026-12-03

### Changed

- npm package is `@radaztech/electronjs-desktop-mcp-tool` (the `@ks-rdz-07` scope does not exist on npm). Install with `npx -y @radaztech/electronjs-desktop-mcp-tool`. This is the first version published to npm; 1.0.1 and 1.0.2 were GitHub releases only.

## [1.0.2] - 2026-12-03

### Changed

- Renamed to `electronjs-desktop-mcp-tool`: npm package `@ks-rdz-07/electronjs-desktop-mcp-tool`, bin `electronjs-desktop-mcp-tool`, MCP server name, log prefix and temp-file names, and the GitHub repository. Install with `npx -y @ks-rdz-07/electronjs-desktop-mcp-tool`. The `ELECTRON_MCP_*` environment variables keep their names. 1.0.1 was never published to npm.

## [1.0.1] - 2026-12-03

### Changed

- Package named `@ks-rdz-07/electron-mcp` for npm and README installs switched from `github:` to npm (not published to npm).

## [1.0.0] - 2026-12-03

First release.

### Added

- One stdio MCP server with 129 tools: 111 runtime tools that drive and inspect running Electron apps over the Chrome DevTools Protocol, and 18 `electron_*` knowledge and audit tools.
- One bin, `electron-mcp`, bundled with esbuild into `dist/index.js` with no runtime dependencies and no install scripts. Electron is optional and never downloaded at install time. `--version` and `--help` are supported; an unknown argument exits 1 instead of waiting on stdin.
- MCP SDK 1.32 and zod 4.
- Electron 45 support, including the async `ClipboardItem` API for `get_clipboard` / `set_clipboard`.
- `start_app` finds the `electron` package in the target app's own `node_modules`, and runs Electron's lazy binary download with its output on stderr so it cannot corrupt the JSON-RPC stream on stdout.
- Windows support: Git Bash style paths (`/c/x`) are converted to drive paths, and protected folders come from `SystemRoot`, `ProgramFiles`, `ProgramFiles(x86)` and `ProgramData`.
- README with setup for 20 MCP clients, `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, issue and pull request templates.
- CI on Ubuntu and Windows (Node 20 and 22) with type check, unit, smoke and end-to-end tests against a real Electron app, `npm audit`, CodeQL and OpenSSF Scorecard. A `v*` tag creates the GitHub release from this file.

### Security

- `{{secret:NAME}}` and `{{env.NAME}}` in tool arguments (`run_script`, `type_text`, `fill_form`) only read `ELECTRON_MCP_*` environment variables, so an agent steered by a hostile page cannot read the API keys or cloud credentials the server inherits from its client.
- `resolve_stack` / `triage` read source maps and original sources from disk only when the file at the frame's `file://` path is the script that actually ran, so a page cannot read local files by spoofing a path with `//# sourceURL=`.
- Tools never write to, or read from, system folders and credential stores (`.ssh`, `.aws`, `.gnupg`, `.kube`, `.docker`, `.config/gh`, `.git-credentials`, `.npmrc`, `.netrc`, `.pypirc` and others), even with no allowlist set.

[Unreleased]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/compare/v1.1.0...HEAD
[1.1.0]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.1.0
[1.0.5]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.0.5
[1.0.4]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.0.4
[1.0.3]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.0.3
[1.0.2]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.0.2
[1.0.1]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.0.1
[1.0.0]: https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/releases/tag/v1.0.0
