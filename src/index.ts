#!/usr/bin/env node
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { SERVER_INSTRUCTIONS as KNOWLEDGE_INSTRUCTIONS } from "./knowledge/instructions.js";
import { registerKnowledge } from "./knowledge/register.js";
import { log } from "./runtime/log.js";
import { RUNTIME_INSTRUCTIONS, registerRuntime } from "./runtime/register.js";
import { SERVER_VERSION } from "./runtime/server-info.js";

const USAGE = "Usage: electronjs-desktop-mcp-tool [--version|--help]";
const arg = process.argv[2];
if (arg === "version" || arg === "--version" || arg === "-v") {
	console.log(SERVER_VERSION);
	process.exit(0);
}
if (arg === "--help" || arg === "-h") {
	console.log(`electronjs-desktop-mcp-tool: stdio MCP server for Electron. Start it from an MCP client.\n${USAGE}`);
	process.exit(0);
}
if (arg !== undefined) {
	console.error(`Unknown argument: ${arg}\n${USAGE}`);
	process.exit(1);
}

const server = new McpServer(
	{ name: "electronjs-desktop-mcp-tool", version: SERVER_VERSION },
	{
		capabilities: { logging: {} },
		instructions: `${RUNTIME_INSTRUCTIONS}\n\nKnowledge tools (electron_* prefix) never touch a running app.\n${KNOWLEDGE_INSTRUCTIONS}`,
	},
);

registerRuntime(server);
registerKnowledge(server);

server
	.connect(new StdioServerTransport())
	.then(() => log.info(`electronjs-desktop-mcp-tool ${SERVER_VERSION} running on stdio`))
	.catch((err: unknown) => {
		process.stderr.write(`electronjs-desktop-mcp-tool: ${err instanceof Error ? err.message : String(err)}\n`);
		process.exit(1);
	});
