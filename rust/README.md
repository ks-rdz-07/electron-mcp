# electronjs-desktop-mcp-tool (Rust port)

Status: **stage 5**, the last. This crate ports the whole Node server to Rust:

- the 18 `electron_*` knowledge tools, which analyze or generate code from
  their arguments;
- 111 runtime tools that launch, attach to and drive Electron apps over the
  Chrome DevTools Protocol:
  - lifecycle: `start_app`, `attach`, `attach_by_pid`, `find_apps`,
    `discover_apps`, `stop_app`, `list_apps`, `diagnose`, `doctor`;
  - page: `get_logs`, `get_console_messages`, `list_targets`, `evaluate`,
    `screenshot`, `save_screenshot`, `get_dom`, `query_selector`, `reload`,
    `pause`, `resume`, `cdp_command`, `page_info`, `navigate`, `wait_for`,
    `click`, `hover`, `scroll`, `drag`, `type_text`, `press_key`,
    `set_console_live`, `get_cookies`, `set_cookie`, `delete_cookie`,
    `get_storage`, `set_storage`, `clear_buffers`, `snapshot`, `vision`,
    `highlight`, `click_ax`, `type_ax`, `handle_dialog`, `assert_ui`,
    `select_option`, `act_and_verify`, `triage`, `save_storage_state`,
    `load_storage_state`, `fill_form`, `responsive_theme_matrix`;
  - network: `get_network_log`, `get_response_body`, `block_urls`,
    `set_extra_headers`, `network_stub`, `clear_network_stubs`,
    `wait_network_idle`, `export_har`, `emulate_network`, `get_downloads`,
    `network_failure_report`, `offline_resilience_check`;
  - profiling and debugging: `start_tracing`, `stop_tracing`,
    `get_performance_metrics`, `start_cpu_profile`, `stop_cpu_profile`,
    `heap_snapshot`, `diff_screenshot`, `get_audit_issues`,
    `start_coverage`, `stop_coverage`, `set_file_input`, `emulate`,
    `start_screencast`, `stop_screencast`, `set_breakpoint`,
    `remove_breakpoint`, `resolve_stack`, `perf_audit`, `capture_mhtml`,
    `virtual_clock`, `print_pdf`, `perf_snapshot`, `leak_check`;
  - main process, IPC and desktop: `evaluate_main`, `main_state`,
    `ipc_tap`, `get_ipc_log`, `ipc_invoke`, `ipc_schema_inference`,
    `ipc_fuzz_and_verify`, `webcontents_topology`, `get_process_health`,
    `electron_security_audit`, `mock_electron_api`, `get_mock_calls`,
    `restore_electron_mocks`, `get_application_menu`, `click_menu_item`,
    `trigger_shortcut`, `open_deep_link`, `focus_window`,
    `get_clipboard`, `set_clipboard`, `set_permission`,
    `set_window_bounds`, `find_installed_apps`, `repro_bundle`;
  - `run_script`, which can call every one of them;
- the six prompts and the resources (`electron://server`, `info`,
  `targets`, `artifacts` and the `process`, `logs`, `console`, `cdp` and
  `artifact` templates).

`tools/list`, `prompts/list` and `resources/list` are the same as the Node
server's, so the binary can replace it.

The binary speaks MCP over stdio, like the Node server, and sends the same
tool names, input schemas and output text. Known differences:

- `repro_bundle` writes a stored (uncompressed) zip, and its report has no
  Node.js version line.
- `find_installed_apps` sorts by lowercase name, Node by ICU collation.
- A prompt argument that is not a string is refused with a shorter message.
- `ipc_schema_inference` lists channels in first-seen order; Node moves
  integer-like channel names first, as JavaScript objects do.
- `doctor` and `electron://server` have no `node` field: the binary does not
  run on Node.
- `run_script` evaluates `if` and `expect.js` predicates in the app's page,
  as there is no JavaScript engine in the binary. With no running app a
  predicate is false and `expect.js` fails.
- Validation errors share the Node prefix but word the detail differently.

## Shipping through npm

The npm package `@radaztech/electronjs-desktop-mcp-tool` runs this binary when it can. `bin/launcher.js` looks up `@radaztech/electronjs-desktop-mcp-tool-<platform>-<arch>` (an optional dependency, one per win32/darwin/linux and x64/arm64), runs its `bin/electronjs-desktop-mcp-tool` with inherited stdio, forwards signals and the exit code, and otherwise runs the Node server. Linux builds are static musl, so they run on any distro. Release tags build all six, see "Releasing" in [CONTRIBUTING.md](../CONTRIBUTING.md), which also lists the one-time first publish and the `NPM_TOKEN` secret.

`rust/Cargo.toml` carries the same version as `package.json`; `npm run sync-version` keeps them aligned and `test/versions.test.mjs` checks it.

Check a binary by hand: `node scripts/smoke-binary.mjs ./target/release/electronjs-desktop-mcp-tool` (initialize, then `tools/list` must return 129 tools).

## Build

```sh
cd rust
cargo build --release
./target/release/electronjs-desktop-mcp-tool --version
```

## Test

```sh
cd rust
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/parity.rs` starts `node ../dist/index.js` and the Rust binary side by
side and requires identical schemas and output text: every knowledge tool,
every runtime tool in the cases that need no running app, the handshake and
instructions, prompts, and resources. It needs Node
and the committed `dist/index.js`; without them it is skipped, unless
`REQUIRE_PARITY=1` is set (CI sets it). The expected differences are listed
at the top of that file.

`tests/e2e.rs` drives `test/fixtures/minimal-electron-app` through the
ported page tools: refs from `snapshot`, `fill_form`, `select_option`, a
cookie and storage round trip, `handle_dialog`, `assert_ui` and a short
`run_script` among them. It needs the Electron binary
(`npm ci && node node_modules/electron/install.js` at the repo root); without
it the tests are skipped, unless `REQUIRE_E2E=1` is set (CI sets it). On Linux
run it under a display: `xvfb-run -a cargo test`. A second test starts the app
with `inspectMain` and drives the main-process tools, `repro_bundle`, the
prompts and the resources.

`tools.json` (knowledge) and `runtime-tools.json` hold the tool definitions as
the Node server lists them. If a Node tool's schema or description changes,
update it there and the parity test will confirm the match.
