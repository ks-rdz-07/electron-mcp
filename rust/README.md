# electronjs-desktop-mcp-tool (Rust port)

Status: **stage 1**. This crate is a Rust port of the Node server's
knowledge tools only: the 18 `electron_*` tools that analyze or generate
code from their arguments. The runtime tools (launching, attaching to and
driving Electron apps) are not ported yet, so for normal use install the npm
package as the main README describes.

The binary speaks MCP over stdio, like the Node server, and sends the same
tool names, input schemas, output text and instructions.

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
side and requires identical schemas and output text for every knowledge tool.
It needs Node and the committed `dist/index.js`; without them it is skipped,
unless `REQUIRE_PARITY=1` is set (CI sets it). The few expected differences are
listed at the top of that file.

`tools.json` holds the tool definitions as the Node server lists them. If a
Node tool's schema or description changes, update it there and the parity test
will confirm the match.
