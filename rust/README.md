# electronjs-desktop-mcp-tool (Rust port)

Status: **stage 2**. This crate ports part of the Node server to Rust:

- the 18 `electron_*` knowledge tools, which analyze or generate code from
  their arguments;
- 23 runtime tools that launch, attach to and drive Electron apps over the
  Chrome DevTools Protocol:
  - lifecycle: `start_app`, `attach`, `attach_by_pid`, `find_apps`,
    `discover_apps`, `stop_app`, `list_apps`, `diagnose`, `doctor`;
  - page: `list_targets`, `evaluate`, `screenshot`, `save_screenshot`,
    `get_console_messages`, `page_info`, `get_dom`, `query_selector`,
    `reload`, `navigate`, `wait_for`, `click`, `type_text`, `press_key`;
- the `electron://server` resource.

The other runtime tools are not ported yet, so for normal use install the npm
package as the main README describes.

The binary speaks MCP over stdio, like the Node server, and sends the same
tool names, input schemas and output text. Known differences:

- Server instructions cover the knowledge tools only, until every runtime
  tool is ported.
- `doctor` and `electron://server` have no `node` field: the binary does not
  run on Node.
- `click` and `type_text` with `ref` return an error: refs come from the
  accessibility snapshot, which is not ported yet. Use `selector`.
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

`tests/e2e.rs` drives `test/fixtures/minimal-electron-app` through every
ported runtime tool. It needs the Electron binary
(`npm ci && node node_modules/electron/install.js` at the repo root); without
it the test is skipped, unless `REQUIRE_E2E=1` is set (CI sets it). On Linux
run it under a display: `xvfb-run -a cargo test`.

`tools.json` (knowledge) and `runtime-tools.json` hold the tool definitions as
the Node server lists them. If a Node tool's schema or description changes,
update it there and the parity test will confirm the match.
