/**
 * MCP stdio transport requires stdout to be JSON-RPC only.
 * All diagnostic output must go to stderr.
 */
export const log = {
	info(message: string, ...args: unknown[]): void {
		console.error(`[electronjs-desktop-mcp-tool] ${message}`, ...args);
	},
	warn(message: string, ...args: unknown[]): void {
		console.error(`[electronjs-desktop-mcp-tool:warn] ${message}`, ...args);
	},
	error(message: string, ...args: unknown[]): void {
		console.error(`[electronjs-desktop-mcp-tool:error] ${message}`, ...args);
	},
};
