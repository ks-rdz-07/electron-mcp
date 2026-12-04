# electronjs-desktop-mcp-tool (Rust port)

Status: **stage 4**. This crate ports part of the Node server to Rust:

- the 18 `electron_*` knowledge tools, which analyze or generate code from
  their arguments;
- 87 runtime tools that launch, attach to and drive Electron apps over the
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
  - `run_script`;
- the `electron://server` resource.

Every page tool of the Node server is ported except `repro_bundle`, which
needs main-process tools, and so is every network and profiling tool. The
main-process, IPC and desktop tools are not ported yet, so for normal use install the npm package
as the main README describes.

The binary speaks MCP over stdio, like the Node server, and sends the same
tool names, input schemas and output text. Known differences:

- Server instructions cover the knowledge tools only, until every runtime
  tool is ported.
- `doctor` and `electron://server` have no `node` field: the binary does not
  run on Node.
- `run_script` evaluates `if` and `expect.js` predicates in the app's page,
  as there is no JavaScript engine in the binary. With no running app a
  predicate is false and `expect.js` fails. Steps can call only the tools
  this build has; others fail as not registered.
- Validation errors share the Node prefix but word the detail differently.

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
and every runtime tool in the cases that need no running app. It needs Node
and the committed `dist/index.js`; without them it is skipped, unless
`REQUIRE_PARITY=1` is set (CI sets it). The expected differences are listed
at the top of that file.

`tests/e2e.rs` drives `test/fixtures/minimal-electron-app` through the
ported runtime tools: refs from `snapshot`, `fill_form`, `select_option`, a
cookie and storage round trip, `handle_dialog`, `assert_ui` and a short
`run_script` among them. It needs the Electron binary
(`npm ci && node node_modules/electron/install.js` at the repo root); without
it the test is skipped, unless `REQUIRE_E2E=1` is set (CI sets it). On Linux
run it under a display: `xvfb-run -a cargo test`.

`tools.json` (knowledge) and `runtime-tools.json` hold the tool definitions as
the Node server lists them. If a Node tool's schema or description changes,
update it there and the parity test will confirm the match.
