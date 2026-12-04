(() => {
		const electron = (${LOAD_ELECTRON})();
		const modName = ${MODULE};
		const methodName = ${METHOD};
		const targetMod = electron[modName];
		if (!targetMod) {
			throw new Error("Electron module not found: " + modName);
		}

		globalThis.__ELECTRON_MCP_MOCKS__ = globalThis.__ELECTRON_MCP_MOCKS__ || {
			originals: new Map(),
			calls: new Map()
		};
		const store = globalThis.__ELECTRON_MCP_MOCKS__;
		const key = modName + '.' + methodName;

		if (!store.originals.has(key)) {
			store.originals.set(key, targetMod[methodName]);
		}
		store.calls.set(key, []);

		const returnVal = ${RETURNS};
		const customImpl = ${IMPLEMENTATION};

		targetMod[methodName] = function(...args) {
			const callEntry = {
				args: args.map(a => {
					try { return JSON.parse(JSON.stringify(a)); } catch { return String(a); }
				}),
				timestamp: Date.now()
			};
		if (!store.calls.has(key)) store.calls.set(key, []);
			store.calls.get(key).push(callEntry);

		if (typeof customImpl === 'function') {
				return customImpl(...args);
			}
			if (typeof returnVal !== 'undefined') {
				return Promise.resolve(returnVal);
			}
			return undefined;
		};

		return { module: modName, method: methodName, mocked: true };
	})()
