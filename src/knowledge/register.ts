import type { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { knowledgeFooter } from "./knowledge.js";
import { buildTools } from "./tools/build.js";
import { ipcTools } from "./tools/ipc.js";
import { KNOWLEDGE_VERSION_TOOL_NAME, knowledgeTools } from "./tools/knowledge.js";
import { migrationTools } from "./tools/migration.js";
import { performanceTools } from "./tools/performance.js";
import { referenceTools } from "./tools/reference.js";
import { securityTools } from "./tools/security.js";

export const knowledgeToolList = [
	...ipcTools,
	...securityTools,
	...buildTools,
	...migrationTools,
	...performanceTools,
	...referenceTools,
	...knowledgeTools,
];

const FOOTER_EXEMPT = new Set<string>([KNOWLEDGE_VERSION_TOOL_NAME]);

export function registerKnowledge(server: McpServer): void {
	for (const tool of knowledgeToolList) {
		server.registerTool(
			tool.name,
			{
				description: tool.description,
				inputSchema: tool.inputSchema.shape,
				annotations: tool.annotations,
			},
			async (input: Record<string, unknown>) => {
				try {
					const result = await (tool.handler as (input: unknown) => Promise<unknown>)(input);
					const isString = typeof result === "string";
					const raw = isString ? result : JSON.stringify(result, null, 2);
					const text = isString && !FOOTER_EXEMPT.has(tool.name) ? raw + knowledgeFooter() : raw;
					return { content: [{ type: "text" as const, text }] };
				} catch (err) {
					const message = err instanceof Error ? err.message : String(err);
					return { content: [{ type: "text" as const, text: `Error: ${message}` }], isError: true };
				}
			},
		);
	}
}
