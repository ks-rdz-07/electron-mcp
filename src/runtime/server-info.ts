import { createRequire } from "node:module";
import { findElectronBinary } from "./process-manager.js";

declare const __VERSION__: string | undefined;

export const SERVER_VERSION =
	typeof __VERSION__ !== "undefined"
		? __VERSION__
		: (createRequire(import.meta.url)("../../package.json") as { version: string }).version;

export const startedAt = Date.now();

export function resolveElectronBinary(): {
	resolved: boolean;
	path?: string;
	via?: string;
	error?: string;
} {
	const found = findElectronBinary();
	if (found.path) return { resolved: true, path: found.path, via: found.via };
	return {
		resolved: false,
		error: found.packageDirs.length
			? `electron package at ${found.packageDirs.join(", ")} has no binary yet; start_app downloads it on first use`
			: "No electron package next to this server. start_app also looks in the app's own node_modules, or set ELECTRON_PATH.",
	};
}
