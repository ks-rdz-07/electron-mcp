# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| 1.x (latest tag) | Yes |
| older | No |

Fixes ship in a new tag. Pin to the latest one.

## Reporting a vulnerability

**Do not open a public issue, discussion or pull request for a security problem.**

Report it privately through GitHub: go to the [Security tab](https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/security/advisories/new) and choose **Report a vulnerability**.

Please include:

- the affected version or commit
- the tool(s) involved and the MCP client you used
- steps to reproduce, or a proof of concept
- the impact you expect (for example: code execution, file write outside the allowed roots, data exposure)

What to expect:

- an acknowledgement within 3 working days
- a first assessment within 10 working days
- a fix, or a clear explanation if the report is out of scope, and credit in the advisory if you want it

Please give us a reasonable time to ship a fix before you disclose the issue publicly.

## Scope

In scope:

- escaping `ELECTRON_MCP_ALLOWED_ROOTS` or `ELECTRON_MCP_OUTPUT_ROOTS`, or writing into the always-blocked system and credential folders
- a tool doing something its description and annotations do not say (for example a "read-only" tool that changes state)
- anything that corrupts the stdio JSON-RPC stream or crashes the server from tool input
- vulnerabilities in the bundled dependencies that are reachable through this server

Out of scope, because they are the documented purpose of the tool:

- `evaluate`, `evaluate_main`, `cdp_command` and `run_script` running code that the agent or user asked for
- access to the data of an app you chose to attach to
- risks of exposing a `--remote-debugging-port` or `--inspect` port yourself

See [Security notes](README.md#security-notes) in the README for safe use.
