# Notices

## Upstream projects

This package merges two open-source Electron MCP servers into one.

| Part | Upstream | Version taken | License | Copyright |
|---|---|---|---|---|
| Runtime tools (`src/runtime/`, `test/runtime/`, `test/fixtures/`) | [amafjarkasi/electron-mcp-server](https://github.com/amafjarkasi/electron-mcp-server) (npm `electron-debug-mcp`) | 1.15.2, commit 46ec6d3 | ISC | Electron Debug MCP contributors |
| Knowledge and audit tools (`src/knowledge/`) | [YawLabs/electron-mcp](https://github.com/YawLabs/electron-mcp) (npm `@yawlabs/electron-mcp`) | 1.8.0, commit f388dad | MIT | 2025-present Yaw Labs |

The full upstream license texts are in `LICENSE.electron-debug-mcp` and `LICENSE.yawlabs`.

Changes made to the upstream code are listed in `CHANGELOG.md`.

## Bundled npm packages

`dist/index.js` is a single-file bundle. It contains these packages:

| Package | Version | License |
|---|---|---|
| @modelcontextprotocol/sdk | 1.32.2 | MIT |
| ajv | 8.20.0 | MIT |
| ajv-formats | 3.0.1 | MIT |
| chrome-remote-interface | 0.33.3 | MIT |
| fast-deep-equal | 3.1.3 | MIT |
| fast-uri | 3.1.9 | BSD-3-Clause |
| json-schema-traverse | 1.0.0 | MIT |
| ws | 8.23.1 | MIT |
| zod | 4.6.7 | MIT |
| zod-to-json-schema | 3.25.2 | ISC |

Their full license texts, with each copyright line, are in `THIRD_PARTY_LICENSES`.
