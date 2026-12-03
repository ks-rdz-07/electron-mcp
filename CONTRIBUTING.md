# Contributing to electronjs-desktop-mcp-tool

Thanks for helping. This guide covers how to report problems, propose changes and get a pull request merged.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Reporting bugs and asking for features

- Search [existing issues](https://github.com/ks-rdz-07/electronjs-desktop-mcp-tool/issues) first.
- Use the **Bug report** or **Feature request** template.
- For a bug, include the output of the `doctor` tool, your OS, Node.js version, Electron version and MCP client.
- Security problems go through [SECURITY.md](SECURITY.md), never a public issue.

## Development setup

Requirements: Node.js 20.11+ and git.

```sh
git clone https://github.com/<your-fork>/electronjs-desktop-mcp-tool.git
cd electronjs-desktop-mcp-tool
npm ci
npm run typecheck
npm test
```

For the end-to-end test against a real Electron app:

```sh
node node_modules/electron/install.js   # downloads the Electron binary once
npm run test:e2e                         # on Linux without a display: xvfb-run -a npm run test:e2e
```

## Project layout

| Path | What it holds |
|---|---|
| `src/index.ts` | Entry point: CLI flags, server setup, tool registration |
| `src/runtime/` | Runtime tools that talk to a running app over CDP |
| `src/knowledge/` | `electron_*` knowledge and audit tools (pure functions, no I/O) |
| `test/` | Unit, stdio server, smoke and end-to-end tests |
| `test/fixtures/minimal-electron-app/` | Electron app the end-to-end test drives |
| `dist/index.js` | Committed single-file bundle (built by `npm run build`) |

## Making a change

1. Fork the repo and create a branch from `main` (`fix/clipboard-linux`, `feat/new-tool`).
2. Keep the change focused. One fix or feature per pull request.
3. Add or update tests. New tools need at least one test in `test/server.test.mjs`, `src/knowledge/**/*.test.ts` or `test/runtime/`.
4. Run the checks:

   ```sh
   npm run typecheck
   npm test
   npm run build      # then commit dist/index.js
   ```

   CI fails if `dist/index.js` is out of date.
5. Add a line under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md).
6. Open a pull request and fill in the template.

### Rules for tools

- Knowledge tools (`electron_*`) must stay pure: no file, process or network access.
- Runtime tools must set accurate annotations (`readOnlyHint`, `destructiveHint`). Anything that runs code or writes files is not read-only.
- Write files only through the existing output-path validation, so `ELECTRON_MCP_OUTPUT_ROOTS` and the blocked folders keep working.
- Never write to stdout outside the MCP transport. Log to stderr.
- Do not add runtime dependencies to the bundle without discussing it in an issue first.

### Commit messages

Use short imperative subjects, for example `fix: handle missing clipboard binding on Electron 45` or `feat: add get_window_list tool`. [Conventional Commits](https://www.conventionalcommits.org/) prefixes are encouraged.

## Releasing (maintainers)

1. Move the `Unreleased` entries in `CHANGELOG.md` under a new `## [X.Y.Z] - YYYY-MM-DD` heading.
2. Bump `version` in `package.json` (and any `@X.Y.Z` pin in the README; `test/readme.test.mjs` fails until they match), run `npm run build`, commit.
3. Tag `vX.Y.Z` and push the tag. CI runs the full matrix, checks the tag matches `package.json`, and creates the GitHub release with that CHANGELOG section as its notes.
4. After CI is green, publish to npm from a clean checkout of the tag: `npm publish` (the package is scoped and `publishConfig.access` is `public`).

To roll back, run `npm deprecate @ks-rdz-07/electronjs-desktop-mcp-tool@X.Y.Z "<reason>"` and point users at the previous version; tags are never moved or deleted.

## License

By contributing you agree that your contributions are licensed under the [MIT License](LICENSE).
